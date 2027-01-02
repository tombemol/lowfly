# Compatibilidade e dependências de plataforma

> Registro histórico do protótipo TENET, de 17/12/2026. Não descreve o LowFly de hoje: veja o [README](../README.md) e [SECURITY.md](SECURITY.md).

Data de referência: 17/12/2026. Nenhum build do TENET foi executado nesta Fase 0.

## Matriz técnica inicial

| Componente | Requisito observado | Decisão inicial TENET | Validação pendente |
|---|---|---|---|
| Tauri 2 / WebView2 | Documentação Tauri requer C++ Build Tools para desenvolvimento. WebView2 está no Windows 10 1803+ e Windows 11. | Base da UI desktop. | Build limpo em runner Windows com WebView2 e instalador MSI. |
| Windows Graphics Capture | README/código do Freefall informa Windows 10 1903+ e driver de display; captura pode falhar em desktop remoto/restrito. Issue #1783 relata `0x80070005`, causa não confirmada. | Captura fica indisponível com mensagem clara se API falhar; sem elevação ou bypass. | Win10 e Win11 interativos, monitor físico, sessão remota e ambiente virtual, todos com resultados separados. |
| Windows UI Automation | API nativa Win32; árvore limitada ao processo/janelas-alvo pelo cliente upstream. | Usar para localizar/acionar controles antes de coordenadas. | Fixture com campos de texto/senha, diálogos, apps Store, apps sem UIA e janelas fechadas. |
| DPI/monitores | Cliente upstream declara DPI awareness v2 e coordenadas físicas; captura Private fica no monitor escolhido no início. | Implementar identificação por monitor e escala; sem assumir escala 100%. | 100%, 125%, 150%, vertical, 2+ monitores, hotplug e mudança de DPI durante tarefa. |
| Rust upstream | Cargo workspace edition 2024, `rust-version = 1.85`; Rust Windows crate `windows = 0.62.2`; versões exatas e Cargo.lock upstream. | Preservar lock upstream para código derivado; lock próprio para o app Tauri. | Compilar usando toolchain estável Windows; verificar licenças do pacote final. |
| Python engine | `pyproject.toml` requer Python >=3.11; Windows MSI upstream traz CPython embeddable e lock de wheels com hashes. | Empacotar runtime e dependências aprovadas com hashes, sem depender de Python global. | Selecionar ABI, assinar/verificar runtime, iniciar offline e testar ausência de Python instalado. |
| Ollama chat textual | O TENET consulta `GET /api/tags` e usa `/v1/chat/completions` no endpoint fixo `127.0.0.1:11434`. Omite entradas com `remote_host`/`remote_model`, tags cloud e sem tamanho local positivo; catálogo não prova a configuração do servidor nem a geração/capacidades. | Chat alfa sem imagens/ferramentas; não baixa modelos; exige consentimento antes do envio ao servidor. Para exigir inferência local, Ollama Cloud deve ser desativado no servidor. | Requer Ollama e modelo instalados; validar geração, cancelamento, latência/recursos e destino efetivo em Windows. Nenhum modelo real disponível nesta verificação. |
| STT local upstream | Extra ONNX opcional (`local-stt`); comentário upstream limita a Python 3.12/3.13; áudio usa extra opcional `sounddevice`. | Push-to-talk em fase posterior, desligado fora da sessão. | Wheels Windows, suporte pt-BR real, RAM/CPU, seleção de microfone e tamanho de download informado. |
| TTS | Piper/Windows Speech não foi identificado como recurso integrado ao cliente Windows Freefall. | Provider independente no roadmap. | Vozes Windows, Piper, cancelamento instantâneo e licenças de modelos/vozes. |
| Codex CLI | O provider Freefall recusa Windows por falta de verificação nativa de confiança do executável. No ambiente de desenvolvimento, Codex CLI `0.178.0` autenticou via login oficial; `app-server` stdio respondeu a `initialize`, `account/read` e `model/list` (9 modelos), sem iniciar geração. A documentação oficial descreve stdio JSONL como transporte suportado e WebSocket como experimental e sem suporte. | Não oferecer até implementar validação Windows de ACL/caminho e teste seguro das capacidades. O diagnóstico local não prova geração, compatibilidade do provider Freefall ou disponibilidade de um modelo para TENET. | ACL e resolução do executável; mudanças de protocolo; geração textual autorizada; erros de modelo/plano; encerramento e cancelamento, sem leitura de token privado. |
| Instalação | Freefall usa WiX 5 e MSI. Relato #1826 mostra Smart App Control bloqueando executável nativo não assinado. | MSI TENET só passa gate de release com assinatura validada e install/uninstall testados. | Smart App Control ativo, upgrade, rollback, uninstall e limpeza de processos/dados conforme escolha. |

Fontes: [pré-requisitos Tauri](https://v2.tauri.app/start/prerequisites/), [installer Tauri](https://v2.tauri.app/distribute/windows-installer/), [README Windows Freefall](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/README.md), [cargo upstream](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/Cargo.toml), [Codex app-server](https://developers.openai.com/codex/app-server/).

O chat Ollama usa a [API para listar modelos](https://docs.ollama.com/api/tags) e o [endpoint compatível com OpenAI Chat Completions](https://docs.ollama.com/openai). A documentação oficial descreve [modelos cloud](https://docs.ollama.com/cloud) utilizáveis pelo servidor local e permite [desativar recursos cloud](https://docs.ollama.com/faq#how-do-i-disable-ollama-cloud-features). A filtragem do TENET usa os campos remotos anunciados no catálogo, mas não consegue verificar a configuração de encaminhamento do serviço.

## Status do Windows 10

O limite mínimo de API observado (Windows 10 1903) é um limite técnico da captura, não uma recomendação de segurança. Windows 10 22H2 é a última versão geral; Home/Pro chegaram ao fim do suporte em 14/10/2025. A Microsoft registra ESU e edições LTSC como caminhos de atualização separados. Portanto:

- candidato de compatibilidade do software: Windows 10 22H2 build 19045 e Windows 11 em versões suportadas;
- segurança do sistema: não tratar Home/Pro sem ESU ou edição LTSC ainda suportada como ambiente atualizado;
- distribuição de TENET permanece gratuita e não instala nem vende ESU;
- o gate Windows 10 só será GO depois de teste em build atualizado e controle de captura/entrada equivalente ao gate Windows 11.

Fonte: [ciclo de versões Windows 10](https://learn.microsoft.com/en-us/windows/release-health/release-information).

## Ambiente disponível durante a auditoria

| Item | Valor detectado |
|---|---|
| Sistema | Windows 11 Pro, build `10.0.26300`, x64 |
| Rust/Cargo | `rustc 1.98.1`, `cargo 1.98.1` |
| Node/npm | Node `v24.13.1`, npm `11.10.1` |
| Python | `3.11.9` |
| Ollama | CLI não encontrado; `127.0.0.1:11434/api/tags` indisponível |
| Ausente no PATH | `pnpm`, `py`, `cl`, `msbuild`, `tauri` |

Essas detecções só descrevem o ambiente de desenvolvimento. Não demonstram build Tauri, compatibilidade do Windows 10, captura, UIA ou instalação MSI. A ferramenta de captura upstream depende de desktop interativo; qualquer execução em sessão restrita deve ser registrada como limitação, não mascarada como sucesso.

### Diagnóstico local do Codex CLI

Em 17/12/2026, foi detectado Codex CLI `0.178.0` instalado e `codex login status` informou sessão autenticada pelo ChatGPT. O processo oficial `codex app-server` iniciou por stdio; `initialize`, `account/read` sem atualização de token e `model/list` responderam, identificando tipo de conta `chatgpt` e nove modelos disponíveis. Nenhum `thread/start` ou `turn/start` foi enviado, portanto não houve geração de modelo nem verificação de quota, latência ou resposta. Nenhum arquivo de credencial foi lido. Isso verifica apenas instalação, autenticação oficial e parte do protocolo; não remove o bloqueio Windows do provider Freefall nem habilita Codex no TENET.

O TENET adiciona apenas diagnóstico com `codex --version` e `codex login status`; nenhum texto é enviado. `codex exec --disable` não fornece garantia suficiente: o pedido upstream por opção sem ferramentas está aberto e há um relato no CLI `0.178.0` de Code Mode executando apesar das flags. O schema gerado localmente com `codex app-server generate-ts --experimental` não possui `thread/start.isolatedDynamicTools`, então essa versão não confirma a alternativa experimental do app-server mais novo. O app-server documenta que a nova política remove ferramentas nativas/MCP, exige resposta `isolatedDynamicTools: true` antes de `turn/start` e preserva hooks gerenciados; estes ainda precisam de um gate próprio. O chat Codex segue desativado.

Fontes adicionais: [pedido upstream por `--no-tools`](https://github.com/openai/codex/issues/60069), [relato de Code Mode apesar de flags no `0.178.0`](https://github.com/openai/codex/issues/68897), [schema de `thread/start`](https://github.com/openai/codex/blob/main/codex-rs/app-server-protocol/src/protocol/v2/thread.rs) e [README do app-server sobre ferramentas isoladas e hooks](https://github.com/openai/codex/blob/main/codex-rs/app-server/README.md).
