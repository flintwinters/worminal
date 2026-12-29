/* Public-boundary invariants; linked without any application, PTY, clock, or GUI adapters. */
#include <assert.h>
#include <stdio.h>
#include <time.h>
#include <stdlib.h>
#include <string.h>
#include "engine.h"
#include "engine_codec.h"

static void
feed(WorminalEngine *engine, const char *text, int64_t now)
{
	size_t bytes = strlen(text), consumed;
	while (bytes) {
		assert(worminal_engine_feed(engine, (const uint8_t *)text, bytes, now, &consumed) == WORMINAL_OK);
		assert(consumed && consumed <= bytes);
		text += consumed;
		bytes -= consumed;
	}
}

static void
events_and_isolation(void)
{
	WorminalEngine *first, *second;
	assert(worminal_engine_create(8, 3, &first) == WORMINAL_OK);
	assert(worminal_engine_create(5, 2, &second) == WORMINAL_OK);
	size_t used = 0;
	const uint8_t input[] = "A\033]99;first\007B";
	assert(worminal_engine_feed(first, input, sizeof(input) - 1, 1, &used) == WORMINAL_OK);
	assert(used == sizeof(input) - 2);
	size_t ignored;
	assert(worminal_engine_feed(first, (const uint8_t *)"B", 1, 1, &ignored) == WORMINAL_PENDING);
	WorminalTransportState transport = {0};
	assert(worminal_engine_export(first, &transport, NULL, 0, &ignored) == WORMINAL_PENDING);
	WorminalEvent event;
	uint8_t payload[16];
	assert(worminal_engine_event(first, &event, payload, 1) == WORMINAL_CAPACITY);
	assert(event.type == WORMINAL_NOTIFICATION && event.bytes == 5);
	assert(worminal_engine_event(first, &event, payload, sizeof(payload)) == WORMINAL_OK);
	assert(!memcmp(payload, "first", 5));
	assert(worminal_engine_event(first, &event, payload, sizeof(payload)) == WORMINAL_EMPTY);
	feed(second, "xyz", 1);
	feed(first, "B", 1);
	WorminalCell cells[8];
	int32_t dirty;
	assert(worminal_engine_row(first, 0, cells, 8, &used, &dirty) == WORMINAL_OK);
	assert(cells[0].rune == 'A' && cells[1].rune == 'B');
	assert(worminal_engine_row(second, 0, cells, 8, &used, &dirty) == WORMINAL_OK);
	assert(cells[0].rune == 'x' && cells[2].rune == 'z');
	assert(worminal_engine_row(first, 0, cells, 1, &used, &dirty) == WORMINAL_CAPACITY && used == 8);
	assert(worminal_engine_row(first, 3, cells, 8, &used, &dirty) == WORMINAL_INVALID);
	worminal_engine_destroy(first);
	worminal_engine_destroy(second);
}

static void
sync_and_utf8(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(8, 3, &engine) == WORMINAL_OK);
	size_t used;
	const uint8_t partial[] = {'a', 0xe2, 0x82};
	assert(worminal_engine_feed(engine, partial, sizeof(partial), 10, &used) == WORMINAL_OK && used == 1);
	const uint8_t complete[] = {0xe2, 0x82, 0xac};
	assert(worminal_engine_feed(engine, complete, sizeof(complete), 10, &used) == WORMINAL_OK && used == 3);
	feed(engine, "\033[?2026h", 100);
	WorminalFrame frame;
	assert(worminal_engine_frame(engine, 100, &frame) == WORMINAL_OK);
	assert(frame.redraw_deadline == 150000100);
	assert(worminal_engine_clean(engine) == WORMINAL_PENDING);
	feed(engine, "\033[?2026h", 1000);
	assert(worminal_engine_frame(engine, 1000, &frame) == WORMINAL_OK && frame.redraw_deadline == 150000100);
	assert(worminal_engine_frame(engine, 150000100, &frame) == WORMINAL_OK && !frame.redraw_deadline);
	feed(engine, "\033[?2026h", 150000101);
	assert(worminal_engine_frame(engine, 150000101, &frame) == WORMINAL_OK && !frame.redraw_deadline);
	feed(engine, "\033[?2026l\033[?2026h", 150000102);
	assert(worminal_engine_frame(engine, 150000102, &frame) == WORMINAL_OK && frame.redraw_deadline);
	assert(worminal_engine_frame(engine, 1, &frame) == WORMINAL_INVALID);
	worminal_engine_destroy(engine);
}

static void
input_modes(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(8, 3, &engine) == WORMINAL_OK);
	feed(engine, "\033[12l\033[20h", 1);
	assert(worminal_engine_input(engine, (const uint8_t *)"a\r", 2, 1, 2) == WORMINAL_OK);
	WorminalEvent event;
	uint8_t payload[8];
	assert(worminal_engine_event(engine, &event, payload, sizeof(payload)) == WORMINAL_OK);
	assert(event.type == WORMINAL_WRITE && event.bytes == 3 && !memcmp(payload, "a\r\n", 3));
	WorminalCell cells[8];
	size_t count;
	int32_t dirty;
	assert(worminal_engine_row(engine, 0, cells, 8, &count, &dirty) == WORMINAL_OK);
	assert(cells[0].rune == 'a');
	worminal_engine_destroy(engine);
}

static void
malformed_input(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(13, 4, &engine) == WORMINAL_OK);
	uint32_t random = 0x5eed;
	uint8_t pending[64], payload[8192];
	size_t buffered = 0;
	for (int chunk = 0; chunk < 64; chunk++) {
		for (int i = 0; i < 31; i++) {
			random = random * 1664525u + 1013904223u;
			pending[buffered++] = random >> 24;
		}
		while (buffered) {
			size_t consumed;
			assert(worminal_engine_feed(engine, pending, buffered, chunk + 1, &consumed) == WORMINAL_OK);
			assert(consumed <= buffered);
			buffered -= consumed;
			memmove(pending, pending + consumed, buffered);
			WorminalEvent event;
			int status;
			while ((status = worminal_engine_event(engine, &event, payload, sizeof(payload))) != WORMINAL_EMPTY)
				assert(status == WORMINAL_OK);
			if (!consumed) break;
		}
		assert(buffered < 4);
		assert(worminal_engine_resize(engine, 7 + chunk % 13, 2 + chunk % 5) == WORMINAL_OK);
	}
	worminal_engine_destroy(engine);
}

static void
bounded_strings(void)
{
	WorminalEngine *engine, *copy;
	assert(worminal_engine_create(8, 2, &engine) == WORMINAL_OK);
	char block[4097];
	memset(block, 'x', sizeof(block) - 1);
	block[sizeof(block) - 1] = 0;
	feed(engine, "\033]0;ab\a\033]1;cd\033\\\033kef\033\\\033]2;", 1);
	feed(engine, block, 1);
	assert(!engine->events && !engine->strescseq.len && engine->strescseq.siz == STR_BUF_SIZ);
	feed(engine, "\a\033Pstart", 1);
	for (size_t i = 0; i < STR_MAX_BYTES / 4096; i++)
		feed(engine, block, 1);
	assert(!engine->strescseq.len && engine->strescseq.siz == STR_BUF_SIZ);
	WorminalTransportState transport = {0};
	size_t bytes;
	assert(worminal_engine_export(engine, &transport, NULL, 0, &bytes) == WORMINAL_CAPACITY);
	uint8_t *data = malloc(bytes);
	assert(worminal_engine_export(engine, &transport, data, bytes, &bytes) == WORMINAL_OK);
	assert(worminal_engine_import(data, bytes, &copy, &transport) == WORMINAL_OK);
	free(data);
	feed(copy, "2;ignored\033\\X", 2);
	assert(!copy->events && copy->term.line[0][0].u == 'X');
	feed(engine, "suffix\aY", 2);
	assert(!engine->events && engine->term.line[0][0].u == 'Y');
	feed(engine, "\033P", 3);
	feed(engine, block, 3);
	assert(engine->strescseq.siz > STR_BUF_SIZ);
	feed(engine, "\033\\", 3);
	assert(!engine->strescseq.len && engine->strescseq.siz == STR_BUF_SIZ);
	worminal_engine_destroy(engine);
	worminal_engine_destroy(copy);
}

static void
lazy_alternate_screen(void)
{
	WorminalEngine *engine, *copy;
	assert(worminal_engine_create(80, 24, &engine) == WORMINAL_OK);
	assert(!engine->term.alt);
	feed(engine, "main", 1);
	assert(worminal_engine_resize(engine, 100, 40) == WORMINAL_OK);
	assert(!engine->term.alt);
	feed(engine, "\033[?1049h\033[Halt", 2);
	assert(engine->term.alt && engine->term.alt[0][0].u == 'm');
	assert(engine->term.line[0][0].u == 'a');
	assert(engine->term.line[39][99].u == ' ');
	assert(worminal_engine_resize(engine, 90, 30) == WORMINAL_OK);
	WorminalTransportState transport = {0};
	size_t bytes;
	assert(worminal_engine_export(engine, &transport, NULL, 0, &bytes) == WORMINAL_CAPACITY);
	uint8_t *data = malloc(bytes);
	assert(data && worminal_engine_export(engine, &transport, data, bytes, &bytes) == WORMINAL_OK);
	assert(worminal_engine_import(data, bytes, &copy, &transport) == WORMINAL_OK);
	free(data);
	assert(copy->term.line[0][0].u == 'a');
	feed(copy, "\033[?1049l", 3);
	assert(copy->term.line[0][0].u == 'm');
	feed(copy, "\033c", 4);
	assert(!copy->term.alt && copy->term.line[0][0].u == ' ');
	worminal_engine_destroy(copy);
	worminal_engine_destroy(engine);
}

static void
snapshot_validation(void)
{
	WorminalEngine *engine, *copy;
	assert(worminal_engine_create(8, 3, &engine) == WORMINAL_OK);
	feed(engine, "one\r\ntwo\r\nthree\r\nfour\033[31", 1);
	WorminalTransportState transport = {.pending_bytes = 2, .output_kind = 1};
	transport.pending[0] = 0xe2; transport.pending[1] = 0x82;
	size_t bytes;
	assert(worminal_engine_export(engine, &transport, NULL, 0, &bytes) == WORMINAL_CAPACITY);
	uint8_t *data = malloc(bytes);
	assert(data && worminal_engine_export(engine, &transport, data, bytes, &bytes) == WORMINAL_OK);
	WorminalTransportState imported;
	assert(worminal_engine_import(data, bytes, &copy, &imported) == WORMINAL_OK);
	assert(!memcmp(&transport, &imported, sizeof(transport)));
	assert(!engine->term.alt && !copy->term.alt);
	assert(copy->term.histcap < te_history_size);
	assert(copy->term.histlen == 1 && copy->term.hist[0]->len == 3 && copy->term.hist[0]->plain);
	feed(engine, "mX", 2); feed(copy, "mX", 2);
	WorminalCell before[8], after[8];
	int32_t dirty;
	size_t count;
	for (int row = 0; row < 3; row++) {
		assert(worminal_engine_row(engine, row, before, 8, &count, &dirty) == WORMINAL_OK);
		assert(worminal_engine_row(copy, row, after, 8, &count, &dirty) == WORMINAL_OK);
		assert(!memcmp(before, after, sizeof(before)));
	}
	worminal_engine_destroy(copy);
	/* No truncated import can publish a partial instance or overwrite application transport state. */
	const size_t lengths[] = {0, 1, 20, 256, bytes - 1};
	for (size_t i = 0; i < sizeof(lengths) / sizeof(lengths[0]); i++) {
		memset(&imported, 0x5a, sizeof(imported));
		copy = engine;
		assert(worminal_engine_import(data, lengths[i], &copy, &imported) == WORMINAL_INVALID && !copy);
		assert(imported.pending[0] == 0x5a);
	}
	data[0] ^= 1;
	assert(worminal_engine_import(data, bytes, &copy, &imported) == WORMINAL_INVALID && !copy);
	data[0] ^= 1;
	EngineCompatSnapshot *header = (void *)data;
	EngineCompatSnapshot valid = *header;
	header->csi.len = ESC_BUF_SIZ;
	assert(worminal_engine_import(data, bytes, &copy, &imported) == WORMINAL_INVALID && !copy);
	*header = valid;
	header->selection = (Selection){.type = SEL_REGULAR, .ne = {.y = header->row + 1}};
	assert(worminal_engine_import(data, bytes, &copy, &imported) == WORMINAL_INVALID && !copy);
	free(data);
	worminal_engine_destroy(engine);
}

static void
resize_screens(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(8, 3, &engine) == WORMINAL_OK);
	feed(engine, "history\r\none\r\ntwo\r\nthree", 1);
	assert(worminal_engine_resize(engine, 8, 2) == WORMINAL_OK);
	assert(engine->term.histlen == 2);
	assert(engine->term.line[0][0].u == 't' && engine->term.line[1][1].u == 'h');
	feed(engine, "\033[?1049h\033[Halt", 2);
	assert(worminal_engine_resize(engine, 12, 4) == WORMINAL_OK);
	assert(engine->term.line[0][0].u == 'a' && engine->term.line[0][11].u == ' ');
	assert(worminal_engine_resize(engine, 6, 3) == WORMINAL_OK);
	feed(engine, "\033[?1049l", 3);
	assert(engine->term.line[0][0].u == 't' && engine->term.line[1][1].u == 'h');
	assert(engine->term.histlen == 2 && engine->term.hist[0]->len == 6);
	assert(te_cell(te_history_view(engine->term.hist[0]), 5).u == 'r');
	assert(worminal_engine_resize(engine, 16, 3) == WORMINAL_OK);
	assert(engine->term.histlen == 2 && engine->term.hist[1]->len == 3);
	assert(engine->term.line[1][4].u == 'e' && engine->term.line[2][15].u == ' ');
	worminal_engine_destroy(engine);
}

static void
compact_scrollback(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(8, 2, &engine) == WORMINAL_OK);
	feed(engine, "abcdefg ijklmnopq", 1);
	assert(engine->term.histlen == 1);
	assert(engine->term.histcap < te_history_size);
	HistoryLine *wrapped = engine->term.hist[0];
	assert(wrapped->len == 8 && wrapped->plain);
	assert(te_cell(te_history_view(wrapped), 7).mode == ATTR_WRAP);
	assert(worminal_engine_resize(engine, 16, 2) == WORMINAL_OK);
	WorminalCell joined[16];
	size_t count;
	int32_t changed;
	assert(worminal_engine_row(engine, 0, joined, 16, &count, &changed) == WORMINAL_OK);
	assert(count == 16 && joined[7].rune == ' ' && !joined[7].attributes);
	assert(joined[8].rune == 'i' && joined[15].attributes & ATTR_WRAP);
	worminal_engine_destroy(engine);

	assert(worminal_engine_create(160, 2, &engine) == WORMINAL_OK);
	feed(engine, "x\033[41m \033[0m\033]8;;https://example.org\007 \033]8;;\007\r\n\r\nend\r\n", 1);
	assert(engine->term.histlen == 2);
	assert(engine->term.hist[0]->len == 3 && !engine->term.hist[0]->plain);
	assert(engine->term.hist[1]->len == 0);
	assert(worminal_engine_scroll(engine, 1, 2) == WORMINAL_OK);
	WorminalCell cells[160];
	uint16_t links[160];
	size_t used;
	int32_t dirty;
	assert(worminal_engine_row(engine, 0, cells, 160, &used, &dirty) == WORMINAL_OK);
	assert(used == 160 && cells[1].background == 1 && cells[159].rune == ' ');
	assert(cells[159].background == WORMINAL_DEFAULT_BACKGROUND);
	assert(worminal_engine_row_links(engine, 0, links, 160, &used) == WORMINAL_OK);
	assert(links[2] && !links[3] && !links[159]);
	assert(worminal_engine_resize(engine, 320, 2) == WORMINAL_OK);
	assert(engine->term.hist[1]->len == 0);
	worminal_engine_destroy(engine);
}

static size_t allocation_calls, requested_bytes;

void *__real_malloc(size_t);
void *__real_calloc(size_t, size_t);
void *__real_realloc(void *, size_t);

void *
__wrap_malloc(size_t bytes)
{
	allocation_calls++;
	requested_bytes += bytes;
	return __real_malloc(bytes);
}

void *
__wrap_calloc(size_t count, size_t bytes)
{
	allocation_calls++;
	requested_bytes += count * bytes;
	return __real_calloc(count, bytes);
}

void *
__wrap_realloc(void *ptr, size_t bytes)
{
	allocation_calls++;
	requested_bytes += bytes;
	return __real_realloc(ptr, bytes);
}

static void
sparse_reflow(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(80, 24, &engine) == WORMINAL_OK);
	requested_bytes = 0;
	clock_t start = clock();
	for (int i = 0; i < 100; i++)
		assert(worminal_engine_resize(engine, 81 - i % 2, 24) == WORMINAL_OK);
	printf("empty resize requested_bytes=%zu cpu_us=%.2f\n", requested_bytes / 100,
	       (clock() - start) * 1e4 / CLOCKS_PER_SEC);
	assert(requested_bytes / 100 < 2 * 81 * 24 * sizeof(Glyph));
	worminal_engine_destroy(engine);
}

static void
snapshot_size(WorminalEngine *engine)
{
	WorminalTransportState transport = {0};
	size_t bytes;
	const int probes = 10000;
	allocation_calls = requested_bytes = 0;
	clock_t start = clock();
	for (int i = 0; i < probes; i++)
		assert(worminal_engine_export(engine, &transport, NULL, 0, &bytes) == WORMINAL_CAPACITY);
	printf("snapshot size history=%d bytes=%zu requested_bytes=%zu cpu_us=%.2f\n",
	       engine->term.histlen, bytes, requested_bytes / probes,
	       (clock() - start) * 1e6 / CLOCKS_PER_SEC / probes);
	assert(!allocation_calls);
	uint8_t *data = calloc(bytes, 1);
	size_t required;
	assert(data && worminal_engine_export(engine, &transport, data, bytes - 1, &required) == WORMINAL_CAPACITY);
	assert(required == bytes && !data[0]);
	assert(worminal_engine_export(engine, &transport, data, bytes, &required) == WORMINAL_OK);
	assert(required == bytes);
	free(data);
}

static size_t
resize_allocations(int history)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(100, 40, &engine) == WORMINAL_OK);
	for (int i = 0; i < history + 39; i++)
		feed(engine, i % 2 ? "0123456789abcdefghijklmnopqrstuvwxyz0123456789\r\n"
		                   : "\033[32mcolored output\033[0m\r\n", 1);
	assert(engine->term.histlen == history);
	snapshot_size(engine);
	allocation_calls = requested_bytes = 0;
	assert(worminal_engine_resize(engine, 120, 40) == WORMINAL_OK);
	size_t calls = allocation_calls;
	printf("resize history=%d allocation_calls=%zu requested_bytes=%zu\n",
	       history, calls, requested_bytes);
	assert(engine->term.histlen == history);
	worminal_engine_destroy(engine);
	return calls;
}

static void
reflow_full_ring(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(8, 2, &engine) == WORMINAL_OK);
	feed(engine, "old\r\nkeep\r\nabcdefgh\r\n", 1);
	for (int i = 2; i < te_history_size; i++)
		feed(engine, "row\r\n", 1);
	feed(engine, "end\r\n", 1);
	assert(engine->term.histlen == te_history_size && engine->term.histi == 1);
	assert(worminal_engine_resize(engine, 4, 2) == WORMINAL_OK);
	assert(engine->term.histlen == te_history_size);
	assert(!memcmp(engine->term.hist[0]->data, "abc", 3));
	assert(te_cell(te_history_view(engine->term.hist[0]), 3).mode & ATTR_WRAP);
	assert(!memcmp(engine->term.hist[1]->data, "efgh", 4));
	assert(!memcmp(engine->term.hist[2]->data, "row", 3));
	worminal_engine_destroy(engine);
}

static void
resize_scrollback(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(12, 4, &engine) == WORMINAL_OK);
	for (int i = 0; i < 100; i++)
		feed(engine, "abcdefghij\r\n", 1);
	feed(engine, "tail", 1);
	uint8_t before[2048], after[2048];
	size_t bytes, used;
	allocation_calls = 0;
	assert(worminal_engine_all_text(engine, NULL, 0, &used) == WORMINAL_CAPACITY);
	assert(used <= sizeof(before));
	assert(worminal_engine_all_text(engine, before, used, &bytes) == WORMINAL_OK);
	assert(!allocation_calls && used == bytes);

	assert(worminal_engine_scroll(engine, 1, 10) == WORMINAL_OK);
	for (int i = 0; i < 10; i++) {
		assert(worminal_engine_resize(engine, 6, 2) == WORMINAL_OK);
		assert(worminal_engine_resize(engine, 24, 8) == WORMINAL_OK);
		assert(worminal_engine_resize(engine, 12, 4) == WORMINAL_OK);
		assert(worminal_engine_all_text(engine, after, sizeof(after), &used) == WORMINAL_OK);
		assert(used == bytes && !memcmp(after, before, bytes));
	}
	worminal_engine_destroy(engine);
}

static void
clear_scrollback(void)
{
	WorminalEngine *engine;
	WorminalFrame frame;
	uint8_t text[256];
	size_t used;
	assert(worminal_engine_create(8, 3, &engine) == WORMINAL_OK);
	feed(engine, "old\r\nolder\r\nkeep\r\nlast", 1);
	feed(engine, "\033[2J", 1);
	assert(worminal_engine_all_text(engine, text, sizeof(text), &used) == WORMINAL_OK);
	assert(used >= 3 && !memcmp(text, "old", 3));
	feed(engine, "\033[Hvisible", 1);
	assert(worminal_engine_scroll(engine, 1, 0) == WORMINAL_OK);
	assert(worminal_engine_frame(engine, 1, &frame) == WORMINAL_OK && frame.scroll > 0);
	feed(engine, "\033[3J", 1);
	assert(worminal_engine_frame(engine, 1, &frame) == WORMINAL_OK && frame.scroll == 0);
	assert(worminal_engine_all_text(engine, text, sizeof(text), &used) == WORMINAL_OK);
	assert(used >= 7 && !memcmp(text, "visible", 7));
	assert(worminal_engine_scroll(engine, 1, 100) == WORMINAL_OK);
	assert(worminal_engine_frame(engine, 1, &frame) == WORMINAL_OK && frame.scroll == 0);
	/* Repeated erasure and subsequent history must remain safe after freeing the ring. */
	feed(engine, "\033[3J\033[H\033[2J\033[3Jfresh\r\nnew\r\nmore\r\nend", 1);
	assert(worminal_engine_all_text(engine, text, sizeof(text), &used) == WORMINAL_OK);
	assert(used >= 5 && !memcmp(text, "fresh", 5));
	/* Select-all ends at the last screen row; blank rows below the output must not be copied. */
	feed(engine, "\033[3J\033[H\033[2Jtop\r\n\r\nbottom\r\n", 1);
	assert(worminal_engine_all_text(engine, text, sizeof(text), &used) == WORMINAL_OK);
	assert(used == 12 && !memcmp(text, "top\n\nbottom\n", 12));
	worminal_engine_destroy(engine);
}

static void
borrowed_selection(void)
{
	WorminalSelection *selection;
	assert(worminal_selection_create(NULL) == WORMINAL_INVALID);
	assert(worminal_selection_create(&selection) == WORMINAL_OK);
	WorminalFrame frame = {.columns = 6, .rows = 2};
	assert(worminal_selection_configure(selection, &frame) == WORMINAL_OK);
	WorminalCell cells[12];
	for (size_t i = 0; i < 12; i++) cells[i] = (WorminalCell){.rune = ' '};
	cells[3].rune = 'X'; cells[6].rune = 'Z';
	assert(worminal_selection_select(selection, cells, 11, 0, 0, 1, 0, SEL_REGULAR, 0) == WORMINAL_INVALID);
	assert(worminal_selection_select(selection, cells, 12, 6, 0, 1, 0, SEL_REGULAR, 0) == WORMINAL_INVALID);
	assert(worminal_selection_select(selection, cells, 12, 0, 0, 1, 0, SEL_REGULAR, 0) == WORMINAL_OK);
	assert(worminal_selection_select(selection, cells, 12, 0, 1, 0, 0, SEL_RECTANGULAR, 0) == WORMINAL_OK);
	assert(worminal_selection_select(selection, cells, 12, 0, 1, 0, 0, SEL_RECTANGULAR, 1) == WORMINAL_OK);
	uint8_t text[4] = {0x5a};
	size_t used;
	assert(worminal_selection_text(selection, cells, 12, text, 1, &used) == WORMINAL_CAPACITY && used == 2);
	assert(text[0] == 0x5a);
	/* An all-space rectangular prefix must not dereference the glyph before row 0. */
	assert(worminal_selection_text(selection, cells, 12, text, sizeof(text), &used) == WORMINAL_OK);
	assert(used == 2 && !memcmp(text, "\nZ", 2));
	cells[6].rune = 'Y';
	assert(worminal_selection_text(selection, cells, 12, text, sizeof(text), &used) == WORMINAL_OK);
	assert(used == 2 && !memcmp(text, "\nY", 2));
	WorminalSelectionRange ranges[2] = {{.first = 99}};
	assert(worminal_selection_ranges(selection, ranges, 1, &used) == WORMINAL_CAPACITY && used == 2);
	assert(ranges[0].first == 99);
	assert(worminal_selection_ranges(selection, ranges, 2, &used) == WORMINAL_OK);
	assert(ranges[0].first == 0 && ranges[0].end == 1 && ranges[1].end == 1);
	frame.columns = 0;
	assert(worminal_selection_configure(selection, &frame) == WORMINAL_INVALID);
	frame.columns = 5;
	assert(worminal_selection_configure(selection, &frame) == WORMINAL_OK);
	assert(worminal_selection_ranges(selection, ranges, 2, &used) == WORMINAL_OK);
	assert(ranges[0].end == 0 && ranges[1].end == 0);
	worminal_selection_destroy(selection);
	worminal_selection_destroy(NULL);
	WorminalEngine *owner;
	assert(worminal_engine_create(6, 2, &owner) == WORMINAL_OK);
	feed(owner, "   X\r\nZ", 1);
	assert(worminal_engine_select(owner, 0, 0, 1, 0, SEL_REGULAR, 0) == WORMINAL_OK);
	assert(worminal_engine_select(owner, 0, 1, 0, 0, SEL_RECTANGULAR, 0) == WORMINAL_OK);
	assert(worminal_engine_select(owner, 0, 1, 0, 0, SEL_RECTANGULAR, 1) == WORMINAL_OK);
	assert(worminal_engine_selection(owner, text, sizeof(text), &used) == WORMINAL_OK);
	assert(used == 2 && !memcmp(text, "\nZ", 2));
	worminal_engine_destroy(owner);
}

/* URI under a visible cell through the row-at-a-time API, or NULL. */
static const char *
link_at(WorminalEngine *engine, int32_t row, int32_t column)
{
	uint16_t ids[64];
	size_t required;
	if (worminal_engine_row_links(engine, row, ids, 64, &required) != WORMINAL_OK || column < 0 ||
	    (size_t)column >= required) return NULL;
	return worminal_engine_link_uri(engine, ids[column]);
}

static void
hyperlinks(void)
{
	WorminalEngine *engine, *copy;
	uint16_t ids[12];
	size_t required;
	assert(worminal_engine_create(12, 3, &engine) == WORMINAL_OK);
	/* Semicolons inside the target are part of it; params and BEL/ST terminators are accepted. */
	feed(engine, "a\033]8;id=1;worminal://input?text=x;y\033\\bc\033]8;;\007d", 1);
	assert(!link_at(engine, 0, 0));
	assert(!strcmp(link_at(engine, 0, 1), "worminal://input?text=x;y"));
	assert(link_at(engine, 0, 2) == link_at(engine, 0, 1));
	assert(!link_at(engine, 0, 3));
	/* Status codes follow worminal_engine_row; id 0 and unknown ids have no URI. */
	assert(worminal_engine_row_links(engine, 0, ids, 1, &required) == WORMINAL_CAPACITY && required == 12);
	assert(worminal_engine_row_links(engine, 3, ids, 12, &required) == WORMINAL_INVALID);
	assert(worminal_engine_row_links(engine, 0, NULL, 1, &required) == WORMINAL_INVALID);
	assert(!worminal_engine_link_uri(engine, 0) && !worminal_engine_link_uri(engine, 65535));
	/* Erasing and SGR reset neither keep nor end a link. */
	feed(engine, "\033]8;;http://e\033\\\033[0mz\033[1;1H\033[K", 1);
	assert(!link_at(engine, 0, 1));
	feed(engine, "\033[2;1Hq", 1);
	assert(!strcmp(link_at(engine, 1, 0), "http://e"));
	/* Links survive scrolling; a snapshot drops ids because the URI table is not transferred. */
	feed(engine, "\r\n\n", 1);
	assert(!strcmp(link_at(engine, 0, 0), "http://e"));
	/* Rows follow the scroll position into history. */
	feed(engine, "\n\n", 1);
	assert(!link_at(engine, 0, 0));
	assert(worminal_engine_scroll(engine, 1, 2) == WORMINAL_OK);
	assert(!strcmp(link_at(engine, 0, 0), "http://e"));
	assert(worminal_engine_scroll(engine, 0, 2) == WORMINAL_OK);
	feed(engine, "\033[1;1H\033]8;;http://e\033\\q", 1);
	WorminalTransportState transport = {0}, imported;
	size_t bytes;
	assert(worminal_engine_export(engine, &transport, NULL, 0, &bytes) == WORMINAL_CAPACITY);
	uint8_t *data = malloc(bytes);
	assert(data && worminal_engine_export(engine, &transport, data, bytes, &bytes) == WORMINAL_OK);
	assert(worminal_engine_import(data, bytes, &copy, &imported) == WORMINAL_OK);
	free(data);
	assert(!link_at(copy, 0, 0));
	feed(copy, "\033[1;1H\033]8;;http://other\033\\Q", 1);
	assert(!strcmp(link_at(copy, 0, 0), "http://other"));
	worminal_engine_destroy(copy);
	/* Unreferenced ids are reclaimed, so distinct links never exhaust the table while visible. */
	for (int i = 0; i < 70000; i++) {
		char text[96];
		snprintf(text, sizeof(text), "\033[1;1H\033]8;;http://h/%d\033\\k", i);
		feed(engine, text, 1);
	}
	assert(!strcmp(link_at(engine, 0, 0), "http://h/69999"));
	worminal_engine_destroy(engine);
}

static void
notifications(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(8, 3, &engine) == WORMINAL_OK);
	/* Both terminators and fragmented input must preserve semicolons after metadata. */
	const char *parts[] = { "\033]99;i=x:d=0;Build;", " title\007",
	                        "\033]99;i=x:p=body;Body; text\033\\" };
	feed(engine, parts[0], 1);
	WorminalEvent event;
	uint8_t payload[128];
	assert(worminal_engine_event(engine, &event, payload, sizeof(payload)) == WORMINAL_EMPTY);
	for (int i = 1; i < 3; i++) {
		feed(engine, parts[i], 1);
		assert(worminal_engine_event(engine, &event, payload, sizeof(payload)) == WORMINAL_OK);
		const char *expected = i == 1 ? "i=x:d=0;Build; title" : "i=x:p=body;Body; text";
		assert(event.type == WORMINAL_NOTIFICATION && event.bytes == strlen(expected));
		assert(!memcmp(payload, expected, event.bytes));
		assert(worminal_engine_event(engine, &event, payload, sizeof(payload)) == WORMINAL_EMPTY);
	}
	worminal_engine_destroy(engine);
}

/* Next MODE event's (set, flags), skipping other events, or -1 when none is queued. */
static int
next_mode(WorminalEngine *engine, uint32_t *flags)
{
	WorminalEvent event;
	uint8_t payload[256];
	while (worminal_engine_event(engine, &event, payload, sizeof(payload)) == WORMINAL_OK) {
		if (event.type != WORMINAL_MODE)
			continue;
		*flags = event.flags;
		return event.argument != 0;
	}
	return -1;
}

static void
progress(void)
{
	WorminalEngine *engine;
	uint32_t flags;
	assert(worminal_engine_create(8, 3, &engine) == WORMINAL_OK);
	/* Normal and indeterminate progress mean an active task; both terminators and fragments work. */
	feed(engine, "\033]9;4;3\007", 1);
	assert(next_mode(engine, &flags) == 1 && flags == MODE_BUSY);
	feed(engine, "\033]9;4;1;40\033\\", 1);
	assert(next_mode(engine, &flags) == 1 && flags == MODE_BUSY);
	/* Removal, error and paused all end the activity. */
	const char *ends[] = { "\033]9;4;0;\033\\", "\033]9;4;2;50\007", "\033]9;4;4;50\007" };
	for (int i = 0; i < 3; i++) {
		feed(engine, ends[i], 1);
		assert(next_mode(engine, &flags) == 0 && flags == MODE_BUSY);
	}
	/* A reset clears a progress report its application never withdrew. */
	feed(engine, "\033]9;4;3\007", 1);
	assert(next_mode(engine, &flags) == 1);
	feed(engine, "\033c", 1);
	int cleared = 0;
	while (next_mode(engine, &flags) >= 0)
		cleared |= flags == MODE_BUSY;
	assert(cleared);
	/* Plain OSC 9 text and other subcommands are not progress. */
	const char *ignored[] = { "\033]9;hello\007", "\033]9;3;3\007", "\033]9;4\007" };
	for (int i = 0; i < 3; i++) {
		feed(engine, ignored[i], 1);
		assert(next_mode(engine, &flags) == -1);
	}
	worminal_engine_destroy(engine);
}

static void
direct_colors(void)
{
	/* SGR colors in every form applications emit: semicolons, ITU colons with and without the color-space
	 * slot, colons mixed with later semicolon parameters, and sequences longer than a few attributes. */
	static const char *const forms[] = {
		"\033[38;2;10;20;30;48;2;1;2;3m",
		"\033[38:2::10:20:30;48:2::1:2:3m",
		"\033[38:2:10:20:30;48:2:1:2:3m",
		"\033[1;38:2:10:20:30;48;2;1;2;3m",
		"\033[58;2;7;8;9;1;3;4;9;38;2;10;20;30;48;2;1;2;3m",
	};
	const uint32_t fg = WORMINAL_TRUECOLOR_FLAG | 10u << 16 | 20u << 8 | 30u;
	const uint32_t bg = WORMINAL_TRUECOLOR_FLAG | 1u << 16 | 2u << 8 | 3u;
	for (size_t form = 0; form < sizeof(forms) / sizeof(*forms); form++) {
		WorminalEngine *engine;
		assert(worminal_engine_create(8, 2, &engine) == WORMINAL_OK);
		feed(engine, forms[form], 1);
		feed(engine, "X\033[38:5:100mY", 1);
		WorminalCell cells[8];
		size_t used;
		int32_t dirty;
		assert(worminal_engine_row(engine, 0, cells, 8, &used, &dirty) == WORMINAL_OK);
		if (cells[0].foreground != fg || cells[0].background != bg || cells[1].foreground != 100) {
			fprintf(stderr, "direct color form %zu: fg %x bg %x indexed %u\n", form,
				cells[0].foreground, cells[0].background, cells[1].foreground);
			abort();
		}
		worminal_engine_destroy(engine);
	}
}

int
main(void)
{
	direct_colors();
	progress();
	notifications();
	events_and_isolation();
	sync_and_utf8();
	input_modes();
	malformed_input();
	bounded_strings();
	lazy_alternate_screen();
	snapshot_validation();
	compact_scrollback();
	resize_screens();
	resize_scrollback();
	reflow_full_ring();
	sparse_reflow();
	size_t short_history = resize_allocations(10);
	assert(resize_allocations(te_history_size) == short_history);
	clear_scrollback();
	borrowed_selection();
	hyperlinks();
	return 0;
}
