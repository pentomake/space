# Whale startup persistence

## Failure and correction

The desktop bridge's pinned implementation uses two Tokio workers. The old
epoch-2 local doc sink exports and synchronously writes the entire snapshot for each row.
A second store caller waits on the same `std::sync::Mutex<Connection>`, so both
workers can be unavailable to timers and updater requests. A 21 MB
document exceeds the old 16 MiB checkpoint limit.

- A per-chat bounded wake queue coalesces changes on a one-second timer.
  Checkpoint boundaries bypass the timer. The cursor is captured
  before export; snapshot, cursor and a verification marker commit atomically.
  Failed writes remain dirty and retry, including when no more edits arrive.
- Snapshot jobs await a shared asynchronous gate, then export/write on the
  blocking pool. Remaining synchronous store APIs use `block_in_place` around
  the entire mutex wait and operation on multithread runtimes, allowing Tokio
  to hand their worker cores to other tasks. This preserves existing synchronous
  commit-before-send APIs. Current-thread runtimes retain synchronous behavior;
  production desktop and headless runtimes are multithreaded.
- Desktop owns a default-sized runtime and gives its handle to `gpui_tokio`.
  Large transcript/tail materialization and checkpoint preparation also run on
  the blocking pool.
- Verified snapshot cursors skip legacy amnesty. Old snapshots still receive
  one repair; missing causal dependencies still invoke
  recovery. The verification flag is an append-only SQLite migration, defaults
  false for old data, and is invalidated by legacy snapshot/cursor writes.
  One repair per legacy snapshot: a document's persister
  counts as verified from its first verified write, so a chat opened cold
  keeps its cursor instead of rewinding to the checkpoint.
- Checkpoints accept up to 32 MiB. This fits the reported whale; it does not
  eliminate document growth indefinitely.
- Updater connections time out after 15 seconds and stalled reads after 30
  seconds. There is no total download deadline: ongoing downloads can finish
  on slow connections.
- Shutdown flushes open documents. An abrupt kill may leave the snapshot behind RAM.

## Evidence (Linux, debug builds, 2026-09-18)

The private snapshot was read from a copy into a temporary store. No transcript
content or snapshot is committed. This is not a new-build test on work-laptop.

| Check | Result |
| --- | --- |
| Both workers contend on a connection held for 600 ms | Timer progress in under 300 ms |
| Same contention test with runtime handoff temporarily disabled | Fails: `SQLite contenders monopolized both runtime workers` |
| 1,000-row coalescing test | Zero immediate writes, one debounced write; urgent and shutdown flushes persist cursor |
| Concurrent cursor advance during export | First write keeps the pre-export cursor; next flush advances it |

The whale stress test applies metadata changes at the observed cadence and
exports the real snapshot. The separate contention test exercises timer progress
under connection contention.

Regression suites passed: 1,077 UI tests (including animation/history behavior),
199 engine unit tests, 19 engine integration tests (profiles, restart, subagents),
14 RPC unit tests, 8 updater tests. Fixture-dependent tests remain ignored by
default.

## Reproduction

```sh
cargo test -p space-sync -p space-rpc
cargo test -p space-engine --lib --test restart_resume --test misc
cargo test -p space-update
cargo test -p space-ui --lib -- --test-threads=1
```

## Rollout

Persistence/runtime changes require updated desktop/host binaries. No production
deployment or work-laptop launch is claimed by these local results. Historical
tool-animation suppression is retained; the existing UI history/replay tests pass.
