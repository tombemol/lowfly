# LowFly 1.0 — Skydive Open-Source para Windows

**Controle o Windows pela voz, sem limite semanal de uso — com sua chave de API ou entrando com sua conta ChatGPT.** O LowFly vê a tela, conversa em português brasileiro e usa mouse e teclado para executar tarefas. O aplicativo é gratuito e de código aberto; provedores de IA podem cobrar pelo uso.

[![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?logo=windows)](README.md)
[![Rust + TypeScript](https://img.shields.io/badge/Rust%20%2B-TypeScript-3178C6)](.)
[![Licença MIT](https://img.shields.io/badge/licença-MIT-blue)](../../LICENSE)
[![Idioma principal](https://img.shields.io/badge/idioma-pt--BR-009739)](README.md)

> Esta pasta contém o aplicativo desktop LowFly 1.0. O motor de linha de comando e TUI legado continua em `../../apps/lowfly/`.

## O que o LowFly faz

- **Voz ao vivo e controle real do Windows.** Pressione `Ctrl+Espaço` e fale. O LowFly localiza controles com UI Automation e OCR, amplia áreas pequenas e pode mostrar uma grade de coordenadas. Se você usar o mouse ou teclado, a automação aguarda e retoma sozinha quando você termina.
- **Oito provedores, incluindo sua conta ChatGPT.** Use Gemini Live, OpenAI Realtime, OpenAI Responses com login ChatGPT (OAuth 2.0 + PKCE), Claude, Grok, OpenRouter, Groq, Ollama local ou um servidor compatível configurado por você.
- **Memória persistente em Markdown.** O LowFly cria `Documentos\LowFly Vault` ou usa uma Vault do Obsidian escolhida por você. Pode consultar memórias com `recall_memory` e salvar notas Markdown com `save_memory`.
- **Relatórios após cada chamada.** Ao encerrar uma sessão, salva relatório Markdown e JSON com métricas de latência, taxa de acerto e pontos de melhoria. Os relatórios também aparecem em `Relatorios/` na Vault e ficam prontos para copiar.
- **Privacidade e segurança no fluxo.** Credenciais são protegidas com Windows DPAPI. HUD e overlay são excluídos da captura. Ações de risco passam pelas regras de confirmação do aplicativo. Com o LowFly desligado, ele não envia áudio nem tela.

## Como funciona

```mermaid
flowchart LR
    U[Você: voz ou texto] --> H[HUD LowFly]
    H --> E[Motor de sessão]
    E --> P{Provedor / modelo}
    P -->|Realtime| R[Gemini Live ou OpenAI Realtime]
    P -->|Responses / cascade| C[ChatGPT, Claude, Grok, OpenRouter, Groq, Ollama ou servidor customizado]
    R --> E
    C --> E
    E --> O[Olhos: captura, UIA, OCR, zoom e coordenadas]
    O --> W[Mãos: mouse e teclado do Windows]
    W --> O
    E <--> V[Vault: memória e relatórios]
```

O HUD e o overlay não entram na imagem enviada ao modelo. Quando a sessão está ativa, imagem e áudio podem ser enviados ao provedor escolhido para processar seu pedido; a transcrição pode usar outro serviço quando o modo de conversa exigir. Veja [Privacidade e segurança](#privacidade-e-segurança).

## Provedores

| Provedor | Caminho de voz | Autenticação | Onde roda |
| --- | --- | --- | --- |
| Google Gemini | Gemini Live ou transcrição + modelo | Chave de API | Nuvem |
| OpenAI | Realtime ou Responses | Chave de API ou conta ChatGPT (OAuth 2.0 + PKCE) | Nuvem |
| Anthropic Claude | Transcrição + modelo; voz do Windows | Chave de API | Nuvem |
| xAI Grok | Transcrição + modelo; voz do Windows | Chave de API | Nuvem |
| OpenRouter | Transcrição + modelo; voz do Windows | Chave de API | Nuvem |
| Groq | Transcrição e modelos compatíveis | Chave de API | Nuvem |
| Ollama | Transcrição + modelo; voz do Windows | Sem chave para servidor local | Seu computador |
| Servidor customizado | API compatível configurada por você | Conforme o servidor | Conforme o endpoint |

Modelos, recursos de voz e custos variam por conta e provedor. O LowFly não remove limites ou cobranças definidos pelo serviço de IA. “Sem limite semanal” significa que o aplicativo não impõe uma cota semanal própria.

## Começar no Windows

1. Baixe o instalador mais recente em [Releases do LowFly](https://github.com/tombemol/lowfly/releases) e instale o aplicativo.
2. Abra o LowFly pelo menu Iniciar. No primeiro uso, escolha um provedor ou entre com sua conta ChatGPT e conclua a configuração do microfone.
3. Pressione `Ctrl+Espaço`, faça um pedido e acompanhe a sessão pelo HUD. Pressione o atalho novamente para desligar.

Para pausar a automação enquanto ela está ativa, use o mouse ou teclado: o LowFly aguarda sua intervenção e retoma após você parar. `Esc` duas vezes interrompe a execução. Ajuste confirmações e controles em **Configurações**.

## Desenvolver

Requisitos: Node.js 24 ou mais recente, Rust 1.92 ou mais recente e ferramentas C++ do Visual Studio.

```powershell
npm install
npm run app          # abre o aplicativo em desenvolvimento
npm test             # motor de voz, provedores e protocolos
npm run test:rust    # casca do aplicativo
npm run app:build    # cria o instalador NSIS
```

A organização do código e os contratos estão em [ARCHITECTURE.md](ARCHITECTURE.md).

## Privacidade e segurança

- As chaves e credenciais locais são cifradas com **Windows DPAPI**.
- O HUD e o overlay são excluídos das capturas do desktop. Campos reconhecidos como senha não são retornados na leitura de controles.
- Capturas e textos lidos da tela ficam em memória; não são gravados em disco nem em logs pelo mecanismo de visão.
- Com a sessão desligada, áudio e tela não são enviados. Com ela ligada, os dados necessários ao pedido seguem para o provedor selecionado e, se aplicável, para o serviço de transcrição configurado.
- Ações classificadas como envio, exclusão ou pagamento passam pela política de risco e confirmação do LowFly. Você também pode interromper com `Esc` duas vezes.
- A memória e os relatórios são arquivos Markdown/JSON locais na Vault configurada. Revise o conteúdo antes de compartilhar.

Mais detalhes técnicos em [ARCHITECTURE.md](ARCHITECTURE.md) e na documentação de segurança do repositório em [../../docs/SECURITY.md](../../docs/SECURITY.md).

## Motor CLI/TUI legado

O motor anterior em Rust continua em [`../../apps/lowfly/`](../../apps/lowfly/), com CLI, console TUI, daemon, MCP, rotas de modelos e integrações com sidecars locais. Consulte os exemplos em `../../apps/lowfly/examples/` e os documentos em `../../docs/` para esse fluxo.

## Licença

O projeto é distribuído sob a [Licença MIT](../../LICENSE). Atribuições e componentes de terceiros estão em [../../THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md).
