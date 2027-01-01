# Replay and render fixtures

Deterministic inputs for the profiling and rendering checks described in
`docs/`. None of them calls a model provider: `scripts/replay-claude.py` replays
the JSONL streams through the real Claude adapter, engine and RPC.

| Fixture | Used by | What it is |
| --- | --- | --- |
| `resource-stream.jsonl` | The resource/runway profiling replays (`scripts/resource-profile.mjs`, `scripts/replay-claude.py`) | The long captured reply: an 80-section Rust ownership tutorial, 52,624 combined text/reasoning bytes, replayed at a 40 ms delta delay by default. |
| `runway-short-stream.jsonl` | The short-runway profiling replay | A short synthetic reply (24-character chunks) small enough to retain its scroll runway; run with `SPACE_REPLAY_DELAY_MS=400`. |
| `transcript-selection-stream.jsonl` | `docs/transcript-selection-regressions.md` | A turn long enough to overflow the viewport, for selection-drag and Show more/less checks at 1200 ms per delta. |
| `markdown-preview/*.mmd` | `docs/markdown-preview.md` | Six Mermaid sources (`flowchart`, `sequence`, `class`, `state`, `er`, `gantt`) rendered by the preview's Mermaid corpus tests. |

Typical use (see each document for the full command):

```sh
CLAUDE_CODE_EXECUTABLE="$PWD/scripts/replay-claude.py" \
  SPACE_REPLAY_JOURNAL="$PWD/scripts/fixtures/resource-stream.jsonl" \
  node scripts/resource-profile.mjs /path/to/space /tmp/fresh-run claude-code
```

`SPACE_REPLAY_DELAY_MS`, `SPACE_REPLAY_REPEAT` and `SPACE_PROFILE_*` tune the
replay; the documents above record the exact settings behind every measurement.
