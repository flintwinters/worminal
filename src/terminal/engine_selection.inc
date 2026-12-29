/* See LICENSE. Shared parser; every stateful operation receives its terminal explicitly. */

static Glyph
selection_cell(TermEngine *session, int x, int y)
{
	if (session->selection_only) {
		WorminalCell cell = session->selection_cells[(size_t)y * term.col + x];
		return (Glyph){.u = cell.rune, .mode = cell.attributes, .fg = cell.foreground, .bg = cell.background};
	}
	return te_cell(te_tline(session, y), x);
}

static void
selection_dirty(TermEngine *session, int first, int last)
{
	/* Borrowed selection contexts have no damage grid. Keep their special handling
	 * in selection operations, outside the parser's per-character damage path. */
	if (!session->selection_only) te_tsetdirt(session, first, last);
}

void
te_selinit(TermEngine *session)
{
	sel.mode = SEL_IDLE;
	sel.snap = 0;
	sel.ob.x = -1;
}

static int
te_tlinelen(TermEngine *session, int y)
{
	int i = session->selection_only ? term.col : te_tline(session, y).len;
	if (!i)
		return 0;
	if (i == term.col && selection_cell(session, i - 1, y).mode & ATTR_WRAP)
		return i;

	while (i > 0 && selection_cell(session, i - 1, y).u == ' ')
		--i;

	return i;
}

void
te_selstart(TermEngine *session, int col, int row, int snap)
{
	te_selclear(session);
	sel.mode = SEL_EMPTY;
	sel.type = SEL_REGULAR;
	sel.alt = IS_SET(MODE_ALTSCREEN);
	sel.snap = snap;
	sel.oe.x = sel.ob.x = col;
	sel.oe.y = sel.ob.y = row;
	te_selnormalize(session);

	if (sel.snap != 0)
		sel.mode = SEL_READY;
	selection_dirty(session, sel.nb.y, sel.ne.y);
}

void
te_selextend(TermEngine *session, int col, int row, int type, int done)
{
	int oldey, oldex, oldsby, oldsey, oldtype;

	if (sel.mode == SEL_IDLE)
		return;
	if (done && sel.mode == SEL_EMPTY) {
		te_selclear(session);
		return;
	}

	oldey = sel.oe.y;
	oldex = sel.oe.x;
	oldsby = sel.nb.y;
	oldsey = sel.ne.y;
	oldtype = sel.type;

	sel.oe.x = col;
	sel.oe.y = row;
	te_selnormalize(session);
	sel.type = type;

	if (oldey != sel.oe.y || oldex != sel.oe.x || oldtype != sel.type || sel.mode == SEL_EMPTY)
		selection_dirty(session, MIN(sel.nb.y, oldsby), MAX(sel.ne.y, oldsey));

	sel.mode = done ? SEL_IDLE : SEL_READY;
}

static void
te_selnormalize(TermEngine *session)
{
	int i;

	if (sel.type == SEL_REGULAR && sel.ob.y != sel.oe.y) {
		sel.nb.x = sel.ob.y < sel.oe.y ? sel.ob.x : sel.oe.x;
		sel.ne.x = sel.ob.y < sel.oe.y ? sel.oe.x : sel.ob.x;
	} else {
		sel.nb.x = MIN(sel.ob.x, sel.oe.x);
		sel.ne.x = MAX(sel.ob.x, sel.oe.x);
	}
	sel.nb.y = MIN(sel.ob.y, sel.oe.y);
	sel.ne.y = MAX(sel.ob.y, sel.oe.y);

	te_selsnap(session, &sel.nb.x, &sel.nb.y, -1);
	te_selsnap(session, &sel.ne.x, &sel.ne.y, +1);

	/* expand selection over line breaks */
	if (sel.type == SEL_RECTANGULAR)
		return;
	i = te_tlinelen(session, sel.nb.y);
	if (i < sel.nb.x)
		sel.nb.x = i;
	if (te_tlinelen(session, sel.ne.y) <= sel.ne.x)
		sel.ne.x = term.col - 1;
}

int
te_selected(TermEngine *session, int x, int y)
{
	if (sel.mode == SEL_EMPTY || sel.ob.x == -1 ||
			sel.alt != IS_SET(MODE_ALTSCREEN))
		return 0;

	if (sel.type == SEL_RECTANGULAR)
		return BETWEEN(y, sel.nb.y, sel.ne.y)
		    && BETWEEN(x, sel.nb.x, sel.ne.x);

	return BETWEEN(y, sel.nb.y, sel.ne.y)
	    && (y != sel.nb.y || x >= sel.nb.x)
	    && (y != sel.ne.y || x <= sel.ne.x);
}

static void
te_selsnap(TermEngine *session, int *x, int *y, int direction)
{
	int newx, newy, xt, yt;
	int delim, prevdelim;
	Glyph gp, prevgp;

	switch (sel.snap) {
	case SNAP_WORD:
		/*
		 * Snap around if the word wraps around at the end or
		 * beginning of a line.
		 */
		prevgp = selection_cell(session, *x, *y);
		prevdelim = ISDELIM(prevgp.u);
		for (;;) {
			newx = *x + direction;
			newy = *y;
			if (!BETWEEN(newx, 0, term.col - 1)) {
				newy += direction;
				newx = (newx + term.col) % term.col;
				if (!BETWEEN(newy, 0, term.row - 1))
					break;

				if (direction > 0)
					yt = *y, xt = *x;
				else
					yt = newy, xt = newx;
				if (!(selection_cell(session, xt, yt).mode & ATTR_WRAP))
					break;
			}

			if (newx >= te_tlinelen(session, newy))
				break;

			gp = selection_cell(session, newx, newy);
			delim = ISDELIM(gp.u);
			if (!(gp.mode & ATTR_WDUMMY) && (delim != prevdelim
					|| (delim && gp.u != prevgp.u)))
				break;

			*x = newx;
			*y = newy;
			prevgp = gp;
			prevdelim = delim;
		}
		break;
	case SNAP_LINE:
		/*
		 * Snap around if the the previous line or the current one
		 * has set ATTR_WRAP at its end. Then the whole next or
		 * previous line will be selected.
		 */
		*x = (direction < 0) ? 0 : term.col - 1;
		if (direction < 0) {
			for (; *y > 0; *y += direction) {
				if (!(selection_cell(session, term.col-1, *y-1).mode
						& ATTR_WRAP)) {
					break;
				}
			}
		} else if (direction > 0) {
			for (; *y < term.row-1; *y += direction) {
				if (!(selection_cell(session, term.col-1, *y).mode
						& ATTR_WRAP)) {
					break;
				}
			}
		}
		break;
	}
}

size_t
te_getsel(TermEngine *session, uint8_t *output, size_t capacity, int trim)
{
	size_t used = 0, content = 0;
	int y, lastx, linelen, first, last;

	if (sel.ob.x == -1)
		return 0;

	for (y = sel.nb.y; y <= sel.ne.y; y++) {
		linelen = te_tlinelen(session, y);

		if (sel.type == SEL_RECTANGULAR) {
			first = sel.nb.x;
			lastx = sel.ne.x;
		} else {
			first = sel.nb.y == y ? sel.nb.x : 0;
			lastx = (sel.ne.y == y) ? sel.ne.x : term.col-1;
		}
		last = MIN(lastx, linelen-1);
		while (last >= first && selection_cell(session, last, y).u == ' ')
			--last;

		for (int x = first; x <= last; ++x) {
			Glyph cell = selection_cell(session, x, y);
			if (cell.mode & ATTR_WDUMMY)
				continue;

			char encoded[UTF_SIZ];
			size_t bytes = utf8encode(cell.u, encoded);
			if (used + bytes <= capacity)
				memcpy(output + used, encoded, bytes);
			used += bytes;
			content = used;
		}

		/* Clipboard text uses LF for hard line breaks and joins soft wraps.
		 * Paste handling preserves text in bracketed mode; ordinary paste
		 * converts line endings to Enter keystrokes (see paste.h). */
		/* Trimming an all-space selected prefix can leave last == -1. No glyph
		 * exists there; treating it as a hard break also avoids a read before row 0. */
		if ((y < sel.ne.y || lastx >= linelen) &&
		    (last < 0 || !(selection_cell(session, last, y).mode & ATTR_WRAP) || sel.type == SEL_RECTANGULAR)) {
			if (used < capacity)
				output[used] = '\n';
			used++;
		}
	}
	if (!trim)
		return used;
	if (!content)
		return 0;
	if (content == used && used < capacity)
		output[used] = '\n';
	return content + 1;
}

void
te_selclear(TermEngine *session)
{
	if (sel.ob.x == -1)
		return;
	sel.mode = SEL_IDLE;
	sel.ob.x = -1;
	selection_dirty(session, sel.nb.y, sel.ne.y);
}

void
te_tsetdirt(TermEngine *session, int top, int bot)
{
	int i;

	if (term.row <= 0)
		return;

	LIMIT(top, 0, term.row-1);
	LIMIT(bot, 0, term.row-1);

	for (i = top; i <= bot; i++)
		term.dirty[i] = 1;
}

void
te_tfulldirt(TermEngine *session)
{
	te_tsetdirt(session, 0, term.row-1);
}

void
te_tcursor(TermEngine *session, int mode)
{
	TCursor *c = session->saved;
	int alt = IS_SET(MODE_ALTSCREEN);

	if (mode == CURSOR_SAVE) {
		c[alt] = term.c;
	} else if (mode == CURSOR_LOAD) {
		term.c = c[alt];
		te_tmoveto(session, c[alt].x, c[alt].y);
	}
}

void
te_treset(TermEngine *session)
{
	session->output_epoch++;
	uint i;
	te_setsync(session, 0);

	term.c = (TCursor){{
		.mode = ATTR_NULL,
		.fg = defaultfg,
		.bg = defaultbg
	}, .x = 0, .y = 0, .state = CURSOR_DEFAULT};

	memset(term.tabs, 0, term.col * sizeof(*term.tabs));
	for (i = tabspaces; i < term.col; i += tabspaces)
		term.tabs[i] = 1;
	term.top = 0;
	term.bot = term.row - 1;
	term.mode = MODE_WRAP|MODE_UTF8;
	memset(term.trantbl, CS_USA, sizeof(term.trantbl));
	term.charset = 0;

	te_selclear(session);
	term.scr = 0;
	free(term.alt);
	term.alt = NULL;
	session->saved[0] = session->saved[1] = term.c;
	te_tclearregion(session, 0, 0, term.col-1, term.row-1);
}

void
te_tnew(TermEngine *session, int col, int row)
{
	term = (Term){ .c = { .attr = { .fg = defaultfg, .bg = defaultbg } } };
	te_tresize(session, col, row);
	te_treset(session);
}

void
te_clear_history(Term *grid)
{
	for (int i = 0; i < grid->histlen; i++)
		free(grid->hist[i]);
	free(grid->hist);
	grid->hist = NULL;
	grid->histcap = grid->histlen = grid->histi = grid->scr = 0;
}

void
te_reserve_history(Term *grid, int lines)
{
	if (lines <= grid->histcap)
		return;
	grid->histcap = MIN(te_history_size, MAX(lines, MAX(16, grid->histcap * 2)));
	grid->hist = te_realloc(grid->hist, grid->histcap * sizeof(*grid->hist));
}

HistoryLine *
te_history_at(Term *grid, int y)
{
	if (y >= 0 || y < -grid->histlen)
		te_fail("invalid scrollback viewport\n");
	return grid->hist[(grid->histi + y + te_history_size) % te_history_size];
}

LineView
te_line_at(Term *grid, int y)
{
	if (y >= 0)
		return (LineView){grid->line[y], grid->col, 0};
	return te_history_view(te_history_at(grid, y));
}

LineView
te_tline(TermEngine *session, int y)
{
	return te_line_at(&term, y - (IS_SET(MODE_ALTSCREEN) ? 0 : term.scr));
}

int
te_content_length(Line cells, int len)
{
	Glyph blank = te_blank();
	while (len && !memcmp(&cells[len - 1], &blank, sizeof(blank)))
		len--;
	return len;
}

HistoryLine *
te_store_line(HistoryLine *previous, Line cells, int len)
{
	Glyph blank = te_blank();
	len = te_content_length(cells, len);
	int plain = 1;
	for (int x = 0; x < len; x++) {
		Glyph cell = cells[x];
		if (cell.u > ASCII_MASK || (cell.mode & ~ATTR_WRAP) || cell.link ||
		    cell.fg != blank.fg || cell.bg != blank.bg) {
			plain = 0;
			break;
		}
	}
	if (!previous || previous->len != len || previous->plain != plain)
		previous = te_realloc(previous, te_line_bytes(len, plain));
	previous->len = len;
	previous->plain = plain;
	if (plain) {
		for (int x = 0; x < len; x++)
			previous->data[x] = cells[x].u | (cells[x].mode & ATTR_WRAP ? ASCII_WRAP : 0);
	} else {
		memcpy(previous->data, cells, len * sizeof(Glyph));
	}
	return previous;
}

void
te_expand_line(HistoryLine *source, Line target, int col)
{
	LineView view = te_history_view(source);
	for (int x = 0; x < col; x++)
		target[x] = te_cell(view, x);
}

static void
te_thistorypush(TermEngine *session, Line line)
{
	if (te_history_size <= 0)
		te_fail("history is disabled\n");
	te_reserve_history(&term, term.histi + 1);
	HistoryLine *previous = term.histlen == te_history_size ? term.hist[term.histi] : NULL;
	term.hist[term.histi] = te_store_line(previous, line, term.col);
	term.histi = (term.histi + 1) % te_history_size;
	session->output_base++;
	if (term.histlen < te_history_size)
		term.histlen++;
	if (term.scr)
		term.scr = MIN(term.scr + 1, term.histlen);
}

void
te_kscrollup(TermEngine *session, const Arg *arg)
{
	int n;

	if (IS_SET(MODE_ALTSCREEN) || !term.histlen)
		return;
	n = arg->i < 0 ? term.row + arg->i : arg->i ? arg->i : te_scroll_multiplier;
	LIMIT(n, 0, term.histlen - term.scr);
	if (n) {
		te_selclear(session);
		term.scr += n;
		te_tfulldirt(session);
	}
}

void
te_kscrolldown(TermEngine *session, const Arg *arg)
{
	int n;

	if (IS_SET(MODE_ALTSCREEN) || !term.scr)
		return;
	n = arg->i < 0 ? term.row + arg->i : arg->i ? arg->i : te_scroll_multiplier;
	LIMIT(n, 0, term.scr);
	if (n) {
		te_selclear(session);
		term.scr -= n;
		te_tfulldirt(session);
	}
}

Line
te_blank_row(int col)
{
	Line row = te_alloc(col * sizeof(Glyph));
	for (int x = 0; x < col; x++)
		row[x] = te_blank();
	return row;
}

_Static_assert(_Alignof(Line) >= _Alignof(Glyph), "screen cells follow the row pointers");

static Line *
te_screen(int col, int row)
{
	Line *lines = te_alloc(row * (sizeof(Line) + col * sizeof(Glyph)));
	Line cells = (Line)(lines + row);
	for (int y = 0; y < row; y++)
		lines[y] = cells + (size_t)y * col;
	return lines;
}

void
te_allocate_alt(Term *grid)
{
	grid->alt = te_screen(grid->col, grid->row);
	for (int y = 0; y < grid->row; y++)
		for (int x = 0; x < grid->col; x++)
			grid->alt[y][x] = te_blank();
}

void
te_tswapscreen(TermEngine *session)
{
	if (!term.alt)
		te_allocate_alt(&term);
	session->output_epoch++;
	Line *tmp = term.line;

	if (term.scr)
		te_selclear(session);
	term.scr = 0;
	term.line = term.alt;
	term.alt = tmp;
	term.mode ^= MODE_ALTSCREEN;
	te_tfulldirt(session);
}

int
te_tisaltscr(TermEngine *session)
{
	return IS_SET(MODE_ALTSCREEN);
}

static void
te_tscrolldown(TermEngine *session, int orig, int n)
{
	session->output_epoch++;
	int i;
	Line temp;

	LIMIT(n, 0, term.bot-orig+1);

	te_tsetdirt(session, orig, term.bot-n);
	te_tclearregion(session, 0, term.bot-n+1, term.col-1, term.bot);

	for (i = term.bot; i >= orig+n; i--) {
		temp = term.line[i];
		term.line[i] = term.line[i-n];
		term.line[i-n] = temp;
	}

	te_selscroll(session, orig, n);
}

void
te_tscrollup(TermEngine *session, int orig, int n)
{
	int i, j;
	Line temp;

	LIMIT(n, 0, term.bot-orig+1);
	if (!n)
		return;
    if (IS_SET(MODE_ALTSCREEN) || orig != 0 || term.top != 0 || term.bot != term.row - 1)
        session->output_epoch++;
    else if (!te_history_size)
        session->output_base += n;
	/* Only a full main-screen scroll contributes to command history. */
	if (!IS_SET(MODE_ALTSCREEN) && orig == 0 &&
	    term.top == 0 && term.bot == term.row - 1 && te_history_size) {
		if (term.scr)
			te_selclear(session);
		for (j = 0; j < n; j++)
			te_thistorypush(session, term.line[j]);
		if (term.scr) {
			te_tfulldirt(session);
		}
	}

	te_tclearregion(session, 0, orig, term.col-1, orig+n-1);
	te_tsetdirt(session, orig+n, term.bot);

	for (i = orig; i <= term.bot-n; i++) {
		temp = term.line[i];
		term.line[i] = term.line[i+n];
		term.line[i+n] = temp;
	}

	te_selscroll(session, orig, -n);
}

static void
te_selscroll(TermEngine *session, int orig, int n)
{
	if (sel.ob.x == -1 || sel.alt != IS_SET(MODE_ALTSCREEN))
		return;

	if (BETWEEN(sel.nb.y, orig, term.bot) != BETWEEN(sel.ne.y, orig, term.bot)) {
		te_selclear(session);
	} else if (BETWEEN(sel.nb.y, orig, term.bot)) {
		sel.ob.y += n;
		sel.oe.y += n;
		if (sel.ob.y < term.top || sel.ob.y > term.bot ||
		    sel.oe.y < term.top || sel.oe.y > term.bot) {
			te_selclear(session);
		} else {
			te_selnormalize(session);
		}
	}
}

static void
te_tnewline(TermEngine *session, int first_col)
{
	int y = term.c.y;

	if (y == term.bot) {
		te_tscrollup(session, term.top, 1);
	} else {
		y++;
	}
	te_tmoveto(session, first_col ? 0 : term.c.x, y);
}
