# LowFly 2.1 — Aplicativo Desktop (Windows)

Aplicativo desktop em **Tauri 2 + Rust + React/TypeScript** para controlar o Windows por voz ou texto, com voz ao vivo (Gemini Live / OpenAI Realtime), **Voz Neural Edge/Gemini via WebAudio** para modelos Cascade (incluindo login oficial com sua **conta ChatGPT**), **memória persistente em Obsidian Vault** e **relatórios diagnósticos pós-sessão**.

[![Baixar Instalador v2.1.0](https://img.shields.io/badge/Baixar%20Instalador-LowFly%20v2.1.0-FF5B14?logo=windows)](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.1.0_x64-setup.exe)
[![Releases](https://img.shields.io/badge/Releases-v2.1.0-181717?logo=github)](https://github.com/tombemol/lowfly/releases/latest)
[![Licença MIT](https://img.shields.io/badge/licença-MIT-blue)](../../LICENSE)

> Para visão geral do projeto, tabela completa de provedores e tutoriais passo a passo de uso, veja o [README principal](../../README.md).

## Download rápido (Windows 10/11 x64)

- **Instalador NSIS (recomendado):** [`LowFly_2.1.0_x64-setup.exe`](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.1.0_x64-setup.exe)
- **Executável portátil:** [`lowfly-desktop.exe`](https://github.com/tombemol/lowfly/releases/latest/download/lowfly-desktop.exe)

## Destaques técnicos

- **Motor de voz duplo:**
  - **Realtime (Speech-to-Speech):** `gemini-4-live`, `gemini-live-1`, `gpt-realtime-2.1` e `gpt-realtime-2.1-mini`.
  - **Cascade (VAD pt-BR + STT + LLM + Voz Neural):** `GPT-6.1 Terra` / `GPT-6 Luna` via **Entrar com ChatGPT (OAuth 2.0 + PKCE + Responses API)**, Claude, Grok, OpenRouter, Groq, Ollama e servidores compatíveis.
- **Voz Neural em Rust + WebAudio:** `src-tauri/src/tts.rs` sintetiza vozes neurais do Microsoft Edge (`pt-BR-ThalitaMultilingualNeural`, `pt-BR-AntonioNeural`, `pt-BR-FranciscaNeural`) em MP3 24 kHz tocado direto no `AudioContext`, preservando cancelamento de eco e interrupção por voz (barge-in), com fallback para Gemini Neural TTS e voz local offline.
- **Ouvido calibrado para pt-BR:** `src/engine/cascade/vad.ts` (ZCR + pré-roll 420 ms + cauda 280 ms) e `src/engine/cascade/stt.ts` (normalização automática de ganho PCM + prompt de vocabulário com os apps abertos).
- **Memória persistente (Obsidian Vault):** `src-tauri/src/vault.rs` + ferramentas `recall_memory` / `save_memory` com proteção contra vazamento de segredos e boundary checks.
- **Relatórios pós-sessão:** `src-tauri/src/reports.rs` grava relatórios sanitizados em `%APPDATA%\LowFly\reports\` e espelha em `Relatorios/` dentro da Vault.
- **Personalidade em pt-BR:** seletor *Parceiro*, *Bem-humorado* e *Direto* em **Configurações → Voz e microfone**.
- **Loop agêntico seguro (v1.1):** `src/engine/action-loop.ts` limita a 1 ação mutável por decisão (`parallel_tool_calls: false`), bloqueia repetições idênticas na mesma tela, adiciona `show_guide` (modo persistente *"Mostrar sem clicar"*), `read_clipboard`/`write_clipboard` com owner `HWND_MESSAGE` em Win32 e impede fallback cego quando um rótulo falha.
- **Voz calibrada & telemetria p50/p95 (v1.1):** buffer de áudio pré-`ready`, cursor real de frames no `AudioContext`, deadlines globais compartilhados (`2 s` STT / `2,5 s` TTS) e tabela p50/p95 por etapa nos relatórios Markdown.
- **Estados honestos (v1.1):** `oauth.rs` distingue expiração e `reconnect_required`; `catalog.ts`/`check.ts`/`ModelSection.tsx` eliminam troca silenciosa de modelo e adicionam ping explícito do modelo ativo; `DataSections.tsx` separa erro de busca de vazio e agrupa atritos com recuperação.
- **Novidades v1.2:** fim do loop de reconexão/custo do Gemini Live (`MEDIA_RESOLUTION_MEDIUM`, compressão `48k/24k`, teto `56k` e telemetria real de desconexões); Set-of-Mark (`som: true`) com badges numerados em laranja + grade `0..1000` rotulada; `target` opcional em `click`/`point_at`; detecção `FrameSig` (`32×18`) + `LocalPatch` (`128×128`) no mesmo grab do JPEG; exclusão de `wait` em `slow_actions`; novo ícone obsidian/laranja e redesign cockpit; e hardening de segurança em confirmações por voz/UIA/HWND/chords.
- **Novidades v1.3:** modos de resposta estilo Skydive (**Voz + texto**, **Só voz**, **Só texto**) em Configurações e ao vivo pelo chip da HUD (com supressão total de áudio e TTS em `Só texto`); espera pós-ação mais inteligente (`wait_settled_after` para `open_url`/`open_app` e cliques) e `LocalPatch` mais fino; e telemetria honesta (`coordinateClicks` separado de `pointFallbacks`, `wait`/`highlight` fora de `unchangedActions`, cancelamento imediato de `wait` ativo e descarte de IDs obsoletos).
- **Novidades v2.0.0:** Push-to-Talk e ditado direto com estilos; rotinas locais e perfis por app; paleta `Ctrl+K`; HUD Flight Strip, histórico e overlay em etapas; temas claro/escuro/alto contraste; CRUD de notas na Vault; SoM versionado e padrões UIA; guardas de foco para ditado e bloqueio backend de tráfego remoto no modo “Somente local”.
- **Novidades v2.1.0:** perfis GitHub abertos pela rota principal e validados visualmente; alternância de janela não confirma a URL; foco de digitação recebe repetição UIA limitada; uma consulta de foco duplicada foi removida.

## Desenvolver

Requisitos: **Node.js 24+**, **Rust 1.92+** e **Visual Studio C++ Build Tools**.

```powershell
npm install
npm run check       # verificação TypeScript (tsc --noEmit)
npm test            # 119 testes TypeScript + fuzzer de 1.200 sessões
npm run test:rust   # testes Rust em src-tauri
npm run app         # abre o LowFly em modo desenvolvimento
npm run app:build   # gera lowfly-desktop.exe e LowFly_2.1.0_x64-setup.exe
```

Para testar ao vivo a síntese Edge Neural TTS em Rust:

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --lib tts::tests::live_edge_tts_synthesizes_mp3 -- --ignored
```

## Arquitetura e segurança

- Contratos e desenho completo: [`ARCHITECTURE.md`](ARCHITECTURE.md)
- Segurança e privacidade: [`../../docs/SECURITY.md`](../../docs/SECURITY.md)
- Motor CLI/TUI legado: [`../../apps/lowfly/`](../../apps/lowfly/)
