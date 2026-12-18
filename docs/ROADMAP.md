# Roadmap do TENET Desktop

Status atualizado em 17/12/2026: Fase 0 concluída e commitada (`a05236c`). Fase 1 implementada em `f4e3b1e`, concluída com **GO local**. A Fase 2 recebeu o primeiro incremento: chat textual Ollama com fixtures e consentimento na UI. Continua **NO-GO** porque o ambiente não tem Ollama/modelo e nenhuma geração real foi executada; Codex CLI `0.178.0` tem apenas diagnóstico local de instalação/login, sem envio de prompt. Nenhum MSI ou release TENET foi criado.

## Plano por fases e gates

| Fase | Tarefas independentes | Critérios de aceite e evidências exigidas |
|---|---|---|
| 0 — Auditoria e fundação | Fixar commit upstream; mapear Windows, engine, protocolo, providers, voz, segurança, licenças e issues; documentar arquitetura e plano; preparar CI Windows e regras de arquivos locais. | Documentos da auditoria completos; commit-base claro; arquitetura e ameaças registradas; nenhum recurso upstream descrito como pronto sem evidência. Job Windows valida documentos e links internos. **GO** apenas com documentos revistos e plano testável. |
| 1 — MVP funcional | Criar shell Tauri; painel TENET próprio; supervisor Rust; iniciar/parar backend Python; conectar por protocolo local autenticado; Demo/fake; chat textual; dry-run; SQLite; histórico mínimo; STOP; diagnóstico de engine. | Um fluxo offline: abrir app → motor conectado → selecionar Demo → enviar pedido → mostrar plano → simular → exibir resultado → registrar histórico → STOP cancela → fechar sem processo órfão. Nenhuma chave, tela real, áudio ou rede. Testes automatizados com engine e fixtures. CI Windows compila/testa e audita dependências; outro job verifica segredos no histórico. |
| 2 — Provedores reais | Adaptadores OpenAI, Gemini, Anthropic, OpenRouter, Ollama e endpoint OpenAI-compatible; detecção/listagem e teste; erros de credencial/modelo/timeout; vault; limites e divulgação por provider; estudo do Codex Windows. | Ao menos um provider remoto e Ollama ou Demo funcionam ponta a ponta; chave protegida; logs e exportação sem segredos; modelo/capacidades confirmados por teste, não por string de catálogo. Codex só aparece se ACL e app-server oficial forem compatíveis. |
| 3 — Observação e automação Windows | Captura por janela; monitor/DPI; UIA; mascaramento de campos sensíveis; Observe; Guide; Dry-run com imagem; autorização de alvo; Background; confirmação; STOP/ESC; verificação após cada ação. | Testes em fixture Windows e Notepad autorizado: primeiro plano dry-run, depois ação de baixo risco em Background; provar processo-alvo e mostrar que outra janela não mudou. Falha de captura, alvo ou hook encerra sem entrada. Drive permanece desligado. |
| 4 — Voz | Push-to-talk Ctrl+Space configurável; captura explícita; STT local Whisper/alternativa Windows; pt-BR; transcrição parcial; seleção de microfone; TTS local Piper ou voz Windows; cancelamento e privacidade. | Áudio gravado somente durante push-to-talk; comando pt-BR transcrito, interpretado e respondido de forma verificável; STOP silencia e encerra captura. Nenhum modelo baixado automaticamente. |
| 5 — Experiência premium | Janela flutuante; bandeja; atalhos; tema escuro e tokens; indicadores de estado; internacionalização; acessibilidade; configurações; histórico/retention; animações reduzidas. | Nenhum botão fictício; foco e acessibilidade revisados; janela não rouba foco; controles explicam captura/mic ativos; tarefas interrompíveis na janela e tray. |
| 6 — Automação avançada | MCP local; multi-monitor; verificação de resultado; recovery/idempotência; sessões e capacidades; Drive condicionado; hardening contra injection. | MCP passa pelas mesmas permissões; Drive desligado até teste Windows interativo de foreground, hooks, takeover, entradas retidas, ação sensível e cancelamento. Cada modo avançado tem evidência de segurança. |
| 7 — Distribuição | Empacotar runtime Python; MSI; assinatura; atualização/reversão; desinstalação; CI Windows; documentação de uso/diagnóstico; SBOM/licenças. | Instala, atualiza e desinstala em Windows 10/11 suportados; executa offline Demo; não deixa processo órfão; assinatura verificada com Smart App Control; checksum e licenças publicados. Release oficial depende de autorização explícita. |

## Tarefas da Fase 1

| ID | Tarefa | Aceite | Estado |
|---|---|---|---|
| F1-01 | Fixar o Freefall como submódulo | `vendor/freefall` aponta para o SHA auditado e o MIT permanece acessível. | Concluída |
| F1-02 | Criar shell React/TypeScript strict e Tauri 2 | Build frontend e compilação Windows do host; UI própria em pt-BR com estados reais. | Concluída; produção frontend e binário Tauri compilados no Windows |
| F1-03 | Iniciar motor Python local com sessão autenticada | Owner token aleatório por execução; somente loopback; demo usa ambiente isolado e provider fake. | Concluída; cliente sem token recusado e sessão autenticada verificados |
| F1-04 | Executar Demo em dry-run e cancelar via STOP | Cliente Freefall `--fake`; confirmar resposta scripted; cancelamento termina o processo. | Concluída; UIA verificou resposta, tarefa concluída e STOP em uma segunda tarefa |
| F1-05 | Persistir histórico mínimo em SQLite | Apenas hora/status/duração/provider/mode; sem solicitação, imagem, áudio ou saída bruta. | Concluída; registros concluído/interrompido lidos e prompt ausente do esquema |
| F1-06 | Validar ciclo de vida e segurança no runner Windows | Teste offline, build/test Rust + TypeScript e encerramento sem processo órfão. | Concluída localmente; janela fechada e engine filho encerrado |

### Relatório do checkpoint Fase 1 — GO local

- Interface React/Tauri aberta em Windows 11; estado visível `Motor conectado` via WebSocket local autenticado.
- A UI enviou uma solicitação; Freefall Demo respondeu com o roteiro fixo, mostrou conclusão e criou histórico SQLite.
- Uma segunda tarefa foi parada pelo botão STOP; UI exibiu `Tarefa interrompida pelo TENET.`
- O banco de teste mostrou os estados `completed` e `stopped`, com duração/provider/mode e sem coluna de prompt/texto. As linhas criadas pelo teste foram removidas após a verificação.
- Fechar a janela encerrou o processo Python filho; não restou `freefall serve` ou `tenet-desktop.exe` em execução.
- A revisão encontrou e corrigiu uma corrida em que duas chamadas simultâneas podiam iniciar tarefas Demo; a reserva do slot agora permanece bloqueada até a tarefa ser registrada e há teste Windows para a concorrência.
- Verificações locais: `npm run build`; `npm audit --audit-level=moderate` (0 vulnerabilidades); `pip-audit` (nenhuma vulnerabilidade conhecida nas distribuições instaladas; o pacote Freefall local não é publicado no PyPI); `cargo audit` (sem advisories de vulnerabilidade; três avisos de crates upstream sem manutenção e sem correção disponível); Gitleaks 8.30.1 (3 commits examinados, sem vazamentos); `cargo build`; `cargo test` do host (5/5); `cargo clippy --all-targets -- -D warnings`; suíte Rust Windows do Freefall (93/93); `scripts/ci/test-demo.py`; validação dos documentos e `git diff --check`.
- Limites: sem provider real, voz, captura de tela, automação real, bandeja, MSI, assinatura ou execução da CI no GitHub. O repositório ainda não tem remoto configurado. O fluxo manual da UI foi validado localmente; a CI usa E2E protocolar com backends fake. A auditoria Rust marca `zbus_names`, `zvariant` e `zvariant_derive` do lockfile upstream como sem manutenção; não há versão corrigida indicada.

O MVP inicial não envia o pedido a um provider real: o Fake responde um roteiro fixo do Freefall e a interface informa essa limitação. O protocolo passa por loopback e owner proof; a imagem e os comandos ficam em backends fake e no modo dry-run.

### Checkpoint de estudo do Codex — 17/12/2026

- **Feito:** CLI `0.178.0` encontrado; autenticação oficial reportada; `app-server` stdio respondeu a `initialize`, `account/read` e `model/list` (9 modelos). Documentação ajustada para distinguir stdio suportado de WebSocket experimental/sem suporte.
- **Não feito:** nenhuma geração ou uso de quota; nenhuma leitura de token/arquivo de credenciais; nenhuma integração no TENET. A ACL do executável, o bloqueio Windows do provider Freefall e o isolamento de ferramentas ainda precisam de validação.
- **Status:** diagnóstico local aprovado como evidência de protocolo e login; Codex continua indisponível no produto. O gate da Fase 2 continua **NO-GO**.

### Checkpoint de segurança do Codex — 17/12/2026

- **Commit:** `f179dd5` (`feat: add Codex CLI diagnostics and consent gate`).
- **Implementado:** a interface pode verificar `codex --version` e `codex login status` pelo CLI oficial. A tela não habilita chat e nenhum prompt é passado ao Codex.
- **Bloqueio:** `codex exec` não oferece uma allowlist oficial de zero ferramentas; o pedido upstream por `--no-tools` continua aberto. Um relato de bug para `0.178.0` descreve Code Mode executando apesar de flags `--disable`. O TENET não usa flags de desativação nem o parser de eventos como controle preventivo, porque essa evidência chega depois da execução.
- **Alternativa em estudo:** o app-server mais recente documenta `thread/start.isolatedDynamicTools` como experimental. O schema gerado pelo CLI instalado `0.178.0` não contém esse campo. Se futura versão aceitar a API, inicializar com `capabilities.experimentalApi: true` e enviar `turn/start` somente após resposta `isolatedDynamicTools: true`, com thread ephemeral, `environments: []`, `dynamicTools: []`, sem capability roots e depois de controlar hooks gerenciados.
- **Privacidade:** o código TENET não abre nem interpreta arquivos de credencial e não envia texto a um provider. `login status` consulta a sessão pelo mecanismo oficial do próprio CLI.
- **Status:** **NO-GO** para chat Codex até a política sem ferramentas ser confirmada em versão compatível e hooks/cancelamento passarem validação.

### Checkpoint Fase 2 — chat textual Ollama, 17/12/2026

- **Commit de implementação:** `cf65201` (`feat: add Ollama text chat bridge`).

- **Implementado:** seleção Demo/Ollama; lista dos modelos anunciados pelo endpoint loopback sem baixar modelos; filtragem de entradas com metadados remotos, tags cloud ou sem tamanho local positivo; exibição do tamanho reportado pelo serviço; consentimento explícito para texto com aviso de possível encaminhamento externo; chat com até 12 mensagens recentes em memória; `Provider.stream()` do Freefall com `images=()` e `tools=()`; solicitação/contexto em stdin do subprocesso; saída incremental; STOP mata o processo; turnos interrompidos são removidos do contexto; histórico guarda apenas provider, modo, status e duração; timeout de 310 segundos alinhado ao timeout de leitura local do adapter.
- **Testes locais:** fixtures Python (10/10), incluindo protocolo JSONL em stdin/stdout e filtro cloud/remoto; host Tauri (10/10), incluindo exigência do evento final `done`; `cargo build --locked`; `cargo fmt --check`; Clippy sem warnings; TypeScript/Vite `npm run build`; Demo autenticado passou; documentos e links locais passaram; `npm audit` encontrou 0 vulnerabilidades; `cargo audit` passou sem avisos para 386 crates do lockfile.
- **Limites:** CLI/servidor Ollama e modelo não estão instalados; nenhuma resposta real, desempenho, RAM/VRAM ou cancelamento com servidor ativo foi medido. A filtragem de `/api/tags` não comprova configuração de cloud nem capacidade real; o usuário deve desativar Ollama Cloud para exigir inferência local. Ainda faltam testes E2E de UI e processo completo. OpenAI, Gemini, OpenRouter, Anthropic, Codex integrado e armazenamento seguro desses providers ainda não estão disponíveis.
- **Status:** **NO-GO** no gate da Fase 2 até uma geração real autorizada e a implementação do vault seguro para providers. Nenhuma inferência foi enviada a serviço externo durante esta implementação.

## Tarefas da Fase 0

| ID | Tarefa | Aceite | Estado |
|---|---|---|---|
| F0-01 | Inspecionar workspace e alterações locais | Path/branch/status documentados; trabalho existente preservado. | Concluída |
| F0-02 | Fixar tag e commit atual do Freefall | SHA do v0.3.0 e SHA de `main`; diferenças pós-tag registradas. | Concluída |
| F0-03 | Auditar cliente Windows, protocolo, consentimento e modos | Tabela de capacidades com implementado, ausente e limitações. | Concluída |
| F0-04 | Auditar providers, Codex, áudio, MCP e empacotamento | Comportamento Windows e limites registrados com fontes. | Concluída |
| F0-05 | Revisar issues e licenças | Bugs/release issues e requisitos de atribuição registrados. | Concluída |
| F0-06 | Definir arquitetura, segurança e compatibilidade | Decisões, riscos e gates nas docs. | Concluída |
| F0-07 | Gerar plano de testes por fase | Testes e critérios verificáveis antes da implementação. | Concluída |
| F0-08 | Configurar arquivos locais e validação de documentação no runner Windows | `.gitignore` cobre artefatos e segredos; GitHub Actions valida documentos e links locais. Execução remota ainda não observada sem remoto configurado. | Concluída localmente |

## Plano de testes verificáveis

- **Unitários:** máquina de estados, parser/serialização, normalização de providers, validação de ações, confirmação, cancelamento, masking, retention e sanitização de logs.
- **Integração:** Tauri host inicia o backend; handshake autenticado; protocolo válido; reconexão; timeout; erro de inicialização; provider Fake e dry-run; SQLite/migrações; morte do processo limpa o canal.
- **Windows fixture/E2E:** janela fixture com campo normal, campo senha e botão; WGC apenas do alvo; UIA sem senha; ação recusada fora do alvo; app fechado/PID substituído; STOP libera input; DPI e múltiplos monitores.
- **Segurança:** prompt injection visual não muda solicitação/permissão; consentimento pendente não envia imagem/áudio; confirmações não são respondidas por IA; teste de segredo em log/export; API local sem auth é recusada; repetição do mesmo comando não duplica efeitos.
- **Empacotamento:** build Windows real, assinatura, Smart App Control, install/upgrade/uninstall, primeira execução offline Demo e ausência de processos órfãos.

Não se executa teste destrutivo em aplicativo de produção. O gate Windows real exige runner Windows para compilação e fixture; a aprovação final de Background exige também evidência em desktop Windows interativo. Build Linux não substitui nenhum desses resultados.

## Registro de checkpoints

Ao fim de cada fase, atualizar aqui o SHA do commit isolado, funcionalidades, testes com resultado, bugs, limitações, riscos e status GO/NO-GO. A Fase 0 validou documentos e auditoria de fontes, mas não reivindicou testes de produto. A Fase 1 só recebe GO com execução observada do app e de seus processos; compilar ou passar o teste de protocolo não basta.
