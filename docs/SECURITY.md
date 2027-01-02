# Segurança e privacidade do LowFly

Esta página descreve o aplicativo LowFly para Windows. O motor antigo, em `apps/lowfly`, funciona de outro jeito e está descrito em [ARCHITECTURE.md](ARCHITECTURE.md).

O LowFly vê a sua tela e usa o mouse e o teclado por você. Ele alcança tudo o que a sua conta do Windows alcança, e o modelo de IA pode errar. Fique por perto enquanto ele trabalha. Para parar tudo, aperte **`Esc` duas vezes**.

## O que sai do computador

**Com a sessão desligada**, o LowFly não envia som nem imagem da tela. Ele só usa a internet para testar a chave do provedor em uso (isso acontece ao abrir as Configurações), para testar um modelo ou uma voz quando você pede, e para manter o login do ChatGPT.

**Com a sessão ligada**, depende do modelo que você escolheu:

| Modo | O que é enviado | Para quem |
| --- | --- | --- |
| Gemini Live e OpenAI Realtime | O som do microfone o tempo todo, o que você digita para o LowFly e imagens da tela | Google ou OpenAI |
| Cascata, para ouvir | Cada frase que você fala | Groq, OpenAI ou Google. Ninguém, se quem transcreve é o Whisper neste computador |
| Cascata, para decidir | O texto do que você disse e imagens da tela | O provedor do modelo. Ninguém, se o modelo roda neste computador |
| Cascata, para falar | O texto da resposta | Microsoft (vozes do Edge) ou Google (voz do Gemini). Ninguém, com a voz do Windows |

- A imagem é do monitor inteiro, não só da janela da tarefa. Ela vai no começo da sessão, enquanto você fala, depois de cada ação e quando o modelo pede para olhar.
- Junto vão a hora, o tamanho da tela, o navegador padrão, os títulos das janelas abertas, os nomes dos botões e campos visíveis, um resumo da sua memória e o texto de "O que o LowFly deve saber sobre você?".
- Quando o modelo pede, vão também as notas da memória que ele procurar e o texto da área de transferência. Veja abaixo quando ele precisa da sua aprovação.
- Em **Segurar para falar (PTT)**, o som só vai enquanto a tecla está apertada.
- O LowFly não tem servidor próprio e não envia estatísticas de uso. Cada provedor trata os dados pelas regras dele, que podem mudar entre o plano grátis e o pago.

### Somente local

Em **Configurações → Voz & Ditado**, a opção "Somente local — bloqueia nuvem" impede o LowFly de se conectar a qualquer endereço fora deste computador. Nesse modo ele só funciona com o Ollama ou um servidor neste computador, com o Whisper local e com a voz do Windows.

Fora desse modo, o LowFly consulta a API pública do GitHub ao iniciar e a cada seis horas para procurar uma versão mais recente. A consulta não envia dados de uso. O instalador só é baixado quando você escolhe **Baixar e instalar**; antes de abrir, o LowFly confere o SHA-256 publicado pelo GitHub. A opção **Somente local** também desliga essa consulta.

Duas coisas ficam de fora:

- O Ollama também oferece modelos que rodam na nuvem dele, com `cloud` no nome. Com um desses, é o Ollama que envia os dados, e o LowFly não percebe. Escolha um modelo baixado no seu computador.
- Sites abertos no navegador e outros programas continuam usando a internet.

## O que é protegido na tela, e o que não é

- **A imagem da tela não é censurada.** Uma senha escondida por pontos vai como pontos. Uma senha visível, uma conversa ou um extrato aberto vão como aparecem. Antes de abrir algo privado, desligue a sessão.
- O LowFly não lê o conteúdo de campos de senha quando consulta os controles da janela.
- As janelas do próprio LowFly (barra, destaques e Configurações) ficam fora da imagem.
- O som e as imagens ficam só na memória do aplicativo. Nada disso é gravado em disco.

## Chaves e login

- As chaves de API e o login do ChatGPT ficam na pasta `%APPDATA%\LowFly`, cifrados pelo Windows (DPAPI) para a sua conta.
- As Configurações só recebem os 4 últimos caracteres de uma chave salva.
- Cada chave só é enviada para o endereço oficial do provedor ou para o endereço que você digitou. Ela não aparece em mensagens de erro nem nos registros.
- A cifra não protege contra outro programa rodando na sua própria conta do Windows.
- Quem usava o motor antigo: na primeira abertura, o LowFly copia as chaves de `.config\lowfly\env`, na pasta do seu usuário. Aquele arquivo continua lá, em texto simples. Apague-o se não usa mais o motor antigo.

## O que pede a sua aprovação

Quem decide se uma ação é arriscada é o LowFly, não o modelo. O que acontece depois depende da sua escolha em **Configurações → Controle → Confirmar antes de ações arriscadas**:

| Ação | Contagem de 3 segundos (padrão) | Sempre perguntar | Nunca |
| --- | --- | --- | --- |
| Enviar, responder ou publicar | Segue em 3 s, se você não cancelar | Espera o seu sim | Faz direto |
| Apagar de vez ou desinstalar | Segue em 3 s, se você não cancelar | Espera o seu sim | Faz direto |
| `Enter` na janela Executar ou em um terminal (Prompt de Comando, PowerShell, Terminal do Windows, Git Bash e outros conhecidos) | Segue em 3 s, se você não cancelar | Espera o seu sim | Faz direto |
| Abrir um link com mais de 80 caracteres, exceto buscas, mapas, vídeos do YouTube, Gmail e Google Agenda | Segue em 3 s, se você não cancelar | Espera o seu sim | Faz direto |
| Comprar, pagar ou transferir | Espera o seu sim | Espera o seu sim | **Faz direto** |
| Ler a área de transferência sem você ter falado dela | Espera o seu sim | Espera o seu sim | Espera o seu sim |

- **Na contagem, silêncio vale como sim.** Se isso incomoda, escolha "Sempre perguntar".
- A contagem vira pergunta quando você fala algo que não é sim nem não, e quando o comando foi entendido sem IA.
- Pergunta sem resposta é descartada em 60 segundos, e nada é feito. `Esc`, o botão de cancelar ou um "não" também cancelam.
- Em **Rotinas & Apps** você pode escolher outra regra para um programa. Os endereços que você gravou nas suas rotinas abrem sem pergunta.
- **Não há pergunta** para abrir programas e sites, digitar, apertar `Delete`, clicar em outros botões, fechar janelas e abas, mudar o volume ou salvar uma nota.

O risco é reconhecido pelo nome do botão (enviar, publicar, excluir, comprar, pagar, transferir e parecidos) ou, no `Enter`, pelo programa: WhatsApp, Telegram, Discord, Slack, Teams, Messenger, Instagram, Outlook, Gmail e Signal. Um botão sem nome, ou com um nome fora da lista, passa sem pergunta.

## Como parar

- **`Esc` duas vezes**: cancela a ação e desliga a sessão.
- **`Ctrl+Espaço`** ou um clique no ícone perto do relógio: desliga a sessão. Com ela ligada, o ícone mostra um ponto colorido.
- **Dizer "para", "cancela" ou "espera"**: interrompe a tarefa e mantém a sessão.
- **Mexer no mouse ou no teclado**: o LowFly espera você terminar e continua sozinho. É uma pausa, não uma parada.
- **Sair**, no menu do ícone: fecha o aplicativo.

Sem fala e sem ação por 10 minutos, a sessão desliga sozinha. O tempo muda em **Controle → Desligar sozinho**.

Com uma janela de administrador na frente, o Windows pode não entregar o `Esc` ao LowFly. Use o ícone perto do relógio.

## O que fica gravado no computador

| Onde | O quê |
| --- | --- |
| `%APPDATA%\LowFly\config.json` | Suas configurações, o texto sobre você, as rotinas e as regras, em texto simples |
| `%APPDATA%\LowFly\secrets.json` e `oauth_chatgpt.json` | Chaves e login, cifrados |
| `%APPDATA%\LowFly\oauth_host_id.txt` | Um número sorteado que identifica esta instalação. Ele só vai para a OpenAI, quando você entra com o ChatGPT |
| `%APPDATA%\LowFly\reports` | Um relatório por sessão: duração, ações, tempos, erros e custo estimado. Não são apagados sozinhos |
| `%APPDATA%\LowFly\logs` | Registro técnico: o atual, de até 2 MB, e o anterior |
| `Documentos\LowFly Vault`, ou a pasta que você escolher | As notas salvas, o seu perfil e uma cópia dos relatórios, em texto simples |
| `%LOCALAPPDATA%\com.lowfly.desktop` | Dados do WebView2, o componente da Microsoft que desenha as janelas do LowFly |

- Relatórios e registros não guardam o que você falou ou digitou, nem imagens. O histórico da barra some quando o LowFly fecha.
- O modelo é instruído a salvar uma nota só quando você pede. O LowFly recusa o que parece senha, cartão ou chave de API, mas só reconhece formatos conhecidos. Não use a memória para guardar segredos.
- Se a sua pasta Documentos é copiada para o OneDrive, as notas vão junto.
- Desinstalar não apaga `%APPDATA%\LowFly` nem a pasta das notas. Para remover tudo, saia do LowFly e apague as pastas.

## Limites conhecidos

- **Textos na tela podem tentar enganar o modelo.** Um site ou e-mail pode conter ordens escritas para a IA. O LowFly diz ao modelo para ignorá-las, mas isso não é garantia.
- **Senhas e cartões:** o LowFly pede ao modelo para não digitar esses dados. É uma instrução, não uma trava.
- **Janelas abertas como administrador:** o LowFly não age nelas, a não ser que ele também esteja aberto como administrador. Não recomendamos isso.
- **Instalador sem assinatura digital:** baixe só da [página de Releases](https://github.com/tombemol/lowfly/releases). Ela mostra o SHA-256 de cada arquivo, para você comparar.

## Como relatar uma falha de segurança

O projeto ainda não tem um canal privado. Abra uma [issue](https://github.com/tombemol/lowfly/issues) dizendo apenas que encontrou uma falha de segurança e como falar com você. Não publique os passos para explorar a falha, chaves ou imagens da sua tela.

A cada envio ao repositório, a CI procura falhas conhecidas nas dependências (`npm audit`, `cargo audit`, `pip-audit`) e segredos no histórico do Git (Gitleaks). Os alertas de dependências ignorados de propósito estão no [arquivo da CI](../.github/workflows/ci.yml), com o motivo. Os do Gitleaks estão em `.gitleaksignore`.
