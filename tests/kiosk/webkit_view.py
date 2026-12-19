# SPDX-License-Identifier: AGPL-3.0-only
"""Render the shared fixture with Debian's GTK3 WebKitGTK binding."""

import sys
from pathlib import Path

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gtk, WebKit2


def main():
    context = WebKit2.WebContext.new_ephemeral()
    # The pilot runs a synthetic file in an unprivileged container without a network.
    context.set_sandbox_enabled(False)
    view = WebKit2.WebView.new_with_context(context)
    view.get_settings().set_hardware_acceleration_policy(WebKit2.HardwareAccelerationPolicy.NEVER)

    window = Gtk.Window()
    window.connect("destroy", Gtk.main_quit)
    window.add(view)
    view.connect("notify::title", lambda widget, _: window.set_title(widget.get_title() or ""))
    window.fullscreen()
    window.show_all()
    view.load_uri(Path(sys.argv[1]).as_uri())
    Gtk.main()


if __name__ == "__main__":
    main()
