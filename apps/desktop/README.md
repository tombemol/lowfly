# LowFly 2.2: aplicativo para Windows

Aplicativo em **Tauri 2, Rust, React e TypeScript** que controla o Windows por voz ou texto. Esta página é para quem quer compilar ou entender o código. Para conhecer o projeto, escolher um modelo e ver os tutoriais, comece pelo [README principal](../../README.md).

[![Baixar Instalador v2.3.0](https://img.shields.io/badge/Baixar%20Instalador-LowFly%20v2.3.0-FF5B14?logo=windows)](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.3.0_x64-setup.exe)
[![Releases](https://img.shields.io/badge/Releases-v2.3.0-181717?logo=github)](https://github.com/tombemol/lowfly/releases/latest)
[![Licença MIT](https://img.shields.io/badge/licença-MIT-blue)](../../LICENSE)

## Download rápido (Windows 10 e 11, 64 bits)

- **Instalador (recomendado):** [`LowFly_2.3.0_x64-setup.exe`](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.3.0_x64-setup.exe)
- **Executável portátil:** [`lowfly-desktop.exe`](https://github.com/tombemol/lowfly/releases/latest/download/lowfly-desktop.exe)

O aplicativo verifica novas versões automaticamente e mostra as notas da release em **Sobre**. Você também pode procurar atualizações nessa tela. A checagem fica desligada com **Somente local**.

## Como o aplicativo é dividido

- **Sessão** (`src/engine/session.ts`): liga o microfone, a tela, o modelo e as mãos, e cuida das confirmações.
- **Voz ao vivo** (`gemini.ts` e `openai.ts`): Gemini Live e OpenAI Realtime. O modelo ouve o som e responde falando.
- **Cascata** (`src/engine/cascade/`): para os outros modelos. Detecta a fala, transcreve, pede a decisão a um modelo de chat e lê a resposta em voz alta. A conta ChatGPT funciona por aqui, com login OAuth 2.0 + PKCE.
- **Comandos locais** (`reflex.ts`): resolvem pedidos simples sem modelo, no texto digitado e na Cascata. Eles passam pelas mesmas confirmações e podem ser cancelados do mesmo jeito.
- **Uma ação por vez** (`action-loop.ts`): depois de cada ação o modelo recebe a tela nova. Repetir o mesmo clique sem efeito é bloqueado.
- **Olhos** (`crates/eyes`): imagem da tela, controles do Windows (UI Automation) e texto da imagem (OCR).
- **Mãos** (`crates/hands`): mouse, teclado, janelas, programas e volume. Elas esperam quando a pessoa usa o computador.
- **Fim da fala** (`crates/decide`): modelo local opcional, o Smart Turn, que avalia se a frase acabou. Vem desligado e hoje vale só na Cascata.
- **Voz** (`src-tauri/src/tts.rs`): vozes do Microsoft Edge em português, inglês e espanhol. Se falharem, entra a voz do Gemini, se houver chave, ou a do Windows.
- **Memória e relatórios** (`vault.rs` e `reports.rs`): notas em Markdown na Vault e um relatório técnico por sessão em `%APPDATA%\LowFly\reports`.

Os contratos entre as partes estão em [`ARCHITECTURE.md`](ARCHITECTURE.md). O que sai do computador, o que fica gravado e o que pede aprovação estão em [`docs/SECURITY.md`](../../docs/SECURITY.md).

## Desenvolver

Requisitos: **Node.js 24+**, **Rust 1.92+** e **Visual Studio C++ Build Tools**.

```powershell
npm install
npm run check       # confere os tipos do TypeScript
npm test            # testes do motor, sem internet
npm run test:rust   # testes do aplicativo em Rust (src-tauri)
npm run app         # abre o LowFly em modo de desenvolvimento
npm run app:build   # gera lowfly-desktop.exe e LowFly_2.3.0_x64-setup.exe
```

Cada crate tem os próprios testes:

```powershell
cargo test --manifest-path crates/eyes/Cargo.toml
cargo test --manifest-path crates/hands/Cargo.toml
cargo test --manifest-path crates/decide/Cargo.toml
```

`npm run bench:tiers` confere quais frases de teste são entendidas sem modelo. Não chama nenhum modelo e não mexe no computador. No fim, roda também um teste em Rust; para pular essa parte, use `npm run bench:tiers -- --ts-only`.

As ferramentas em `tests/live` usam provedores de verdade e gastam tokens. Algumas movem o mouse. Leia a lista em [`ARCHITECTURE.md`](ARCHITECTURE.md) antes de usar.

Para testar a voz do Edge pela internet:

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --lib tts::tests::live_edge_tts_synthesizes_mp3 -- --ignored
```

## Voz local (opcional)

- `scripts\setup-local-voice.ps1`, na raiz do projeto, lista o que falta do Whisper, pergunta antes de baixar e confere cada arquivo. Com `-DecisionOnly`, cuida só do Smart Turn.
- `scripts\build-whisper-vulkan.ps1 -AcceptDownloads` compila o Whisper para usar a placa de vídeo. Precisa do Vulkan SDK, do CMake e do Ninja, além do Visual Studio C++ Build Tools.
- O aplicativo não inicia o Whisper. Deixe o `whisper-server` aberto, com `--inference-path /v1/audio/transcriptions`, no endereço que está em **Configurações → Modelo → Quem transcreve → Whisper neste computador**. O padrão é `http://127.0.0.1:8080/v1`.
- Para guardar esses arquivos em outra pasta, defina a variável `LOWFLY_RUNTIME_DIR`.

## Histórico de mudanças

O resumo de cada versão está no [README principal](../../README.md#histórico-de-mudanças), e as notas completas, na [página de Releases](https://github.com/tombemol/lowfly/releases).

O motor antigo, de linha de comando, fica em [`apps/lowfly/`](../lowfly/).
