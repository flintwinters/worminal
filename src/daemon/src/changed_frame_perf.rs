//! Extraction-inclusive release workloads, separate from reviewed ceiling fixtures.
use crate::{queue::Queue, state::Screen};
use std::{hint::black_box, mem::MaybeUninit};
use worminal_engine::Engine;

fn cpu_ns() -> i64 {
    let mut time = MaybeUninit::<libc::timespec>::uninit();
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, time.as_mut_ptr()) },
        0
    );
    let time = unsafe { time.assume_init() };
    time.tv_sec * 1_000_000_000 + time.tv_nsec
}

#[test]
#[ignore = "release changed-frame measurement through manage.py"]
fn changed_frames() {
    for (name, full, scroll) in [
        ("changed_row_100x40", false, false),
        ("changed_full_100x40", true, false),
        ("scroll_100x40", false, true),
    ] {
        let mut engine = Engine::new(100, 40).unwrap();
        let mut screen = Screen::default();
        let mut output = Queue::new(4 * 1024 * 1024);
        let mut elapsed = 0;
        for iteration in 0..501 {
            let text = if iteration % 2 == 0 { b"A" } else { b"B" };
            let mut input = Vec::new();
            for row in 1..=if full { 40 } else { 1 } {
                input.extend_from_slice(format!("\x1b[{row};1H").as_bytes());
                input.extend_from_slice(text);
            }
            if scroll {
                input = format!("\x1b[40;1H\r\nline {iteration}").into_bytes();
            }
            let (used, events) = engine.feed(&input, 1).unwrap();
            assert_eq!(used, input.len());
            assert!(events.is_empty());
            let start = cpu_ns();
            screen
                .replicate_encoded(
                    &mut engine,
                    &mut output,
                    1,
                    full,
                    if scroll {
                        worminal_protocol::WIRE_FEATURE_COPY_ROWS
                    } else {
                        0
                    },
                    false,
                    1,
                )
                .unwrap();
            if iteration > 0 {
                elapsed += cpu_ns() - start;
            }
            black_box(output.pending());
            output.flush(&mut std::io::sink(), usize::MAX).unwrap();
        }
        println!("DAEMON_PERF {name} {elapsed} 500");
    }
}
