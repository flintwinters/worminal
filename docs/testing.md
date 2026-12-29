# Testing

Build, test, install and runtime preparation are indexed in [development.md](development.md) and
`./manage.py --help`. Tests exercise the current application; historical records live under [history](history/).

## Terminal heap retention

On glibc 2.33 and newer, `./manage.py check engine` compares anonymous PSS after ten resize cycles with a
fixed-size control before trimming. It permits at most 2 MiB of extra resident memory across six terminals.
The raw samples are saved in `build/checks/resize-retention.json`.

Run `./manage.py measure heap` on glibc with the [profiling dependencies](development.md#live-heap-profiles).
Separate release test processes exercise six terminal engines and one frame output queue. The glibc controls
keep the dimensions fixed or omit history. Two jemalloc runs isolate the cost of sampling. Only the private
glibc tests request page release, first with the engines live and then after closing them.

JSON sizes are bytes. Compare anonymous PSS with allocator totals at each phase. Free space may share pages
with live objects or already have been returned to Linux. The jemalloc large allocation count tracks its
smallest large size class, which also backs [sampled small allocations][promotion].
These trials exclude the GUI, PTY children and network connections.

[promotion]: https://github.com/jemalloc/jemalloc/blob/5.3.0/src/jemalloc.c#L2294-L2314

## Performance ceilings

`python3 manage.py measure idle --label NAME` samples idle private Xvfb workspaces with 1, 10 and 30
local terminals. Use `--shell` for interactive `/bin/sh`, `--tabs N` to choose sizes, and `--seconds N`
to lengthen each interval. Add `--activity` to replace the visible command with a dense screen whose title
and first and last rows change about 20 times per second. Use `--titles` instead for 30 title changes per
second without screen damage. The retained JSON in `build/checks` separates process CPU, main-thread context
switches and RSS/PSS snapshots. CPU uses Linux clock ticks; short samples can round to zero. It excludes
browser, SSH, the display server and physical presentation; memory snapshots are not peaks.

`python3 manage.py measure catalog` observes the running local workspace for five seconds with a passive
subscription. It reports aggregate traffic and changes to tab fields, excluding palette and host details.
It neither claims a terminal nor stores tab contents.

`./manage.py check perf` runs the existing warmed release daemon CPU and deterministic network workloads,
then fails if any median exceeds its fixed maximum in `tools/perf_limits.json`. It also runs in the native
phase of full `check` and `check headless`, and before every `check python` run, including filtered selections.
Each entrypoint runs the gate once before Python workers start. Reports and raw samples remain in
`build/checks/daemon-perf-check.json`,
`network-perf-check.json` and `perf-check.json`, including failed budget results. These fixed filenames are
replaced on the next run; preserve them before another run when investigating a regression.

CPU ceilings use thread CPU time per operation, not build/test wall time. The queue and catalog ceilings retain
initial machine-variation headroom; the full-frame ceiling has been tightened through measured optimizations.
Historical baseline observations may exceed a newly tightened ceiling; they are evidence, not acceptance limits. Network
ceilings equal the three-trial deterministic baseline: traffic, peak queue size, modeled frame age and tail drain
time. Frame count is informational because fewer frames alone does not prove better performance. Neither suite
measures GUI, real SSH latency or physical presentation.

Limits never update automatically. Investigate failures before changing a ceiling. To review a deliberate change,
run `measure daemon --label NAME --trials 7` and `measure network --label NAME --trials 3`, inspect their retained samples,
then explicitly edit the baseline values, maxima and workload hashes with an explanation in the commit. Workload
hash or unit changes, missing/invalid samples and new metrics without a budget decision fail closed. Use
`check perf --limits PATH` for a reviewed machine-specific policy; ordinary checks always use the checked-in file.

## Atomic GUI updates

`./manage.py check window-updates` owns the private-display handoff regressions; `--match PATTERN` selects
one case. It uses the same ownership-correct verification runtime and worker retirement as master startup checks.
A gated native candidate deterministically exercises edits after the provisional snapshot; a private browser ABI
shim exercises close/geometry requests while the cookie/profile commit is in progress. Logs remain in the check
runtime and all private owners are awaited before that runtime is released.

## Master tab commands

`./manage.py check master-tabs` checks native master close/detach commands on private displays. It covers
multiple windows and hosts, terminal termination, browser records, preserved detached shells and invalid requests.
Closes use fixture daemons and never target real SSH hosts or desktop windows.

## Master connection history

`./manage.py check master-history` runs kernel lease/storage checks and private native peer/bridge
regressions for `worminald --list-masters`. It covers catalog confirmation, multiple simultaneous views, crash
cleanup, history persistence, scope isolation and passive empty/error/help replies. It uses project-local
verification storage and mock SSH, without a desktop or live remote device.

## Python check workers

The full check command builds shared artifacts and runs native checks first:

```sh
./manage.py check
```

Only reviewed independent Python modules overlap. Each module runs in its own process; cases within a module
remain serial. Shared build checks, unreviewed modules and standalone GUI suites remain serial. The
reviewed set includes private daemon handoff/upgrade checks and private-display window replacement checks, whose
socket scopes, copied binaries and process cleanup are independent. Adding a test module does not automatically
make it parallel. Resource ownership must be reviewed before adding it to `tools/test_runner.py::INDEPENDENT`.

For iteration against existing build artifacts:

```sh
./manage.py check python --jobs 2 --module test_upgrade --module test_window_replacement
./manage.py check python --jobs 2 --module test_theme --module test_http_fixture
./manage.py check python --jobs 2 --match retained
```

Use `./manage.py check app --match external_file_drop` for the real cross-application file-drop
regression on a private X11 display. `--match` accepts a unittest name pattern for other application checks too.

`--module` can be repeated and takes a top-level module name without `.py`. `--match` retains unittest's `-k`
semantics. Without `--module`, discovery still covers all tests, including unreviewed/nested modules in the serial
tail. After the performance gate passes, every selected case remains scheduled; worker failures propagate after other
scheduled tests finish. Reviewed parallel modules have a 180-second worker timeout; a timed-out worker and its
explicitly tagged private fixtures are retired, with a failed result and preserved logs. The serial tail retains
its existing test timeouts. Python checks use existing application artifacts and do not install dependencies.
Use the full `check` command first, or the relevant project build command. The performance gate builds its own
release benchmark prerequisites.

Workers remove inherited desktop display/session-bus variables, use local GIO, and receive separate project-local
XDG state/cache/data/runtime and diagnostic directories. Tests that need graphics create their private Xvfb/Wayland
displays. Workers never share an installed GUI owner or default user workspace. Logs and a JSON summary are retained
under `build/checks/python-tests-*/`; failures are replayed without mixing simultaneous process output.

The default worker count is `floor(available CPUs / 2) + 1`. CPU affinity determines availability where supported;
portable CPU-count APIs provide the fallback, with one CPU assumed if unavailable. Thus 1, 2 and 12 available CPUs
select 1, 2 and 7 workers. Explicit `--jobs N` overrides this formula; `--jobs 1` disables parallelism. Any positive
worker count is accepted, and concurrency is also limited by the number of eligible modules.
Short CPU-heavy suites can become slower because of process startup and CPU contention. Compare the same
selected tests on the target machine. Native compilation is not duplicated across workers. Parallel mode does not
shorten timeout assertions or skip cleanup/coverage to manufacture a speedup.

A representative Cinnamon run (12 exposed CPUs) passed the same 34 upgrade/handoff/window tests in
30.32s with one worker and 17.65s with two workers, about 42% less wall time. This is a selected-suite measurement,
not a claim about the full check command. The short-suite sample on the two-CPU assistant host was slower in
parallel; use `--jobs 1` when that suits the selected checks better.
