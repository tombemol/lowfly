# Roadmap do TENET Desktop

Status inicial em 17/12/2026: Fase 0 documentada; implementação de produto ainda não começou. Não houve release nem build TENET.

## Plano por fases e gates

| Fase | Tarefas independentes | Critérios de aceite e evidências exigidas |
|---|---|---|
| 0 — Auditoria e fundação | Fixar commit upstream; mapear Windows, engine, protocolo, providers, voz, segurança, licenças e issues; documentar arquitetura e plano; preparar CI Windows e regras de arquivos locais. | Documentos da auditoria completos; commit-base claro; arquitetura e ameaças registradas; nenhum recurso upstream descrito como pronto sem evidência. Job Windows valida documentos e links internos. **GO** apenas com documentos revistos e plano testável. |
| 1 — MVP funcional | Criar shell Tauri; painel TENET próprio; supervisor Rust; iniciar/parar backend Python; conectar por protocolo local autenticado; Demo/fake; chat textual; dry-run; SQLite; histórico mínimo; STOP; diagnóstico de engine. | Um fluxo offline: abrir app → motor conectado → selecionar Demo → enviar pedido → mostrar plano → simular → exibir resultado → registrar histórico → STOP cancela → fechar sem processo órfão. Nenhuma chave, tela real, áudio ou rede. Testes automatizados com engine e fixtures. |
| 2 — Provedores reais | Adaptadores OpenAI, Gemini, Anthropic, OpenRouter, Ollama e endpoint OpenAI-compatible; detecção/listagem e teste; erros de credencial/modelo/timeout; vault; limites e divulgação por provider; estudo do Codex Windows. | Ao menos um provider remoto e Ollama ou Demo funcionam ponta a ponta; chave protegida; logs e exportação sem segredos; modelo/capacidades confirmados por teste, não por string de catálogo. Codex só aparece se ACL e app-server oficial forem compatíveis. |
| 3 — Observação e automação Windows | Captura por janela; monitor/DPI; UIA; mascaramento de campos sensíveis; Observe; Guide; Dry-run com imagem; autorização de alvo; Background; confirmação; STOP/ESC; verificação após cada ação. | Testes em fixture Windows e Notepad autorizado: primeiro plano dry-run, depois ação de baixo risco em Background; provar processo-alvo e mostrar que outra janela não mudou. Falha de captura, alvo ou hook encerra sem entrada. Drive permanece desligado. |
| 4 — Voz | Push-to-talk Ctrl+Space configurável; captura explícita; STT local Whisper/alternativa Windows; pt-BR; transcrição parcial; seleção de microfone; TTS local Piper ou voz Windows; cancelamento e privacidade. | Áudio gravado somente durante push-to-talk; comando pt-BR transcrito, interpretado e respondido de forma verificável; STOP silencia e encerra captura. Nenhum modelo baixado automaticamente. |
| 5 — Experiência premium | Janela flutuante; bandeja; atalhos; tema escuro e tokens; indicadores de estado; internacionalização; acessibilidade; configurações; histórico/retention; animações reduzidas. | Nenhum botão fictício; foco e acessibilidade revisados; janela não rouba foco; controles explicam captura/mic ativos; tarefas interrompíveis na janela e tray. |
| 6 — Automação avançada | MCP local; multi-monitor; verificação de resultado; recovery/idempotência; sessões e capacidades; Drive condicionado; hardening contra injection. | MCP passa pelas mesmas permissões; Drive desligado até teste Windows interativo de foreground, hooks, takeover, entradas retidas, ação sensível e cancelamento. Cada modo avançado tem evidência de segurança. |
| 7 — Distribuição | Empacotar runtime Python; MSI; assinatura; atualização/reversão; desinstalação; CI Windows; documentação de uso/diagnóstico; SBOM/licenças. | Instala, atualiza e desinstala em Windows 10/11 suportados; executa offline Demo; não deixa processo órfão; assinatura verificada com Smart App Control; checksum e licenças publicados. Release oficial depende de autorização explícita. |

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

Ao fim de cada fase, atualizar aqui o SHA do commit isolado, funcionalidades, testes com resultado, bugs, limitações, riscos e status GO/NO-GO. A Fase 0 não reivindica testes de produto: apenas auditoria de fontes e documentos. A primeira fase de implementação começa após o checkpoint desta auditoria.
