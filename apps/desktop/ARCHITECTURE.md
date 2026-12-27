# LowFly for Windows: architecture and contracts

LowFly is "Skydive for Windows": you talk, it sees the screen and drives the mouse and keyboard at once.
You bring your own API key and choose the provider. Primary language is pt-BR.

Product rules, in priority order:

1. **Fast.** Hear, act, confirm with the next frame. No planning ceremony, no verification rounds.
2. **Never gets stuck.** There is no "paused" state that needs a button. When the user moves the mouse, the
   hands wait and resume by themselves 0.9 s after the user stops.
3. **Asks almost never.** Closing windows, switching tabs, opening apps: just do it. Only sending messages,
   deleting for good and paying ask first (see "Risky actions").
4. **Every error says what to do next**, in Portuguese, with a button when there is one.

## Processes and windows

One Tauri 2 process. The Rust side is the hands and eyes; the TypeScript side is the session engine and the UI.

| Window label | Page | Purpose |
|---|---|---|
| `hud` | `hud.html` | Pill at the top of the primary monitor. Runs the engine, microphone and playback. Never takes focus except in typing mode. |
| `overlay` | `overlay.html` | Full-monitor, click-through, transparent. Edge glow, target ring, click ripple, action label. Only shown during a session with `glow` on. |
| `settings` | `settings.html` | Normal window, created on demand. Closing it hides it. |

- `hud` and `overlay` are excluded from capture, so the model never sees them.
- `hudPosition` (`left`, `center`, `right`) places the pill along the top edge. Left and right stop at 1/5 and
  4/5 of the free width, clear of the tabs and window buttons of a maximised window.
- The pill is always on top and the model does not know it is there. When a point the hands need is under it
  (`under_hud`), `hud_aside` moves it off the screen until that action ends.
- All windows must be created with the same browser arguments: WebView2 refuses to share a data folder otherwise.
- One instance only. A second start opens the settings, or toggles the session with `--toggle`.

## Layout

```
apps/desktop/
  src/shared/      types.ts (all contracts), bridge.ts (the only way to talk to Rust)
  src/engine/      session.ts (the live session), tools.ts (model tools -> Action), prompt.ts, audio.ts
                   gemini.ts, openai.ts (realtime sockets)
  src/engine/cascade/   any chat model: VAD + STT -> LLM with tools -> Windows voices
  src/providers/   catalog.ts (providers, models, prices), check.ts (test a key), errors.ts (failure -> pt-BR sentence)
  src/hud/  src/overlay/  src/settings/      mock.ts in hud and settings feeds the page in a plain browser
  crates/hands/    lowfly-hands: input, guard (physical input), windows, apps, system
  crates/eyes/     lowfly-eyes: capture, uia, ocr, resolve
  src-tauri/src/   act.rs (queue, risk rules, coordinates), run.rs (does one action), observe.rs, windows.rs,
                   net.rs (sockets, HTTP, keys), secrets.rs, config.rs, hotkey.rs, tray.rs, log.rs, paths.rs
  tests/           node --test; tests/live talks to real providers
```

Each crate under `crates/` is standalone (own `Cargo.lock` and `target/`, no workspace) so they build in parallel.
Pin `windows = "=0.62.2"`, edition 2024. No async runtime inside the two crates: plain blocking functions.
`src-tauri` builds without them with `--no-default-features` (feature `native` off); then `act` and `observe` fail
with a message.

## The session engine

`session.ts` owns the life cycle; a `Brain` (`types.ts`) hides one wire protocol. `createBrain` picks it from the
catalog: `mode: "realtime"` is `gemini.ts` for Gemini and `openai.ts` for the rest, `mode: "cascade"` is the cascade.

- Tool calls run one at a time. After each batch the model gets the results plus one fresh frame.
- `look` and `end_session` are handled in the session; every other tool becomes one `Action`.
- Every start and stop bumps `epoch`. Async work compares it and gives up when it is stale: keep doing that.
- `config-changed` restarts a running session only when provider, model, voice, endpoint, language, replies,
  instructions, microphone or transcription changed.
- Local voice detection only decides when to refresh the screen; the server (or the cascade VAD) decides turns.
- `usage.usd` is an estimate from the catalog prices, `null` when the price is unknown.

## Coordinates

Models speak **normalized 0..1000** on the last full frame they received (`x` to the right, `y` down). A zoomed
frame (`region`) does not change that. Rust speaks **physical virtual-desktop pixels** (per-monitor DPI aware v2).
`act.rs` converts, using the monitor of the last frame that was sent. Overlay events use logical px inside the
overlay window.

The text matters more than the point: `eyes::resolve` looks for the label with UI Automation and OCR at the same
time (900 ms budget) and uses the bare point only as the last resort (`source: "point"`).

## Tauri commands

All names are snake_case, arguments camelCase in JS. Errors are `string` in pt-BR, ready to show. Types are in
`types.ts`; `config.rs`, `act.rs` and `observe.rs` mirror them by hand, so change both sides.

```
config_get() -> AppConfig
config_set(patch: Partial<AppConfig>) -> AppConfig        maps (models, voices, endpoints) are replaced whole
secret_set(provider, key) / secret_delete(provider)
secret_status() -> Record<ProviderId, { present, hint }>  hint = last 4 characters, never the key

ws_open(url, headers, protocols, onEvent: Channel<WsEvent>) -> id
ws_send(id, text) / ws_close(id)
http_request(req: HttpRequest) -> HttpResponse
http_stream(req: HttpRequest, onChunk: Channel<HttpChunk>) -> id / http_cancel(id)

observe(opts: ObserveOptions) -> Frame                    JPEG base64 of the active monitor
act(action: Action) -> ActResult                          resolves, waits for the user, acts, waits to settle
act_cancel()                                              aborts running and queued acts, releases all inputs
read_screen(maxItems) -> ScreenItem[]
desktop_context() -> DesktopContext                       foreground window, open windows, monitors, local time

engine_state(phase, label)                                tray, overlay and guard follow the engine
hud_resize(width, height)                                 logical px, keeps the pill in its place
hud_typing(on)                                            makes the HUD focusable and focused, or gives focus back
open_settings(tab?)                                       modelo, voz, controle, aparencia, sobre (English aliases too)
open_external(url)                                        https, http, mailto, ms-settings
quit_app() / app_info() -> AppInfo                        hotkeyError is set when the shortcut could not be registered
log_line(level, message)
```

`act` never throws for a failed action: it returns `ok: false` with an English `detail` written for the model.

Events from Rust: `hotkey-toggle`, `escape` (Esc once), `panic-stop` (Esc twice within 0.7 s), `takeover` `{active}`,
`config-changed` (`AppConfig`), `secrets-changed` (`SecretStatus`), `settings-tab` (tab name), `overlay` (`OverlayEvent`).

## Keys and network

- Pages write `{{key:gemini}}` in a URL, header value or protocol. `net.rs` fills in the secret, only for the hosts
  allowed for that provider (`host_allowed`) or the endpoint the user typed for it.
- The key never goes back to a page and is removed from errors and logs. New provider: add its host there.
- Plain `http`/`ws` only works for local and private addresses.
- Keys are DPAPI blobs in `secrets.json`. On the first run `import_env_file` copies the keys of the older engine
  from `~/.config/lowfly/env`, and never again once `secrets.json` exists.

## Risky actions

`act.rs` decides, not the model. A left click on something named send, delete or pay, Enter in a messaging app and
Shift+Delete return `risk` without doing anything. The session then asks and calls `act` again with `approved: true`.

| `confirm` | send, delete | pay |
|---|---|---|
| `countdown` (default) | goes on after 3 s | needs a yes |
| `ask` | needs a yes | needs a yes |
| `never` | goes on at once | goes on at once |

Esc, the button or a spoken "não" cancels. A question nobody answers is dropped after 60 s.

## Hands

- Every event we send carries `input::MAGIC` in `dwExtraInfo`. Anything without it is the user, also events marked
  as injected (Parsec, RDP).
- `guard` watches for the user with low-level hooks: `GuardEvent::{UserActive, UserIdle, Escape, Panic}`. **The hooks
  exist only during a session** (`set_armed`), so nothing of ours sits in the input path of a game.
- `wait_user_idle` holds an action for up to 30 s while the user works, then the action fails and the model asks.
- `type_text` sends "\n" as Shift+Enter, because Enter sends in chat apps. Long texts are pasted.
- `apps::open` focuses the app when it is already open. The list comes from shell:AppsFolder plus Desktop and Start
  Menu shortcuts. `open_url` takes http, https, mailto, ms-settings and steam.
- Windows blocks input to windows that run as administrator: `HandsError::Elevated`.
- `Cancel` is checked inside every wait. Never sleep without it.

## Eyes

- `wait_settled` returns when under 2 % of the screen still moves, so a video does not hold an action.
- `focused` and `read_screen` never return the value of a password field.
- Captured pixels and text are never written to disk or logged.

## Files

`%APPDATA%\LowFly`: `config.json`, `secrets.json`, `logs\lowfly.log` (2 MB, then `lowfly.old.log`). A broken JSON file
is renamed to `.json.broken` and replaced; one bad field in `config.json` only resets that field.

## Test variables

| Variable | Effect |
|---|---|
| `LOWFLY_DATA_DIR` | Data folder instead of `%APPDATA%\LowFly`. Always set it when testing, so the real config is not touched. |
| `LOWFLY_DEBUG_PORT` | Opens the WebView2 debug port (Chrome DevTools protocol). |
| `LOWFLY_BROWSER_ARGS` | Extra Chromium arguments, e.g. a WAV file as the microphone. Needs `LOWFLY_DEBUG_PORT`. |
| `LOWFLY_CAPTURABLE` | Lets screenshots show the pill and the overlay. Needs `LOWFLY_DEBUG_PORT`. The model then sees them too. |

## Tests

```
npm run check            types
npm test                 engine, cascade, providers and the OpenAI protocol, no internet
npm run test:rust        shell; the crates have their own: cargo test --lib inside crates/hands and crates/eyes
```

The tools in `tests/live` use the real provider and **spend tokens**. Keys come from `~/.config/lowfly/env` or
`<PROVIDER>_API_KEY`; `net.ts` replaces the Rust bridge.

| Tool | What it does |
|---|---|
| `app.ts <exe> <dataDir> "command"...` | Drives the real app through the debug port. **Moves the real mouse.** |
| `gemini-probe.ts <world> <model> <screen> <text>` | One typed task on a fake PC: `<screen>.jpg` pictures plus the rules in `world.ts`. |
| `voice-probe.ts <world> <model> <screen> <wav>...` | The same with recorded speech, Gemini or GPT Realtime. |
| `bench.ts <world> [runs] [models]` | Speed and cost of the Gemini Live models, same commands for each. |
| `eval.ts <world> [out.json]` | Everyday pt-BR commands on the fake PC, each with a checker. `BUDGET` caps the cost in US$. |
| `raw.ts` | Checks the key and lists the Live models it can use. |

`tests/live/hands.ts <exe> <dataDir> <tempDir>` checks the real mouse and keyboard on a page of its own, without a
model or tokens. It takes the mouse for about 30 seconds.

`cargo run --example eyes_demo -- find "Biblioteca"` in `crates/eyes` only reads the screen. `hands_demo` in
`crates/hands` has read-only commands, plus `open` and `selftest`, which act for real.
