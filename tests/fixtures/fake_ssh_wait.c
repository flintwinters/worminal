/* A foreground SSH stand-in: its executable and argv[0] are both named ssh. */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int main(int argc, char **argv) {
    char *end = NULL;
    errno = 0;
    long seconds = argc == 2 ? strtol(argv[1], &end, 10) : -1;
    if (errno || seconds < 0 || !end || *end || seconds > 3600) {
        fprintf(stderr, "invalid time interval\n");
        return 1;
    }
    while (seconds > 0) seconds = sleep((unsigned int) seconds);
    return 0;
}
