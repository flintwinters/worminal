<p align="center">
  <img src="assets/worminal.svg" alt="Worminal logo" width="88">
</p>

# Worminal

**One workspace, wherever you are.**

Today, Worminal brings local and remote tabs together in one terminal. Close the window and your
processes keep running. You and your agents can return to the same sessions.

The [long-term goal](NORTH_STAR.md) is for independent computers to work together as one machine.
Start a build from your laptop, let a desktop with the right tools run it, and check the result
from another screen. You should be able to see where the work runs without having to choose a host
every time.

- **Keep local and remote tabs in the same window.** Work with headless
  hosts, enroll devices in a shared registry, and check their availability when you need them.
  [Remote connections](docs/remote-install.md) · [Devices](docs/devices.md)

- **Use Alacritty configs.** Reuse settings from an Alacritty config. Worminal settings sync when connecting to peers, merging independent edits and reporting conflicts.
  Compatible peers also sync daemon versions automatically. [Configuration](docs/config.md)

- **Use any terminal.** Run `worminald terminal` on Linux, `worminald terminal --master USER@HOST` for
  another node, or `ssh -t USER@HOST worminald terminal` from an SSH client such as Windows Terminal. The graphical app runs on Wayland, X11, and WSLg.
  [Terminal-only view](docs/terminal-view.md)

- **Built-in browser** worminal is also a WebKit based browser forked from [surf](https://surf.suckless.org/).  Which means you can *actually* browse the web in your terminal.

- **Agents can work with your actual sessions.** A highly discoverable API lets agents find tabs, read screens
  and retained output, wait for changes, and send guarded input locally or over SSH.
  [Agent interface](docs/automation.md)
  	- Know when your agents are working or get notified when they're stuck

- **Split screen.** Control view splitting with both mouse and keyboard. Windows reopen with their splits, dividers,
  size and position after an accidental close or a crash. [Layout restore](docs/layout-restore.md)

- **Pins.** Star a tab (or press Ctrl+Shift+D) to save a terminal's directory and host, or a web page, then
  reopen it from a keyboard-driven side panel (Ctrl+Shift+B). [Pins](docs/pins.md)

Built with Rust, GTK and WebKitGTK, with a terminal engine derived from [st](https://st.suckless.org/).
[License](LICENSE).

[Visit the github pages site](https://flintwinters.github.io/worminal/).
