# LowFly 1.0 para Windows

Controle o computador falando. Aperte **Ctrl+Espaço**, diga o que quer ("abre a Steam e entra na biblioteca") e o LowFly mexe o mouse e o teclado por você. A inteligência vem do provedor que você escolher, com a sua chave de API.

## Abrir

1. Instale com o `LowFly_1.0.0_x64-setup.exe` (ele sai em `src-tauri/target/release/bundle/nsis`) e abra o **LowFly** pelo menu Iniciar. O instalador ainda não tem assinatura digital. Se o Windows avisar, clique em "Mais informações" e depois em "Executar assim mesmo".
2. Na primeira vez ele pede a chave, testa o microfone e mostra o atalho.
3. Uma barrinha fica no alto da tela. Ligue e desligue com **Ctrl+Espaço**, clicando nela ou clicando no ícone ao lado do relógio.

Abrir o LowFly de novo com ele já rodando mostra as configurações. Para fechar de vez, clique com o botão direito no ícone ao lado do relógio e escolha **Sair**.

## Falar

Fale normalmente, sem palavra mágica. Alguns exemplos:

| Diga | O que acontece |
| --- | --- |
| "Abre a calculadora e faz 12 vezes 7" | Abre, calcula e mostra |
| "Abre a Steam e entra na biblioteca" | Faz os dois passos sozinho |
| "Pesquisa voos para o Rio no navegador" | Abre a busca no seu navegador |
| "Clica no segundo vídeo" | Acha na tela e clica |
| "Desce mais um pouco" | Rola a página |
| "O que esse erro quer dizer?" | Olha a tela e responde |
| "Resume essa página para mim" | Lê o que está aparecendo e conta |
| "Onde eu mudo o papel de parede? Só me mostra" | Aponta o lugar, sem clicar |
| "Põe essa janela na metade esquerda" | Organiza as janelas |
| "Fecha essa janela" | Fecha na hora, sem perguntar |
| "Volume em 30" ou "próxima música" | Controla o som |
| "Escreve que eu chego às oito e envia" | Digita, espera 3 segundos e envia |
| "Pode desligar" | Encerra a conversa |

- **Corrigir no meio:** "não, o outro", "volta", "para".
- **Parar tudo na hora:** Esc duas vezes.
- **Mexeu no mouse ou no teclado?** Ele espera você soltar e continua sozinho.
- **Sem falar:** o botão de teclado na barrinha abre uma caixa de texto.
- **Enviar mensagem ou apagar de vez:** aparece uma contagem de 3 segundos. Para impedir, diga "não", clique em Cancelar ou aperte Esc. Pagamento espera o seu sim.
- **Senha, cartão e código de segurança:** ele foi instruído a não digitar. Digite você.

Em **Configurações > Controle** você muda o atalho, a velocidade e as confirmações. Lá também dá para contar algo sobre você, como "meu navegador é o Opera".

## Trocar provedor, modelo ou chave

Clique no botão de ajustes da barrinha e abra **Modelo e chave**.

- **Chave:** escolha o provedor, clique em "Pegar uma chave", copie no site e clique em **Colar**. Ela é testada na hora e o provedor passa a valer quando o teste dá certo.
- **Modelo:** clique em um da lista. Em "Outros modelos desta chave" aparecem todos os que a sua conta libera.
- Se uma conversa estiver aberta, ela recomeça sozinha com a mudança.

| Provedor | O que precisa | Como conversa |
| --- | --- | --- |
| Google Gemini | [Chave do AI Studio](https://aistudio.google.com/apikey) | Voz ao vivo. É o padrão |
| OpenAI | [Chave da API](https://platform.openai.com/api-keys) com saldo | Voz ao vivo no GPT Realtime. Os outros modelos usam as vozes do Windows |
| Anthropic | [Chave da API](https://console.anthropic.com/settings/keys) com saldo, e quem transcreva | Vozes do Windows |
| xAI | [Chave da API](https://console.x.ai) com saldo, e quem transcreva | Vozes do Windows |
| OpenRouter | [Chave](https://openrouter.ai/settings/keys) com saldo, e quem transcreva | Vozes do Windows |
| Groq | [Chave](https://console.groq.com/keys), que também transcreve | Vozes do Windows |
| Ollama | [Ollama](https://ollama.com/download) aberto e um modelo que veja imagens (`ollama pull qwen4`), e quem transcreva | Vozes do Windows |
| Outro servidor | Endereço compatível com a OpenAI, que costuma terminar em `/v1`, e quem transcreva | Vozes do Windows |

**Quem transcreve?** Modelos sem voz ao vivo precisam que alguém transforme sua fala em texto. Basta ter também uma chave da Groq, da OpenAI ou do Gemini salva: o LowFly usa sozinho a que encontrar. Um Whisper neste computador também serve. Digitar funciona sem isso.

Assinatura do ChatGPT, do Claude ou do Gemini não inclui a API. A chave é cobrada à parte pelo provedor.

## Quanto custa

O LowFly é grátis. Quem cobra é o provedor, pelo que você usar. Passe o mouse na barrinha para ver a estimativa da conversa atual.

Em um teste real com o Gemini Live, cinco pedidos curtos digitados (calculadora, uma pergunta, abrir e fechar a Steam) saíram por cerca de **6 centavos de dólar**, perto de 1 centavo por pedido. Falando sai um pouco mais, porque o áudio também conta.

Comparando só o preço de tabela, sem descontos:

| Modelo | Perto do Gemini Live |
| --- | --- |
| Claude Haiku 5.5, GPT-6 Luna | bem mais barato |
| GPT Realtime 2.1 mini, GPT-6.1 Terra, Gemini Flash | parecido |
| Claude Sonnet 5.6, Grok 4.7 | umas 3 vezes mais |
| GPT Realtime 2.1, Claude Opus 5.6 | umas 5 vezes mais |
| Claude Fable 5.2 | umas 10 vezes mais |
| Groq | tem uso grátis com limite |
| Ollama | sem custo, roda no seu PC |

São estimativas. O valor certo está no painel do provedor.

Para gastar menos: desligue quando terminar, porque conversas longas custam mais a cada pedido. Ele também desliga sozinho depois de 10 minutos sem fala e sem ação. Vale definir um limite de gasto no painel do provedor.

## Se algo não funcionar

O aviso de erro diz o que fazer e traz um botão quando há conserto. Os casos mais comuns:

| O que acontece | O que fazer |
| --- | --- |
| O atalho não liga | Outro programa usa o mesmo. Troque em Configurações > Controle |
| "A chave não foi aceita" | Copie a chave inteira no site do provedor e cole de novo |
| "Sem crédito" ou "cota acabou" | Ponha saldo na conta do provedor, espere um pouco ou troque de provedor |
| "O modelo não está disponível" | Escolha outro modelo em Modelo e chave |
| Ele não ouve | Veja se a barra se mexe em Configurações > Voz e microfone. Se não, escolha outro microfone ou libere em Configurações do Windows > Privacidade > Microfone |
| Não clica em uma janela específica | Ela roda como administrador. Feche o LowFly e abra como administrador também |
| A barrinha tapa alguma coisa | Mude o lado em Configurações > Aparência |
| Clicou no lugar errado | Diga "não, o outro" e leia o texto do botão certo |
| Nada disso | Botão direito no ícone ao lado do relógio, **Abrir pasta de logs**, e mande o `lowfly.log` |

## Privacidade

Enquanto está ligado, o LowFly envia ao provedor escolhido o som do microfone e imagens da tela. Quando outro provedor transcreve sua fala, o som vai para ele. Desligado, não envia nada disso. A borda acesa na tela avisa que ele está ligado.

As chaves ficam cifradas pelo Windows em `%APPDATA%\LowFly` e só vão para o endereço do próprio provedor. O arquivo de log não guarda chaves nem imagens da tela.

## Desenvolver

Precisa de Node 24 ou mais novo, Rust 1.92 ou mais novo e das ferramentas de C++ do Visual Studio.

```
npm install
npm run app          # janela de desenvolvimento (feche antes o LowFly instalado)
npm test             # motor de voz, provedores e protocolos
npm run test:rust    # casca do app
npm run app:build    # instalador em src-tauri/target/release/bundle/nsis
```

A organização do código, os contratos e as ferramentas de teste estão em [ARCHITECTURE.md](ARCHITECTURE.md).
