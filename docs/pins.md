# Pins and the side panel

Pins reopen a terminal tab or a web page without retyping its path. A terminal pin saves its working
directory and, when its daemon is on another host, that SSH host. It never saves a command: opening one starts a
fresh shell, exactly as restart recovery does. A web pin saves its URL and title. A server pin saves
only an SSH host or `user@host`, for quick access to a machine. A pin's host records current placement, not
identity; server pins are a shortcut, not how machines join the workspace ([devices](devices.md)).

## Making and opening pins

- A tab with a known directory (or a web page with a URL) can be pinned. Press **Ctrl+Shift+D** to pin
  the tab; do it again to remove the pin. Run `worminal --pin` in a tab's shell to pin that shell's
  directory; running it again keeps the pin. The older `--bookmark` spelling remains accepted. A pinned tab shows a filled star before its name; it is inert;
  Ctrl+Shift+D or the pins panel removes a pin. Pinned tabs appear before unpinned tabs in each pane, preserving their order within each group. With `worminal: {unpinned_stars: true}` in `worminal.yaml`, tabs that could be
  pinned also show a hollow star that pins on a click.
  The older `unbookmarked_stars` setting remains accepted. Tabs that share a directory share its pin. A tab with an `ssh` client in its foreground cannot be pinned:
  the directory Worminal knows for it is the local shell's, not the remote one. Pin
  the remote place from a tab whose daemon runs there (`--master`).
- **Ctrl+Shift+B** (or **Ctrl+Shift+P**, for keyboards that can send it) opens Pins in the side panel.
  Files, Pins and History share the window sidebar’s tab strip; Files follows the active pane. If Pins is already open, the shortcut moves
  focus to it or closes it when it already has focus.
- **Ctrl+H** opens the History tab, or closes it when it already has focus. It lists up to 100 recently
  observed directories, newest first. Enter or a click opens a fresh terminal there, including on its master host.
  History is stored in `$XDG_STATE_HOME/worminal/directory-history.yaml` (default `~/.local/state`); it records
  directory changes observed by an open window. Foreground SSH sessions are excluded because their remote directory
  is not known to Worminal.
- Focus the sidebar with **Alt+Left** (or **Ctrl+Shift+Left**) from the leftmost pane; **Alt+Right** returns
  to the terminal. Click the file list or panel to focus it too. While the sidebar has focus, **Ctrl+Tab** and
  **Ctrl+Shift+Tab** cycle Files, Pins and History, and **Alt+1–3** selects a view by position. When the
  file view is unavailable, the positions start with Pins.
- In the panel: **Up/Down** (or `k`/`j`) move, **Enter** (or a click) opens the pin in a new tab and closes the
  panel, **Delete** removes it, **Left/Right** (or `h`/`l`, Tab) switch panel tabs, **Escape** closes the panel. The
  new tab takes the keyboard. Home/End and Page Up/Down jump.
- **a** asks for a server. Type `host` or `user@host`, with `:port` for a port other than 22 (`user@host:2222`, `[::1]:2222`), and press Enter, then give it a name (optional: a blank
  answer keeps none; names may contain spaces) and press Enter again to save it. Escape cancels, Ctrl+Shift+V
  pastes. The panel's own letters (`a`, `j`, `x`, `q`...) are ordinary text while you type, and an entry that
  cannot be an SSH endpoint is refused with the reason, nothing saved. Press Ctrl+U to clear what you typed.
- **r** names the selected pin of any kind, starting from its current name; a blank answer removes the name.
  A named pin is listed by its name; an unnamed one by its final directory name (with its host when remote), page address or `ssh user@host`.
- A server pin opens a new tab on this machine that runs `ssh` to it. When ssh
  ends, whether by logout, a refused connection or Ctrl+C, the tab stays open in your shell with ssh's message
  above, instead of closing. The server needs nothing installed. A server pin cannot open in a window that
  shows another host, since the ssh would start from that host.
- A terminal pin opens on the daemon that owns it: this window's own, a host it already shows, or a new
  connection to that host, as `--master` adds one. A local pin cannot open in a window that shows another host.
  These host restrictions are current limits: per the [north star](../NORTH_STAR.md), any window should reach any pin.

The panel is built when opened and freed when closed, so a window that never opens it pays nothing. Its list is
the first panel tab, Pins; other lists (devices, open tabs, recently closed tabs) can be added as further
tabs without changing the panel.

## The file

Pins live in `$XDG_CONFIG_HOME/worminal/bookmarks.yaml` (default `~/.config/worminal/bookmarks.yaml`). It
belongs to you, like `devices.yaml`: it is hand-editable, shared by every window and workspace scope, and not yet
layered or synced between devices; the [north star](../NORTH_STAR.md) wants pins to follow the workspace.

```yaml
bookmarks:
  - directory: /home/me/project     # a terminal
    title: project                  # optional
  - directory: /srv/app
    master: me@build-host           # the SSH endpoint whose daemon owns that directory
  - url: https://example.org        # a web page
    title: Example
  - host: me@build-host              # a server: opens a tab that runs ssh to it
    port: 2222                      # optional; without it ssh uses its default (22, or what ~/.ssh/config says)
    title: Build box                # any entry may have a name; the panel lists it instead of the address
```

A `port` (1-65535) belongs to a `host` and opens as `ssh -p PORT host`; the same host on another port is another
pin. Port 22 is the default, so typing `:22` (or writing `port: 22`) is the same as no port. A typed `host:abc`
or `host:99999` is refused instead of becoming a host name.

Each entry has exactly one of `directory` (an absolute path), `url` or `host`. `master` belongs to a `directory`;
both it and `host` are an SSH host or `user@host`, checked like a device endpoint (no leading `-`, no spaces or
shell characters, so an entry can never become an ssh option or a command). Other keys, duplicates, a relative directory, and more than 256 entries or 64 KiB are
rejected. Order is kept; the app adds new pins at the end.

Windows re-read the file when they gain focus, so a change made in another window or by hand shows up without any
file watching or polling. Changes are written under a lock and replaced atomically; if another window holds the
lock the action reports that and can simply be repeated. A damaged or symlinked file is reported and left exactly
as it is: it is never reset or overwritten, so fix or remove it by hand. Comments in the file are lost when the
app rewrites it.
