#include <assert.h>
#include <stdio.h>
#include "engine.h"

static void
sample(const char *phase)
{
	puts(phase);
	fflush(stdout);
	assert(getchar() == '\n');
}

int
main(void)
{
	WorminalEngine *engine;
	assert(worminal_engine_create(120, 24, &engine) == WORMINAL_OK);
	sample("empty");
	const uint8_t line[] = "build completed successfully\r\n";
	for (int i = 0; i < 11000; i++) {
		size_t used;
		assert(worminal_engine_feed(engine, line, sizeof(line) - 1, 0, &used) == WORMINAL_OK);
		assert(used == sizeof(line) - 1);
	}
	sample("full");
	assert(worminal_engine_resize(engine, 160, 24) == WORMINAL_OK);
	sample("resized");
	worminal_engine_destroy(engine);
	return 0;
}
