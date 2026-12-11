# Performance investigation

Tab switching still needs a measured improvement; two candidates showed none in paired private Xvfb runs.
A selection-only strip refresh (evidence: `build/checks/switch-two-tabs.json`, `switch-24-tabs.json`) and,
on 2026-12-02, flushing an isolated switch at 0 ms instead of the 2 ms coalescing timer from 240c270
(`build/checks/tab-flush-paced-24.json`, 24 tabs, 20 ms pacing so every switch took the 0 ms path):
cached medians 3.07/3.16 ms candidate/baseline, overlapping quartiles, equal 15-paint tab bursts. The timer
is therefore not on the visible critical path; presumably frame-clock painting after mapping presents first.
Both were reverted. Next step is attributing the ~3 ms between XTEST key and visible pixels (key dispatch,
notebook map, frame clock, paint) with timestamps on input and switch handling, not further strip changes.
Samples exclude compositor and physical display latency.

# Browser proxy verification

On 2026-12-02 the full `check-rust-browser` run failed in three places. The owner-forwarding case is fixed:
reconnect layout restoration claimed a live DOM away from the window using it. Remaining:

- Private PulseAudio fails with `Failed to create secure directory (.../build/sockets/*/pulse): Operation not
  permitted`; the "canonicalize binary path" line is only a warning. The checkout is on NFS, which assigns new
  files to another uid, and PulseAudio requires its runtime directory to be owned by the running user. `audio()` now
  reports this directly; media tests need a checkout on a filesystem that preserves ownership.
- The palette conversion test timed out once in the full run under load and passes alone; unexplained.
- On 2026-12-03 `test_closing_a_browser_owner_preserves_its_dom_in_a_surviving_window` failed alone on e477b12
  with "Cairo tab click did not select the terminal"; unexplained.

# Per-device settings under config sync

`worminal.file_sidebar` is decided by the daemon that owns each tab, so a remote master's own `worminal.yaml`
governs its tabs. Config sync merges `worminal.yaml` on every master connection, so a value changed on one
device propagates to the other on the next connect; differing values survive only as an unresolved conflict.
Deferred (2026-12-02): decide how keys that are meant to differ per device (this one, likely others) are
excluded from or scoped within sync, rather than special-casing one key.

# Asynchronous open failures

Tabs now enter their directory and exec their program in a `/bin/sh` trampoline, so a hung mount cannot stall
the daemon. As a result, `open` no longer reports a missing cwd or program; the tab closes instead. A CLOEXEC
error pipe read off the event loop could return such failures to the caller again without blocking.

# Serial line launches still block

`Pty::spawn`'s `launch.line` branch (`src/daemon/src/process.rs`) opens the line, uses `current_dir` and waits on
`stty` via `Command::status`, all on the event loop. A hung filesystem under the line's directory stalls the
daemon.

# Unproved cmdline stall

`ssh::foreground_user` reads `/proc/PID/comm` before `cmdline`, because a cmdline read takes the target's mmap
lock, which a process faulting pages from a hung mount holds. No FUSE regression reproduces this stall yet.

# Leaked upgrade receivers

Python checks leave orphaned `build/bin/worminald --upgrade-receiver` processes (reparented to init) after
otherwise passing runs. Find the fixture that fails to await them.

# File sidebar opens paths on the viewing machine

Clicking a sidebar entry runs `xdg-open` locally on the listing daemon's absolute path. For a tab on a remote
master that path names a file on the other host, so it opens nothing or the wrong local file. The frontend does
not know which tab is remote at click time; fetch or refuse remote entries once it does.

# Directory history while windows are closed

Directory history currently records catalog changes in connected windows, so it misses intermediate directory
changes while no window is connected. Move observation to the owning daemon and provide bounded, asynchronous
persistence and remote history transport to preserve those visits without blocking its event loop.
