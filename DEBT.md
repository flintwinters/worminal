# Performance investigation

Tab switching still needs a measured improvement. A selection-only strip refresh avoided rebuilding
metadata and resolving font metrics but showed no benefit in paired private Xvfb runs with 2 and 24 tabs;
the experiment was reverted. The retained `manage.py interaction-perf --tabs N` fixture makes larger
workspaces repeatable. Evidence: `build/checks/switch-two-tabs.json` and
`build/checks/switch-24-tabs.json`. The latter measured baseline/candidate cached medians 4.38/4.53 ms
and equal 110 ms CPU for 100-event tab bursts. These samples exclude compositor and physical display
latency; concurrent source edits during the investigation limit reproducibility. Profile frame scheduling
and GTK mapping before pursuing further strip abstractions.

Link detection now rejects separator cells before logical-line construction and trims unmatched
bracket suffixes with running balances. This removes allocations for blank-cell hover checks and
quadratic work for bracket-heavy URL suffixes; end-to-end presentation gains remain unmeasured.

# Browser proxy verification

On 2026-12-02 the full `check-rust-browser` run failed in three places. The owner-forwarding case is fixed:
reconnect layout restoration claimed a live DOM away from the window using it. Remaining:

- Private PulseAudio fails with `Failed to create secure directory (.../build/sockets/*/pulse): Operation not
  permitted`; the "canonicalize binary path" line is only a warning. The checkout is on NFS, which assigns new
  files to another uid, and PulseAudio requires its runtime directory to be owned by the running user. `audio()` now
  reports this directly; media tests need a checkout on a filesystem that preserves ownership.
- The file-explorer history test needs `file-explorer/dist/index.html`. 82b6d63 moved the explorer off main,
  but merge f4b7d81 brought back the gitlink and `tools/explorer.py` without `.gitmodules`, so the submodule
  cannot initialize. Restoring `.gitmodules` or removing the explorer from main again is an owner decision.
