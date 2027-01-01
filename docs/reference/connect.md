# Connect and the web client

Settings → Connect turns this computer into a small web server on the local
network. A phone or another computer opens `http://space.local:<port>` in a
browser, pairs once with an Allow on the desktop, and from then on reads chats
and messages agents. Everything stays on the LAN: no Space server is involved,
and audio, files and messages never leave the network.

## Where it lives

| Part | Code |
| --- | --- |
| Service, settings file, devices, pairing, status, traffic, mDNS | `crates/engine/src/connect.rs` |
| LAN HTTP + WebSocket listener and filtering RPC | `crates/engine/src/bridge.rs` |
| Static web client and first-paint shell | `crates/engine/src/web.rs`, `crates/engine/src/web/` |
| Settings → Connect page | `crates/ui/src/settings/connect.rs` |

## Service and address

The service settings live in `connect-settings.json` in the app data directory
(`enabled`, `port` and the paired devices). Turning Web access on starts a
listener on the LAN and advertises it over mDNS as
`_spaceconnect._tcp.local.`.

- The port is picked once from 4000–9999 (every value is four digits), then
  persisted. A busy port scans forward a few slots inside the range, so the
  address shown in Settings is always the one actually bound.
- The mDNS hostname is `space.local` when free; otherwise `space-2.local` …
  `space-9.local`, then `space-<first four device-id chars>.local`. Each
  candidate is probed so two Space machines on one network never answer for the
  same name.
- If mDNS cannot register, the page says so instead of showing an address that
  does not resolve.
- The bridge is plain HTTP on the LAN (no TLS). The pairing cookie, not the
  transport, is what gates access to chats.

## Pairing and devices

There is no shared secret to type. A browser opening the address asks to
connect, and the person at the computer allows or denies it on the Connect page.

- A request shows up as an Allow/Deny card (with a chime). At most 16 wait at
  once; requests expire after 10 minutes, and a decision stays fetchable for 2
  minutes so the phone's poll can pick it up.
- Per-IP throttling treats each request like a failed attempt: five in a row
  lock that IP out for 60 seconds.
- An allowed device receives the `space_connect` cookie: `HttpOnly`,
  `SameSite=Lax`, 400 days, refreshed on every app open or reconnect. Its
  session stays until removed from Settings; there is no idle expiry.
- The device is labeled from its User-Agent (Android model, iPhone/iPad,
  desktop OS) and classified as phone or computer for its icon. The label can
  be renamed up to `DEVICE_NAME_MAX` (50) characters.
- **Disconnect** closes the device's live connections but keeps it paired.
  **Remove** revokes the session, persists the removal and closes it too.

## What a browser may ask the engine

`bridge.rs` wraps the engine RPC in a filtering `RpcService`. Anything not named
in its routing table is denied before reaching the engine.

Read-only calls forwarded verbatim: `WatchChats`, `WatchSpaces`,
`WatchSessions`, `WatchDocMessages`, `WatchQueue`, `ListHarnesses`,
`EngineInfo`, `ListModels` and `ReadChatImageChunk`.

Narrow intents the bridge translates into full engine calls it constructs
itself:

| Web method | What the engine does |
| --- | --- |
| `SendMessage` | Runs the chat's own configuration, or queues when a run is live. |
| `Interrupt` | Queues an interrupt command for the chat. |
| `CreateChat` | Creates a chat after validating the requested harness/model/reasoning against what this device offers. |
| `SetChatModel` | Validates and writes the chat configuration. |
| `MarkSeen` | Marks the chat seen. |
| `ReportLatency` | Feeds the ping figure on the Connect card. |
| `ComposerDefaults` | Returns what a new desktop chat would start with. |

Attachment bytes upload through `UploadChunk` with a validated upload id and at
most the desktop's own 680,000 base64 characters per chunk. A sent message names
attachments by upload identity (`uploadId` and file name), never by path: the
bridge writes the engine's `pending://` references into the message text and
the engine delivers the bytes from its own uploads directory.

Every chat-targeted call resolves the chat first: it must exist, be unarchived
and be hosted on this device. A harness must be known and enabled here. The
browser never supplies cwd, sandbox, access mode, environment or attachment
paths - the engine stamps those from the chat row. One message is capped at
100 KB, one WebSocket frame at 2 MB, and the listener serves at most 256
connections at once.

## The web client

`crates/engine/src/web/` holds the client: `index.html`, `app.js`, `rpc.js`,
`transcript.js`, `util.js`, `theme.js`, `style.css`, and icons.
In a release the files are embedded in the binary; while developing,
`SPACE_WEB_DIR` points the bridge at the source directory so an edit only needs
a browser reload.

- The first paint is server-rendered with the computer's name and this
  browser's pairing state, so nothing flips after paint.
- CSP is strict: `script-src 'self'`, `style-src 'self'`, no inline script.
  `/theme.css` carries the app's accent as a same-origin stylesheet.
- The client is a pairing gate → chat list → transcript with streaming →
  composer and model picker → queue and interrupt → reconnect/unpair. All
  dynamic DOM is built with `createElement` and `textContent`, never
  `innerHTML`.

## The Settings page

The Connect page polls the engine once a second while open and shows:

- the Web access switch;
- the QR code and copyable address (refresh regenerates the code, copy puts the
  address on the clipboard) plus ping, download, upload, device count and
  uptime;
- waiting pairing requests with Deny/Allow;
- one row per paired device: kind icon, name, IP, paired date and either
  "connected now" or the last-seen time, with rename, disconnect and remove.

## Validation

- `crates/engine/src/web.rs` tests that every shipped asset is embedded and
  served with its MIME type.
- `crates/engine/tests/bridge.rs` covers the bridge's routing and the
  browser-facing flows against a mock engine.
- Pairing, device and settings-file behavior live in `connect.rs` tests.
- A headless-Chrome smoke run drives the real client against a mock bridge
  (pairing, transcript streaming, composer, queue, picker, interrupt); it is a
  development aid, not part of the offline test suite.
