use super::{network_tests::Fixture, *};

fn title(fixture: &mut Fixture, name: &str, tick: i64) {
    fixture.service.tabs[0]
        .feed(
            format!("\x1b]2;{name}\x07").as_bytes(),
            tick * 16_000_000 + 1,
        )
        .unwrap();
}

#[test]
fn title_updates_require_negotiation_and_preserve_full_catalogs_for_other_changes() {
    for features in [0, WIRE_FEATURE_TITLE] {
        let mut fixture = Fixture::sized(features, 120, 40, 1);
        fixture.service.publish(1).unwrap();
        fixture
            .service
            .clients
            .get_mut(&1)
            .unwrap()
            .output
            .flush(&mut io::sink(), usize::MAX)
            .unwrap();
        title(&mut fixture, "updated", 1);
        fixture.service.publish(20_000_000).unwrap();
        let mut bytes = Vec::new();
        fixture
            .service
            .clients
            .get_mut(&1)
            .unwrap()
            .output
            .flush(&mut bytes, usize::MAX)
            .unwrap();
        let mut decoder = Decoder::default();
        let mut remaining = bytes.as_slice();
        let mut events = Vec::new();
        while !remaining.is_empty() {
            let (used, packet) = decoder.push(remaining).unwrap();
            remaining = &remaining[used..];
            if let Some(packet) = packet {
                if let Some(event) = worp::v2_events::decode(packet).unwrap() {
                    events.push(event);
                }
            }
        }
        if features == 0 {
            assert!(events
                .iter()
                .any(|event| matches!(event.kind, EventKind::Catalog(_))));
            assert!(!events
                .iter()
                .any(|event| matches!(event.kind, EventKind::Title(_))));
        } else {
            assert!(
                events
                    .iter()
                    .any(|event| event.tab == 1
                        && event.kind == EventKind::Title(b"updated".to_vec()))
            );
            assert!(!events
                .iter()
                .any(|event| matches!(event.kind, EventKind::Catalog(_))));
        }
    }
}

#[test]
fn title_bursts_publish_the_last_value_even_when_output_stops() {
    let mut fixture = Fixture::sized(WIRE_FEATURE_TITLE, 120, 40, 1);
    title(&mut fixture, "first", 1);
    let now = 20_000_000;
    fixture.service.publish_due(now).unwrap();
    title(&mut fixture, "middle", 2);
    title(&mut fixture, "last", 3);
    fixture
        .service
        .publish_due(now + TITLE_INTERVAL - 1)
        .unwrap();
    assert_eq!(
        fixture.service.published.as_ref().unwrap().tabs[0].title,
        b"first"
    );
    fixture.service.publish_due(now + TITLE_INTERVAL).unwrap();
    assert_eq!(
        fixture.service.published.as_ref().unwrap().tabs[0].title,
        b"last"
    );
    assert!(!fixture.service.tabs[0].title_dirty);
}

#[test]
fn subscriber_during_a_reverted_title_burst_gets_a_fresh_baseline() {
    let mut fixture = Fixture::sized(WIRE_FEATURE_TITLE, 120, 40, 1);
    title(&mut fixture, "first", 1);
    fixture.service.publish_due(20_000_000).unwrap();
    title(&mut fixture, "middle", 2);
    fixture.service.send_catalog(1, 35_000_000).unwrap();
    fixture
        .service
        .clients
        .get_mut(&1)
        .unwrap()
        .output
        .flush(&mut io::sink(), usize::MAX)
        .unwrap();
    title(&mut fixture, "first", 3);
    fixture.service.publish_due(50_000_000).unwrap();
    assert!(!fixture.service.clients[&1].output.is_empty());
}
