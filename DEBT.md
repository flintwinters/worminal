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

`manage.py check-rust-browser --match ssh_web_proxy_uses_socks` timed out twice on 2026-12-02
waiting for `worminal-web-*/socks`, including a serial retry. It fails before URL/find input; the
dedicated find and local-document URL navigation checks pass. Investigate proxy fixture startup
before relying on this broader check for browser chrome verification. Cause remains unverified;
browser diagnostics are retained in `build/checks/rust-browser-ui.log`.

On 2026-12-02 the full `check-rust-browser` run also fails identically with and without the browser
ribbon overlay change: private PulseAudio cannot canonicalize its binary path (media tests), the owner
forwarding broker window `Edited:shared-state!` never appears, and the file-explorer history test sees
the `file://.../index.html?path=` title instead of the directory path. Causes unverified.
