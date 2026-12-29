use worminal_protocol::{
    cell::Cell,
    master::{delta::Viewport, tabs, FrameState, Output, Writer},
    worp::{events::EventKind, v2_events},
    Decoder, WIRE_CATALOG, WIRE_FEATURE_ROW_SPAN,
};

#[test]
fn fixed_storage_producer_drives_desktop_decoder() {
    let mut memory = [0; 288];
    let mut output = Writer::new(&mut memory);
    let mut scratch = [0; 64];
    let records = [tabs::Record {
        id: 7,
        title: b"serial",
        ..Default::default()
    }];
    let body = tabs::catalog(&mut scratch, &records, 0, 0).unwrap();
    output.packet(WIRE_CATALOG, 0, &[body]).unwrap();
    let state = FrameState {
        columns: 3,
        rows: 1,
        cursor_x: 1,
        cursor_y: 0,
        scroll: 0,
        alternate: false,
    };
    let previous = [0; 48];
    let mut current = previous;
    let cell = Cell {
        rune: 65,
        attributes: 0,
        foreground: 2,
        background: 0,
    };
    current[16..32].copy_from_slice(cell.wire().as_flattened());
    let first = Viewport {
        state,
        cells: &previous,
    };
    first.append(&mut output, 7, None, 0).unwrap();
    Viewport {
        state,
        cells: &current,
    }
    .append(&mut output, 7, Some(first), WIRE_FEATURE_ROW_SPAN)
    .unwrap();
    let mut decoder = Decoder::default();
    let mut events = output.bytes().iter().filter_map(|byte| {
        let (_, packet) = decoder.push(std::slice::from_ref(byte)).unwrap();
        packet.map(|p| v2_events::decode(p).unwrap().unwrap().kind)
    });
    let Some(EventKind::Catalog(catalog)) = events.next() else {
        panic!()
    };
    assert_eq!(catalog.tabs[0].title, b"serial");
    for expected in [None, Some(1)] {
        assert_eq!(events.next(), Some(EventKind::FrameStart(state)));
        let Some(EventKind::Row { column, cells, .. }) = events.next() else {
            panic!()
        };
        assert_eq!(column, expected);
        if column.is_some() {
            assert_eq!(cells.iter().next(), Some(cell))
        } else {
            assert_eq!(cells.as_bytes(), previous)
        }
        assert_eq!(events.next(), Some(EventKind::FrameFinish));
    }
    assert_eq!(events.next(), None);
}
