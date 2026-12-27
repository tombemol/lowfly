> **O LowFly atual, o aplicativo de voz 1.0 para Windows, está em [apps/desktop](apps/desktop/README.md).** O restante desta página descreve o motor antigo, que fica em `apps/lowfly`.

# LowFly — Skydive para Windows

[![Licença MIT](https://img.shields.io/badge/licen%C3%A7a-MIT-blue)](LICENSE)
![Aplicativo Windows 10/11 e crate Linux/macOS](https://img.shields.io/badge/Windows-10%2F11%20%7C%20crate%20Linux%2FmacOS-0078D4?logo=windows)
![Crate nativo em Rust](https://img.shields.io/badge/crate-Rust%20nativo-orange?logo=rust)

LowFly é um **Skydive para Windows**: um assistente de desktop aberto, multimodelo e com voz em português brasileiro (`pt-BR`). O projeto parte do fork [lymvista/DeskDive](https://github.com/lymvista/DeskDive), versão 0.4.1, sob licença MIT. A aplicação de desktop e a automação nativa têm foco no Windows; o crate Rust também contém alvos e módulos para Linux e macOS, com recursos de sistema que variam por plataforma.

## Índice

- [Visão geral](#visão-geral)
- [Prints do aplicativo](#prints-do-aplicativo)
- [Funcionalidades](#funcionalidades)
- [Modelos e provedores](#modelos-e-provedores)
- [Instalação e onboarding no Windows](#instalação-e-onboarding-no-windows)
- [Referência de comandos CLI](#referência-de-comandos-cli)
- [Arquitetura e segurança](#arquitetura-e-segurança)
- [Documentação adicional](#documentação-adicional)
- [Verificação e estado](#verificação-e-estado)
- [Licença e atribuição](#licença-e-atribuição)

## Visão geral

LowFly reúne captura de tela, automação de controles, conversa multimodal e áudio em um aplicativo Rust. Você pode combinar provedores remotos com serviços locais, definir rotas diferentes para voz, raciocínio e síntese e supervisionar a execução com modos de controle graduados.

O programa pode ser usado pela interface de terminal, pela bandeja e pelo HUD do Windows ou como daemon local. Também oferece uma interface MCP por JSON-RPC em `stdio` e comandos de integração com hosts compatíveis.

## Prints do aplicativo

As imagens da TUI e do diagnóstico vêm de execuções reais do binário LowFly. A TUI foi iniciada em um ConPTY de 106 × 32; as cores ANSI do processo foram renderizadas em um terminal escuro com Cascadia Mono.

### Aba Live

![TUI do LowFly na aba Live, mostrando sessão, ajustes e rota salva](docs/images/lowfly-tui-live.png)

A visão **Live** resume o estado da sessão, as preferências de execução, a rota ativa e a última execução.

### Aba Models

![TUI do LowFly na aba Models, com provedores, funções e rotas](docs/images/lowfly-tui-models.png)

A visão **Models** lista provedores, funções por rota e detalhes do modelo selecionado.

### Diagnóstico da CLI

![Saída do comando doctor do LowFly em português](docs/images/lowfly-doctor-cli.png)

Saída real de `lowfly --locale pt-BR doctor`, apresentada em uma janela de terminal.

## Funcionalidades

### Voz em português e interrupção

- Captura e reprodução de áudio nativas com `cpal`; no Windows, o backend usa WASAPI.
- Detecção de início de fala e VAD, com evento `SpeechStarted` e uma janela curta de pré-áudio para preservar o começo da frase.
- STT por endpoint compatível com a API de áudio da OpenAI ou por `whisper.cpp` local. O onboarding oferece `ggml-large-v3-turbo-q5_0.bin`, `ggml-small-q5_1.bin` e `ggml-base-q5_1.bin`.
- No Windows, TTS offline via WinRT `SpeechSynthesizer`, com áudio convertido para PCM16 mono a 24 kHz. Os testes de voz do ambiente de referência usaram Microsoft Maria e Microsoft Daniel; a disponibilidade depende dos pacotes de voz instalados no Windows.
- **Barge-in:** o início de uma nova fala pode cancelar a síntese e interromper a reprodução em andamento.

### Visão e automação de desktop no Windows

- Captura por **Windows.Graphics.Capture (WGC)** e leitura opcional da árvore de controles por **IUIAutomation**, com orçamento de tempo para a inspeção da interface.
- **Set-of-Mark** (`som.rs`) filtra controles interativos visíveis e habilitados, numera-os de `1` a `120` e desenha marcas numeradas sobre uma cópia da imagem.
- `CoordSpace` normaliza coordenadas `0–1`, `0–1000` ou pixels da imagem enviada, verificando limites antes de convertê-las para a captura.
- Entrada nativa por `SendInput` para teclado, texto, clique e movimento do ponteiro, sujeita ao modo de controle ativo.
- O monitor de intervenção física detecta teclado e mouse reais para suspender a automação; `Esc` duas vezes também interrompe o fluxo.

### Privacidade, controle e sidecars

- Campos sensíveis identificados por `IUIAutomation::IsPassword` ou pelo estilo Win32 `ES_PASSWORD` recebem uma máscara RGBA preta opaca (`[0, 0, 0, 255]`), com margem de 2 px antes e depois do redimensionamento. O texto e os filhos do controle protegido também são removidos da árvore exposta.
- O HUD do Windows solicita `WDA_EXCLUDEFROMCAPTURE` e verifica o estado aplicado. A captura falha de forma fechada se a exclusão não puder ser confirmada.
- Quatro modos de execução: **Standard**, **StepConfirm**, **DryRun** e **Guide**. Eles permitem ajustar a autonomia e a confirmação de ações.
- `SidecarSupervisor` inicia e acompanha serviços locais. No Windows, cada processo supervisionado é associado a um Job Object com `KILL_ON_JOB_CLOSE`; endpoints de sidecar são validados como loopback.

### Console, HUD, mascote e bandeja

- Console Ratatui com quatro abas: **Live**, **Models**, **Activity** e **System**.
- Assistente de configuração inicial (Setup Wizard) traduzido para sete idiomas, incluindo português brasileiro.
- Bandeja nativa no Windows, overlay HUD com exclusão de captura e mascote vetorial com skins personalizáveis.
- Tamanho, posição e aparência do HUD podem ser ajustados pela configuração e pelas opções de inicialização.

### MCP e daemon residente

- `lowfly mcp` serve ferramentas por JSON-RPC em `stdio`, para integração com hosts de agentes.
- `lowfly daemon` mantém a sessão residente e oferece comandos para iniciar, parar, consultar estado e ler logs.
- Uplinks registram agentes e jobs para enviar prompts, acompanhar progresso, orientar ou cancelar tarefas.
- A memória persistente é organizada por perfil e pode ser listada, editada, recarregada ou removida.

## Modelos e provedores

A disponibilidade de áudio, visão, ferramentas e execução depende do adaptador, do modelo e do endpoint configurado.

| Uso | Provedores e opções |
| --- | --- |
| Tempo real: voz e visão | Gemini Live, OpenAI Realtime e Qwen Omni Realtime. |
| Chat e visão por API key | OpenAI, Anthropic (Claude), Gemini HTTP, DeepSeek, OpenRouter e endpoints compatíveis com OpenAI. OpenRouter usa o endpoint compatível com OpenAI. |
| Local | `llama.cpp` com Vulkan; Ollama local; `whisper.cpp`; TTS WinRT offline no Windows. |

### Preset local para RX 580

O exemplo [`local-rx580-ptbr.toml`](apps/lowfly/examples/local-rx580-ptbr.toml) configura `llama.cpp` com Vulkan, `Qwen3VL-2B-Instruct-Q4_K_M.gguf`, uma vaga paralela e cache KV Q8, usando `E:\lowfly-runtime` como diretório sugerido pelo launcher. A configuração inclui Whisper local e TTS WinRT em `pt-BR`. Em Ollama, escolha um modelo local sem a tag `:cloud` para manter essa rota no próprio computador.

Nos testes deste repositório em uma **AMD Radeon RX 580 4 GB** (Vulkan), o worker `llama-server` com `Qwen3VL-2B-Instruct-Q4_K_M.gguf` respondeu uma requisição multimodal em ~3,6 s (~11,8 tokens/s na geração, após carregamento em memória), e o `whisper-server` em CPU (`-t 8` com `ggml-large-v3-turbo-q5_0.bin`) transcreveu um áudio PT-BR de 6,2 s em ~16,9 s (modelos menores como `small` e `base` reduzem esse tempo). A inicialização completa em modo voz + HUD via launcher atingiu `Listening` e concluiu com código de saída `0`; conversas faladas pelo microfone ponta a ponta ainda dependem da interação ao vivo no ambiente de destino.

## Instalação e onboarding no Windows

O fluxo recomendado usa os scripts PowerShell da pasta `scripts`. Configure primeiro os provedores e diretórios de runtime que você pretende usar.

1. Confira a configuração local sem instalar arquivos:

   ```powershell
   .\scripts\setup-local-voice.ps1 -CheckOnly -WhisperModel turbo -RuntimeDir 'E:\lowfly-runtime'
   ```

   O script também aceita `-DryRun`. Downloads de Whisper e llama.cpp exigem `-AcceptDownloads`; os arquivos baixados são verificados por SHA-256.

2. Gere ou revise uma configuração. Para visualizar o preset da RX 580 sem gravar a configuração:

   ```powershell
   .\scripts\configure-lowfly.ps1 -Preset local-rx580 -DryRun
   ```

   Para criar uma configuração de API com OpenRouter, por exemplo:

   ```powershell
   .\scripts\configure-lowfly.ps1 -ApiProvider openrouter
   ```

   O script guarda as chaves em `~\.config\lowfly\env` com ACL restrita ao usuário atual, em vez de colocá-las nos argumentos do processo.

3. Baixe os componentes locais somente quando quiser instalá-los:

   ```powershell
   .\scripts\setup-local-voice.ps1 -WithLocalVlm -AcceptDownloads -WhisperModel turbo -RuntimeDir 'E:\lowfly-runtime'
   ```

4. Compile o binário de release no Windows, se ainda não tiver uma compilação disponível:

   ```powershell
   $env:CARGO_BUILD_JOBS = '2'
   cargo build --manifest-path apps\lowfly\Cargo.toml --locked --release
   ```

5. Inicie a aplicação usando a configuração criada:

   ```powershell
   .\scripts\run-lowfly.ps1 -Release
   ```

   Para uma sessão sem entrada e saída de áudio, use `.\scripts\run-lowfly.ps1 -Release -TextOnly`. O runtime pode ser definido por `LOWFLY_RUNTIME_DIR`; sem essa variável, o launcher prioriza `E:\lowfly-runtime` quando ela existe e usa `~\.config\lowfly\runtime` como padrão.

## Referência de comandos CLI

Para opções específicas de cada comando, consulte `lowfly <comando> --help`. O binário também aceita opções globais como `--config`, `--locale`, `--json`, `--skin`, `--hud-anchor`, `--hud-style`, `--hud-top-offset` e `--hud-scale`.

| Comando | Uso |
| --- | --- |
| `lowfly ui` | Abre o console Ratatui. `Tab` alterna entre Live, Models, Activity e System. |
| `lowfly run` | Inicia uma sessão interativa. `--prompt <texto>` envia a primeira instrução; `--text-only` desativa microfone e reprodução; `--headless` oculta o HUD. |
| `lowfly doctor` | Verifica desktop, áudio, workers locais e configuração. `--probe` testa endpoints; `--auth` faz handshake autenticado de tempo real; `--all-routes` inclui rotas inativas; `--json` gera relatório legível por máquina. |
| `lowfly self-check` | Verifica localmente captura, HUD e monitor de entrada. Aceita `--json`. |
| `lowfly config` | `show` exibe a configuração; `migrate --preview` mostra a migração e `migrate --apply` aplica após salvar um backup privado. |
| `lowfly provider` | `list`, `add`, `edit`, `remove`, `route` e `test` gerenciam provedores e atribuições por função. `test` verifica conectividade sem enviar credenciais. |
| `lowfly credential` | `list`, `set --stdin` e `remove` gerenciam o arquivo privado de credenciais; `set` lê o segredo da entrada padrão. |
| `lowfly daemon` | `run`, `start`, `stop`, `status` e `logs` controlam o daemon residente. |
| `lowfly session` | `status`, `reset`, `pause`, `resume` e `stop` inspecionam ou controlam a sessão ativa. |
| `lowfly record` | `start`, `stop` e `status` controlam gravações. |
| `lowfly memory` | `list`, `add`, `forget`, `edit --editor` e `reload` gerenciam a memória persistente. Sem subcomando, lista as entradas. |
| `lowfly mcp` | Serve MCP por `stdio`; `--print-config` imprime configuração de servidor e `--headless` oculta o HUD. |
| `lowfly usage` | Resume tokens e custos. `--days <n>` define o período (padrão: 1 dia). |
| `lowfly history` | Lista sessões registradas. `--days <n>` define o período (padrão: 1 dia). |
| `lowfly bench` | Mede captura e modelos selecionados; exige `--output <diretório>`. `--gui` inclui o cenário OS-GUI-20, que movimenta o ponteiro e desenha na área de trabalho. |
| `lowfly connect <host>` | Registra integração com `claude-code`, `codex`, `opencode` ou `cursor`; aceite `--host-config <caminho>` para indicar o arquivo do host. |
| `lowfly disconnect <host>` | Remove a integração registrada para um desses hosts. |
| `lowfly uplink` | `list`, `prompt`, `cancel`, `steer` e `progress` administram agentes e jobs. O progresso aceita `--after` e `--limit`. |

## Arquitetura e segurança

O host local coordena captura, modelos, controle de ações, áudio e interface. A visão do desktop e a atuação no Windows passam por adaptadores nativos; modelos remotos ou sidecars locais são selecionados por rota. O modo de controle e a supervisão de sessão permanecem no host, mesmo quando um provedor externo interpreta a tela.

A máscara de senha é aplicada à imagem antes e depois do redimensionamento e a árvore UIA omite texto de controles protegidos. O HUD só pode permanecer ativo quando o Windows confirma sua exclusão de captura. Serviços sidecar são restritos ao loopback e supervisionados pelo processo LowFly.

## Documentação adicional

- [Arquitetura](docs/ARCHITECTURE.md)
- [Segurança e privacidade](docs/SECURITY.md)
- [Compatibilidade](docs/COMPATIBILITY.md)
- [Roadmap e gates de verificação](docs/ROADMAP.md)
- [Avaliação do fork](docs/FORK_EVALUATION.md)
- [Auditoria do upstream](docs/UPSTREAM_AUDIT.md)
- [Avisos de terceiros](THIRD_PARTY_NOTICES.md)
- [Aviso e atribuições do aplicativo](apps/lowfly/NOTICE)

## Verificação e estado

Verificações do repositório disponíveis na raiz:

```powershell
.\scripts\ci\check-docs.ps1
.\scripts\ci\test-onboarding.ps1 -SkipBuild
.\.venv\Scripts\python.exe .\scripts\ci\test-voice-e2e.py --self-test
```

`check-docs.ps1` valida os documentos exigidos e seus links locais. O fluxo de onboarding em `test-onboarding.ps1 -SkipBuild` verifica os scripts, exemplos e configurações sem compilar. O modo `--self-test` do harness de voz usa somente a biblioteca padrão do Python; o modo `--binary` usa servidores HTTP em loopback e uma fixture desktop controlada, sem chaves ou modelos reais. Essas verificações não substituem uma conversa de voz ao vivo com o hardware e os provedores escolhidos.

## Licença e atribuição

O repositório é distribuído sob a [Licença MIT](LICENSE); o manifesto do crate registra `MIT OR Apache-2.0`. A origem e os componentes de terceiros estão descritos em [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) e no [aviso do aplicativo](apps/lowfly/NOTICE). LowFly parte de [lymvista/DeskDive](https://github.com/lymvista/DeskDive), versão 0.4.1; consulte também a [auditoria do upstream](docs/UPSTREAM_AUDIT.md).
