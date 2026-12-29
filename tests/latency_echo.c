/* Minimal PTY fixture: no interpreter, shell initialization, or timing hooks. */
#define _DEFAULT_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#include <termios.h>
#include <unistd.h>

static volatile sig_atomic_t resized = 1;

static void
resize(int signal)
{
	(void)signal;
	resized = 1;
}

int
main(int argc, char **argv)
{
	struct termios mode;
	unsigned long color = 0x112233;
	int history = 0;
	char **command = NULL;
	for (int i = 1; i < argc; i++) {
		if (!strcmp(argv[i], "--history")) history = 1;
		else if (!strcmp(argv[i], "--exec") && i + 1 < argc) { command = argv + i + 1; break; }
		else if (!strcmp(argv[i], "--color") && ++i < argc) {
			char *end;
			color = strtoul(argv[i], &end, 16);
			if (!*argv[i] || *end || color > 0xffffff) return 2;
		} else return 2;
	}
	char ready[80];
	int ready_length = snprintf(ready, sizeof(ready), "\033[?25l\033[48;2;%lu;%lu;%lum\033[2J\033[H",
	    color >> 16, (color >> 8) & 255, color & 255);
	/* Echo at the terminal's centre: window chrome such as the file sidebar
	 * leaves fewer columns than requested, and a clamped position could fall
	 * outside the pixels the observer samples. */
	char echo[32] = "\033[12;40H ";
	int echo_length = 9;
	int initial = 1;
	const char *titles = getenv("WORMINAL_TEST_TITLES");
	const char *trigger = getenv("WORMINAL_TEST_TRIGGER");
	int input = trigger ? open(trigger, O_RDONLY) : STDIN_FILENO;
	int ack = titles ? open(titles, O_WRONLY) : -1;
	if (input < 0 || input >= FD_SETSIZE || (titles && ack < 0)) return 1;
	unsigned int sequence = 0;
	struct sigaction action = {.sa_handler = resize};
	sigset_t blocked, previous;
	sigemptyset(&action.sa_mask);
	if (sigaction(SIGWINCH, &action, NULL) < 0) return 1;
	sigemptyset(&blocked);
	sigaddset(&blocked, SIGWINCH);
	if (sigprocmask(SIG_BLOCK, &blocked, &previous) < 0) return 1;
	if (tcgetattr(0, &mode) < 0) return 1;
	cfmakeraw(&mode);
	if (tcsetattr(0, TCSANOW, &mode) < 0) return 1;
	const char row[] = "0123456789abcdefghijklmnopqrstuvwxyz0123456789\r\n";
	const char *lines = getenv("WORMINAL_TEST_RESIZE_LINES");
	if (lines) {
		int count = atoi(lines);
		for (int i = 0; i < count; i++)
			if (write(1, row, sizeof(row) - 1) != sizeof(row) - 1) return 1;
	}
	for (;;) {
		if (resized) {
			resized = 0;
			struct winsize size;
			if (!ioctl(0, TIOCGWINSZ, &size) && size.ws_row && size.ws_col)
				echo_length = snprintf(echo, sizeof(echo), "\033[%u;%uH ",
				    size.ws_row / 2u + 1u, size.ws_col / 2u + 1u);
			/* Early GTK allocations can resize the PTY after its first output.
			 * Restore the ready canvas until the first measured key arrives. */
			if (initial) {
				if (history) {
					const char background[] = "\033[48;2;68;85;102m";
					if (write(1, background, sizeof(background) - 1) != sizeof(background) - 1) return 1;
					for (int row = 0; row < 256; row++)
						if (write(1, "history\r\n", 9) != 9) return 1;
				}
				if (write(1, ready, ready_length) != ready_length) return 1;
			}
		}
		fd_set readers;
		FD_ZERO(&readers);
		FD_SET(input, &readers);
		if (pselect(input + 1, &readers, NULL, NULL, NULL, &previous) < 0) {
			if (errno == EINTR) continue;
			return 1;
		}
		ssize_t count = read(input, echo + echo_length - 1, 1);
		if (count < 0 && errno == EINTR) continue;
		if (count != 1) return count < 0;
		if (command) { execvp(command[0], command); perror(command[0]); return 1; }
		if (titles) {
			if (initial) {
				for (int i = 0; i < 20; i++)
					if (write(1, row, sizeof(row) - 1) != sizeof(row) - 1) return 1;
				initial = 0;
			}
			char title[64];
			int length = snprintf(title, sizeof(title), "\033]2;Catalog %u\007\033[5n", ++sequence);
			if (write(1, title, length) != length) return 1;
			const char reply[] = "\033[0n";
			for (size_t i = 0; i < sizeof(reply) - 1; i++) {
				char byte;
				if (read(STDIN_FILENO, &byte, 1) != 1 || byte != reply[i]) return 1;
			}
			if (write(ack, "x", 1) != 1) return 1;
			continue;
		}
		initial = 0;
		if (write(1, echo, echo_length) < 0) return 1;
	}
}
