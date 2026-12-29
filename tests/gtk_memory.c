#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>

static void
sample(const char *stage)
{
	puts(stage);
	fflush(stdout);
	if (getchar() == EOF)
		exit(EXIT_FAILURE);
}

static gboolean
settled(gpointer data)
{
	(void)data;
	gtk_main_quit();
	return G_SOURCE_REMOVE;
}

static void
present(GtkWidget *window, const char *stage)
{
	gtk_widget_show_all(window);
	g_timeout_add(250, settled, NULL);
	gtk_main();
	sample(stage);
}

int
main(int argc, char **argv)
{
	gtk_init(&argc, &argv);
	sample("gtk_init");
	GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
	gtk_window_set_default_size(GTK_WINDOW(window), 800, 480);
	sample("window_created");
	present(window, "empty_window");
	gtk_container_add(GTK_CONTAINER(window), gtk_label_new("Memory"));
	present(window, "label_window");
	return 0;
}
