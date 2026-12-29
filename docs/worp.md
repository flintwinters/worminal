# Worp architecture

Worp is Worminal's workspace protocol. Its maintained implementation is the public
`worminal_protocol::worp` module, above the existing workspace framing.

Worp defines commands and events for every client, independently of delivery. `Command` covers tab
lifecycle, terminal input, focus, resizing, scrolling, selection, browser operations and subscription.
`Event` carries catalog updates, viewport frames and cell data, and other state changes. Any client can
use these operations; the protocol does not classify clients as windows or agents.

Open and input commands express their policies explicitly: `Subscribe`, `Detached` and `ReuseRestored`
control opening; `Acquire` and `Preserve` control input ownership. A `Request` and `Reply` provide a
one-shot JSON convenience for inspection, tab operations and device enrollment. The same commands and
events are available through `session::Session`, an ordered `Read`/`Write` adapter. Callers own
subscription. A successful input receipt means bytes were queued, not that an application processed
them; uncertain mutations are never retried automatically.

The daemon owns the state; transports deliver the same contract without deciding the client's purpose.
Device membership is owned by the queried authority; see [the device registry](devices.md). Availability
observations run on demand in the caller, so network waits never block a terminal service.

## Peer negotiation

`worminald --peer` runs before workspace access. Worp v2 peer packets (49) use tab zero. The server
sends `version VERSION` with its Cargo version. A client with a different version requests `upgrade`,
which runs the [installation exchange](remote-install.md) using the helpers already on each node.
The client then sends `config` for the existing configuration exchange. After the reply it sends
`finish` to end synchronization or `bridge` / `bridge-existing` to enter the workspace stream.
Only `bridge` may start a workspace. No workspace bytes precede this decision.

## Catalog title updates

The daemon coalesces local terminal titles at 100 ms intervals. It allows up to half a frame
of scheduling slack to share a wakeup with incoming output. The final title is delivered even
if output stops. Other metadata can trigger an earlier update.

Clients that advertise `WIRE_FEATURE_TITLE` receive a `WIRE_TITLE` event for a single title-only
catalog change. The packet identifies the tab and carries a length-prefixed title. A full catalog
establishes the baseline and remains authoritative for other changes, including simultaneous title
changes. Clients apply each title update to their last catalog without replaying close or
fallback instructions. Clients that do not advertise the feature continue to receive full catalogs.

## Frame stream

Frontends render daemon viewports without linking the terminal engine. `worminal_protocol::cell` is the
authority for the screen vocabulary: wire cell layout (rune, attributes, foreground, background as
big-endian u32), `ATTR_*` flags, palette/truecolor encoding with default colors, and catalog `MODE_*` bits.
The engine pins `engine.h` to these values at compile time, so native cells copy onto the wire unchanged.
A focused viewer receives FRAME, row deltas and FRAME_FINISH; it keeps its own baseline and never parses
terminal output. `worminald api help session` prints the same vocabulary for clients without this crate.

## Semantic input

Under the daemon's `INPUT` feature, views send what the user did, not escape sequences: KEY (X11 keysym,
modifiers, character, Num Lock), MOUSE (button, cell, modifiers, press/release/motion), PASTE (chunks
flagged begin/end) and WHEEL (notches, history lines, cell, modifiers). `worminal_protocol::input` owns the
modifier masks and limits; `worminal_engine::input` encodes these commands against a tab's modes. The daemon
encodes with its live modes, so a view never sends keys for modes it has not yet drawn. A view still
encodes locally to decide its own effects (claiming, clearing selection, answering bells) and to fall back
to INPUT/SCROLL for daemons without the feature. Text from an input method remains INPUT.

## Delivery adapters

Worp, not its transports, owns delivery guarantees: request correlation, deadlines, retry safety,
resumable events, peer identity and authorization. A transport only carries ordered bytes, so every
transport gives the same guarantees and adding one stays cheap. Worp does not carry these yet; until it
does, each production transport supplies them (below), and no new network listener ships before they move.
Planned order:

1. Request IDs and deadlines in each request; idempotency keys so the daemon applies a retried mutation once.
2. Sequence numbers on events so a reconnecting client resumes from its last one.
3. A key-based handshake whose public keys live in the [device registry](devices.md), plus per-peer
   authorization (read, input, tab scope).
4. TCP and WebSocket listeners on the tailnet address. Tailscale then supplies only reachability and
   encryption; Worp supplies identity. Off a tailnet, encryption must come from an established protocol
   such as Noise, never a bespoke one.

The session and one-shot adapters carry Worp over ordered, reliable `Read`/`Write` streams. The v2
binding maps commands and events to the existing bounded envelope and preserves deployed message IDs.
Existing v2 peers remain compatible; the full detached launch uses a new operation (9). Application
semantics and stream framing are separate contracts.

A persistent endpoint is `worminald api --session`: stdin receives v2-bound Worp commands and stdout emits
Worp events. It bridges to an existing daemon without starting or restoring one. Over SSH use
`ssh user@host worminald api --session`; the stream contents and semantic contract are identical.
Frontends use `worminald attach [--master HOST] [--existing]`, the same stream: it starts the local
daemon unless `--existing`, and with `--master` it first runs the authenticated version and
configuration sync that the local daemon's master links use. A frontend therefore spawns one process and needs no
SSH, socket or upgrade logic of its own.
Normal terminal windows send `Command` and consume `Event` through this same binding, to the local daemon only:
`MASTER` (43) asks it to attach a host, and with the `HOSTS` feature its catalog names each master tab's host. The private local
GUI-owner upgrade/descriptor handoff channel is separate internal IPC and is not a node operation.

Production entry points currently support:

- **Local Unix socket:** the daemon's existing same-user authentication, with bounded queues and timeouts.
- **SSH:** `worminald api --master user@host COMMAND` uses the existing pinned SSH process helper. SSH starts
  `worminald api --stdio` on the remote node. That endpoint forwards one Worp request to the existing local
  service and sends the reply back. Request text travels in Worp, never in the remote shell command. It does
  not start or restore a workspace. SSH provides authentication and encryption.

The same stream adapter is exercised over real loopback TCP in tests. This establishes transport compatibility,
not a production TCP listener. No TCP port is opened by the product. Request/response HTTP does not fit an
ordered byte stream; WebSocket does.

Neither Worp nor its adapters automatically retry uncertain mutation delivery (open, close or input). A successful input reply means queued
for the PTY, not processed by an application. These semantics stay the same across delivery methods.

See [the agent interface](automation.md) for commands and the v2 stream binding.
Run `./manage.py check agent-api` for retained Worp, daemon and private-workspace checks, including identical
in-process/Unix/TCP operation results and SSH-stdio forwarding through an isolated transport fixture.

Unary extensions retain existing operation payloads: 15 atomically pastes text followed by named keys;
16 waits for an explicit command completion in a specified workspace; 17 reads retained output since a
cursor or for a command ID. `worminald api help session` describes their bounded string/u32 layouts.
`Request` remains the transport-independent authority. Replies add stable failure `code`/nullable `hint`;
older peers can still use unchanged operations. Command IDs are u64 decimal strings on the wire.
