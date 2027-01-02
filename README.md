<div align="center">

# LowFly 2.3

### Controle o Windows pela voz, em português

Você fala ou digita. O LowFly vê a tela, usa o mouse e o teclado e mostra o que fez. Ele é gratuito, tem código aberto e funciona com o modelo de IA que você escolher, inclusive com a sua conta ChatGPT.

[![Baixar LowFly 2.3.0 (Windows x64)](https://img.shields.io/badge/Baixar%20Instalador-LowFly%20v2.3.0%20(.exe)-FF5B14?style=for-the-badge&logo=windows)](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.3.0_x64-setup.exe)
[![Ver Releases](https://img.shields.io/badge/GitHub%20Releases-v2.3.0-181717?style=for-the-badge&logo=github)](https://github.com/tombemol/lowfly/releases/latest)

[![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D4?logo=windows)](https://github.com/tombemol/lowfly/releases/latest)
[![Rust + Tauri + React](https://img.shields.io/badge/Rust%20%2B%20Tauri%20%2B%20TypeScript-3178C6)](apps/desktop/)
[![Licença MIT](https://img.shields.io/badge/licença-MIT-blue)](LICENSE)
[![Idioma pt-BR](https://img.shields.io/badge/idioma-pt--BR%20%7C%20en--US%20%7C%20es--ES-009739)](#tutoriais-passo-a-passo)

</div>

---

## Download (Windows 10 e 11, 64 bits)

| Arquivo | Tipo | Link direto |
| --- | --- | --- |
| **`LowFly_2.3.0_x64-setup.exe`** | Instalador (recomendado) | **[Baixar instalador](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.3.0_x64-setup.exe)** |
| **`lowfly-desktop.exe`** | Executável portátil, sem instalar | **[Baixar executável](https://github.com/tombemol/lowfly/releases/latest/download/lowfly-desktop.exe)** |

> **Aviso do Windows SmartScreen:** o LowFly não tem certificado pago de assinatura de código. Por isso o Windows pode mostrar *"O Windows protegeu o computador"* na primeira vez. Clique em **Mais informações → Executar assim mesmo**. Para conferir o arquivo antes, compare o SHA-256 da página da [versão 2.3.0](https://github.com/tombemol/lowfly/releases/tag/v2.3.0) com o que o comando `Get-FileHash` mostra no PowerShell.

---

## O que ele faz

- **Fale ou digite.** Aperte `Ctrl+Espaço` em qualquer programa e diga o que quer, ou escreva o pedido na barra.
- **Vê a tela e age.** Ele encontra botões pelos controles do Windows e pelo texto da imagem (OCR), marca na tela onde vai clicar e depois confere se algo mudou.
- **Você continua no comando.** Se você mexe no mouse ou no teclado, ele espera e depois continua. Por padrão, ele avisa ou pergunta antes de enviar uma mensagem, apagar de vez ou pagar. `Esc` duas vezes para tudo.
- **Resolve pedidos simples sem IA.** Mudar o volume, pausar a música, trocar de janela, rolar a página, buscar no Google e abrir programas conhecidos não gasta tokens. Isso vale para o que você digita e para os modelos em Cascata. O Gemini Live e o OpenAI Realtime ouvem o som direto: com eles, só as suas rotinas, o ditado e "cancela" dispensam o modelo.
- **Fala português sem chave extra.** Modelos sem voz própria usam as vozes do Microsoft Edge: Thalita, Antonio e Francisca. Se elas falharem, entra a voz do Gemini, se você tiver a chave, ou a do Windows.
- **Ditado.** `Ctrl+Shift+Espaço` escreve o que você fala no campo em foco. Há três estilos: Mensagem, Literal e E-mail.
- **Rotinas e regras por aplicativo.** Uma frase sua pode abrir programas, ajustar o volume e organizar janelas. Cada programa pode ter a sua regra de confirmação.
- **Memória em arquivos seus.** O LowFly guarda notas em `Documentos\LowFly Vault` ou em uma Vault do Obsidian que você já tem. Ele consulta as notas quando precisa e salva uma nova quando você pede.
- **Relatório de cada sessão.** Duração, ações, tempos, custo estimado e problemas, sem a sua fala e sem imagens.
- **Mostra sem clicar.** Peça *"me mostra onde fica..."* e ele destaca o lugar na tela.
- **Responde do seu jeito.** Voz + texto, só voz ou só texto. A personalidade pode ser Parceiro, Bem-humorado ou Direto.
- **Atualizações com notas da versão.** O LowFly avisa quando há uma release nova e só abre o instalador depois que você escolhe atualizar. O arquivo é conferido por SHA-256; **Somente local** desliga a checagem.

---

## Como funciona

```mermaid
flowchart LR
    U[Você: voz ou texto] --> H[Barra do LowFly]
    H --> E[Sessão]
    E --> P{Quem resolve}
    P -->|Pedido simples| L[Comando local, sem IA]
    P -->|Voz ao vivo| R[Gemini Live ou OpenAI Realtime]
    P -->|Cascata| C[Transcrição, modelo de chat e voz]
    L --> W[Mãos: mouse, teclado e janelas]
    R --> W
    C --> W
    W --> O[Olhos: imagem da tela, controles e texto]
    O --> E
    E <--> V[Notas e relatórios no computador]
```

Os modelos funcionam de dois jeitos:

- **Voz ao vivo:** o modelo ouve o seu som e responde falando. São o Gemini Live e o OpenAI Realtime.
- **Cascata:** um serviço transcreve a sua voz, o modelo decide o que fazer e outra voz lê a resposta. É assim com todos os outros modelos.

---

## Provedores suportados

| Provedor | Como funciona | Acesso | Bom saber |
| --- | --- | --- | --- |
| **Google Gemini** | Voz ao vivo (**Gemini 4 Live**) ou Cascata | Chave de API, com uso grátis | O caminho mais simples para começar |
| **OpenAI, com conta ChatGPT** | Cascata (**GPT-6.1 Terra** ou **GPT-6 Luna**) | **Entrar com ChatGPT** | Usa a cota da sua assinatura. Precisa de outro serviço para transcrever a voz |
| **OpenAI, com chave** | Voz ao vivo (**GPT Realtime 2.1**) ou Cascata | Chave de API paga | A voz ao vivo da OpenAI só funciona assim |
| **Anthropic Claude** | Cascata | Chave de API | Modelo padrão: Claude Sonnet 5.6 |
| **xAI Grok** | Cascata | Chave de API | Modelo padrão: Grok 4.7 |
| **OpenRouter** | Cascata | Chave de API | Uma chave para modelos de várias empresas |
| **Groq** | Cascata | Chave de API, com uso grátis | Também transcreve a sua voz para os outros modelos |
| **Ollama** | Cascata | Sem chave | Roda modelos no seu computador |
| **Servidor próprio** | Cascata | Chave opcional | LM Studio, vLLM, LiteLLM ou outro servidor compatível com a API da OpenAI |

> O LowFly é gratuito e não impõe limite de uso. O custo e a cota de cada modelo seguem o plano do provedor.

---

## Tutoriais passo a passo

### 1. Instalar e abrir pela primeira vez
1. Baixe e execute **[`LowFly_2.3.0_x64-setup.exe`](https://github.com/tombemol/lowfly/releases/latest/download/LowFly_2.3.0_x64-setup.exe)**.
2. Abra o **LowFly** pelo Menu Iniciar. O ícone fica perto do relógio.
3. Siga as três telas de boas-vindas: **Provedor e conexão**, **Voz e microfone** e **Primeiro comando**. Os tutoriais 2 e 3 ajudam na primeira.
4. Aperte **`Ctrl+Espaço`** em qualquer lugar do Windows e diga *"Abre a calculadora"*. Depois experimente:
   - *"Abre o Chrome e pesquisa voos pro Rio"*
   - *"Fecha essa janela"*
   - *"Lembra na minha memória que meu navegador preferido é o Opera"*

### 2. Começar de graça com voz ao vivo (Gemini 4 Live)
1. Crie uma chave grátis em [aistudio.google.com/apikey](https://aistudio.google.com/apikey) e copie.
2. No LowFly, abra **Configurações → Modelo → Google Gemini** e clique em **Colar**.
3. Deixe o **Gemini 4 Live** selecionado.
4. Se quiser outra voz, troque em **Configurações → Voz & Ditado**.

### 3. Usar a sua assinatura ChatGPT
1. Abra **Configurações → Modelo → OpenAI**.
2. Em **Conta ChatGPT (Plus/Pro)**, clique em **Entrar com ChatGPT** e conclua o login no navegador.
3. O LowFly passa a usar o **GPT-6.1 Terra**, com a cota da sua assinatura.
4. Esse modelo não entende voz sozinho. Para falar com ele, cadastre também uma chave da Groq, do Gemini ou da OpenAI. A da Groq é grátis: crie em [console.groq.com/keys](https://console.groq.com/keys) e cole em **Modelo → Groq**.
5. Escolha a voz em **Voz & Ditado → Voz neural** e clique em **Testar voz**.

### 4. Memória em uma Vault do Obsidian
1. Na primeira vez, o LowFly cria `Documentos\LowFly Vault` com duas notas iniciais.
2. Para usar uma Vault que você já tem, abra **Configurações → Memória** e clique em **Trocar pasta**. O LowFly não põe notas de boas-vindas em uma pasta que já tem arquivos.
3. Durante uma sessão, diga *"salva na memória que..."* ou *"o que você lembra sobre..."*.
4. Na mesma tela você busca, edita, fixa e apaga notas. Não é preciso ter o Obsidian instalado: as notas são arquivos de texto em Markdown.

### 5. Personalidade e relatórios
- **Personalidade:** em **Configurações → Voz & Ditado**, escolha **Parceiro**, **Bem-humorado** ou **Direto**.
- **Relatórios:** ao fim de cada sessão, a barra mostra um resumo com os botões **Copiar Markdown** e **Ver relatório**. Todos ficam em **Configurações → Relatórios**, com uma cópia na pasta `Relatorios/` da sua Vault.

### 6. Atalhos e segurança

| Atalho | O que faz |
| --- | --- |
| `Ctrl+Espaço` | Liga e desliga a sessão |
| `Esc` duas vezes | Cancela tudo e desliga a sessão |
| `Ctrl+Shift+Espaço` | Começa e termina o ditado |
| `Ctrl+Shift+K` | Abre a paleta de comandos |
| `Alt` direito | Fala enquanto você segura, se ligar **Segurar para falar (PTT)** em **Voz & Ditado** |

- **Mudar os atalhos:** em **Configurações → Controle** e **Voz & Ditado**. Os que usam `Espaço` ficam desligados enquanto um jogo está na frente.
- **Interromper:** fale por cima da resposta, ou diga "para" para cortar a tarefa. Com a voz do Windows, ou com um microfone sem cancelamento de eco, o LowFly não ouve enquanto fala.
- **Confirmações:** escolha em **Controle** entre **Nunca**, **Contagem de 3 segundos** e **Sempre perguntar**. Com a contagem, que é o padrão, mensagens e exclusões seguem sozinhas se você não cancelar, e pagamentos esperam o seu "sim". Com **Nunca**, tudo é feito direto, até pagamentos; ele só pergunta antes de ler o que você copiou, se você não falou disso.

---

## Privacidade e segurança

- **O modelo vê a sua tela.** Com a sessão ligada, a sua fala e imagens do monitor vão para os provedores que você escolheu. As imagens não são censuradas: uma senha visível vai junto. Desligue a sessão antes de abrir algo privado.
- **O que fica de fora.** O LowFly não lê o conteúdo de campos de senha pelos controles do Windows, e as janelas dele não aparecem nas imagens.
- **Som e imagens não são gravados.** Os relatórios guardam só dados técnicos e ficam no seu computador.
- **Chaves e login cifrados.** O Windows cifra tudo para a sua conta (DPAPI). As Configurações só mostram os 4 últimos caracteres de cada chave.
- **A memória tem um filtro simples.** O LowFly recusa notas que parecem ter senha, número de cartão ou chave de API. Ele só reconhece formatos conhecidos, então não guarde segredos ali.
- **Uso sem nuvem.** Ligue **Somente local** em **Voz & Ditado** e use o Ollama com um modelo baixado, o Whisper local e a voz do Windows. O LowFly se conecta ao Whisper, mas não o inicia: o servidor precisa estar aberto. Nas configurações do Ollama, aumente o contexto para 32k; com menos, o modelo esquece o começo do pedido.

Os detalhes, com os limites conhecidos, estão em [`docs/SECURITY.md`](docs/SECURITY.md).

---

## Compilar do código-fonte

Requisitos: **Windows 10/11 x64**, **Node.js 24+**, **Rust 1.92+** e **Visual Studio C++ Build Tools**.

```powershell
git clone https://github.com/tombemol/lowfly.git
cd lowfly\apps\desktop
npm install
npm test            # testes do motor em TypeScript, sem internet
npm run test:rust   # testes do aplicativo em Rust
npm run app         # abre em modo de desenvolvimento
npm run app:build   # gera o executável e o instalador
```

Mais detalhes em [`apps/desktop/README.md`](apps/desktop/README.md) e [`apps/desktop/ARCHITECTURE.md`](apps/desktop/ARCHITECTURE.md).

---

## Histórico de mudanças

- **2.3.0:** aviso automático quando há uma versão nova; patch notes dentro do app; instalador oficial baixado e conferido por SHA-256 antes de abrir; opção para procurar atualizações manualmente.
- **2.2.0:** mais pedidos resolvidos sem IA; "para" interrompe a tarefa também na Cascata; correção de pedidos que ficavam sem resposta no OpenAI Realtime; Whisper local mais rápido em frases curtas; mais avisos antes de ações arriscadas; relatórios mostram quem resolveu cada pedido.
- **2.1.0:** perfis do GitHub abrem pelo endereço principal; novo estado "Não confirmado" quando o LowFly não consegue conferir a página aberta.
- **2.0.0:** segurar para falar, ditado com estilos, rotinas, regras por aplicativo, paleta de comandos, temas e **Somente local**.
- **1.3.0:** respostas em voz + texto, só voz ou só texto; espera a tela parar de mudar depois de cada ação.
- **1.2.0:** fim das reconexões seguidas do Gemini Live; números sobre os botões para o modelo escolher o certo; cliques por posição; novo visual.
- **1.1.0:** uma ação por vez, com conferência; **mostrar sem clicar**; histórico na barra; tempos nos relatórios.
- **1.0.0:** primeira versão do aplicativo.

As notas completas estão na [página de Releases](https://github.com/tombemol/lowfly/releases).

---

## Motor antigo (linha de comando)

O motor anterior em Rust, com linha de comando, tela de terminal, serviço e MCP, continua em `apps/lowfly/`. Veja os exemplos em `apps/lowfly/examples/` e a descrição em [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Licença

Distribuído sob a [Licença MIT](LICENSE). Avisos de terceiros em [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
