//! Opt-in timing trace shared by the launcher, frontend and daemon: `WORMINAL_TRACE_TIMING` prints
//! `worminal-timing <event> <CLOCK_MONOTONIC ns>` lines to stderr, so one log orders all processes.
//! Latency benchmarks parse these lines; a hot path pays one cached flag check when tracing is off.
use std::sync::OnceLock;

pub const VARIABLE: &str = "WORMINAL_TRACE_TIMING";

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os(VARIABLE).is_some())
}

pub fn timing(event: &str) {
    if enabled() {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // CLOCK_MONOTONIC is GLib's monotonic clock, so these match GTK frame and event times.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        let line = format!(
            "worminal-timing {event} {}\n",
            now.tv_sec * 1_000_000_000 + now.tv_nsec
        );
        // One write per line: the daemon and window share this log, and `eprintln!` may split a line
        // into several writes that the other process's line lands between.
        let _ = std::io::Write::write_all(&mut std::io::stderr().lock(), line.as_bytes());
    }
}
