# Faster frames with less memory

Make busy terminals cheaper as the workspace grows. Start with the local daemon so shell,
SSH and browser costs stay separate. Keep scrollback, viewport fidelity and delivery guarantees intact.

1. Establish a repeatable baseline. Run `python3 manage.py measure daemon --label before --trials 7`.
   Trace the measured path through row extraction, encoding and queueing. If the benchmark skips
   extraction, extend the measurement tooling with a separate end-to-end workload outside the
   reviewed budget fixtures. Exercise one dirty row and full redraws at 100×40 with identical output.
   Record CPU per frame and peak live bytes for the affected path, or private daemon memory from
   Linux smaps_rollup at fixed phases after warmup, during bursts and after idle. Distinguish
   allocation traffic from resident savings. Keep instrumentation out of production.
2. Follow ownership from Engine::read_rows through its callers. Where rows are immediately copied
   or encoded, try consuming one row at a time with reusable storage. Keep owned rows where they
   outlive extraction. Avoid retaining a second grid per tab. If this path is cold, use the baseline
   to choose the largest measured duplication instead. Change one cost at a time.
3. Compare identical release workloads on the same host over seven trials. Aim for a repeatable
   reduction in both median CPU and peak memory, with no material sparse-update regression.
   Discard changes within noise or that shift costs to idle tabs. Report scope, raw results and
   remaining limitations. Never loosen reviewed ceilings.
4. Verify full and dirty output equivalence, resize, unchanged rows and failure before dirty state
   is cleared. Use existing suites through `python3 manage.py check engine`, `check frontend`
   and `check perf`. Run `measure frame` if presentation changes. Use private runtimes only.
