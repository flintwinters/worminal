# North Star

Worminal becomes a distributed agentic operating system that feels present everywhere.

Users and agents can reach their work from any screen. The system brings the capabilities of attached
machines to wherever work is happening.

## What that means

**The workspace is the daemon is the logical machine.** Two independent daemons on one physical host
are two workspaces. The daemon is the sole authority for all workspace state, including its lifecycle,
changes and recovery. Clients render views, send requests and keep their own presentation state.
Attaching another machine gives access to its state while ownership stays with that machine.

- **One system, many machines.** The system can make, show and change placement decisions.
  Each running tab, shell, browser or agent has one owning workspace.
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
