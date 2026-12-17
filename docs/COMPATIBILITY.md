# Compatibilidade e dependências de plataforma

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
| STT local upstream | Extra ONNX opcional (`local-stt`); comentário upstream limita a Python 3.12/3.13; áudio usa extra opcional `sounddevice`. | Push-to-talk em fase posterior, desligado fora da sessão. | Wheels Windows, suporte pt-BR real, RAM/CPU, seleção de microfone e tamanho de download informado. |
| TTS | Piper/Windows Speech não foi identificado como recurso integrado ao cliente Windows Freefall. | Provider independente no roadmap. | Vozes Windows, Piper, cancelamento instantâneo e licenças de modelos/vozes. |
| Codex CLI | Provider Freefall usa `codex app-server`, mas a checagem de confiança atual retorna indisponível no Windows. Documentação oficial marca app-server experimental. | Sem disponibilidade anunciada até implementar ACL e teste de versão/recursos no Windows. | Instalação, `codex login status`, modelo autorizado e erro de plano, sem leitura de token privado. |
| Instalação | Freefall usa WiX 5 e MSI. Relato #1826 mostra Smart App Control bloqueando executável nativo não assinado. | MSI TENET só passa gate de release com assinatura validada e install/uninstall testados. | Smart App Control ativo, upgrade, rollback, uninstall e limpeza de processos/dados conforme escolha. |

Fontes: [pré-requisitos Tauri](https://v2.tauri.app/start/prerequisites/), [installer Tauri](https://v2.tauri.app/distribute/windows-installer/), [README Windows Freefall](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/README.md), [cargo upstream](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/Cargo.toml).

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
| Ausente no PATH | `pnpm`, `py`, `cl`, `msbuild`, `tauri` |

Essas detecções só descrevem o ambiente de desenvolvimento. Não demonstram build Tauri, compatibilidade do Windows 10, captura, UIA ou instalação MSI. A ferramenta de captura upstream depende de desktop interativo; qualquer execução em sessão restrita deve ser registrada como limitação, não mascarada como sucesso.
