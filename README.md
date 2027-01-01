<div align="center">

# LowFly 2.1

### Controle o Windows pela voz — estilo Skydive, open-source e sem limite semanal

Converse naturalmente em português brasileiro, escolha seu modelo favorito (ou entre com sua conta ChatGPT), dê memória persistente ao agente numa Vault do Obsidian e acompanhe relatórios automáticos após cada chamada.

[![Baixar LowFly 2.1.0 (Windows x64)](https://img.shields.io/badge/Baixar%20Instalador-LowFly%20v2.1.0%20(.exe)-FF5B14?style=for-the-badge&logo=windows)](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.1.0_x64-setup.exe)
[![Ver Releases](https://img.shields.io/badge/GitHub%20Releases-v2.1.0-181717?style=for-the-badge&logo=github)](https://github.com/tombemol/lowfly/releases/latest)

[![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D4?logo=windows)](https://github.com/tombemol/lowfly/releases/latest)
[![Rust + Tauri + React](https://img.shields.io/badge/Rust%20%2B%20Tauri%20%2B%20TypeScript-3178C6)](apps/desktop/)
[![Licença MIT](https://img.shields.io/badge/licença-MIT-blue)](LICENSE)
[![Idioma pt-BR](https://img.shields.io/badge/idioma-pt--BR%20%7C%20en--US%20%7C%20es--ES-009739)](#tutoriais-passo-a-passo)

</div>

---

## Download (Windows 10 e 11 — 64 bits)

| Arquivo | Tipo | Tamanho | Link direto |
| --- | --- | ---: | --- |
| **`LowFly_2.1.0_x64-setup.exe`** | **Instalador Windows (NSIS — recomendado)** | ~4,3 MiB | **[Baixar instalador](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.1.0_x64-setup.exe)** |
| **`lowfly-desktop.exe`** | Executável portátil (sem instalar) | ~17,8 MiB | **[Baixar executável](https://github.com/tombemol/lowfly/releases/latest/download/lowfly-desktop.exe)** |

> **Aviso do Windows SmartScreen:** por ser um aplicativo open-source sem certificado pago de assinatura de código, o Windows pode exibir *"O Windows protegeu o computador"* na primeira execução. Clique em **Mais informações → Executar assim mesmo**. Você também pode conferir os hashes SHA-256 na página da [Release v2.1.0](https://github.com/tombemol/lowfly/releases/tag/v2.1.0) ou compilar direto do código-fonte.

---

## Por que o LowFly?

- **Controle real do Windows por voz ou texto:** pressione `Ctrl+Espaço` e fale. O LowFly enxerga a tela, encontra botões com **UI Automation + OCR**, faz zoom em áreas pequenas, mostra onde vai clicar no overlay e **espera automaticamente se você mexer no mouse ou teclado**.
- **Voz neural natural em pt-BR (grátis e sem chave):** modelos sem voz nativa (como `GPT-6.1 Terra` com conta ChatGPT, Claude, Grok, OpenRouter e Groq) falam usando **vozes neurais do Microsoft Edge** (*Thalita Neural*, *Antonio Neural*, *Francisca Neural*) direto no WebAudio — com cancelamento de eco e **interrupção instantânea por voz (barge-in)**, além de fallback para Gemini Neural TTS e voz offline do Windows.
- **Privacidade e segurança de verdade:** credenciais cifradas com **Windows DPAPI**, HUD e overlay excluídos da captura, campos de senha ocultados, confirmações antes de ações arriscadas (enviar, apagar, pagar) e **parada imediata com `Esc` duas vezes**.
- **Primeira tarefa guiada no onboarding:** botão **Executar primeira tarefa** para testar *"abre a calculadora"* já na configuração inicial.
- **8 provedores + Entrar com ChatGPT:** use **Google Gemini 4 Live** (voz nativa ao vivo e tier grátis), **OpenAI Realtime**, **OpenAI Responses com login oficial ChatGPT (OAuth 2.0 + PKCE)**, **Anthropic Claude**, **xAI Grok**, **OpenRouter**, **Groq**, **Ollama local** ou qualquer endpoint compatível com OpenAI.
- **Personalidade configurável em pt-BR:** escolha entre **Parceiro** (descontraído e natural), **Bem-humorado** (espirituoso) ou **Direto** (tático e objetivo) em **Configurações → Voz e microfone**.
- **Memória persistente em Vault do Obsidian:** o LowFly cria `Documentos\LowFly Vault` automaticamente (ou usa uma Vault do Obsidian que você já tem), consulta suas preferências com `recall_memory` e salva notas em Markdown com `save_memory` (bloqueando senhas, cartões e chaves de API).
- **Relatórios automáticos pós-sessão:** ao encerrar uma chamada, gera relatório em Markdown + JSON com duração, ações, latência, custo estimado, reconexões reais e diagnóstico de atritos (sem falsos alertas de lentidão por `wait`) — salvo localmente, espelhado em `Relatorios/` na Vault e pronto para copiar com 1 clique.
- **Modos de resposta estilo Skydive (v1.3):** alterne entre **Voz + texto**, **Só voz** e **Só texto** em Configurações ou ao vivo direto pelo chip da HUD — em **Só texto**, nenhum áudio é reproduzido e o modelo responde apenas por escrito.
- **Pós-ação mais inteligente e detecção mais fina (v1.3):** espera automática por estabilização (`wait_settled_after`) em `open_url`, `open_app` e cliques, com `LocalPatch` mais sensível a pequenas mudanças na tela.
- **Telemetria honesta e cancelamento imediato de espera (v1.3):** `coordinateClicks` separado de `pointFallbacks`, `wait` e `highlight` excluídos de `unchangedActions`, `wait` cancelado para imediatamente e IDs de cancelamento obsoletos são ignorados.
- **v2.0.0 — ditado e comandos locais:** Push-to-Talk, ditado direto com estilos Literal/Mensagem/E-mail, rotinas reflexas sem chamada ao modelo, perfis por aplicativo e paleta `Ctrl+K`.
- **v2.0.0 — grounding e precisão:** alvos SoM com `id + frame_id`, `AutomationId` e padrões UIA, scroll no contêiner correto, verificação de foco no ditado e confirmação de risco composta no arrasto.
- **v2.0.0 — interface e privacidade:** HUD Flight Strip, Command Palette, histórico, overlay em etapas, temas claro/escuro/alto contraste, edição da Vault e bloqueio de conexões remotas quando “Somente local” está ativo.
- **v2.1.0 — navegação verificável:** abertura de perfil GitHub pelo endereço principal, confirmação visual da página de destino e estado “Não confirmado” quando só há troca de janela.
- **v2.1.0 — foco e resposta:** nova tentativa limitada para leituras UIA transitórias durante digitação e reaproveitamento da leitura de foco após ações.
- **Fim do loop de reconexão e custo do Gemini Live (v1.2):** `contextWindowCompression` (`48k` → `24k`), frames padrão em `MEDIA_RESOLUTION_MEDIUM` e renovação limpa apenas no teto de segurança (`56k`), eliminando o ciclo infinito de `closed: 1000` e reduzindo drasticamente o consumo de tokens.
- **Set-of-Mark (SoM), grade numerada e cliques por coordenadas (v1.2):** `look({ som: true })` desenha badges laranja numerados (`1..N`) em sincronia com `Frame.items`; `grid: true` exibe coordenadas `0..1000` rotuladas; `click`/`point_at` aceitam `(x, y)` sem inventar rótulos em ícones, canvas ou tabuleiros — mantendo bloqueio contra cliques cegos e inspeção UIA de segurança.
- **Detecção precisa de mudança na tela (v1.2):** assinatura `FrameSig` (`32×18`) no mesmo grab do JPEG + comparação local `LocalPatch` (`128×128`) em torno do clique, detectando checkboxes, foco e seleções pequenas sem confundir com cursor piscando.
- **Novo visual cockpit + novo ícone (v1.2):** ícone vetorial obsidian + laranja aviação (`#FF5B14`) em todos os tamanhos do Windows, marca SVG inline, superfícies em camadas com `bevel`, tags organizadas e `model-chip` integrado sem sobrepor o `Histórico`.
- **Hardening de segurança nas confirmações (v1.2):** aprovação falada ancorada e vinculada ao início da fala/ID de utterance, verificação estrita de ancestrais UIA (incluindo `Space`, `Enter` e `Shift+Delete`), `targetId` por `hwnd` real sob o cursor (`WindowFromPoint` + `GetAncestor`), revalidação após yield e recusa de acordes multi-tecla como `tab enter`.
- **Execução verificada e anti-loop (v1.1):** 1 ação mutável por decisão (sem lotes cegos), bloqueio de cliques repetidos em tela sem mudança, fim do fallback cego quando um rótulo não é encontrado (inclusive símbolos como `+`), ferramenta direta de área de transferência e **verificação honesta** (`dispatch` vs. `visibleEffect` vs. `postcondition`).
- **Modo "Mostrar sem clicar" + Histórico na HUD (v1.1):** peça *"me mostra onde fica..."* para destacar um alvo de forma persistente na tela (dispensável pelo **`X`** ou por voz) e acompanhe **Ouvi → Vou fazer → Fiz/Sem mudança/Falhou** direto na HUD, mesmo com legendas desligadas.
- **Estados 100% honestos (v1.1):** sem troca silenciosa de modelo no login ChatGPT, **Testar modelo ativo** com ping curto (sem tela/áudio), status real de expiração do OAuth, erros reais na busca da Vault (nunca confundidos com vazio) e relatórios com **latência de voz p50/p95** e botões de recuperação.
- **Voz mais precisa e sem cortes (v1.1):** buffer de áudio pré-conexão (não perde o primeiro segundo da fala), relógio real do `AudioContext` no truncamento do Realtime, barge-in livre sobre fala local e deadlines globais compartilhados no fallback de STT (`2 s`) e TTS (`2,5 s`).

---

## Como funciona

```mermaid
flowchart LR
    U[Você: voz ou texto] --> H[HUD LowFly]
    H --> E[Motor de Sessão]
    E --> P{Provedor / Modelo}
    P -->|Voz nativa ao vivo| R[Gemini 4 Live / OpenAI Realtime]
    P -->|Cascade + Voz Neural| C[ChatGPT OAuth, Claude, Grok, OpenRouter, Groq, Ollama]
    C --> TTS[Voz Neural Edge / Gemini TTS via WebAudio]
    C --> STT[VAD pt-BR + STT Groq / Gemini / OpenAI / Whisper local]
    R --> E
    TTS --> H
    STT --> C
    E --> O[Olhos: captura, UIA, OCR, zoom e grade]
    O --> W[Mãos: mouse, teclado e janelas Win32]
    W --> O
    E <--> V[Obsidian Vault: Memória + Relatórios]
```

---

## Provedores suportados

| Provedor | Modo de voz | Autenticação | Destaque |
| --- | --- | --- | --- |
| **Google Gemini** | **Gemini 4 Live** (voz nativa ao vivo) ou Cascade | Chave de API (tem uso grátis) | Mais fácil para começar com voz nativa em tempo real |
| **OpenAI (ChatGPT)** | **GPT-6.1 Terra / GPT-6 Luna** + Voz Neural | **Entrar com ChatGPT** (OAuth 2.0 + PKCE) | Usa sua assinatura ChatGPT Plus/Pro sem comprar créditos de API |
| **OpenAI (API)** | **GPT Realtime 2.1** (voz nativa ao vivo) ou Cascade | Chave de API (`sk-...`) | Melhor conversa nativa OpenAI |
| **Anthropic Claude** | Cascade + Voz Neural integrada | Chave de API | Excelente precisão no uso do computador |
| **xAI Grok** | Cascade + Voz Neural integrada | Chave de API | Visão de tela rápida + Voz Neural |
| **OpenRouter** | Cascade + Voz Neural integrada | Chave de API | Uma única chave para dezenas de modelos |
| **Groq** | Cascade + Voz Neural + **STT Whisper v3 Turbo** | Chave de API (tier grátis) | Transcrição em português em ~250 ms |
| **Ollama (local)** | Cascade (100% offline por padrão) | Sem chave | Roda localmente na sua GPU sem enviar dados para fora |
| **Servidor customizado** | Cascade + endpoint OpenAI-compatible | Opcional | LM Studio, vLLM, LiteLLM ou proxy próprio |

> O LowFly é gratuito e não impõe limite semanal próprio. Custos e cotas dos modelos seguem o plano de cada provedor escolhido por você.

---

## Tutoriais passo a passo

### 1. Instalar e rodar pela primeira vez (2 minutos)
1. Baixe e execute **[`LowFly_2.1.0_x64-setup.exe`](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.1.0_x64-setup.exe)**.
2. Abra o **LowFly** pelo Menu Iniciar (o ícone fica na bandeja do sistema, perto do relógio).
3. Na tela inicial de boas-vindas:
   - Escolha seu provedor (veja os tutoriais 2 e 3 abaixo);
   - Teste seu microfone;
   - Confirme a pasta da sua **Obsidian Vault** (o padrão `Documentos\LowFly Vault` já vem pronto).
4. Pressione **`Ctrl+Espaço`** em qualquer lugar do Windows e diga, por exemplo:
   - *"Abre o Chrome e pesquisa voos pro Rio"*
   - *"Fecha essa janela"*
   - *"Lembra na minha memória que meu navegador preferido é o Opera"*

### 2. Começar de graça com voz nativa ao vivo (Google Gemini 4 Live)
1. Crie uma chave gratuita em [aistudio.google.com/apikey](https://aistudio.google.com/apikey).
2. No LowFly, vá em **Configurações → Modelo e chave → Google Gemini**.
3. Cole a chave e deixe o modelo **`Gemini 4 Live`** selecionado.
4. Escolha sua voz em **Voz e microfone** (*Aoede*, *Kore*, *Puck*, *Sulafat*…) e pressione `Ctrl+Espaço` para conversar ao vivo.

### 3. Usar sua assinatura ChatGPT (sem comprar créditos de API) + Voz Neural + Ouvido rápido
1. Vá em **Configurações → Modelo e chave → OpenAI**.
2. No bloco **Conta ChatGPT (Plus/Pro)**, clique em **Entrar com ChatGPT** e conclua o login no navegador.
3. O LowFly seleciona automaticamente o **`GPT-6.1 Terra`** usando a cota da sua assinatura ChatGPT pela Responses API.
   > *Nota:* o modo `GPT Realtime 2.1` da OpenAI só aceita chave de API paga; no login ChatGPT o LowFly usa `GPT-6.1 Terra` / `GPT-6 Luna` com **Voz Neural integrada**.
4. **Escolha e teste a voz neural:** vá em **Configurações → Voz e microfone → Voz neural**, escolha **Thalita Neural**, **Antonio Neural** ou **Francisca Neural** e clique em **Testar voz**.
5. **Dica para reconhecimento quase instantâneo em português:** crie uma chave grátis em [console.groq.com/keys](https://console.groq.com/keys) e cole em **Modelo e chave → Groq**. O LowFly usa automaticamente o **`whisper-large-v3-turbo` (~250 ms)** como ouvido enquanto o **`GPT-6.1 Terra`** controla seu PC e a **Voz Neural** responde! *(Se você já tiver chave do Gemini, ele também usa o Gemini automaticamente.)*

### 4. Memória persistente com Obsidian Vault
1. Ao abrir pela primeira vez, o LowFly cria `Documentos\LowFly Vault` com notas iniciais em Markdown.
2. Para usar uma Vault do Obsidian que você já tem, vá em **Configurações → Dados → Memória (Obsidian)** e clique em **Escolher pasta da Vault** (pastas existentes não são poluídas com arquivos de boas-vindas).
3. Durante qualquer chamada, diga *"salva na memória que..."* ou *"o que você lembra sobre..."* — o agente usa `save_memory` e `recall_memory` sem mexer no seu mouse.
4. Você pode clicar em **Abrir no Obsidian** ou buscar memórias direto nas Configurações.

### 5. Personalidade e Relatórios pós-sessão
- **Personalidade:** em **Configurações → Voz e microfone**, alterne entre **Parceiro**, **Bem-humorado** e **Direto** (aplicado imediatamente).
- **Relatórios automáticos:** toda vez que você encerra uma chamada, aparece um resumo rápido no HUD com botão **Copiar relatório**. O histórico completo fica em **Configurações → Dados → Relatórios** (e também em `Relatorios/` dentro da sua Vault), com métricas de duração, ações, falhas, retomadas de controle, tokens e custo estimado — sem gravar sua fala nem texto da tela.

### 6. Atalhos e controle de segurança
- **`Ctrl+Espaço`** — liga e desliga o LowFly (personalizável em **Configurações → Controle**).
- **Mexer no mouse ou teclado** — o LowFly detecta que você assumiu o controle, pausa a ação e retoma sozinho quando você parar.
- **Falar por cima (barge-in)** — interrompe imediatamente a resposta falada e escuta o novo comando.
- **`Esc` duas vezes** — parada de emergência instantânea (cancela qualquer ação em andamento).
- **Confirmações de risco** — configure em **Controle** se envios de mensagem e exclusões usam *contagem de 3 s*, *sempre perguntar* ou *nunca* (pagamentos sempre exigem um **"sim"** explícito).

---

## Compilar do código-fonte

Requisitos: **Windows 10/11 x64**, **Node.js 24+**, **Rust 1.92+** e **Visual Studio C++ Build Tools**.

```powershell
git clone https://github.com/tombemol/lowfly.git
cd lowfly\apps\desktop
npm install
npm test            # 119 testes TypeScript (motor, v2.0, v2.1, v1.3, v1.2, action-loop, deadlines, fuzzer)
npm run test:rust   # testes Rust (shell, mãos, olhos, OAuth, Vault, relatórios, Edge TTS)
npm run app         # executa em modo desenvolvimento
npm run app:build   # gera o executável e o instalador NSIS
```

Mais detalhes técnicos em [`apps/desktop/README.md`](apps/desktop/README.md) e [`apps/desktop/ARCHITECTURE.md`](apps/desktop/ARCHITECTURE.md).

---

## Privacidade e segurança

- **Chaves e tokens OAuth cifrados com Windows DPAPI** — credenciais nunca entram em logs nem saem para o frontend.
- **HUD e overlay invisíveis na captura** — e campos reconhecidos como senha são redigidos/ocultados.
- **Nada gravado sem permissão** — capturas de tela ficam apenas em memória; relatórios contêm somente telemetria técnica (sem transcrições nem prints).
- **Modo offline de verdade** — usando **Ollama** ou **Whisper local**, a voz fica estritamente offline (`localService`) por padrão e não envia texto para servidores externos.
- **Proteção na memória** — `save_memory` bloqueia senhas, números de cartão e chaves de API antes de gravar qualquer nota.

Consulte [`docs/SECURITY.md`](docs/SECURITY.md) para detalhes completos.

---

## Motor CLI/TUI legado

O motor anterior em Rust (`apps/lowfly/`), com CLI, console TUI, daemon e MCP, continua preservado no repositório. Veja `apps/lowfly/examples/` e `docs/` se precisar desse fluxo.

## Licença

Distribuído sob a [Licença MIT](LICENSE). Avisos de terceiros em [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
