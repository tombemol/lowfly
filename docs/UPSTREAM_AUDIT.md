# Auditoria técnica do Freefall

> Registro histórico do protótipo TENET, de 17/12/2026. Não descreve o LowFly de hoje: veja o [README](../README.md) e [SECURITY.md](SECURITY.md).

Data da auditoria: 17/12/2026
Escopo: código do cliente Windows, cérebro Python, protocolo, segurança, voz, provedores, MCP, testes, empacotamento, issues e licenças.

## Repositório TENET no início da auditoria

O workspace estava em um diretório local de desenvolvimento, branch `master`, com um único commit inicial e sem remoto configurado. O repositório continha apenas o README de apresentação do T3 Code e `assets/icon.svg`; não havia alterações locais pendentes. Nenhum código do Freefall foi copiado para este workspace durante a auditoria.

## Versões upstream fixadas para esta análise

| Referência | Commit | Uso nesta auditoria |
|---|---|---|
| Tag `v0.3.0` | `8fc22dd0255aebf05d1aa777dd2920ebdcdd472a` | Versão indicada como referência inicial pelo projeto TENET. |
| `main` observada em 17/12/2026 | `2a563a4d4ed8cb9bc462d7e97de3753e4363d534` | Candidato inicial para reutilização, pois inclui correções posteriores à publicação. |

Na coleta, `main` estava três commits à frente da tag. O diff posterior à tag não alterava `clients/windows`; incluía ajustes do site, documentação, testes e uma correção no motor que limita repetições quando todas as linhas de uma resposta são recusadas. A auditoria foi feita sobre um clone temporário, sem executar os testes do upstream.

**Decisão da auditoria:** usar `2a563a4d4ed8cb9bc462d7e97de3753e4363d534` como commit-base inicial, sujeito à revisão dos testes relevantes e à seleção de correções posteriores. Na Fase 1, esse commit foi adicionado em `vendor/freefall` como submódulo; a auditoria em si foi concluída antes dessa integração.

## Arquitetura existente

O Freefall separa o produto em um cérebro Python portável e um cliente nativo por sistema operacional. O cérebro planeja, seleciona provedores, avalia risco e serve MCP. O cliente captura a tela, consulta acessibilidade, aplica as regras locais e executa ou recusa entradas. Os clientes se comunicam com o cérebro por um protocolo WebSocket versionado.

| Parte | Local upstream | Estado observado |
|---|---|---|
| Planejamento, parser de comandos, decisões e providers | `src/freefall/brain`, `commands.py`, `decide/`, `providers/` | Implementados em Python. O executor recebe linhas do modelo, passa por parser e validação, e reporta ações e resultados. |
| Protocolo | `protocol/freefall-protocol.v1.json`; implementação Rust em `clients/protocol/` | JSON Schema versionado; mensagens JSON e quadros binários para mídia. Há testes de compatibilidade entre Python, Rust e o cliente macOS. |
| Núcleo compartilhado | `clients/core/` | Sessão, transporte, consentimento, divulgação de provedores, privacidade, segurança, fakes e estado de teclas pressionadas. |
| Cliente Windows | `clients/windows/` | CLI Rust `freefall-windows`; não contém React, Tauri, bandeja ou interface desktop. |
| Cliente macOS | `app/` | Aplicativo Swift/SwiftUI com experiência gráfica. Partes de tela, permissões e voz são específicas do macOS. |
| Voz | `src/freefall/audio/` | STT e pipeline de áudio em Python; `sounddevice` e o extra `local-stt` são opcionais. O cliente Windows publicado não implementa microfone nem push-to-talk. Não foi encontrada síntese local de fala no cliente Windows. |
| MCP | `src/freefall/mcp/` | Servidor stdio e HTTP local; HTTP exige bearer token de pelo menos 32 caracteres. As chamadas passam pela sessão do cérebro. |
| Distribuição Windows | `clients/windows/packaging/`, `scripts/ci/` | MSI com WiX, Python embeddable, dependências hash-lockadas, CI Windows de build, testes de fixture e instalação/desinstalação. |

O export UIA limita a árvore a 3.000 elementos e profundidade 40. `IsPassword` desconhecido é tratado como sensível, junto com os descendentes. Isso não mascara pixels.

O consentimento do CLI fica salvo em `~/.freefall/client-consent.json` por conjunto de destinatários e pode ser reutilizado em sessões futuras. TENET precisa exigir consentimento por sessão.

Fontes principais: [README do cliente Windows](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/README.md), [layout de clientes](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/MONOREPO.md), [protocolo](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/protocol/README.md).

## O que existe no cliente Windows

| Capacidade | Implementação upstream | Limite que deve ser preservado no TENET |
|---|---|---|
| Identidade do alvo | PID e horário de criação do processo; enumeração de janelas visíveis e não ocultas. | Vincular cada tarefa à instância do processo; parar se ela encerrar ou o PID for reutilizado. |
| Captura | Windows.Graphics.Capture, D3D11 e JPEG. Full-screen usa o monitor primário. `--private APP` captura as janelas do processo-alvo sobre fundo preto e não envia quadro quando a captura falha ou não há janela. | O upstream ainda captura full-screen por padrão. TENET deve iniciar sem captura e exigir consentimento por sessão e alvo explícito. WGC teve relato de `0x80070005` em contexto restrito; não contornar a recusa do Windows. |
| Escala e monitores | Cliente é DPI-aware v2; coordenadas são pixels físicos. A captura full-screen usa o monitor primário; Private escolhe um monitor no início da sessão. | Multimonitor dinâmico requer implementação e teste. O cliente atual pede reiniciar a sessão ao mover o app para outro monitor. |
| UI Automation | `IUIAutomation`, cache limitado à árvore do alvo; limita profundidade/quantidade. Campos de senha e descendentes são omitidos; valor de senha não é consultado. | Isso protege valores da árvore, mas não prova que todo campo sensível seja identificado, nem mascara texto que apareça na imagem. TENET precisa redigir regiões sensíveis ou falhar fechado antes de enviar quadros. |
| Dry-run | Modo padrão; apresenta plano sem enviar eventos de entrada. Uma sessão real ainda pode capturar e enviar tela após consentimento. `--fake` usa quadros e backends simulados. | Para a primeira demo, usar exclusivamente o provedor `fake` e quadro sintético; nenhuma captura real ou chamada de rede. |
| Guide | O cliente recusa linhas de entrada no próprio cliente. Recursos de desenho do protocolo não são anunciados no Windows. | Orientações textuais até haver sobreposição própria validada. |
| Background | Exige `--private APP`; usa padrões UIA e mensagens para janelas do alvo sem mover o ponteiro. Atalhos com modificadores são recusados. Compatibilidade depende do app. | Ainda é automação real. Exige permissão da sessão, alvo verificado, STOP e confirmação de ações de risco. |
| Drive | Código de `SendInput`, hooks e rastreio de teclas existe, mas `clients/core/src/runner.rs` recusa `--mode drive`: falta consentimento gráfico e validação real completa em desktop. | Recurso desligado; não é correto anunciar como suportado nem contornar a recusa. |
| Interrupção | Hooks de baixo nível para ESC duplo, takeover do usuário e liberação de teclas/botões retidos. O README alerta que processos elevados podem impedir o hook de receber eventos. | Se o hook global falhar ou não puder ser instalado, qualquer modo que injeta entrada deve permanecer indisponível. Não operar em janela elevada. |
| Confirmação | CLI pede consentimento antes do primeiro quadro; `--yes` aceita os destinatários de dados. O cliente sem UI nega toda confirmação de ação. | Consentimento de envio de dados e confirmação de ação são decisões diferentes. TENET deve pedir confirmação real na UI e não persistir consentimento entre sessões. |

Fontes de implementação: [captura Windows](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/src/win/capture.rs), [UI Automation](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/src/uia.rs), [backend de acessibilidade](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/src/win/ax.rs), [runner compartilhado](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/core/src/runner.rs), [hooks](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/src/hooks.rs).

## Motor, provedores e integração Codex

O registro de providers contém adaptadores para OpenAI, Gemini, Anthropic, OpenRouter, DeepSeek, Vercel, endpoints compatíveis com OpenAI e serviços locais como Ollama, LM Studio e vLLM, além de `fake`. A existência do alias não garante que uma chave, modelo ou capacidade multimodal esteja disponível. O próprio projeto mantém dados de modelos testados e rotinas de diagnóstico; o TENET deve testar a conexão e reportar capacidades efetivas.

Para Chat TENET, chamar `Provider.stream()` diretamente com mensagens textuais, `images=()` e `tools=()`; não usar `freefall run`, que inicia captura mesmo em dry-run. O adapter experimental Ollama do TENET consulta `api/tags` no loopback e reutiliza `OpenAICompatibleProvider`; filtra entradas com `remote_host`/`remote_model`, tags cloud ou sem tamanho local positivo. Fixtures validam os caminhos e o streaming sem afirmar que uma geração real foi verificada. O endpoint Ollama pode encaminhar modelos hospedados, então loopback e catálogo filtrado não provam processamento offline; o servidor deve estar configurado para desabilitar cloud quando isso for requisito.

Há provider `chatgpt:` / `codex:` em `src/freefall/providers/chatgpt.py`. Ele inicia o `codex app-server` oficial, verifica `codex login status`, desativa ferramentas externas/MCP e exige que o modelo retorne somente uma ferramenta de comandos do Freefall. A implementação não lê token privado. Porém, `ownership_issue()` recusa o provider quando `os.getuid` não existe; portanto a integração está desativada no Windows upstream. A documentação oficial descreve stdio JSONL como suportado e marca WebSocket como experimental e sem suporte. A integração exige detecção de versão, leitura de capacidades, ACL nativa no Windows e testes de incompatibilidade antes de ser oferecida.

Diagnóstico adicional realizado em 17/12/2026: o Codex CLI local `0.178.0` informou sessão autenticada por `codex login status`. App-server iniciou por stdio e respondeu a `initialize`, `account/read` com `refreshToken:false` e `model/list` (nove modelos). Não foram iniciados thread nem turn; nenhuma geração ou consumo de modelo foi testado. O diagnóstico não leu arquivos de autenticação e não substitui a verificação de ACL nem a correção do bloqueio Windows no provider Freefall.

Fontes: [registro de providers](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/src/freefall/providers/__init__.py), [provider Codex](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/src/freefall/providers/chatgpt.py), [documentação oficial do Codex app-server](https://developers.openai.com/codex/app-server/).

## Segurança e privacidade observadas

- O cérebro aplica parser, verificação de risco, limites, confirmações e avaliação após ações. O prompt diz que texto da tela é dado não confiável; isso ajuda o modelo, mas não substitui a validação no executor.
- O cliente Windows verifica o alvo e restringe Private mode às janelas desse processo; conteúdo de senha é omitido da árvore UIA. Não foi encontrada uma camada Windows que oculte campos sensíveis dos pixels capturados.
- O brain usa loopback. O protocolo Rust prova a posse do token quando o próprio cliente iniciou o cérebro empacotado, mas uma sessão conectada a brain iniciado manualmente não é verificada da mesma forma. Isso não satisfaz, sem trabalho adicional, o requisito do TENET de canal local autenticado em todas as sessões.
- O upstream lê chaves do ambiente e fixa versões de dependências. A camada de integração TENET deve buscar segredos no Windows Credential Manager/DPAPI; não colocar chaves em argumentos, eventos de UI, histórico ou logs.
- `SECURITY.md` informa que `runs/*.jsonl` contém prompts, texto digitado e saídas do modelo. TENET não deve habilitar esse log bruto por padrão; deve registrar metadados sanitizados e nunca capturas/áudio sem opção explícita.
- O brain oferece MCP stdio e HTTP com bearer token. O MCP deve usar o mesmo contexto e validação de permissão da interface; não criar um caminho de execução paralelo.

Fonte: [política de segurança upstream](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/SECURITY.md).

## Voz e modos que ainda precisam ser feitos

O pipeline Python recebe áudio e faz STT; o extra `voice` instala `sounddevice`, e `local-stt` instala runtime ONNX para modelos locais. O cliente Windows distribuído continua baseado em texto; a issue [#1861](https://github.com/walidboulanouar/freefall/issues/1861) confirma a ausência de microfone/push-to-talk na experiência Windows v0.3.0. Não foi encontrada síntese Piper ou outra saída TTS local conectada ao cliente Windows.

O parser e o motor têm `dry-run`, `background`, `drive` e `guide`. `chat`, `observe` e `guide` do TENET podem reutilizar partes do motor, mas não são telas ou fluxos que o CLI Windows já forneça. A demo offline com UI, histórico SQLite e STOP também não existe upstream e será implementação própria.

## Issues e correções relevantes encontradas em 17/12/2026

| Issue | Evidência e consequência para TENET |
|---|---|
| [#1775](https://github.com/walidboulanouar/freefall/issues/1775) | A tag v0.3.0 foi publicada com testes de CI falhando (10 no relato). `main` posterior inclui correções de CI, mas o tag não deve ser tratado como build validado. |
| [#1783](https://github.com/walidboulanouar/freefall/issues/1783) | `GraphicsCaptureSession.IsSupported()` retornou Access Denied em contexto restrito; o autor informa que a causa não foi confirmada em desktop interativo comum. TENET deve mostrar o erro real e não tentar elevar privilégios ou contornar política. |
| [#1826](https://github.com/walidboulanouar/freefall/issues/1826) | Smart App Control bloqueou o `freefall-windows.exe` sem assinatura, apesar do Python empacotado assinado. A distribuição própria precisará validar a assinatura do executável e do MSI em um Windows com SAC habilitado. |
| [#1861](https://github.com/walidboulanouar/freefall/issues/1861) | Confirma que o cliente Windows aceita texto, sem push-to-talk. Voz não pode ser marcada como reutilizada no MVP. |
| [#1765](https://github.com/walidboulanouar/freefall/issues/1765) | O escape de `\n` e `\t` em uma linha de comando transforma partes de caminhos Windows em Return/Tab. Testes do TENET devem cobrir caminhos e caracteres literais antes de enviar texto ao executor. |
| [#1789](https://github.com/walidboulanouar/freefall/issues/1789) | Relato reproduz terceira tentativa do mesmo turno após erros 500 de parsing; uma resposta posterior com clique chegou ao backend de teste. Repetição precisa ser idempotente e limitada antes de habilitar automação. |
| [#1778](https://github.com/walidboulanouar/freefall/issues/1778) | Aliases novos de Gemini não eram normalizados para Google na divulgação de consentimento. TENET deve derivar destinatários de uma tabela central testada, não de labels dispersos. |

## Licença e atribuição

O repositório upstream declara MIT, copyright `Freefall contributors (2026)`. O workspace Rust também declara MIT. Dependências têm suas próprias licenças; por exemplo, `windows-rs` declara MIT ou Apache-2.0. O upstream fixa versões, tem Cargo.lock e verifica licenças permitidas em CI, mas isso não substitui um inventário de avisos do pacote TENET.

Quando o código for derivado, preservar o texto MIT e copyright original junto dos arquivos, registrar commit e caminhos de origem em `THIRD_PARTY_NOTICES.md`, gerar inventário das licenças transitivas do conteúdo empacotado e verificar assets separadamente. A licença MIT não concede direitos sobre marcas, serviços ou credenciais de terceiros.

Fontes: [LICENSE upstream](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/LICENSE), [manifesto Rust Windows](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/clients/windows/Cargo.toml), [guia de contribuição e licenças](https://github.com/walidboulanouar/freefall/blob/2a563a4d4ed8cb9bc462d7e97de3753e4363d534/CONTRIBUTING.md).

## Resultado da auditoria

O cérebro Python, o protocolo e o núcleo Rust de Windows são candidatos maduros para reutilização. A UI Windows, consentimento gráfico, proteção dos pixels sensíveis, SQLite, armazenamento protegido de chaves, Codex no Windows, voz de ponta a ponta e empacotamento assinado não estão prontos para serem reutilizados como funcionalidades TENET.

O Freefall é uma base de componentes, não um produto Windows pronto para o escopo do TENET. As validações pendentes daquela fase estão em [COMPATIBILITY.md](COMPATIBILITY.md). Os outros documentos foram reescritos depois, para o LowFly.
