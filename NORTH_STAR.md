# North Star

Worminal becomes a distributed agentic operating system that feels present everywhere.

The user and their agents live in one workspace, not on one machine. Physical computers are appendages of that
workspace: attached, detached, and used the way a traditional OS uses a printer, a disk or a GPU. Nobody goes
to a machine; the system brings the machine's capabilities to wherever work is happening.

## What that means

**The daemon is the machine.** Each Worminal daemon is one logical machine. Two independent daemons
on one physical host are two Worminal machines.

- **One system, many bodies.** Tabs, shells, files, browsers and agents belong to the workspace. Which machine
  runs them is a placement decision the system can make, show and change, not an identity the user tracks.
- **Machines are resources.** A computer is enumerated, attached, granted, scheduled, monitored and released like
  a device. It has capabilities (CPU, GPU, storage, display, network position, installed tools), health and
  ownership. Losing one degrades the system; it does not break it.
- **Present everywhere.** Any screen or terminal is a window into the same workspace with the same state, input
  and shortcuts. Moving between devices continues work instead of reopening it.
- **Agents are first-class users.** Every capability a person can reach through a window, an agent can reach
  through a stable, self-describing, authorized interface, and the reverse.
- **Trust is the substrate.** Identity, authorization and delivery guarantees live in the system's own protocol,
  so transports are interchangeable byte pipes and any device can join without becoming a special case.

## How to use it

Every change must move Worminal toward this, or protect what already moves it there. When choosing between
designs, prefer the one that makes location less visible, makes a machine more like a managed resource, or makes
the agent interface more complete. Do not trade away terminal correctness, latency, resource ceilings or trust to
get there faster: an OS that is everywhere but unreliable is nowhere.
