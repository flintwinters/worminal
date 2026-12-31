"""Separate GTK application offering text with optional URI data."""
import sys

import gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk, Gdk


window = Gtk.Window(title='External file drag source')
window.set_default_size(180, 100)
source = Gtk.EventBox()
source.add(Gtk.Label(label='Drag files'))
text, *uris = sys.argv[1:]
targets = [Gtk.TargetEntry.new('text/plain;charset=utf-8', 0, 0)]
if uris:
    targets.append(Gtk.TargetEntry.new('text/uri-list', 0, 1))
source.drag_source_set(Gdk.ModifierType.BUTTON1_MASK, targets, Gdk.DragAction.COPY)


def provide(_widget, _context, data, info, _time):
    print('data requested', flush=True)
    if info == 1:
        data.set_uris(uris)
    else:
        data.set_text(text, -1)


source.connect('drag-data-get', provide)
source.connect('drag-begin', lambda *_args: print('drag began', flush=True))
source.connect('drag-failed', lambda _widget, _context, result: print(f'drag failed: {result}', flush=True))
window.add(source)
window.connect('destroy', Gtk.main_quit)
window.show_all()
Gtk.main()
