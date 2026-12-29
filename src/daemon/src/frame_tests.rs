// Keep the existing legacy-encoding workload callable unchanged on older Git baselines.
impl Screen {
    pub(crate) fn replicate(
        &mut self,
        engine: &mut Engine,
        output: &mut Queue,
        tab: u32,
        full: bool,
        copy_rows: bool,
        reply: bool,
        now: i64,
    ) -> io::Result<Outcome> {
        self.replicate_encoded(
            engine,
            output,
            tab,
            full,
            if copy_rows { WIRE_FEATURE_COPY_ROWS } else { 0 },
            reply,
            now,
        )
    }
}

use super::*;
use worminal_protocol::{decode_link_runs, Decoder, LinkRun, Packet, Payload};

fn feed(engine: &mut Engine, mut bytes: &[u8], now: i64) {
    while !bytes.is_empty() {
        let (used, events) = engine.feed(bytes, now).unwrap();
        assert!(events.is_empty());
        assert!(used > 0);
        bytes = &bytes[used..];
    }
}

fn packets(queue: &Queue) -> Vec<Packet> {
    let mut bytes = queue.pending();
    let mut decoder = Decoder::default();
    let mut result = Vec::new();
    while !bytes.is_empty() {
        let (used, packet) = decoder.push(bytes).unwrap();
        bytes = &bytes[used..];
        if let Some(packet) = packet {
            result.push(packet);
        }
    }
    result
}

fn apply(replica: &mut Vec<u8>, packets: &[Packet], columns: usize, rows: usize) {
    let width = columns * WIRE_CELL_BYTES as usize;
    replica.resize(width * rows, 0);
    assert_eq!(packets.first().unwrap().kind, WIRE_FRAME);
    assert_eq!(packets.last().unwrap().kind, WIRE_FRAME_FINISH);
    for packet in packets {
        if packet.kind == WIRE_ROW {
            let row = u32::from_be_bytes(packet.body[..4].try_into().unwrap()) as usize;
            replica[row * width..(row + 1) * width].copy_from_slice(&packet.body[4..]);
        } else if packet.kind == WIRE_ROW_SPAN {
            let row = u32::from_be_bytes(packet.body[..4].try_into().unwrap()) as usize;
            let column = u32::from_be_bytes(packet.body[4..8].try_into().unwrap()) as usize;
            let first = row * width + column * WIRE_CELL_BYTES as usize;
            replica[first..first + packet.body.len() - 8].copy_from_slice(&packet.body[8..]);
        } else if packet.kind == WIRE_COPY_ROWS {
            let fields: Vec<_> = packet
                .body
                .chunks_exact(4)
                .map(|bytes| u32::from_be_bytes(bytes.try_into().unwrap()) as usize)
                .collect();
            replica.copy_within(
                fields[0] * width..(fields[0] + fields[2]) * width,
                fields[1] * width,
            );
        }
    }
}

#[test]
fn queue_rejection_preserves_damage_and_the_last_delivered_baseline() {
    let mut engine = Engine::new(8, 4).unwrap();
    let mut screen = Screen::default();
    let mut output = Queue::new(4096);
    screen
        .replicate(&mut engine, &mut output, 1, false, true, false, 1)
        .unwrap();
    let old = screen.bytes.clone();
    feed(&mut engine, b"changed", 2);
    let mut blocked = Queue::new(2);
    blocked.append(b"ok").unwrap();
    assert!(screen
        .replicate(&mut engine, &mut blocked, 1, false, true, false, 2)
        .is_err());
    assert_eq!(blocked.pending(), b"ok");
    assert_eq!(screen.bytes, old);
    assert!(engine.row_dirty(0).unwrap());
    let mut delivered = Queue::new(4096);
    assert_eq!(
        screen
            .replicate(&mut engine, &mut delivered, 1, false, true, false, 2)
            .unwrap(),
        Outcome::Sent
    );
    let mut replica = old;
    apply(&mut replica, &packets(&delivered), 8, 4);
    assert_eq!(replica, screen.bytes);
    assert!(!engine.row_dirty(0).unwrap());
}

#[test]
fn scroll_moves_and_legacy_rows_reconstruct_the_same_viewport() {
    for enabled in [false, true] {
        let mut engine = Engine::new(8, 6).unwrap();
        let mut screen = Screen::default();
        let mut initial = Queue::new(4096);
        feed(&mut engine, b"a\r\nb\r\nc\r\nd\r\ne\r\nf", 1);
        screen
            .replicate(&mut engine, &mut initial, 1, false, enabled, false, 1)
            .unwrap();
        let mut replica = screen.bytes.clone();
        feed(&mut engine, b"\r\ng", 2);
        let mut delta = Queue::new(4096);
        screen
            .replicate(&mut engine, &mut delta, 1, false, enabled, false, 2)
            .unwrap();
        let packets = packets(&delta);
        assert_eq!(
            packets.iter().any(|packet| packet.kind == WIRE_COPY_ROWS),
            enabled
        );
        apply(&mut replica, &packets, 8, 6);
        assert_eq!(replica, screen.bytes);
        let mut complete = Screen::default();
        complete
            .replicate(&mut engine, &mut Queue::new(4096), 1, true, false, false, 2)
            .unwrap();
        assert_eq!(replica, complete.bytes);
    }
}

#[test]
fn unchanged_damage_suppresses_frames_but_explicit_scroll_acknowledges() {
    let mut engine = Engine::new(8, 4).unwrap();
    let mut screen = Screen::default();
    screen
        .replicate(
            &mut engine,
            &mut Queue::new(4096),
            1,
            false,
            false,
            false,
            1,
        )
        .unwrap();
    feed(&mut engine, b"\x1b[2J", 2);
    let mut output = Queue::new(4096);
    assert_eq!(
        screen
            .replicate(&mut engine, &mut output, 1, false, true, false, 2)
            .unwrap(),
        Outcome::Unchanged
    );
    assert!(output.is_empty());
    assert!(!engine.row_dirty(0).unwrap());
    assert_eq!(
        screen
            .replicate(&mut engine, &mut output, 1, false, true, true, 3)
            .unwrap(),
        Outcome::Sent
    );
    assert_eq!(packets(&output).len(), 2);
}

#[test]
fn deferred_full_claim_retains_damage_and_rebuilds_every_row() {
    let mut engine = Engine::new(8, 4).unwrap();
    let mut screen = Screen::default();
    screen
        .replicate(
            &mut engine,
            &mut Queue::new(4096),
            1,
            false,
            false,
            false,
            1,
        )
        .unwrap();
    feed(&mut engine, b"\x1b[?2026hheld", 2);
    let mut output = Queue::new(4096);
    assert_eq!(
        screen
            .replicate(&mut engine, &mut output, 1, true, false, false, 3)
            .unwrap(),
        Outcome::Held
    );
    assert!(screen.bytes.is_empty());
    assert!(engine.row_dirty(0).unwrap());
    assert!(output.is_empty());
    feed(&mut engine, b"\x1b[?2026l", 4);
    assert_eq!(
        screen
            .replicate(&mut engine, &mut output, 1, false, false, false, 4)
            .unwrap(),
        Outcome::Sent
    );
    assert_eq!(
        packets(&output)
            .iter()
            .filter(|packet| packet.kind == WIRE_ROW)
            .count(),
        4
    );
}

#[test]
fn full_frame_matches_independently_encoded_cells_and_packet_order() {
    let mut engine = Engine::new(8, 4).unwrap();
    feed(
        &mut engine,
        "\x1b[1;38;2;12;34;56mAé\r\n\x1b[0mwide界".as_bytes(),
        1,
    );
    let frame = engine.frame(1).unwrap();
    let mut body = Buffer::default();
    for value in [
        frame.columns,
        frame.rows,
        frame.cursor_x,
        frame.cursor_y,
        frame.scroll,
        frame.alternate,
    ] {
        body.put_u32(value as u32).unwrap();
    }
    let mut expected = Buffer::default();
    expected
        .append_packet(&Packet {
            kind: WIRE_FRAME,
            tab: 7,
            body: body.into_bytes(),
        })
        .unwrap();
    let mut cells = Vec::new();
    for row in 0..frame.rows {
        let mut body = Buffer::default();
        body.put_u32(row as u32).unwrap();
        engine.row(row, &mut cells).unwrap();
        for cell in &cells {
            for value in [cell.rune, cell.attributes, cell.foreground, cell.background] {
                body.put_u32(value).unwrap();
            }
        }
        expected
            .append_packet(&Packet {
                kind: WIRE_ROW,
                tab: 7,
                body: body.into_bytes(),
            })
            .unwrap();
    }
    expected
        .append_packet(&Packet {
            kind: WIRE_FRAME_FINISH,
            tab: 7,
            body: Vec::new(),
        })
        .unwrap();
    let mut output = Queue::new(4096);
    Screen::default()
        .replicate(&mut engine, &mut output, 7, true, true, false, 1)
        .unwrap();
    assert_eq!(output.pending(), expected.as_bytes());
}

#[test]
fn spans_and_moves_reconstruct_engine_cells_and_queue_rejection_keeps_the_baseline() {
    for features in [
        0,
        WIRE_FEATURE_COPY_ROWS,
        WIRE_FEATURE_ROW_SPAN,
        WIRE_FEATURE_COPY_ROWS | WIRE_FEATURE_ROW_SPAN,
    ] {
        let mut engine = Engine::new(8, 6).unwrap();
        let mut screen = Screen::default();
        let mut replica = Vec::new();
        for tick in 1..=24 {
            let text = if tick % 4 == 0 {
                format!("\x1b[6;1H\r\nline{tick}")
            } else {
                format!(
                    "\x1b[{};{}H\x1b[{}m界é",
                    tick % 5 + 1,
                    tick % 4 + 1,
                    30 + tick % 8
                )
            };
            feed(&mut engine, text.as_bytes(), tick);
            let old = screen.bytes.clone();
            let mut rejected = Queue::new(1);
            assert!(screen
                .replicate_encoded(&mut engine, &mut rejected, 1, false, features, false, tick)
                .is_err());
            assert_eq!(screen.bytes, old);
            assert!(rejected.is_empty());
            let mut output = Queue::new(8192);
            screen
                .replicate_encoded(&mut engine, &mut output, 1, false, features, false, tick)
                .unwrap();
            apply(&mut replica, &packets(&output), 8, 6);
            let mut expected = Vec::new();
            let mut cells = Vec::new();
            for row in 0..6 {
                engine.row(row, &mut cells).unwrap();
                for cell in &cells {
                    for field in [cell.rune, cell.attributes, cell.foreground, cell.background] {
                        expected.extend_from_slice(&field.to_be_bytes());
                    }
                }
            }
            assert_eq!(replica, expected, "features={features} tick={tick}");
            assert_eq!(screen.bytes, expected);
        }
    }
}

const LINKED: u32 = WIRE_FEATURE_COPY_ROWS | WIRE_FEATURE_ROW_SPAN | WIRE_FEATURE_ROW_LINKS;

#[test]
fn full_refresh_sends_clean_and_damaged_rows_and_rejects_old_width_baselines() {
    let mut engine = Engine::new(8, 4).unwrap();
    let mut screen = Screen::default();
    feed(&mut engine, "Aé界\r\nsecond".as_bytes(), 1);
    for tick in 1..=4 {
        if tick == 3 {
            feed(&mut engine, b"\x1b[2;1H\x1b[31mchanged", tick);
        } else if tick == 4 {
            // Same cell count, different row width: old slices cannot be reused.
            engine.resize(4, 8).unwrap();
        }
        let mut output = Queue::new(8192);
        screen
            .replicate_encoded(&mut engine, &mut output, 1, true, 0, false, tick)
            .unwrap();
        let packets = packets(&output);
        let frame = engine.frame(tick).unwrap();
        assert_eq!(
            packets
                .iter()
                .filter(|packet| packet.kind == WIRE_ROW)
                .count(),
            frame.rows as usize
        );
        let mut replica = Vec::new();
        apply(
            &mut replica,
            &packets,
            frame.columns as usize,
            frame.rows as usize,
        );
        let mut fresh = Screen::default();
        fresh
            .replicate_encoded(&mut engine, &mut Queue::new(8192), 1, true, 0, false, tick)
            .unwrap();
        assert_eq!(replica, fresh.bytes, "refresh {tick}");
        assert_eq!(screen.bytes, fresh.bytes);
    }
}

fn send(engine: &mut Engine, screen: &mut Screen, features: u32, full: bool, now: i64) -> Queue {
    let mut output = Queue::new(65536);
    screen
        .replicate_encoded(engine, &mut output, 1, full, features, false, now)
        .unwrap();
    output
}

/// (row, runs) of every ROW_LINKS packet, decoded with the shared validating decoder.
fn link_rows(output: &Queue, columns: u32) -> Vec<(u32, Vec<LinkRun>)> {
    packets(output)
        .iter()
        .filter(|packet| packet.kind == WIRE_ROW_LINKS)
        .map(|packet| {
            let mut body = Payload::new(&packet.body);
            let row = body.u32().unwrap();
            (row, decode_link_runs(body, columns).unwrap())
        })
        .collect()
}

fn run(column: u32, count: u32, uri: &str) -> LinkRun {
    LinkRun {
        column,
        count,
        uri: uri.into(),
    }
}

#[test]
fn links_ride_with_their_row_and_a_full_frame_names_every_row() {
    let mut engine = Engine::new(8, 4).unwrap();
    let mut screen = Screen::default();
    feed(&mut engine, b"a\x1b]8;;http://a\x1b\\bc\x1b]8;;\x1b\\d", 1);
    let full = link_rows(&send(&mut engine, &mut screen, LINKED, true, 1), 8);
    assert_eq!(
        full.iter().map(|(row, _)| *row).collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(full[0].1, [run(1, 2, "http://a")]);
    assert!(full[1..].iter().all(|(_, runs)| runs.is_empty()));
    // Erasing the link clears it explicitly rather than leaving the view's copy behind.
    feed(&mut engine, b"\x1b[1;1H\x1b[K", 2);
    assert_eq!(
        link_rows(&send(&mut engine, &mut screen, LINKED, false, 2), 8),
        [(0, vec![])]
    );
}

#[test]
fn unchanged_rows_and_links_generate_no_traffic_and_link_only_changes_are_sent() {
    let mut engine = Engine::new(8, 4).unwrap();
    let mut screen = Screen::default();
    feed(&mut engine, b"\x1b]8;;http://a\x1b\\A\x1b]8;;\x1b\\", 1);
    send(&mut engine, &mut screen, LINKED, true, 1);
    // Rewriting identical text and link damages the row but changes neither cells nor links.
    feed(
        &mut engine,
        b"\x1b[1;1H\x1b]8;;http://a\x1b\\A\x1b]8;;\x1b\\",
        2,
    );
    assert!(engine.row_dirty(0).unwrap());
    let mut output = Queue::new(4096);
    assert_eq!(
        screen
            .replicate_encoded(&mut engine, &mut output, 1, false, LINKED, false, 2)
            .unwrap(),
        Outcome::Unchanged
    );
    assert!(output.is_empty());
    // Same text, new target: no cell differs, yet the link must be sent (and not as a ROW).
    feed(
        &mut engine,
        b"\x1b[1;1H\x1b]8;;http://b\x1b\\A\x1b]8;;\x1b\\",
        3,
    );
    let output = send(&mut engine, &mut screen, LINKED, false, 3);
    assert_eq!(link_rows(&output, 8), [(0, vec![run(0, 1, "http://b")])]);
    assert!(packets(&output)
        .iter()
        .all(|packet| packet.kind != WIRE_ROW && packet.kind != WIRE_ROW_SPAN));
}

#[test]
fn a_scroll_encoded_as_a_move_does_not_resend_uris() {
    let mut engine = Engine::new(8, 6).unwrap();
    let mut screen = Screen::default();
    feed(
        &mut engine,
        b"a\r\n\x1b]8;;http://moved\x1b\\b\x1b]8;;\x1b\\\r\nc\r\nd\r\ne\r\nf",
        1,
    );
    send(&mut engine, &mut screen, LINKED, true, 1);
    feed(&mut engine, b"\r\ng", 2);
    let output = send(&mut engine, &mut screen, LINKED, false, 2);
    assert!(packets(&output)
        .iter()
        .any(|packet| packet.kind == WIRE_COPY_ROWS));
    assert!(link_rows(&output, 8).is_empty());
    // The baseline moved with the cells: it equals what a fresh full frame would record.
    let mut fresh = Screen::default();
    send(&mut engine, &mut fresh, LINKED, true, 2);
    assert_eq!(screen.links, fresh.links);
    assert!(!fresh.links[0].is_empty());
    feed(&mut engine, b"\x1b[1;1H\x1b[K", 3);
    let output = send(&mut engine, &mut screen, LINKED, false, 3);
    assert_eq!(link_rows(&output, 8), [(0, vec![])]);
    let mut fresh = Screen::default();
    send(&mut engine, &mut fresh, LINKED, true, 3);
    assert_eq!(screen.links, fresh.links);
    assert!(fresh.links[0].is_empty());
}

#[test]
fn peers_without_row_links_receive_the_original_bytes() {
    let plain = b"a\r\nb\r\nc";
    let linked = b"a\r\n\x1b]8;;http://x\x1b\\b\x1b]8;;\x1b\\\r\nc";
    for features in [0, WIRE_FEATURE_COPY_ROWS | WIRE_FEATURE_ROW_SPAN] {
        let mut outputs = Vec::new();
        for text in [&plain[..], &linked[..]] {
            let mut engine = Engine::new(8, 4).unwrap();
            let mut screen = Screen::default();
            feed(&mut engine, text, 1);
            let mut bytes = send(&mut engine, &mut screen, features, true, 1)
                .pending()
                .to_vec();
            feed(&mut engine, b"\x1b[2;1H\x1b]8;;http://y\x1b\\b", 2);
            bytes.extend_from_slice(send(&mut engine, &mut screen, features, false, 2).pending());
            assert!(screen.links.is_empty());
            outputs.push(bytes);
        }
        assert_eq!(outputs[0], outputs[1]);
        assert!(!outputs[1].is_empty());
    }
}

#[test]
fn clean_full_frame_reuses_baseline_without_owned_row_payloads() {
    let mut engine = Engine::new(8, 4).unwrap();
    let mut screen = Screen::default();
    let mut output = Queue::new(4096);
    feed(&mut engine, b"hello", 1);
    screen
        .replicate(&mut engine, &mut output, 1, true, false, false, 1)
        .unwrap();
    let expected = output.pending().to_vec();
    let Prepared::Changed(plan) = screen.prepare(&mut engine, 1, true, 0, false, 1).unwrap() else {
        panic!("full frame must be prepared");
    };
    assert_eq!(plan.bytes, expected);
    assert_eq!(plan.updates.capacity(), 0);
    let baseline = screen.bytes.clone();
    screen.commit(plan, &mut output, &mut engine).unwrap();
    assert_eq!(screen.bytes, baseline);
    assert_eq!(output.pending(), expected.repeat(2));
}

#[test]
fn move_search_uses_baseline_for_clean_rows() {
    let before = b"aabbccdd";
    let current = vec![
        Some(Cow::Borrowed(&b"bb"[..])),
        Some(Cow::Borrowed(&b"cc"[..])),
        None,
        Some(Cow::Borrowed(&b"aa"[..])),
    ];
    let movement = super::find_move(before, &current, 2).unwrap();
    assert_eq!(
        (movement.source, movement.destination, movement.count),
        (1, 0, 2)
    );
}

#[test]
fn scrolling_owns_only_the_new_row_and_rejects_a_false_move() {
    let mut engine = Engine::new(8, 6).unwrap();
    let mut screen = Screen::default();
    feed(&mut engine, b"a\r\nb\r\nc\r\nd\r\ne\r\nf", 1);
    send(&mut engine, &mut screen, WIRE_FEATURE_COPY_ROWS, true, 1);
    feed(&mut engine, b"\r\ng", 2);
    let width = 8 * WIRE_CELL_BYTES as usize;
    let rows = screen
        .encode_rows(&mut engine, &[true; 6], width, true, true)
        .unwrap();
    assert!(rows[..5]
        .iter()
        .all(|row| matches!(row, Some(Cow::Borrowed(_)))));
    assert!(matches!(rows[5], Some(Cow::Owned(_))));
    feed(&mut engine, b"\x1b[3;1HX", 3);
    let mut replica = screen.bytes.clone();
    let delta = send(&mut engine, &mut screen, WIRE_FEATURE_COPY_ROWS, false, 3);
    apply(&mut replica, &packets(&delta), 8, 6);
    let mut fresh = Screen::default();
    send(&mut engine, &mut fresh, 0, true, 3);
    assert_eq!(replica, fresh.bytes);
    assert_eq!(screen.bytes, fresh.bytes);
}
