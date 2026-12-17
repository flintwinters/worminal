# Terminal-only view

On a Linux host with Worminal installed, run:

```sh
worminald terminal
```

To view tabs that run on another node from a machine with Worminal installed, run:

```sh
worminald terminal --master USER@HOST
```

SSH authenticates first, prompting on your terminal if needed. Worminal then syncs versions and configuration
exactly as `worminal --master` windows do, and the local view takes over the terminal. If sync fails, it uses
the daemon installed on the host. `worminal terminal --master` is the same command.

From Windows Terminal or another client without Worminal, run:

```sh
ssh -t USER@HOST worminald terminal
```

Use the Linux host whose daemon runs the tabs as `HOST`; choosing it is currently the caller's job. The SSH client allocates a terminal on that host, where
Worminal draws the entire view, including the tab bar. The headless Worminal install includes this command.
On any client operating system, all you need is SSH and a VT-compatible terminal.

The view starts the daemon if needed and displays an ordered tab bar above the first terminal pane.
Terminal tabs use the same directory or SSH-user names as the graphical tab bar.
The tab bar shares the desktop view’s character-cell layout, palette, and pin stars.
Tabs wrap in order, with the active tab visible when the display can only fit part of the bar. On startup it opens a shell if the
workspace has no terminal tabs. It borrows the active tab's viewport and releases it when switching or detaching.
The daemon keeps the shells and their scrollback alive between connections.

The view has the graphical window's hotkeys, decoded by the same shared table:

| Keys | Action |
| --- | --- |
| Ctrl+T or Ctrl+Shift+T | Open a shell |
| Ctrl+W or Ctrl+Shift+W | Close the active tab |
| Ctrl+Tab or Ctrl+Shift+Tab | Select the next or previous terminal tab |
| Alt+Tab or Alt+Shift+Tab | Visit tabs with unread activity |
| Alt or Ctrl with 1..8, 9, 0 | Select a tab by position, the last tab or the tenth |
| Ctrl+Shift+D | Toggle the active directory's pin |
| Shift+PageUp or Shift+PageDown | Scroll history by a page |
| Ctrl+Shift+Q | Detach, leaving the shells running |

Window-only keys such as zoom, splits and the bookmark panel reach the shell. Legacy terminals send Ctrl+Shift
chords as their Ctrl byte and Ctrl+digit as the digit, so Ctrl+Shift+Q and Ctrl+digit need an outer terminal with
the Kitty keyboard protocol (or xterm modifyOtherKeys). Without it, detach by closing the outer terminal or the SSH
session. Inside a Worminal window the outer window takes every hotkey it shares, so use the inner tab bar's mouse
controls there.

The view currently displays one pane and skips browser tabs, including local image tabs. It forwards VT keyboard sequences and mirrors application
cursor, keypad, and bracketed paste modes. The outer terminal supplies the font.

Click a tab to select it, drag it onto another tab to reorder it, or middle-click it to close its shell.
Scroll over the bar or use Ctrl+wheel to cycle.
Click a visible star or use Ctrl+Shift+D to toggle a directory pin.
Mouse reporting uses SGR mouse mode. In terminals that reserve Shift+drag for local selection, use that gesture
to select text in the outer terminal.

Alt+digit arrives as ESC and the digit, so any other ESC pair still reaches the shell. Ctrl+Tab reaches the view
only when the client forwards it (many terminals do not); the tab bar always works.
