# Avaliação de Projetos Open-Source para Fork (`lowfly` — Skydive no Windows sob Licença MIT)

> Registro histórico de 20/12/2026. O DeskDive virou o motor em `apps/lowfly`. Depois disso, `apps/desktop` deixou de ser o protótipo TENET e passou a ser o aplicativo LowFly atual.

Data da auditoria em código-fonte: **20/12/2026**.

## Objetivo e critérios obrigatórios

Este levantamento avaliou diretamente o código-fonte (não apenas `README.md`) dos principais projetos open-source publicados até **20/12/2026** para escolher a melhor base de fork do **lowfly** atendendo a cinco exigências do projeto:

1. **Licença MIT** compatível na raiz (`LICENSE` MIT já adotada no `lowfly`).
2. **Suporte real ao Windows** (captura de tela, injeção de mouse/teclado, detecção de tomada de controle físico e overlay/UI sem depender exclusivamente de macOS).
3. **Controle por voz** no Windows (captura de microfone, STT local ou realtime e suporte a interrupção/*barge-in*).
4. **Qualquer modelo:** chaves de **API** (OpenAI, Gemini, Anthropic, OpenRouter etc.) **e modelos locais** (Ollama, `llama.cpp`, vLLM, LM Studio).
5. **Segurança e previsibilidade:** `dry-run`, confirmação explícita, parada de emergência (`Esc`) e rastreamento contra loops/takeover.

---

## Quadro comparativo geral (11 repositórios auditados em código)

| Projeto | Licença verificada | Stars (20/12/2026) | Stack | Windows real (Captura / Input / Overlay / UIA) | Voz no Windows | APIs + Modelos locais | Veredito para fork MIT |
|---|---|---|---|---|---|---|---|
| **`lymvista/DeskDive`** | **`MIT OR Apache-2.0`** | 4.362 | Rust nativo (`windows-sys`, `tiny-skia`, `ratatui`, `cpal`) | Sim: GDI `BitBlt` + `WDA_EXCLUDEFROMCAPTURE`, `SendInput` (gap 15 ms Win11), Overlay Win32, Tray Win32; **sem UIA** | Sim: WASAPI full-duplex (`cpal`), playback 24 kHz c/ barge-in, Gemini Live / OpenAI Realtime / Qwen Omni / STT HTTP | Sim: OpenAI, Anthropic, Gemini, DeepSeek, Cerebras, Qwen + **Ollama, vLLM, SGLang, `llama.cpp`**, sidecars `vlx`/`dexter` | **Candidato #1 (base Rust nativa MIT)** — completar depois com WGC/DXGI + UIA + STT local empacotado |
| **`saadkamal/opensky`** | **`MIT`** | 6.497 | Electron + JS + `koffi` FFI + PS/.NET | Sim: `desktopCapturer`, `SendInput` via `koffi`, UIA via PowerShell `UIAutomationClient.dll` (`IsPassword` filtrado), Overlay transparente | Sim: `AudioWorklet` + **`whisper-server.exe`** empacotado + OpenAI Realtime + Gemini Live; **sem TTS** | Sim: OpenAI, Gemini, OpenRouter, DeepSeek + **`llama-server.exe` empacotado** (`Qwen3VL`), Ollama | **Candidato #2 (base Electron MIT mais pronta)** — maior footprint de RAM e sem `dry-run`/TTS |
| **`walidboulanouar/freefall`** | **`MIT`** | 35.619 | Python + Rust (`clients/windows`) + Swift (Mac) | Parcial: `Windows.Graphics.Capture` + `IUIAutomation` + `SendInput` em Rust; no `main`, cliente Windows é **CLI-only** e recusa `--mode drive` | Não no `freefall-windows` (só CLI Python com `sounddevice`/`onnx-asr`); sem TTS | Sim: OpenAI, Anthropic, Gemini, OpenRouter, DeepSeek + Ollama, LM Studio, vLLM | **Não usar como base UI Windows no `main`**, mas excelente fonte MIT de WGC + UIA + gate de segurança |
| **`colonelpanic8/freefall`** | **`MIT`** | 298 | Rust (`eframe`/`winit`, `windows` 0.62, `cpal`, `tract-onnx`) | Sim: DXGI Desktop Duplication + HDR + GDI fallback, `SendInput` + `enigo`, `WinOverlay` nativo; **sem UIA** | Parcial: WASAPI + WebRTC Opus, wake-word ONNX (`tract-onnx`), TTS `SpVoice`; **sem STT/LLM local** | **Não**: preso a OAuth ChatGPT + endpoint fechado `chatgpt.com/realtime/sd` | **Inadequado como base principal**; excelente fonte MIT para DXGI (`win_capture.rs`) e wake-word |
| **`trycua/cua` (`libs/cua-driver/rust`)** | **`MIT`** *(cuidado: `cua-spacesd` é `FSL-1.1-MIT`)* | 36.521 | Rust (`platform-windows`, `cua-driver-uia`, `cursor-overlay`) + Python | Muito forte na parte MIT: UIA/MSAA, pipe `uiAccess` (`cua-driver-uia`), `PostMessage`/`SendInput`, WGC/BitBlt, cursor sintético | **Não** no desktop (`cua-voice` é mobile e `FSL-1.1-MIT`) | Driver agnóstico (via MCP/Python) | **Excelente biblioteca MIT complementar** para UIA/UIPI no Windows; **não copiar `cua-spacesd`** |
| **`microsoft/UFO`** | **`MIT`** | 10.239 | Python (`pywinauto`, `uiautomation`, `comtypes`) | Forte em UIA/Win32 e Office WinCOM; **sem overlay click-through** | **Não** (zero pipeline de voz) | Sim: OpenAI, Azure, Anthropic, Gemini, DeepSeek, Qwen, Ollama | Referência MIT de WinCOM/UIA em Python; sem voz nem HUD Skydive |
| **`web-casa/divemakeup`** | **`Apache-2.0`** | 1.161 | Go 1.27 (`mygo` + COM/syscalls) | Muito completo: DXGI Desktop Duplication nativo em Go, GDI fallback, `SendInput`, `EnumChildWindows`, Overlay + aprovação isolada | Sim: mic + playback 24 kHz + STT/TTS (`Whisper`, `Kokoro`, `Piper`, `Lemonade`) + Live | Sim: Gemini, OpenAI, Qwen, Doubao, Custom + **`llama-server` gerenciado**, Ollama, LM Studio | **Bloqueado por licença (`Apache-2.0`)** para fork MIT puro; referência técnica forte |
| **`EschatiaLabs/localdive`** | **`Apache-2.0`** | 525 | Python 3.11 + `PySide6` + `sherpa-onnx` | Completo: `mss`, `comtypes` UIA em thread MTA, `pynput`, `RegisterHotKey`, overlay `PySide6` | Sim (100% local): `sounddevice` WASAPI, AEC, Silero VAD, `sherpa-onnx` STT/TTS; **sem realtime cloud** | Sim: Ollama, LM Studio, `llama.cpp`, vLLM, OpenAI-compat | **Bloqueado por licença (`Apache-2.0`)** para fork MIT puro |
| **`Valen-Team/open-skydive`** | **`Apache-2.0`** | 465 | Electron 45 + `koffi` + `sherpa-onnx-node` | Completo: `koffi` Win32/UIA (`1.454` linhas), overlay transparente, `GetLastInputInfo` | Sim: `sherpa-onnx-node` + `SpeechSynthesizer` + OpenAI Realtime + Gemini Live | Sim: OpenAI, Anthropic, Gemini, DeepSeek, OpenRouter + Ollama, LM Studio | **Bloqueado por licença (`Apache-2.0`)** para fork MIT puro |
| **`icodehq/icode-dive`** | **`Apache-2.0`** | 570 | Electron + React + sidecar Go | Real: `PrintWindow`/`BitBlt`, `SendInput`, `WH_KEYBOARD_LL`, overlay Electron; **sem DXGI/UIA** | Apenas Realtime cloud (Qwen, Gemini, Doubao, GLM); **sem STT/TTS local** | Parcial: Realtime exige nuvem; local só para grounding | **Bloqueado por licença (`Apache-2.0`)** e sem loop local de voz |
| **`bytedance/UI-TARS-desktop`** | **`Apache-2.0`** | 39.602 | Electron + TypeScript + `nut-js` | Real: `desktopCapturer`, `nut-js`, `ScreenMarker`; **sem UIA nativo** | **Não** (zero módulos de voz) | VLM URL/key + vLLM/Ark (`Ollama` comentado) | **Bloqueado por licença (`Apache-2.0`)** e sem voz |

---

## Análise detalhada dos principais candidatos MIT

### 1. `lymvista/DeskDive` — Recomendação principal (Base Rust nativa, `MIT OR Apache-2.0`)

- **Licença:** `Cargo.toml` declara `license = "MIT OR Apache-2.0"` e inclui `LICENSE-MIT` e `LICENSE-APACHE`. O `lowfly` pode adotá-lo integralmente sob **MIT**.
- **Por que vence para o `lowfly`:**
  - **Binário único nativo (~10–14 MB) sem Electron:** renderização de overlay Win32 via `WS_EX_LAYERED` + `tiny-skia` + `cosmic-text` (`src/overlay/win32.rs`), ícone de bandeja Win32 (`src/tray/win32.rs`) e TUI (`src/tui/`).
  - **Áudio bidirecional real no Windows:** WASAPI via `cpal` (`src/audio/wasapi.rs`) com recuperação de stream travado, playback 24 kHz e *barge-in* (`play_24k`, `flush_playback`), além de `gemini-live`, `openai-realtime`, `qwen-omni-realtime` e endpoint HTTP `/audio/transcriptions` (`src/models/speech/`).
  - **Chaves de API + modelos locais já integrados:** OpenAI (Chat/Responses/Realtime), Anthropic, DeepSeek, Cerebras, Gemini (HTTP + Live), Qwen Omni Realtime, **Ollama**, **vLLM**, **SGLang**, **`llama.cpp`** e sidecars Python (`engine/vlx`, `engine/dexter`, `engine/grounder`).
  - **Segurança pronta para Windows:** modos `DryRun`, `StepConfirm`, `Standard` e `Guide` (`src/control/mod.rs`), `ProgressGuard`/`RepeatGuard` (`src/control/gate.rs`), hooks `WH_MOUSE_LL`/`WH_KEYBOARD_LL` com takeover instantâneo e `Esc` duplo, `WDA_EXCLUDEFROMCAPTURE` e `SendInput` com espaçamento de 15 ms para o bug do Notepad no Windows 11 (`src/desktop/win32/input.rs`).
- **Gaps conhecidos que o `lowfly` precisará completar no fork:**
  1. **Captura:** hoje usa GDI `BitBlt` (`src/desktop/win32/gdi.rs`). Vale complementar com **DXGI Desktop Duplication / `Windows.Graphics.Capture`** (reaproveitando o padrão MIT de `vendor/freefall` ou `colonelpanic8/freefall`).
  2. **Acessibilidade Windows (UIA):** hoje não lê árvore UIA (opera por visão). Vale integrar **`IUIAutomation` / `cua-driver-uia`** (ambos MIT) para ações mais rápidas e confiáveis em Background + mascaramento de campos `IsPassword`.
  3. **STT 100% offline zero-config:** hoje espera endpoint HTTP `/audio/transcriptions` externo; vale integrar ou empacotar `whisper-server.exe` / `whisper-rs` + **TTS local** (`Kokoro-82M` ou `Piper`) para voz totalmente offline quando o usuário não usar Realtime cloud.
  4. **Interface desktop rica (opcional):** hoje a interação principal é via Tray + Overlay + TUI/CLI; pode-se manter leve ou acoplar futuramente uma janela de configurações/chat.

### 2. `saadkamal/opensky` — Alternativa Electron mais pronta "out of the box" (`MIT`)

- **Licença:** `MIT`.
- **Pontos fortes imediatos:** GUI completa em Electron (`app/bar.js`, `app/overlay.js`, `app/setup.js`), UIA Windows real via PowerShell + `UIAutomationClient.dll` filtrando `IsPassword` (`app/controls/windows.js`), `SendInput` direto em `user32.dll` via `koffi` (`app/native.js`), **`whisper-server.exe` e `llama-server.exe` já empacotados** para Windows nos scripts de build (`scripts/whisper.js`, `scripts/llama.js`), suporte a Ollama (bloqueando `:cloud` e validando visão via `/api/show`), OpenAI Realtime e Gemini Live.
- **Limitações frente ao `DeskDive`:**
  - Stack Electron (maior consumo de RAM/disco e captura via `desktopCapturer` em vez de WGC/DXGI nativo).
  - UIA executada via processo filho PowerShell em vez de COM nativo em Rust.
  - Não possui modo `dry-run` nativo nem playback/TTS de respostas faladas (no Gemini Live descarta áudio e usa apenas transcrição textual).

### 3. Módulos MIT recomendados para reaproveitamento seletivo

Independentemente da base principal escolhida, estes repositórios **MIT** oferecem peças prontas para portar ao `lowfly`:

- **`walidboulanouar/freefall` (`vendor/freefall`, MIT):** `clients/windows/src/win/capture.rs` (`Windows.Graphics.Capture`), `clients/windows/src/uia.rs` (`IUIAutomation`) e o gate de risco `clients/brain/gate/`.
- **`trycua/cua` (`libs/cua-driver/rust/`, MIT):** `platform-windows`, `cua-driver-uia` (worker com pipe `\\.\pipe\cua-driver-uia` e `uiAccess` para UIPI) e `cursor-overlay`. *(Atenção: não incorporar `libs/cua-spacesd`, que usa licença `FSL-1.1-MIT`.)*
- **`colonelpanic8/freefall` (MIT):** `src/backend/win_capture.rs` (DXGI Desktop Duplication + HDR tone-mapping) e `src/wake/` (`tract-onnx` para wake/stop-word local).

---

## Contexto complementar sobre o Skydive da OpenAI (20/12/2026)

- A OpenAI lançou o **Skydive** em **14/12/2026** para macOS (`macOS 26+`) e expandiu em **18/12/2026** para o app ChatGPT no **Windows** (`Windows 10 build 19041+` / `Windows 11`), movido pelo **GPT-6.1 Terra** (Planos Pro / Business Premium e 1h/semana promocional para Plus até 02/01/2027), preso ao ecossistema OpenAI e sem bloqueio seletivo de janelas em segundo plano.
- Entre **14/12/2026 e 20/12/2026**, o `walidboulanouar/freefall` passou de 35 mil stars, mas no `main` o cliente Windows continua CLI-only e sem voz integrada, enquanto **886 repositórios** relacionados ao Skydive surgiram no GitHub — tornando `lymvista/DeskDive` e `saadkamal/opensky` bases muito mais adiantadas para o objetivo do `lowfly`.

---

## Decisão arquitetural sugerida para o `lowfly`

Adotar **`lymvista/DeskDive` (`MIT`)** como nova base principal de fork no `lowfly` (preservando os documentos de requisitos/segurança do `lowfly` e incorporando incrementalmente **WGC/DXGI + UIA + mascaramento de senhas + `whisper.cpp`/TTS local**), mantendo o protótipo anterior do TENET (`apps/desktop` / `vendor/freefall`) como referência ou em branch/tag histórica antes da substituição.
