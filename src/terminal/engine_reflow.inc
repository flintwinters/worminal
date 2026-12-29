/* See LICENSE. Shared parser; every stateful operation receives its terminal explicitly. */

static void
te_tresizeplain(TermEngine *session, int col, int row, int reflow)
{
	int i;
	int minrow = MIN(row, term.row);
	int mincol = MIN(col, term.col);
	int scr, wrapnext = col == term.col ? term.c.state & CURSOR_WRAPNEXT : 0;
	int *bp;
	TCursor c;

	if (col < 1 || row < 1) {
		te_diagnostic(session,
		        "tresize: error resizing to %dx%d\n", col, row);
		return;
	}

	if (term.scr)
		te_selclear(session);
	/* Slide the screen to keep the cursor visible; retain displaced main rows. */
	for (i = 0; i <= term.c.y - row; i++) {
		if (!reflow && te_history_size && !IS_SET(MODE_ALTSCREEN))
			free(te_thistorypush(session, term.line[i]));
		else
			free(term.line[i]);
		free(term.alt[i]);
	}
	/* ensure that both src and dst are not NULL */
	if (i > 0) {
		memmove(term.line, term.line + i, row * sizeof(Line));
		memmove(term.alt, term.alt + i, row * sizeof(Line));
	}
	for (i += row; i < term.row; i++) {
		free(term.line[i]);
		free(term.alt[i]);
	}

	/* resize to new height */
	term.line = te_realloc(term.line, row * sizeof(Line));
	term.alt  = te_realloc(term.alt,  row * sizeof(Line));
	term.dirty = te_realloc(term.dirty, row * sizeof(*term.dirty));
	term.tabs = te_realloc(term.tabs, col * sizeof(*term.tabs));

	/* resize each row to new width, zero-pad if needed */
	if (col < term.col) {
		for (i = 0; i < term.histlen; i++) {
			StoredRow *stored = &term.hist[i];
			if (stored->len > col) {
				stored->cells = te_realloc(stored->cells, col * sizeof(Glyph));
				stored->len = col;
			}
		}
	}
	for (i = 0; i < minrow; i++) {
		term.line[i] = te_realloc(term.line[i], col * sizeof(Glyph));
		term.alt[i]  = te_realloc(term.alt[i],  col * sizeof(Glyph));
	}

	/* allocate any new rows */
	for (/* i = minrow */; i < row; i++) {
		term.line[i] = te_alloc(col * sizeof(Glyph));
		term.alt[i] = te_alloc(col * sizeof(Glyph));
	}
	if (col > term.col) {
		bp = term.tabs + term.col;

		memset(bp, 0, sizeof(*term.tabs) * (col - term.col));
		while (--bp > term.tabs && !*bp)
			/* nothing */ ;
		for (bp += tabspaces; bp < term.tabs + col; bp += tabspaces)
			*bp = 1;
	}
	/* update terminal size */
	term.col = col;
	term.row = row;
	/* reset scrolling region */
	te_tsetscroll(session, 0, row-1);
	/* make use of the LIMIT in tmoveto */
	te_tmoveto(session, term.c.x, term.c.y);
	term.c.state |= wrapnext;
	/* Clearing both screens (it makes dirty all lines) */
	c = term.c;
	scr = term.scr;
	for (i = 0; i < 2; i++) {
		if (mincol < col && 0 < minrow) {
			te_tclearregion(session, mincol, 0, col - 1, minrow - 1);
		}
		if (0 < col && minrow < row) {
			te_tclearregion(session, 0, minrow, col - 1, row - 1);
		}
		te_tswapscreen(session);
		te_tcursor(session, CURSOR_LOAD);
	}
	term.c = c;
	term.scr = scr;
	if (scr)
		te_tfulldirt(session);
}

static void
te_treflowfinish(Reflow *out)
{
	StoredRow *slot = &out->lines[(out->count - 1) % out->cap];
	out->current = te_store_row(slot, out->current, out->col);
}

static void
te_treflownew(Reflow *out)
{
	if (out->count)
		te_treflowfinish(out);
	if (!out->current)
		out->current = te_alloc(out->col * sizeof(Glyph));
	for (int x = 0; x < out->col; x++)
		out->current[x] = te_blank();
	out->count++;
	out->x = 0;
}

static void
te_treflow(TermEngine *session, int col, int row)
{
	Reflow out = { .col = col };
	size_t first, start, screenrow = 0, cursorrow = 0, savedrow = 0, anchorrow = 0;
	int cursorx = 0, savedx = 0, cursorfound = 0, savedfound = 0;
	int cursorend = 0, savedend = 0;
	int oldcol = term.col, oldrow = term.row, oldhistlen = term.histlen;
	int oldscr = term.scr, last = oldrow - 1, n, i, x, len, wrapped, previouswrap = 0, width;
	TCursor cursor = term.c, saved = session->saved[0];
	StoredRow source;

	if (col <= 0 || row <= 0)
		te_fail("invalid reflow dimensions\n");
	/* Pending wraps denote insertion after the last glyph, not on that glyph. */
	if (cursor.state & CURSOR_WRAPNEXT) cursor.x = oldcol;
	if (saved.state & CURSOR_WRAPNEXT) saved.x = oldcol;
	/* Empty rows below the cursor are space for future output, not history. */
	while (last > cursor.y) {
		for (x = 0; x < oldcol && term.line[last][x].u == ' '; x++)
			;
		if (x != oldcol || term.line[last][oldcol - 1].mode & ATTR_WRAP)
			break;
		last--;
	}
	/* Keep at most the bounded history plus the visible screen while streaming. */
	out.cap = (size_t)te_history_size + row;
	out.lines = calloc(out.cap, sizeof(*out.lines));
	if (!out.lines)
		te_fail("reflow allocation failed\n");
	te_treflownew(&out);
	for (n = 0; n < oldhistlen + last + 1; n++) {
		source = te_row(&term, n - oldhistlen);
		if (previouswrap && out.x == col) {
			out.current[col - 1].mode |= ATTR_WRAP;
			te_treflownew(&out);
		}
		if (n == oldhistlen)
			screenrow = out.count - 1;
		if (n == oldhistlen - oldscr)
			anchorrow = out.count - 1;
		wrapped = te_cell(source, oldcol - 1).mode & ATTR_WRAP;
		if (oldcol > 1 && te_cell(source, oldcol - 1).mode & ATTR_WDUMMY)
			wrapped |= te_cell(source, oldcol - 2).mode & ATTR_WRAP;
		previouswrap = wrapped;
		len = wrapped ? oldcol : source.len;
		if (!wrapped)
			while (len > 0 && source.cells[len - 1].u == ' ')
				len--;
		if (n == oldhistlen + cursor.y)
			len = MAX(len, cursor.x);
		if (n == oldhistlen + saved.y)
			len = MAX(len, saved.x);
		for (i = 0; i < len; i++) {
			Glyph glyph = te_cell(source, i);
			if (glyph.mode & ATTR_WDUMMY) {
				if (n == oldhistlen + cursor.y && i == cursor.x) {
					cursorrow = out.count - 1;
					cursorx = MAX(0, out.x - 2);
					cursorfound = 1;
				}
				if (n == oldhistlen + saved.y && i == saved.x) {
					savedrow = out.count - 1;
					savedx = MAX(0, out.x - 2);
					savedfound = 1;
				}
				continue;
			}
			width = (glyph.mode & ATTR_WIDE) && col > 1 ? 2 : 1;
			if (out.x + width > col) {
				out.current[col - 1].mode |= ATTR_WRAP;
				te_treflownew(&out);
			}
			if (n == oldhistlen + cursor.y && i == cursor.x) {
				cursorrow = out.count - 1;
				cursorx = out.x;
				cursorfound = 1;
			}
			if (n == oldhistlen + saved.y && i == saved.x) {
				savedrow = out.count - 1;
				savedx = out.x;
				savedfound = 1;
			}
			glyph.mode &= ~(ATTR_WRAP | ATTR_WDUMMY);
			out.current[out.x++] = glyph;
			if (width == 2) {
				Glyph dummy = { .mode = ATTR_WDUMMY };
				out.current[out.x++] = dummy;
			}
		}
		if (n == oldhistlen + cursor.y && !cursorfound && cursor.x == len) {
			cursorrow = out.count - 1;
			cursorend = out.x == col;
			cursorx = MIN(out.x, col - 1);
			cursorfound = 1;
		}
		if (n == oldhistlen + saved.y && !savedfound && saved.x == len) {
			savedrow = out.count - 1;
			savedend = out.x == col;
			savedx = MIN(out.x, col - 1);
			savedfound = 1;
		}
		if (n < oldhistlen)
			free(source.cells);
		if (!wrapped && n + 1 < oldhistlen + last + 1)
			te_treflownew(&out);
	}
	te_treflowfinish(&out);
	free(out.current);
	free(term.hist);
	term.hist = NULL;
	term.histlen = term.histi = term.scr = 0;
	if (!cursorfound) {
		cursorrow = out.count - 1;
		cursorx = MIN(out.x, col - 1);
	}
	if (!savedfound) {
		savedrow = cursorrow;
		savedx = cursorx;
	}
	first = out.count > out.cap ? out.count - out.cap : 0;
	/* Keep the old screen boundary unless new wraps require older rows above it. */
	start = MAX(screenrow, out.count > (size_t)row ? out.count - row : 0);
	if (cursorrow < start)
		start = cursorrow;
	start = MAX(start, first);

	/* Reuse the ordinary resize for the alternate screen, tabs and margins. */
	te_tresizeplain(session, col, row, 1);
	term.histlen = MIN((size_t)te_history_size, start - first);
	if (term.histlen && !(term.hist = calloc(te_history_size, sizeof(*term.hist))))
		te_fail("history allocation failed\n");
	term.histi = te_history_size ? term.histlen % te_history_size : 0;
	for (i = 0; i < term.histlen; i++) {
		size_t slot = (start - term.histlen + i) % out.cap;
		term.hist[i] = out.lines[slot];
		out.lines[slot] = (StoredRow){0};
	}
	for (i = 0; i < row; i++) {
		size_t position = start + i;
		StoredRow stored = position < out.count ? out.lines[position % out.cap] : (StoredRow){0};
		for (x = 0; x < col; x++)
			term.line[i][x] = te_cell(stored, x);
	}
	for (size_t slot = 0; slot < out.cap; slot++)
		free(out.lines[slot].cells);
	free(out.lines);
	term.c = cursor;
	term.c.x = cursorx;
	term.c.y = MIN((size_t)(row - 1), cursorrow - start);
	MODBIT(term.c.state, cursorend, CURSOR_WRAPNEXT);
	session->saved[0] = saved;
	session->saved[0].x = savedx;
	session->saved[0].y = MIN((size_t)(row - 1), savedrow - start);
	MODBIT(session->saved[0].state, savedend, CURSOR_WRAPNEXT);
	term.scr = oldscr ? MIN(term.histlen, start > anchorrow ? start - anchorrow : 0) : 0;
	term.ocx = term.c.x;
	term.ocy = term.c.y;
	te_tfulldirt(session);
}

void
te_tresize(TermEngine *session, int col, int row)
{
    if (col != term.col || row != term.row) session->output_epoch++;
	if (col > 0 && row > 0 && term.row > 0 && col != term.col &&
	    !IS_SET(MODE_ALTSCREEN)) {
		if (sel.ob.x != -1)
			te_selclear(session);
		te_treflow(session, col, row);
	} else {
		te_tresizeplain(session, col, row, 0);
	}
}

void
te_resettitle(TermEngine *session)
{
	te_xsettitle(session, NULL);
}
