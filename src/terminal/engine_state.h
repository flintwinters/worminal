/* Terminal-owned state: no descriptors, children, windows, or active-instance globals. */
#ifndef WORMINAL_ENGINE_STATE_H
#define WORMINAL_ENGINE_STATE_H
#include <stdio.h>
#include <string.h>
#include "st.h"
#include "engine.h"
extern int te_history_size, te_scroll_multiplier;
#define UTF_SIZ 4
#define ESC_BUF_SIZ (128 * UTF_SIZ)
/* SGR combines several attributes with 5-parameter direct colors; 16 truncated real sequences. */
#define ESC_ARG_SIZ 32
#define STR_BUF_SIZ ESC_BUF_SIZ
#define STR_MAX_BYTES (1024u * 1024u)
#define STR_ARG_SIZ ESC_ARG_SIZ

enum term_mode {
	MODE_WRAP = 1 << 0,
	MODE_INSERT = 1 << 1,
	MODE_ALTSCREEN = 1 << 2,
	MODE_CRLF = 1 << 3,
	MODE_ECHO = 1 << 4,
	MODE_PRINT = 1 << 5,
	MODE_UTF8 = 1 << 6,
};

typedef struct {
	Glyph attr;
	int x, y;
	char state;
} TCursor;

typedef struct {
	int mode, type, snap;
	/* Normalized begin/end, followed by original begin/end. */
	struct { int x, y; } nb, ne, ob, oe;
	int alt;
} Selection;

enum { ASCII_MASK = 0x7f, ASCII_WRAP = 0x80 };

typedef struct {
	int len, plain;
	unsigned char data[];
} HistoryLine;

typedef struct {
	const void *data;
	int len, plain;
} LineView;

static inline LineView
te_history_view(const HistoryLine *line)
{
	return (LineView){line->data, line->len, line->plain};
}

static inline size_t
te_line_bytes(int len, int plain)
{
	return sizeof(HistoryLine) + len * (plain ? 1 : sizeof(Glyph));
}

static inline Glyph
te_blank(void)
{
	return (Glyph){ .u = ' ', .fg = defaultfg, .bg = defaultbg };
}

static inline Glyph
te_cell(LineView line, int x)
{
	Glyph cell = te_blank();
	if (x < line.len) {
		const unsigned char *data = line.data;
		if (line.plain) {
			cell.u = data[x] & ASCII_MASK;
			if (data[x] & ASCII_WRAP)
				cell.mode = ATTR_WRAP;
		} else
			memcpy(&cell, data + x * sizeof(Glyph), sizeof(Glyph));
	}
	return cell;
}

typedef struct {
	int row, col;
	Line *line, *alt;
	HistoryLine **hist;
	int histlen, histcap, histi, scr;
	int *dirty;
	TCursor c;
	int ocx, ocy, top, bot, mode, esc;
	char trantbl[4];
	int charset, icharset;
	int *tabs;
	Rune lastc;
} Term;

typedef struct {
	char buf[ESC_BUF_SIZ];
	size_t len;
	char priv;
	int arg[ESC_ARG_SIZ], narg;
	uint32_t sub; /* bit i: arg[i] followed a colon (an ITU T.416 subparameter) */
	char mode[2];
} CSIEscape;

typedef struct {
	char type;
	char *buf;
	size_t siz, len;
	char *args[STR_ARG_SIZ];
	int narg;
} STREscape;


typedef struct { HistoryLine **lines; Line current; size_t cap, limit, count; int x; } Reflow;
typedef struct EngineEventNode EngineEventNode;
struct WorminalEngine {
	Term term;
	uint64_t output_epoch, output_base;
	Selection sel;
	CSIEscape csiescseq;
	STREscape strescseq;
	int altscreen_allowed;
	/* OSC 8 URI table indexed by Glyph.link; slot 0 and reclaimed slots are NULL. */
	char **links;
	uint16_t link_count;
	size_t link_bytes;
	int64_t now, render_sync_deadline;
	int render_sync_expired;
	TCursor saved[2];
	EngineEventNode *events, *events_tail;
	/* Only stack-scoped selection contexts borrow caller cells; parser instances keep these zero. */
	const WorminalCell *selection_cells;
	int selection_only;
};
typedef struct WorminalEngine TermEngine;
void *te_alloc(size_t);
void *te_realloc(void *, size_t);
char *te_strdup(const char *);
void te_fail(const char *, ...) __attribute__((noreturn));
void te_setsync(TermEngine *, int);
int64_t te_renderdelay(TermEngine *, int64_t);
void te_freegrid(TermEngine *);
void te_freeevents(TermEngine *);
void te_links_free(TermEngine *);
void te_diagnostic(TermEngine *, const char *, ...);
void te_emit(TermEngine *, uint32_t, int32_t, uint32_t, const void *, size_t);
int te_dimensions(int32_t, int32_t);
#endif
