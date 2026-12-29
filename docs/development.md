# Development

## Tooling boundaries

`manage.py` is strictly internal build/test/install/maintenance tooling. Product workflows use native executables.
Rust bindings require libclang plus the matching Clang compiler and builtin headers; libclang alone is insufficient.
`check rust-lint` (part of `check`) enforces rustfmt, a Rust file-length cap and warning-free Clippy (rustup
component `clippy`). Lint policy lives once in the workspace `Cargo.toml`; long-function exceptions use `#[expect]`.

`manage.py` is a uv script: run `./manage.py <command>` and uv provisions Python and the Python dependencies,
declared once in its inline metadata, so no system Python packages are needed. Subprocesses inherit that
interpreter. Only the GTK helper scripts that tests start with `/usr/bin/python3` need the system `python3-gi`.

## Runtime configuration

Configuration is runtime, never compiled in: `src/config` is the only resolver (`worminald config --json` for
tools), layering `worminal.yaml` over an Alacritty config; see `docs/config.md`. Defaults in `assets/font.yaml` use
the system DejaVu Sans Mono with Atkinson Hyperlegible Mono only as an installed fallback; no font is packaged.
Scrollback capacity is fixed by a process's first engine; other settings apply to new processes/windows.

## Build outputs

Builds and installs auto-detect a headless host (no GTK/WebKit/Pango via pkg-config, or `WORMINAL_HEADLESS=1`; `0` forces
graphics) and then build/install only `worminald` and the manual. Cargo output and generated files belong in
`build/`; native executables use `build/bin` and modules use `build/lib/worminal`, matching installed prefixes.
The Cargo dev profile keeps source locations for backtraces with compact line-table debug information.
By default `worminald` links this host's glibc, so version sync only reaches peers with at least this glibc.
Releases use `build`/`install --portable` (or `WORMINAL_PORTABLE=1`): a daemon linked statically against musl that
sync can copy between distributions. It needs `musl-gcc` (Debian/Ubuntu `musl-tools`) and `rustup target add
x86_64-unknown-linux-musl` (or the host CPU's triple), and the build refuses a dynamically linked result. GUI binaries
stay dynamic against the host's GTK/WebKit.
`tools/paths.py` owns runtime/diagnostic path decisions. Diagnostics belong in `build/checks`; optional Python
virtualenvs use `build/venv`. `clean` preserves diagnostics/virtualenvs while removing compiled output.
Analysis/dependency configuration lives under `tools`. Management suppresses Python bytecode caches. Never test
under /tmp or inject test input into the desktop.

## Live heap profiles

Use `./manage.py build --heap-profile` for a native diagnostic build with profiling-enabled jemalloc 5.3
(`libjemalloc.so.2`). Use `WORMINAL_HEAP_PROFILE=1 ./manage.py check upgrade` to exercise live captures privately.
Install the checked build with `--skip-build` to preserve the option. Keep this build local because it requires
jemalloc on every destination. A normal build and install turns profiling off.

Find owner and master helper PIDs with `./manage.py inspect running`. Run `./manage.py inspect heap PID` for
allocator counters and estimated live bytes by stack. The raw profile stays under `build/checks` with mode 0600.
Sampling starts before workspace import or connection setup. Small allocations can be missed. Allocator counters
include caches and startup allocations, and profiling itself changes resident memory. Measure ordinary PSS
separately. The [jemalloc controls](https://jemalloc.net/jemalloc.3.html) define the allocator statistics.

## Private checks

Private test runtimes must outlive their GUI and service owners;
await owner exit before removing their files. Publication checks require Unix ownership semantics. Update workflows
automatically use project-local tmpfs on UID-remapping filesystems, preserve diagnostics, then unmount; this also
requires passwordless sudo. `manage.py` drops desktop display variables. `manage.py check` runs the full
private-display suite. Native Wayland checks use project-local Weston with matching virtual-seat ABI and no X11
fallback. Prepare optional private Muffin/Weston through their setup commands. Performance checks measure private
software presentation, not desktop compositing or physical display latency.

The retired C applications and their Git-built reference infrastructure are removed. Build and test the current Rust
application and C engine directly; do not reconstruct old applications or require historical Git revisions. Roll
back code from Git rather than keeping executable backups. Keep user profiles and diagnostic records.

## Updates

`manage.py setup` prepares private browser audio, Weston and Muffin without changing desktop packages; update
workflows run it automatically. New runtimes stay under `build/dependencies` across diagnostic cleanup. `manage.py
update` builds the current checkout, installs to /usr/local, then verifies the installed artifacts on private
displays; it does not run the test suite (`update --check` does, as `update auto` does). Installation and any private
tmpfs mounts use sudo; checks run as the user. `manage.py update auto --timer install` schedules a daily 03:00
systemd user timer: it builds and checks the tip of `origin/main` in a private clone under `build/auto-update`,
installs to /usr/local only if everything passes, and skips unchanged tips. After each attempt it drops the
private clone's Cargo artifacts and retains diagnostics, so the next attempted update starts with a cold build
cache. It shares the checkout update pipeline and needs passwordless sudo for the install step.

## Installation and live processes

The active installation is `/usr/local/bin/worminal`, with modules in `/usr/local/lib/worminal`. Install a tested
regular-user build with `sudo -n ./manage.py install --prefix /usr/local --skip-build`; do not install fixes
into ~/.local. `check install` validates a staged installation; `check install --installed` checks installed files,
modes, SSH/browser operation and actual module paths on private displays. Running owners retain mapped code and
hand off by themselves. `manage.py inspect running` classifies live processes against
the installed files (`update` prints it); run it before claiming a change is active.
Add `--seconds 5` to sample CPU and memory once per process. PSS divides shared pages among their users.
Totals cover the listed Worminal processes and exclude SSH, shells and WebKit helpers.
`manage.py update` is the
one-command flow and needs no manual preparation: it takes a per-checkout lock, releases tmpfs left by aborted runs,
and `setup` prepares audio and Weston under
`build/dependencies`. If it still stops, fix the cause in that flow rather than around it. Inventory commands record
process IDs, tabs, windows and file hashes without copying executables. Keep destinations in environment
configuration and preserve the contributor's configured Git identity.

## Check entrypoints

The public GitHub Pages landing page lives in `website/`. `manage.py build site` produces `build/site` with
styles, interactions, the shared logo and favicon embedded in each HTML document; normal builds need no website
packages or native application build. `tools/site.py` owns the canonical URL. The capability ledger is static HTML;
the small embedded script supplies section indicators, optional filtering and clipboard controls. The document
scrolls naturally, with product sections visible by default and real fragment links for section navigation.
`manage.py check site` validates links, metadata, structured data and deployment paths. Add `--browser` for private
desktop/mobile Chromium captures (optional `websocket-client`) under `build/checks/site-preview`; profiles and
diagnostics are preserved.
`build site --refresh-card` redraws the checked-in sharing image using optional Pillow and system DejaVu Sans.
`.github/workflows/pages.yml` checks and deploys site changes on `main`; GitHub Pages uses the Actions source.
Search metadata follows Google's [SEO starter guide](https://developers.google.com/search/docs/fundamentals/seo-starter-guide)
and [AI search guidance](https://developers.google.com/search/docs/appearance/ai-features). Visible, useful HTML,
canonical URLs and accurate schema take priority over keyword repetition. No fabricated ratings or special AI files.
The project site cannot control `robots.txt` at the account domain root. Submit the generated `sitemap.xml` in a
verified Search Console URL-prefix property to monitor indexing; account verification remains a separate owner action.

Use `./manage.py --help` as the command index. The main routes are:

| Command | Purpose |
| --- | --- |
| `build` | Current launcher, daemon and graphics modules, or the daemon alone on headless hosts |
| `check` | Current engine, Rust and private-display regression suites |
| `check engine` | Sanitized C engine boundaries and Rust wrapper ownership |
| `measure idle` | Quiet main-thread CPU, terminal paints and owner memory with retained tabs |
| `measure catalog` | Terminal paints, CPU time and memory during ignored terminal title requests |
| `measure resize` | Frontend and workspace memory after repeated private window resizes |
| `check perf` | Enforce reviewed CPU, memory, repaint and network ceilings (also part of `check`) |
| `check frontend` | Viewport import and frame publication |
| `check app` | Terminal GUI, keyboard input, module loading and reattachment |
| `check browser` | Browser controls, local-file capabilities, media and renderer recovery |
| `check handoff`, `check upgrade` | Live PTY transfers and failed replacements |
| `check regressions` | Require tests to fail when current-code fixes are removed |
| `check build` | Build freshness, installation layout, cleanup and runtime configuration |
| `check install` | Staged installation; `--installed` verifies the published files |
| `measure latency` | Fresh/additional windows and visible input; `--shell` includes shell startup |
| `setup wayland`, `setup audio` | Prepare individual private-display/media runtimes |

`worminal-rust` is an isolated candidate launcher with its own broker/profile identity. It remains necessary for
private app checks. The removed `worminal-preview` and `worminald-preview` aliases had no distinct behavior;
use `worminal` and `worminald`. Persistent profile and broker names containing `preview` are established runtime
identities, not build aliases: changing them would split existing owners or lose access to browser profiles.

The superseded `latency` and `latency-shell` pipe-echo tools and binding-only platform smoke test are removed.
Current application checks exercise the graphics bindings; `measure latency` measures actual presentation.
Recorded measurements remain in `docs/latency-history.txt`, `docs/latency-audit.txt` and `build/checks`.
See [testing.md](testing.md) for Python workers and [history](history/) for earlier architecture records.
