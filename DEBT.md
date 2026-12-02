# Performance investigation

Tab switching still needs a measured improvement. A selection-only strip refresh avoided rebuilding
metadata and resolving font metrics but showed no benefit in paired private Xvfb runs with 2 and 24 tabs;
the experiment was reverted. The retained `manage.py interaction-perf --tabs N` fixture makes larger
workspaces repeatable. Evidence: `build/checks/switch-two-tabs.json` and
`build/checks/switch-24-tabs.json`. The latter measured baseline/candidate cached medians 4.38/4.53 ms
and equal 110 ms CPU for 100-event tab bursts. These samples exclude compositor and physical display
latency; concurrent source edits during the investigation limit reproducibility. Profile frame scheduling
and GTK mapping before pursuing further strip abstractions.
