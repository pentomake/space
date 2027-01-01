# Parity checklist

Status of the native rewrite against `docs/research/feature-inventory.md`
(§1–§5, §8). Legend: **done** (implemented and tested), **partial** (core in
place, listed gaps), **deferred** (intentionally not built yet).

## §1 Desktop app

| Item | Status | Notes |
| --- | --- | --- |
| 1.1 Window shell | partial | gpui window with the light/dark theme system, frameless-inset traffic-light chrome on macOS, client-side decorations on Linux, external links via OS browser, single-instance data-dir lock (`InstanceLock`). Deferred: macOS packaging execution (config in `dist/` only, needs a Mac), dev-vs-packaged port split (env vars instead). |
| 1.2 App phases | done | app with crossfade; boot splash with fade-out cap (`ui/src/shell.rs`). |
| 1.3 Shell layout | done | Collapsible drag-resizable sidebar (242–400), right Changes pane (360 min, 52% cap), header variants, widths persisted to `ui-settings.json`. |
| 1.4 Keyboard shortcuts | done | Customizable keymap, click-to-record with conflict detection, per-row reset, rows grouped into Panels / Sessions / Jump cards (`ui/src/settings/shortcuts.rs`); persisted with UI settings. Session/tab stepping is Ctrl+Tab / Ctrl+Shift+Tab over the focused pane (session list in main panes, right-pane surface tabs there; rebindable) rather than the original's Shift+Up/Down. Thread jumps are Mod+1–9 over the same list with hold-modifier key-cap hints (t3code `THREAD_JUMP_KEYBINDING_COMMANDS`), and Mod+Shift+A archives the open session. |
| 1.5 Routes | partial | Native navigation instead of URL routes; agents / shortcuts / archived / profile settings pages exist. |
| 1.6 Sidebar | done | New session, grouped-by-project or flat, status dots (staleness-checked), row context menu (rename/archive/delete), resort glide. |
| 1.7 Composer | done | Send/Steer/Stop morph, compact↔expanded flip, per-chat drafts, optimistic echo with failure return-to-draft, QuestionPanel (paged, auto-advance, number keys), all four pickers (harness/model, traits, repo with folder browser + clone/create, branch with worktree toggle), image attachments (paste/drop/picker → strip → chunked upload → `withAttachments` refs in prompt text + inline image blocks for the Claude harness; per-chat stash, failure hand-back, lightbox — `ui/src/attachments.rs`). |
| 1.8 Transcript | done | Doc-projection source, virtualized, markdown + syntax highlight, tool folding (ToolGroup/ToolChip), input/error chips, stick-to-bottom band, MessageRail minimap (hover preview, hidden < 48rem), user-bubble attachment thumbnails (112×80, local read-back, 2s→15s retry ladder, seeded cache, click-to-expand lightbox). Generated assistant images use structured doc parts, the same attachment cache/retry/lightbox, and bounded raster decoding. |
| 1.9 Accounts settings | done | Provider cards, usage meters with 80/95% thresholds + reset time, Switch/Forget, paste-code and browser-poll add flows. |
| 1.10 Terminal panel | done | Session-scoped tabs, drag-reorder, middle-click close, height drag, replay-then-tail streams, immediate ordered input, ANSI emulator (`ui/src/terminal/`). |
| 1.11 Changes viewer | done | Patch → file/hunk/line rows, per-file collapse, ±gutters, time-sliced highlighting, preparing/clean/error states, checkout_id → cwd resolution. |
| 1.12 Motion catalog | done | Motion kit (cubic-bezier curves, fade-in/quick, splash-out, pulse/gradient spinners, menu/dialog-in, resort glide) with a reduce-motion switch that follows the OS setting or a user override. |
| 1.13 State & connection | done | All subscriptions (WatchChats/Sessions/CheckoutDiffs, per-chat WatchDocMessages). |

## §2 Control plane

| Item | Status | Notes |
| --- | --- | --- |
| ListHarnesses / ListModels | done | Local IPC. |
| Run/Subscribe/Interrupt/Steer/RespondInput RPCs | done (changed shape) | Deliberate redesign: these ride the durable doc command queue (`QueueCommand {run|steer|interrupt|respondInput}`) instead of direct RPCs — same capability, offline-tolerant. |
| Repos/folders/worktrees RPCs | done | All eight methods, local IPC. |
| Uploads / ReadAttachmentChunk | done | Chunked staging → durable file; path-jailed reads; attachments live only in the local profile. |
| Terminals RPCs | done | Open/Subscribe/Write/Resize/Close. |
| Agent-account RPCs | done | Full login/activate/forget/poll surface. |
| LocalDevice | done | Local identity probe; IPC-only. |
| DataRpc watches + QueueCommand | done | — |
| Mutate ops | done | createChat/renameChat/setChatArchived/deleteChat/setChatConfig/markChatSeen (plus sidebar-pin changes); markChatSeen writes the synced `lastSeenAt` marker, so unseen badges clear across devices. |
| Wire types | done | `space-proto`: AgentEvent, ToolCall kinds, models/options, entities. |

## §3 Backend engine

| Item | Status | Notes |
| --- | --- | --- |
| 3.1 Lifecycle | partial | Stale-session recovery, host-only doc executor with steer→new-turn fallback, single-instance data-dir lock. CLI auth decoupled from the daemon: `space login`/`logout`/`status` work on the persisted session and exit; headless TTY sign-in remains, and off-TTY (systemd/launchd) headless fails fast with "run `space login` first"; `space daemon install/start/stop/restart/status/uninstall` manages launchd / systemd `--user` units (install-time PATH captured into the unit for harness CLIs). Gaps: login-shell PATH capture for the headed app, crash shield, parent-PID watchdog. |
| 3.2 Sessions engine | done | Run journal on disk with crash recovery (aborted stamps, auto-resume budget), steering mailbox at step boundaries, doc hooks at boundaries, streamed part folding at STREAM_COMMIT_MS, persistent sessions with an idle reaper (30 min, held off by voice calls and background work). The original's 10-min stall watchdog is intentionally not ported: agents may legitimately be quiet, a live child is the working signal, and every dying path carries its own error. |
| 3.3 Session-docs host | done | docs.sqlite snapshots + processed-command ledger, mark-BEFORE-execute, local doc handle per open chat, diff sidecar publish. Gap (minor): no boot-time warm-open of recent chats (14d/30). |
| 3.4 Terminals | done | PTYs, 1MB bounded replay + `afterSeq` resume, 32 max, exited 30-min TTL, live shells survive detach. |
| 3.5 Repos/diffs | done | list/add/clone/create, branches, worktrees, checkout identity; CheckoutDiffSync (fs watchers + repair pass, name-status+numstat+patch incl. untracked, 3MiB cap, sha256, sidecar publish); chat.branch upkeep from HEAD watch; folder listing with timeout. |
| 3.7 Auth / uploads / accounts | done | Auth-code + loopback and paste-code flows, refresh persistence (0600), dev mode; chunked uploads; claude/codex credential swap with usage probes and OAuth flows. |

## §4 Harness

| Item | Status | Notes |
| --- | --- | --- |
| Claude Code adapter | done | stream-json, model discovery/effort ladders, AskUserQuestion → requestInput, steering via persistent input, init dedup, subagent filtering. **Live-verified against the real `claude` CLI**: doc-queued run → host executor → subprocess → streamed reply landed complete in the doc. |
| Codex adapter | done | `codex app-server` JSON-RPC (thread/start/resume, sandbox policy); `imageGeneration` lifecycle and inline generated images from `savedPath` (PNG/JPEG/WebP/GIF, 24 MiB), imported atomically into profile uploads. Inline `result` and SVG are deliberately unsupported. `imageView` (`view_image`) reads as a file read: the chip opens the file and previews it under the tool-preview jail. |
| Cursor (SDK) | done | Native `CursorHarness` over the pinned `@cursor/sdk` through a Space-owned Node shim (JSONL over stdio), step-boundary steering, no effort ladder (effort rides the model id). An exclusive store lease serializes each agent store, and a receipt bridges unstarted history after an interrupted startup. Subagent traffic is tagged from the SDK's nested task updates. |
| Devin (ACP) | done | Shared `AcpHarness` spec; `devin acp` (Cognition's native ACP server), turn-boundary steering, no effort ladder (effort rides the advertised model ids). Unattended mode via the `bypass` mode value. Subagent lifecycle and nested transcripts ride Devin's `cognition.ai/subagentSupport` extension. **Live-verified against the real `devin` CLI**: model discovery (193 rows), an edit + `cargo test` turn settled on the truthful `end_turn`, `run_subagent` rendered as a link chip with a nested child transcript, stop → `session/cancel` → `stopReason: cancelled`, and `session/load` resume. |
| Grok (ACP) | done | Shared `AcpHarness` spec; `grok agent stdio`, turn-boundary steering. |
| Hermes (ACP) | done | Shared `AcpHarness` spec; `hermes acp` (Nous Research's native ACP server), turn-boundary steering, no effort ladder yet. |
| Pi (RPC) | done | Native `PiHarness` (Pi ≥0.85.1), step-boundary steering, native/legacy session resume, per-model thinking levels including off, extension dialogs and Space MCP delegation. See [Pi integration](pi.md). |
| Mock harness | done | Scripted event replay; powers tests + the e2e smoke. |

## §5 Session doc schema

| Item | Status | Notes |
| --- | --- | --- |
| Containers (meta/messages/commands), LoroText bodies | done | Shape-compatible with TS `packages/session-doc`; `tokens` dropped per §8. |
| Command rules (append-only, host outcome writer, evaluateCommand) | done | Processed-ledger dedupe, TTL, supersede rules. |
| Continuation splitting / joining (MSG_INLINE_MAX 256KB) | done | `split at part boundaries`, `root#cN`, render-time join. |
| Render-parts privacy policy | done | WriteFile content / Edit bodies / etc. stripped; full inputs only in the host journal. |
| Sidecars (tail, diff) + constants | done | — |

## §8 Exclusions

| Item | Status | Notes |
| --- | --- | --- |
| Token-usage display | changed | The original's WatchUsage / profile heatmap were excluded in M1, but the native build now keeps a device-local ledger (`UsageStore` in `usage.sqlite3`, never synced) shown on the Profile page through `WatchUsageSummary`. The doc `tokens` field remains dropped and `Usage` stays a harness passthrough. Rate-limit meters are unchanged. |

## Deferred (cross-cutting)

- **E2EE** — transport is TLS with local bearer tokens; end-to-end encryption of doc
  contents not designed.
- **macOS packaging execution** — config + steps in `dist/` only (needs a Mac).
- **Engine hardening**: parent-PID watchdog, crash shield, boot warm-open of
  recent chats. (The single-instance lock and the idle reaper now exist; the
  stall watchdog is intentionally not ported.)

## Summary

Table rows above: **39 done · 3 partial · 1 changed**, plus the cross-cutting
deferrals (E2EE, macOS packaging execution, engine hardening) — the last
overlaps the named gaps in the partial rows. The changed row is the
token-usage display, deliberately reversed for a device-local ledger.
