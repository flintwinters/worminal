# Install a new remote node

From an existing master:

```sh
worminald install-on-remote felix@new-device
```

The native command installs the **daemon and manual** into `/usr/local`. When the target has GTK 3, WebKitGTK 4.1 and Pango/Cairo
and this master is itself a desktop installation, it also installs the `worminal` command, its frontend and browser
modules, the desktop entry and the icon; the staged launcher must run on the target or the install falls back to
the daemon and manual alone. It uses your existing SSH
configuration and authentication; no credentials, source checkout, configuration, registry or user state are copied.
The target currently needs Linux on the same CPU architecture as the source, Python 3, and non-interactive sudo (or an
explicit root SSH account). The transferred candidate must also pass an unprivileged runtime check on the target;
a matching CPU alone does not guarantee compatible libc or runtime libraries. Dependencies are not installed.

The installer refuses existing Worminal commands, destination files or active workspaces. It is for new nodes,
not an implicit upgrade command. Existing sessions and saved state are never stopped, migrated or rewritten.
The daemon is not started, so installation cannot silently restore saved shells. Open a view explicitly afterward:

```sh
worminal --master felix@new-device
```

Use `worminal --master felix@new-device:2222` to override the SSH port. For IPv6, use
`worminal --master 'felix@[2001:db8::1]:2222'`. Omit the port to use SSH configuration.
Each route keeps its port in master history. Use the same spelling to detach or close it.

To enroll that route in a shared registry, use the normal explicit operation:

```sh
worminald api --master user@authority enroll new-device felix@new-device
```

SSH runs a fixed Python reader. The bootstrap travels as one JSON string on stdin before the installer
exchange. This keeps source and installation metadata out of command lines and sudo logs.

This bootstrap uses SSH because a new host has no Worp service yet. Once started, its normal agent interface is
Worp. Run `worminald install-on-remote --help`; general daemon help and API help also point to this command.

## Publication and failures

Only the running daemon inode, embedded manual and (for a graphical target) the master's launcher, modules, desktop entry and icon are sent. The master validates target OS/CPU before sending
payload bytes; the target checks existing state and sudo before accepting the transfer. It stages and executes the
candidate as the SSH user before privileged publication. SHA-256 checks keep the published files identical to the
staged payload. Files are published atomically without replacement; a concurrent destination is preserved and the
installer removes only its own partially published files. Privileged writes use directory descriptors and refuse
symlinked or other-user-writable destination directories. The file layout and modes are shared with the normal
headless installation in `assets/headless-install.json`.

Success prints a JSON receipt with `installed: true`, `started: false`, hashes, and the next product command.
Failure prints `ok: false` and a diagnostic. Lost SSH replies can make the outcome uncertain; there is no automatic
retry. Inspect the target before retrying—an existing installation will be refused.
Nodes that already have Worminal stay in step with `worminald upgrade-remote` (below);
[`./manage.py update device HOST`](remote-upgrade.md) is the development tool for copying an exact installed release.

## Keeping nodes in step

```sh
worminald upgrade-remote felix@device
```

Every master connection and explicit upgrade runs `worminald --peer` directly over SSH. The installed
executable must be on the SSH user's PATH. Its Worp greeting supplies the version before any workspace
access. A missing command ends the attempt with provisioning instructions. Installation is always explicit.

Matching versions need neither Python nor sudo. When versions differ, the installed peers run their own
embedded Python helpers to update the older installation by push or pull. Configuration follows on the
same connection. Views then open the requested bridge, including on reconnect and replacement.

If the installed CLI rejects `--peer` or synchronization fails after negotiation, views try the original
bridge mode over a fresh connection. To enable sync with a peer older than 1.2.11, update that installation
locally first. Background retries never prompt.

A portable daemon is a static musl executable, so it runs on any Linux of the same CPU regardless of either side's
glibc. Default native builds (see development.md) and older daemons are dynamically linked and only run on
peers whose glibc is at least as new as their build host's; the run check refuses them ("cannot run here") and nothing
is installed. The connect helper logs the failed sync and tries to show the tabs through the installed daemon's
Worp bridge. If that connection also fails, the local daemon reports the sync diagnostic and retries with backoff.
An explicit `upgrade-remote` still returns a failure when the upgrade fails.

The daemon and manual in `/usr/local` are replaced; on a graphics-capable target the sender's `worminal` command,
modules, desktop entry and icon are installed or replaced too, unless the staged launcher cannot load them there,
in which case only the daemon and manual are updated. Running windows hand off to the new files as after a local
install. Replacement is a same-directory
atomic rename after the same staging, checksum, run check and non-interactive sudo steps as installation, and both
sides must be Linux on the same CPU. The running daemon sees its executable change and hands its shells to the new
file without restarting them; connected views reconnect. A daemon too old to watch its executable keeps running
until its next restart. A missing installation or failed sudo leaves everything unchanged.
Outcomes other than "already current" are logged to syslog.

Run `./manage.py check remote-install` for private mock-SSH/bootstrap and no-overwrite publication checks.
It uses neither root nor live remote hosts.

## Update from GitHub

```sh
worminald update
```

Downloads the latest published GitHub release and replaces this `/usr/local` installation when its version is newer,
using the staging, run check, publication and hot swap described above. A graphics-capable machine also gets the
desktop files. Each download must match GitHub's recorded SHA-256. This needs Linux, Python 3 and sudo, which may
ask on the terminal. Releases come from `./manage.py release`, run from a clean, pushed commit after bumping the
Cargo version; it needs the portable toolchain and an authenticated `gh`.

## Master connection history

Run `worminal --master` or `worminald --master` to see each known endpoint and its connection
status. The list stays readable when redirected. Supply a host to join its tabs.

```sh
worminald --list-masters
worminald --list-masters --help
```

When piped or redirected, `--list-masters` returns JSON. For example,

```json
{"ok":true,"masters":[{"endpoint":"felix@device","connected":true},{"endpoint":"old-node","connected":false}]}
```

Each row is an exact SSH route that a view successfully connected to. `connected` means at least one connection
has received a valid master catalog and remains open; authentication or version sync alone is not enough.
Multiple windows and aliases remain distinct where appropriate: one row per exact route, live until its last
connection closes. Disconnecting, detaching, crashes and restarts retain the row with `connected: false`.

History begins with this feature; earlier connections are not reconstructed from enrollment or config-sync files.
Reconnect existing views to begin tracking them. History belongs to the local user and spans displays and workspace
scopes sharing `$XDG_STATE_HOME` (default `~/.local/state`). It is stored under `worminal/masters` there; private
connection leases release automatically on process exit. Recording failures go to syslog without breaking a view.
Listing never starts a daemon, opens SSH, probes a host, enrolls devices or takes terminal control. Missing history
returns an empty list without creating files; unreadable or malformed records return `ok: false` and exit status 1.
