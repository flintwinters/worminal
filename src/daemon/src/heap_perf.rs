use crate::{queue::Queue, state::Screen};
use serde_json::json;
use worminal_engine::Engine;

#[cfg(not(feature = "heap-profile"))]
fn counters() -> serde_json::Value {
    let stats = unsafe { libc::mallinfo2() };
    json!({
        "allocated": stats.uordblks + stats.hblkhd,
        "free": stats.fordblks,
        "mmapped": stats.hblkhd,
    })
}

fn sample(phase: &str) {
    #[cfg(feature = "heap-profile")]
    let mut data = crate::heap_profile::benchmark_counters().unwrap();
    #[cfg(not(feature = "heap-profile"))]
    let mut data = counters();
    let rollup = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let anon = rollup
        .lines()
        .find_map(|line| line.strip_prefix("Pss_Anon:"))
        .unwrap();
    let kib = anon
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    data["anonymous"] = json!(kib * 1024);
    data["phase"] = json!(phase);
    println!("HEAP {data}");
}

fn render(engine: &mut Engine, screen: &mut Screen, output: &mut Queue) {
    screen
        .replicate_encoded(engine, output, 1, true, 0, false, 1)
        .unwrap();
    output.flush(&mut std::io::sink(), usize::MAX).unwrap();
}

#[test]
#[ignore = "release heap comparison through manage.py measure heap"]
fn lifecycle() {
    let mode = std::env::var("WORMINAL_HEAP_TRIAL").unwrap();
    #[cfg(feature = "heap-profile")]
    if mode == "sampled" {
        crate::heap_profile::enable_for(Some(worminal_workspace::cli_schema::Daemon::Serve))
            .unwrap();
    }
    sample("empty");
    let mut engines: Vec<_> = (0..6).map(|_| Engine::new(110, 44).unwrap()).collect();
    sample("screens");
    let writers = if mode == "no_history" { 0 } else { 2 };
    for engine in &mut engines[..writers] {
        for _ in 0..340 {
            let line = b"short output line\r\n";
            assert_eq!(engine.feed(line, 1).unwrap().0, line.len());
        }
    }
    sample("history");
    let mut screen = Screen::default();
    let mut output = Queue::new(4 * 1024 * 1024);
    render(&mut engines[0], &mut screen, &mut output);
    sample("frame");
    for cycle in 1..=10 {
        for (width, height) in [(210, 70), (110, 44)] {
            if mode != "fixed" {
                for engine in &mut engines {
                    engine.resize(width, height).unwrap();
                }
            }
            render(&mut engines[0], &mut screen, &mut output);
        }
        if matches!(cycle, 1 | 3 | 10) {
            sample(&format!("cycle_{cycle}"));
        }
    }
    #[cfg(not(feature = "heap-profile"))]
    {
        unsafe { libc::malloc_trim(0) };
        sample("trimmed_live");
    }
    drop((screen, output, engines));
    sample("closed");
    #[cfg(not(feature = "heap-profile"))]
    {
        unsafe { libc::malloc_trim(0) };
        sample("trimmed_closed");
    }
}
