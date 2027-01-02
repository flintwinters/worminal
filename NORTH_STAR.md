# North Star

**One machine, present everywhere, built from decentralized compute.**

Worminal aims to give people and agents a single system image. From any screen, they can continue
the same work and draw on the combined capabilities of independent machines. The workspace should
survive the loss of any one machine, including the one from which the work began.

## What that means

**The daemon is the logical machine.** Two independent daemons on one host are two logical machines.
Each owns its local state, lifecycle and recovery. Attaching to a peer gives access to its work
while ownership stays with that peer. The shared workspace emerges from cooperation among these
machines without requiring a central authority.

- **Work has a stable identity.** Each running tab, shell, browser or agent has one owner.
  People and agents can inspect where work runs. Changing screens leaves ownership intact.
- **Placement follows the work.** The system can choose a machine with the right tools, capacity
  and access. Users can inspect and change that choice.
- **Failures stay local.** If a machine disappears, identify the work that depends on it, keep
  independent work available and reconcile state when the machine returns.
- **Agents are first-class users.** People and agents share the same capabilities through windows
  and a stable, self-describing, authorized interface.
- **Trust travels with the workspace.** Worp defines identity, authorization and delivery guarantees
  so the same rules hold across interchangeable transports.

## Resource allocation

- **Resources** are the capabilities of participating machines, including compute, storage, displays,
  network access and installed tools.
- **Supply** is the portion each machine makes available to the workspace.
- **Demand** describes what a task needs to run.
- **Allocation** commits available supply to a task.

A desktop might have sixteen cores, offer four to the workspace and commit two to a build.
The build can request two cores and a compiler without naming the desktop.

## How to use it

Every change should bring this system closer or protect what already works. Favor designs that let
people and agents do more without tracking machine boundaries. Preserve terminal correctness,
latency, resource ceilings and trust.
