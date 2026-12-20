# lowfly (TENET Desktop)

Assistente pessoal de IA para Windows com shell desktop em **Tauri 2 + React/TypeScript**, host nativo em **Rust** e motor **Python** derivado do [Freefall](https://github.com/walidboulanouar/freefall) (fixado no submódulo `vendor/freefall`, commit `2a563a4d4ed8cb9bc462d7e97de3753e4363d534`).

## Estado atual

> **Resumo executivo:** a **Fase 1 (MVP offline)** foi concluída com **GO local** no Windows. A **Fase 2 (Provedores reais)** permanece **NO-GO**: há um bridge experimental de chat por texto para **Ollama local** (verificado apenas com fixtures HTTP) e um painel somente diagnóstico para o **Codex CLI**. Ainda **não** há captura de tela real, automação em aplicativos reais, voz, provedores remotos, cofre de credenciais nem instalador MSI.

| Área / Fase | Estado | O que existe hoje no código |
|---|---|---|
| **Fase 0 — Auditoria e fundação** | Concluída (`a05236c`) | Arquitetura, auditoria do Freefall, modelo de ameaças, matriz de compatibilidade, roadmap e validação documental na CI. |
| **Base Rust (Stage 1)** | Importada | Fork nativo `lymvista/DeskDive` v0.4.1 em `apps/lowfly/`, mantendo o nome upstream `deskdive`; o protótipo Tauri e `vendor/freefall` permanecem disponíveis durante a migração. |
| **Fase 1 — MVP offline** | **GO local** (`f4e3b1e`, `3d6c6c6`) | UI React/Tauri própria em `pt-BR`, host Rust supervisionando o motor Python em `127.0.0.1` com token de 256 bits e prova HMAC por sessão, cliente `freefall-windows` exclusivo em `--fake --mode dry-run`, histórico mínimo em SQLite (`history.sqlite`, sem texto do pedido), botão `STOP` e encerramento limpo do processo filho. |
| **Fase 2 — Chat Ollama local** | Experimental (**NO-GO**) (`cf65201`) | Bridge textual `apps/desktop/engine/ollama_chat.py` via `OpenAICompatibleProvider.stream()` com `images=()` e `tools=()`, listagem em `127.0.0.1:11434/api/tags` omitindo modelos com `remote_host`, `remote_model`, tags `cloud` ou sem tamanho local positivo. Testado com fixtures HTTP; ainda não exercitado contra servidor e modelo Ollama reais neste ambiente. |
| **Fase 2 — Codex CLI** | Diagnóstico (**NO-GO**) (`f179dd5`) | Verifica `codex --version` e `codex login status` pelo CLI oficial, sem enviar prompts e sem ler arquivos de credenciais. Chat permanece bloqueado até haver garantia preventiva de zero ferramentas e validação nativa de ACL no Windows. |
| **Fases 2–7 restantes** | Não implementadas | Provedores remotos (OpenAI, Gemini, Anthropic, OpenRouter), cofre DPAPI/Credential Manager, Observe (WGC + mascaramento), Background/Drive, voz (STT/TTS), bandeja e empacotamento MSI (`bundle.active: false`). |

## Arquitetura

```mermaid
flowchart LR
    UI[React + TypeScript\nUI TENET] <-->|Tauri IPC tipado| HOST[Host Rust\nprocessos, consentimento, SQLite, STOP]
    HOST <-->|WebSocket loopback + HMAC\nDemo fake / dry-run| ENGINE[Motor Python Freefall\nvendor/freefall]
    HOST <-->|JSONL stdin/stdout\nChat textual experimental| BRIDGE[Bridge Ollama Python\napps/desktop/engine/ollama_chat.py]
    HOST --> DB[(SQLite local\nhistory.sqlite)]
    BRIDGE -->|127.0.0.1:11434| OLLAMA[Servidor Ollama local\napós consentimento da sessão]
```

- **Base Rust (`apps/lowfly/`):** fork de `lymvista/DeskDive` v0.4.1, com nome de pacote/binário `deskdive` preservado para facilitar atualizações upstream. O código importado mantém sua licença MIT e os avisos de terceiros do upstream.
- **Interface (`apps/desktop/src/`):** React `19.3.1`, TypeScript `7.1.2` (`strict`), Vite `8.4.4` e `@tauri-apps/api` `2.13.0`. Não acessa WebSocket do motor nem APIs de sistema diretamente; usa apenas comandos Tauri tipados (`app_snapshot`, `list_history`, `start_demo_task`, `list_ollama_models`, `start_ollama_chat`, `codex_cli_status`, `stop_task`).
- **Host nativo (`apps/desktop/src-tauri/`):** Rust (`edition = 2024`, `rust-version = 1.92`, `tauri = 2.13.1`, `rusqlite = 0.44.0` com SQLite embutido, `unsafe_code = "forbid"`). Isola o ambiente dos subprocessos, valida entradas e consentimento, grava apenas metadados no SQLite (`started_at`, `finished_at`, `status`, `duration_ms`, `provider`, `mode`) e encerra processos filhos no `STOP` ou no fechamento da janela.
- **Motor e bridges (`vendor/freefall/` e `apps/desktop/engine/`):** o fluxo Demo usa o cérebro Python do Freefall e o cliente Rust `freefall-windows --fake --mode dry-run` com configuração isolada (`fake:demo`). O chat Ollama chama diretamente `OpenAICompatibleProvider.stream()` em processo Python dedicado, sem iniciar `freefall run`, captura ou UI Automation.

## Estrutura do repositório

```text
lowfly/
├── .github/                  # CI Windows + scan de segredos e templates de PR/issue
├── apps/
│   ├── lowfly/              # Base Rust nativa DeskDive (Stage 1)
│   └── desktop/
│       ├── engine/           # Bridge textual local do Ollama e testes unitários Python
│       ├── src/              # Interface React + TypeScript strict + CSS
│       └── src-tauri/        # Host nativo Rust/Tauri, SQLite e testes unitários Rust
├── assets/                   # Ícone base do projeto
├── docs/                     # Arquitetura, auditoria upstream, segurança, roadmap e compatibilidade
├── scripts/
│   └── ci/                   # Validação de docs/links e teste E2E offline do Demo
├── vendor/
│   └── freefall/             # Submódulo Git fixado no upstream walidboulanouar/freefall
├── .editorconfig
├── .gitattributes
├── .gitignore
├── .gitmodules
├── README.md
└── THIRD_PARTY_NOTICES.md
```

## Desenvolvimento no Windows

### Pré-requisitos

- **Sistema operacional:** Windows 10 (1803+ para WebView2; 1903+ exigido pelo upstream para Windows Graphics Capture em fases futuras; compatibilidade visada em Windows 10 22H2 e Windows 11)
- **Python:** 3.11+
- **Rust:** toolchain MSVC `>= 1.92`
- **Build Tools:** Microsoft C++ Build Tools com Windows SDK
- **Node.js:** 22.12+ (a CI executa com Node 24)
- **WebView2:** runtime Microsoft Edge WebView2

### Configuração e execução

```powershell
git clone --recurse-submodules https://github.com/tombemol/lowfly.git
cd lowfly
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -e vendor/freefall
cargo build --manifest-path vendor/freefall/clients/Cargo.toml --locked -p freefall-windows --bin freefall-windows
cd apps/desktop
npm ci
npm run tauri dev
```

Durante o desenvolvimento, as variáveis `TENET_PYTHON` e `TENET_FREEFALL_CLIENT` podem apontar para executáveis alternativos do Python e do `freefall-windows.exe`.

### Uso experimental do chat Ollama local

No painel, selecione **Ollama · servidor 127.0.0.1** para consultar `GET http://127.0.0.1:11434/api/tags` e escolher um modelo listado com pesos locais:

- O TENET omite entradas com `remote_host`, `remote_model`, tags `cloud` ou sem tamanho local positivo (`size > 0`), e **não** baixa modelos automaticamente.
- A filtragem do catálogo **não** garante como o servidor Ollama está configurado internamente (ele ainda pode encaminhar requisições para a nuvem). Para exigir inferência exclusivamente local, desative recursos cloud no servidor (por exemplo, `OLLAMA_NO_CLOUD=1`) antes de confirmar o consentimento da sessão.
- Até **12 mensagens** recentes (limite de **12.000 caracteres** no contexto e **500 caracteres** por mensagem do usuário) permanecem apenas na memória da janela; nenhuma conversa é salva no banco SQLite.
- `STOP` encerra o processo Python do chat; o bridge impõe timeout de **310 segundos** por turno.
- Referências oficiais: [modelos em nuvem do Ollama](https://docs.ollama.com/cloud) e [como desativar recursos cloud](https://docs.ollama.com/faq#how-do-i-disable-ollama-cloud-features).

## Verificações e CI

Execute os checks locais a partir da raiz do repositório:

```powershell
# Validar documentos e links Markdown locais
.\scripts\ci\check-docs.ps1

# Testes unitários do bridge Ollama (fixtures HTTP)
.\.venv\Scripts\python.exe -m unittest discover -s apps/desktop/engine -p 'test_*.py' -v

# Teste offline ponta a ponta do Demo autenticado (requer .venv e freefall-windows.exe compilado)
python .\scripts\ci\test-demo.py

# Verificação de tipos e build do frontend (em apps/desktop)
npm --prefix apps/desktop run build

# Testes e linter do host Tauri em Rust
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked
cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --locked --all-targets -- -D warnings

# Base Rust DeskDive em apps/lowfly
cargo build --manifest-path apps/lowfly/Cargo.toml --locked
cargo test --manifest-path apps/lowfly/Cargo.toml --locked
cargo clippy --manifest-path apps/lowfly/Cargo.toml --locked --all-targets -- -D warnings
```

O workflow [`.github/workflows/ci.yml`](.github/workflows/ci.yml) executa quatro jobs em `push` e `pull_request`:

1. **`secret-scan` (`ubuntu-latest`):** varre todo o histórico Git com `gitleaks`.
2. **`documentation` (`windows-latest`):** executa `./scripts/ci/check-docs.ps1`.
3. **`windows-lowfly-core` (`windows-latest`):** executa testes e `cargo clippy` para a base Rust em `apps/lowfly/`.
4. **`windows-mvp` (`windows-latest`):** audita dependências (`npm audit`, `pip-audit`, `cargo audit`), compila frontend e cliente Windows fixado, executa testes Python, Rust e `scripts/ci/test-demo.py`, além de `cargo clippy`.

## Segurança e privacidade

- **Sem captura nem automação reais por padrão:** o Demo usa apenas quadro sintético e modo `dry-run`; o chat Ollama envia apenas texto (`images=()` e `tools=()`).
- **Canal local autenticado:** o motor Demo escuta apenas em `127.0.0.1` e exige prova HMAC com token aleatório de 256 bits por inicialização; clientes sem token são recusados.
- **Histórico mínimo:** o SQLite local guarda apenas início, fim, status, duração, provedor e modo — nunca prompts, respostas, capturas ou áudio.
- **Consentimento explícito:** envio de texto ao Ollama local exige aceite explícito na sessão.

Consulte a política completa e as limitações conhecidas em [docs/SECURITY.md](docs/SECURITY.md).

## Documentação

- [Avaliação de Projetos para Fork (Skydive no Windows)](docs/FORK_EVALUATION.md)
- [Arquitetura](docs/ARCHITECTURE.md)
- [Auditoria do Freefall](docs/UPSTREAM_AUDIT.md)
- [Segurança e privacidade](docs/SECURITY.md)
- [Roadmap](docs/ROADMAP.md)
- [Compatibilidade e dependências](docs/COMPATIBILITY.md)

## Licença e terceiros

Este projeto é distribuído sob a licença **MIT** ([LICENSE](LICENSE)). O submódulo `vendor/freefall` também é licenciado sob MIT (`vendor/freefall/LICENSE`). Consulte [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) para detalhes de atribuição e dependências nativas.
