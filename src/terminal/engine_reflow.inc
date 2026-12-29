/* See LICENSE. Shared parser; every stateful operation receives its terminal explicitly. */

_Static_assert(_Alignof(Line) >= _Alignof(Glyph), "screen cells follow the row pointers");

/* Resizing individual rows stranded free pages between live rows.
 * https://www.gnu.org/software/libc/manual/html_node/The-GNU-Allocator.html */
static Line *
te_resizescreen(Line *previous, int skip, int width, int height, int col, int row)
{
	if (!height) {
		free(previous);
		previous = NULL;
	}
	Line *lines = te_alloc(row * (sizeof(Line) + col * sizeof(Glyph)));
	Line cells = (Line)(lines + row);
	for (int y = 0; y < row; y++) {
		lines[y] = cells + (size_t)y * col;
		if (y < height)
			memcpy(lines[y], previous[y + skip], width * sizeof(Glyph));
	}
	free(previous);
	return lines;
}

static void
te_resizegrid(TermEngine *session, int col, int row, int reflow)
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
	int skip = MAX(0, term.c.y + 1 - row);
	if (!reflow && te_history_size && !IS_SET(MODE_ALTSCREEN))
		for (i = 0; i < skip; i++)
			te_thistorypush(session, term.line[i]);
	if (col != term.col || row != term.row) {
		term.line = te_resizescreen(term.line, skip, mincol, reflow ? 0 : minrow, col, row);
		term.alt = te_resizescreen(term.alt, skip, mincol, minrow, col, row);
	}
	term.dirty = te_realloc(term.dirty, row * sizeof(*term.dirty));
	term.tabs = te_realloc(term.tabs, col * sizeof(*term.tabs));

	if (!reflow && col != term.col && term.histlen) {
		Glyph blank = { .u = ' ', .fg = defaultfg, .bg = defaultbg };
		Line resized = te_alloc(col * sizeof(Glyph));
		for (i = mincol; i < col; i++)
			resized[i] = blank;
		for (i = 0; i < term.histlen; i++) {
			te_copyrow(term.hist[i], mincol, resized);
			te_storerow(&term.hist[i], resized, col);
		}
		free(resized);
	}
	if (col > term.col) {
		bp = term.tabs + term.col;

		memset(bp, 0, sizeof(*term.tabs) * (col - term.col));
		while (--bp > term.tabs && !*bp)
			/* nothing */ ;
		for (bp += tabspaces; bp < term.tabs + col; bp += tabspaces)
			*bp = 1;
	}
	term.col = col;
	term.row = row;
	te_tsetscroll(session, 0, row-1);
	te_tmoveto(session, term.c.x, term.c.y);
	term.c.state |= wrapnext;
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

typedef struct {
	HistoryRow *lines;
	Line current;
	size_t cap, count;
	int col, x;
} Reflow;

static void
te_reflowfinish(Reflow *out)
{
	te_storerow(&out->lines[(out->count - 1) % out->cap], out->current, out->col);
}

static void
te_treflownew(Reflow *out)
{
	if (out->count)
		te_reflowfinish(out);
	Glyph blank = { .u = ' ', .fg = defaultfg, .bg = defaultbg };
	for (int x = 0; x < out->col; x++)
		out->current[x] = blank;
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
	Line source;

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
	out.lines = te_historyrows(out.cap);
	out.current = te_alloc(col * sizeof(Glyph));
	te_treflownew(&out);
	Line scratch = oldhistlen ? te_alloc(oldcol * sizeof(Glyph)) : NULL;
	for (n = 0; n < oldhistlen + last + 1; n++) {
		if (n < oldhistlen) {
			int index = (term.histi - oldhistlen + n + te_history_size) % te_history_size;
			HistoryRow *stored = &term.hist[index];
			te_copyrow(*stored, oldcol, scratch);
			free(stored->cells);
			*stored = (HistoryRow){0};
			source = scratch;
		} else {
			source = term.line[n - oldhistlen];
		}
		if (previouswrap && out.x == col) {
			out.current[col - 1].mode |= ATTR_WRAP;
			te_treflownew(&out);
		}
		if (n == oldhistlen)
			screenrow = out.count - 1;
		if (n == oldhistlen - oldscr)
			anchorrow = out.count - 1;
		wrapped = source[oldcol - 1].mode & ATTR_WRAP;
		if (oldcol > 1 && source[oldcol - 1].mode & ATTR_WDUMMY)
			wrapped |= source[oldcol - 2].mode & ATTR_WRAP;
		previouswrap = wrapped;
		len = oldcol;
		if (!wrapped)
			while (len > 0 && source[len - 1].u == ' ')
				len--;
		if (n == oldhistlen + cursor.y)
			len = MAX(len, cursor.x);
		if (n == oldhistlen + saved.y)
			len = MAX(len, saved.x);
		for (i = 0; i < len; i++) {
			if (source[i].mode & ATTR_WDUMMY) {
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
			width = (source[i].mode & ATTR_WIDE) && col > 1 ? 2 : 1;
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
			Glyph glyph = source[i];
			glyph.mode &= ~(ATTR_WRAP | ATTR_WDUMMY | ATTR_WIDE);
			if (source[i].mode & ATTR_WIDE)
				glyph.mode |= ATTR_WIDE;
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
		if (!wrapped && n + 1 < oldhistlen + last + 1)
			te_treflownew(&out);
	}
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

	te_reflowfinish(&out);
	free(scratch);
	te_resizegrid(session, col, row, 1);
	term.histlen = MIN((size_t)te_history_size, start - first);
	if (!term.histlen) {
		free(term.hist);
		term.hist = NULL;
	} else if (!term.hist) {
		term.hist = te_historyrows(te_history_size);
	}
	term.histi = te_history_size ? term.histlen % te_history_size : 0;
	for (i = 0; i < term.histlen; i++) {
		size_t slot = (start - term.histlen + i) % out.cap;
		term.hist[i] = out.lines[slot];
		out.lines[slot] = (HistoryRow){0};
	}
	for (i = 0; i < row; i++) {
		size_t position = start + i;
		if (position < out.count) {
			te_copyrow(out.lines[position % out.cap], col, term.line[i]);
		} else {
			Glyph blank = { .u = ' ', .fg = defaultfg, .bg = defaultbg };
			for (x = 0; x < col; x++)
				term.line[i][x] = blank;
		}
	}
	for (size_t slot = 0; slot < MIN(out.count, out.cap); slot++)
		free(out.lines[slot].cells);
	free(out.current);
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
		te_resizegrid(session, col, row, 0);
	}
}

void
te_resettitle(TermEngine *session)
{
	te_xsettitle(session, NULL);
}
