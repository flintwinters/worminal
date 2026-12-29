#include <X11/Xlib.h>
#include <cairo-xlib.h>
#include <pango/pangocairo.h>
#include <stdio.h>

int
main(void)
{
	Display *display = XOpenDisplay(NULL);
	if (!display)
		return 1;
	int screen = DefaultScreen(display);
	Window window = XCreateSimpleWindow(display, RootWindow(display, screen),
	                                    0, 0, 800, 480, 0, 0, 0);
	XSelectInput(display, window, ExposureMask);
	XMapWindow(display, window);
	XEvent event;
	XWindowEvent(display, window, ExposureMask, &event);
	cairo_surface_t *surface = cairo_xlib_surface_create(display, window, DefaultVisual(display, screen), 800, 480);
	cairo_t *cr = cairo_create(surface);
	PangoLayout *layout = pango_cairo_create_layout(cr);
	pango_layout_set_text(layout, "Memory", -1);
	cairo_set_source_rgb(cr, 1, 1, 1);
	pango_cairo_show_layout(cr, layout);
	cairo_surface_flush(surface);
	XSync(display, False);
	if (cairo_status(cr) != CAIRO_STATUS_SUCCESS)
		return 1;
	puts("label_window");
	fflush(stdout);
	int status = getchar() == EOF;
	g_object_unref(layout);
	cairo_destroy(cr);
	cairo_surface_destroy(surface);
	XCloseDisplay(display);
	return status;
}
