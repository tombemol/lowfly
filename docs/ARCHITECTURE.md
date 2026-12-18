# Arquitetura do TENET Desktop

Status: decisões da Fase 0; o upstream foi incorporado como submódulo fixado na Fase 1.
Idioma de produto: Português brasileiro; arquitetura preparada para inglês.
Identidade visual: interface TENET própria; não copiar telas ou marca do Freefall.

## Decisões

1. **Shell desktop:** Tauri 2, React, TypeScript strict, Vite e CSS com design tokens. A interface usa comandos/eventos Tauri tipados; não acessa diretamente APIs de automação nem o WebSocket do cérebro.
2. **Host nativo:** Rust controla janelas Tauri, bandeja, atalhos, estado das sessões, processos filhos, consentimento, canal local, SQLite, Windows UI Automation e backends Windows de captura/entrada.
3. **Motor:** Python derivado do Freefall, inicialmente fixado no commit `2a563a4d4ed8cb9bc462d7e97de3753e4363d534` (`main` observado em 17/12/2026). A tag v0.3.0 `8fc22dd0255aebf05d1aa777dd2920ebdcdd472a` permanece registrada como referência de auditoria. Na Fase 1, o repositório foi incorporado em `vendor/freefall` como submódulo fixado; manter as diferenças TENET fora do upstream e revisáveis.
4. **Protocolo:** preservar o protocolo v1 do Freefall quando for compatível; qualquer extensão deve alterar primeiro o schema e ter contrato de compatibilidade testado. Versões incompatíveis negociam versão e falham com diagnóstico claro.
5. **Armazenamento:** SQLite para configurações não secretas, histórico mínimo, estado e migrações. Segredos no Windows Credential Manager ou DPAPI; não no banco em texto puro.
6. **Distribuição:** MSI Windows. O instalador contém a UI, o host Rust e o Python/engine com dependências lockadas. O MSI e binários distribuídos precisam ter um plano de assinatura antes de um GO de release.

## Diagrama de componentes

```mermaid
flowchart LR
    UI[React + TypeScript\nUI TENET] <-->|Tauri IPC tipado| HOST[Rust host\nprocesso, consentimento, SQLite, STOP]
    HOST <-->|WebSocket loopback\nprotocolo versionado| ENGINE[Python engine\nplanner, safety gate, providers, MCP]
    HOST --> WIN[Backends Windows\nWGC, UI Automation, hooks, input]
    WIN --> APP[Aplicativo explicitamente autorizado]
    HOST --> VAULT[Credential Manager / DPAPI]
    HOST --> DB[(SQLite\nconfiguração e histórico mínimo)]
    ENGINE --> AI[Provedor local ou externo\napós consentimento da sessão]
```

## Limites entre componentes

### Interface React/Tauri

- Dashboard, estados, chat, plano, confirmação, histórico e configurações.
- Estados são explícitos: ocioso, ouvindo, interpretando, planejando, executando, aguardando confirmação, concluído, interrompido e erro.
- A tela não decide permissões. O host Rust valida modo, alvo, capacidades, sessão de consentimento e confirmação antes de abrir qualquer caminho de captura ou entrada.
- `STOP` em toda tela ativa envia cancelamento ao host; o host interrompe provedores, engine e tarefas de automação e libera entradas retidas.
- A interface própria do TENET é excluída das fontes de captura sempre que a API permitir; se isso não puder ser garantido, a captura fica pausada quando a janela TENET se sobrepõe ao alvo.

### Host Rust e Windows

- Uma única autoridade por sessão controla processo-alvo por PID e hora de início. Janela fechada, PID reutilizado, foco incompatível ou captura inválida interrompem a sessão.
- `CHAT` não captura nem executa entrada. `OBSERVE` envia imagens somente após consentimento. `GUIDE` não executa comandos. `DRY-RUN` mostra o plano e não posta entrada. `BACKGROUND` só atua dentro de alvo autorizado. `DRIVE` permanece feature flag desligada até os gates de segurança da Fase 6.
- Usar os crates `clients/core` e `clients/windows` do upstream quando a API permitir integração. Não substituir Win32/UIA maduros por automação baseada somente em coordenadas.
- Preferir `InvokePattern`, `ValuePattern`, `SetFocus` e alvos de UIA. Mensagens de janela ficam restritas à instância autorizada. `SendInput` somente em Drive, nunca em background silencioso.
- Captura e entrada param se não for possível confirmar alvo, consentimento, hook de emergência ou estado de proteção visual sensível.

### Engine Python

- Isolar o processo e comunicar somente pelo contrato local autenticado. O host escolhe porta efêmera, inicia o engine, aguarda readiness, valida versão e encerra o processo em fechamento/cancelamento.
- Usar o planner, parser, safety gate, adapters, fake provider e MCP existentes após revisão de cada versão.
- Separar status de ação: planejada, aprovada, enviada, observada, confirmada, recusada, falhou ou cancelada. Comando enviado não prova resultado.
- Defaults de execução: provedor Demo/fake e dry-run, sem chave, sem rede e sem captura real.
- O caminho experimental de chat Ollama fica fora de `freefall run`: um bridge Python chama diretamente `OpenAICompatibleProvider.stream()` com contexto textual efêmero, `images=()` e `tools=()`. O endpoint é fixo em `127.0.0.1:11434`; a lista filtra entradas com metadados remotos, tags cloud e sem tamanho local positivo, sem baixar modelos. O chat não inicia executor/captura e grava apenas metadados de provider/mode/status/duração. A integração exige consentimento explícito para texto; o servidor ainda pode encaminhar pedidos segundo sua configuração, por isso o usuário deve desativar Ollama Cloud para exigir inferência local.

### Provedores e Codex

- Registro por capacidades: texto, imagem, streaming, decisão estruturada, ferramentas, STT e TTS. O seletor mostra apenas capacidades detectadas e testadas na instalação atual.
- Para cada provider, o usuário escolhe o endpoint e modelo; o host testa conectividade e comunica limites de formato, multimodalidade, timeout e uso local/remoto.
- O Codex será um adapter separado que chama o CLI/app-server oficial. Não ler `auth.json`, cookies ou tokens; usar o mecanismo de login oficial. O provider Freefall atual bloqueia Windows por não possuir checagem nativa de confiança do executável. A documentação oficial oferece stdio JSONL como transporte suportado; WebSocket é experimental e sem suporte. O protocolo e os recursos do app-server ainda exigem detecção de versão/capacidades, validação nativa de ACL no Windows e falha fechada diante de incompatibilidade. Um diagnóstico local de `initialize`, `account/read` e `model/list` está registrado em `COMPATIBILITY.md`; ainda não houve geração ou integração no TENET.
- O painel atual do Codex é somente diagnóstico: verifica a instalação e o login oficial, sem enviar prompts. `codex exec --disable` não é aceito como isolamento de ferramentas. A integração de chat fica bloqueada até o app-server confirmar a API experimental `isolatedDynamicTools: true` e os hooks gerenciados serem controlados; ver [SECURITY.md](SECURITY.md) e [ROADMAP.md](ROADMAP.md).
- Providers locais não baixam modelos automaticamente. Antes de uma instalação de modelo, mostrar tamanho, espaço e requisitos estimados e exigir escolha explícita.

### Persistência e privacidade

- SQLite guarda configurações não sensíveis, eventos resumidos de tarefa, duração, provider, resultado, status e preferências.
- Por padrão, não persistir imagem, áudio, transcrição bruta, corpo completo de prompts nem valor de campos/UIA. Histórico desativável e com retenção configurável.
- Exportação de diagnóstico remove segredos, prompt, captura, áudio e texto digitado; a exportação passa por sanitização e prévia.
- Sem telemetria obrigatória.

## Integração upstream e manutenção

- Origem fixada em `walidboulanouar/freefall`, commit `2a563a4d4ed8cb9bc462d7e97de3753e4363d534` em `vendor/freefall`; atualização exige diff da origem, revisão de segurança, licença, testes e novo registro aqui.
- Preservar MIT e avisos originais dos componentes derivados. Manter `THIRD_PARTY_NOTICES.md` e inventário das dependências distribuídas.
- Não manter um fork silencioso com alterações em arquivos upstream. Preferir camada de integração e patches pequenos com referência aos caminhos e commit de origem.
- Não incluir cliente macOS Swift no build Windows. A estrutura upstream permanece intacta na área vendorizada para atualizações auditáveis.

## Decisões ainda condicionadas a teste

- O submódulo fixado foi escolhido para manter a origem e o diff atualizáveis; `git clone --recurse-submodules` é necessário para builds de produto.
- Versões exatas do Tauri, React, Vite, TypeScript e crates próprias serão pinadas no lockfile depois de build Windows limpo e revisão de compatibilidade.
- Canal local: manter WebSocket loopback do protocolo somente com autenticação obrigatória e porta efêmera; se a prova atual não satisfizer o modelo de ameaça local, usar pipe nomeado autenticado ou envelope de sessão com nonce e MAC.
- SQLite implementado pelo host Rust com migrações versionadas; nenhuma query direta da UI a tabelas sem validação do host.
- O front-end segue princípios de acessibilidade, foco previsível, feedback imediato e animações reduzidas respeitando `prefers-reduced-motion`. A skill Impeccable não estava disponível neste ambiente; essa limitação foi registrada e os princípios de design correspondentes serão aplicados.

## Versões do MVP Windows

- React `19.3.1`, TypeScript `7.1.2` strict, Vite `8.4.4`, `@tauri-apps/api` `2.13.0` e CLI `2.13.1`.
- Rust mínimo `1.92` devido ao Tauri `2.13.1`; SQLite vem de `rusqlite 0.44.0` com SQLite embutido.
- Dependências JavaScript e Rust ficam exatas nos manifests e lockfiles. O MSI permanece desativado até a Fase 7.

## Fonte e compatibilidade de plataforma

Tauri 2 usa WebView2 no Windows e requer Microsoft C++ Build Tools para desenvolvimento; WebView2 vem no Windows 10 1803 ou posterior. O cliente upstream de captura documenta Windows 10 1903 ou posterior para Windows.Graphics.Capture. Ver [pré-requisitos Tauri](https://v2.tauri.app/start/prerequisites/) e [auditoria upstream](UPSTREAM_AUDIT.md).
