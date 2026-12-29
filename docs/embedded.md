# Freestanding Worp producers

An embedded host can publish a task's character grid as a Worminal tab. The host owns execution,
transport, scheduling, client policy and storage. The desktop daemon uses the same
[master primitives](../src/protocol/src/master.rs) and supplies its own terminal engine, queues and
session management. The freestanding build has no allocator, C engine, OS or graphics dependencies.

## Build

Depend on the protocol crate from a separate firmware build. Adjust the relative path to the checkout.

```toml
[dependencies]
worminal-protocol = { path = "../worminal/src/protocol", default-features = false }
```

Cargo unifies features within a build. Build firmware separately from desktop packages that enable
`std`. Install the target with `rustup target add riscv32imc-unknown-none-elf` and run
`./manage.py check embedded` for host tests and a release library build for the ESP32-C3 instruction set.
The [interoperability test](../src/protocol/tests/master.rs) shows a catalog, a full frame and a
one-cell update received by the desktop decoder. Run it with `./manage.py check workspace`.

## Host contract

- Read exactly `HEADER_BYTES` and call `master::Header::decode` with the available body capacity.
  Reject invalid framing before receiving a body. Supply complete bodies to `Payload` or
  `master::commands::input` for keys, mouse, wheel and paste. The host dispatches supported commands
  and advertises only features it implements.
- Keep active tabs in caller storage. Use `master::tabs` for ID allocation, ordering and grouping.
  Start IDs at one. Wrap the body returned by `tabs::catalog` in a `WIRE_CATALOG` packet on tab zero.
- Pack each row with `cell::Cell::wire` in display order. Each grid costs
  `columns × rows × WIRE_CELL_BYTES` bytes. A full frame also needs `delta::FRAME_OVERHEAD`
  plus `delta::ROW_OVERHEAD` per row in output storage.
- Encode into a fresh `master::Writer` over a mutable slice. Use `delta::Viewport::append` with
  no baseline on first display or after losing synchronization. Pass the last accepted grid and
  negotiated features for incremental rows. A host that tracks damage can emit individual
  `FrameRef` operations and use `delta::append_row` or `delta::best_move` with its own scratch space.
- Publish only successful complete frames. Discard staged bytes on error and advance the baseline
  only after the transport queue accepts the whole frame. Keep queued storage alive until consumed.

This interface starts with cells supplied by the host. Parsing an ANSI byte stream, providing a shell
and establishing a desktop connection require host integration.
