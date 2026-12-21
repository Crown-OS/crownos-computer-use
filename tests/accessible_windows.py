"""Two windows of one process with identical controls for the nested AT-SPI test."""

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk


def change(button):
    button.set_label("Done")


def window(title):
    view = Gtk.Window(title=title)
    button = Gtk.Button(label="Apply")
    button.connect("clicked", change)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    box.append(button)
    inactive = Gtk.Button(label="Apply")
    inactive.set_sensitive(False)
    box.append(inactive)
    locked = Gtk.Entry()
    locked.set_editable(False)
    locked.update_property([Gtk.AccessibleProperty.LABEL], ["Locked"])
    box.append(locked)
    entry = Gtk.Entry()
    entry.update_property([Gtk.AccessibleProperty.LABEL], ["Message"])
    box.append(entry)
    private = Gtk.PasswordEntry()
    private.update_property([Gtk.AccessibleProperty.LABEL], ["Private"])
    box.append(private)
    view.set_child(box)
    view.set_default_size(300, 200)
    view.present()
    return view


views = [window(title) for title in ("First editor", "Second editor")]
GLib.MainLoop().run()
