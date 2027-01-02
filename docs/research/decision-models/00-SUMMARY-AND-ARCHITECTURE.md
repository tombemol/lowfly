# Modelos de decisão e velocidade: resumo

Ponto de entrada das notas desta pasta. Pesquisa feita em 01/2027, sobre o LowFly v2.1.0.

As notas registram o que foi estudado. **Quando uma nota e o código discordarem, vale o código.**

## A pergunta

Um "modelo de decisão" (que responde a uma pergunta fechada, sem gerar texto) deixaria o LowFly muito mais rápido?

A meta citada foi "10×". **Era uma meta. Ninguém mediu 10×, nem antes nem depois das mudanças.** As tabelas de ganho das primeiras versões destas notas eram contas em cima de estimativas e foram retiradas.

O que dá para dizer pela estrutura do pipeline: a decisão é só uma parte do tempo. Na voz, também pesam a espera pelo fim da fala, a transcrição, a ação no Windows e a verificação na tela. Trocar apenas o modelo não remove esses tempos.

## O que foi construído

| Mudança | O que faz | Onde vale | Código |
|---|---|---|---|
| Comandos locais | Reconhece frases fechadas sem chamar o modelo: volume, mídia, janelas, atalhos, rolagem, abrir app, busca, perfil do GitHub, clique por rótulo exato | Cascata e texto digitado. Em modelos de voz em tempo real (Gemini Live, OpenAI Realtime), as ações ficam com o próprio modelo; localmente só rodam ditado, cancelamento e rotinas | [reflex.ts](../../../apps/desktop/src/engine/reflex.ts) |
| Smart Turn (opcional, desligado por padrão) | Modelo local de áudio que julga se a frase acabou | Cascata | [crates/decide](../../../apps/desktop/crates/decide/src/lib.rs), [cascade/index.ts](../../../apps/desktop/src/engine/cascade/index.ts) |
| Envio antecipado de ferramentas | Entrega a chamada quando o item termina, sem esperar a resposta inteira. Só uma ação que muda a tela por resposta | OpenAI Realtime | [openai.ts](../../../apps/desktop/src/engine/openai.ts) |
| `act_and_observe` | A ação e a captura seguinte voltam na mesma chamada | Todos | [act.rs](../../../apps/desktop/src-tauri/src/act.rs) |
| `snapshot_uia` | Lê os controles da janela da frente, sem imagem, para o clique por rótulo | Cascata (no começo da fala) e texto digitado | [observe.rs](../../../apps/desktop/src-tauri/src/observe.rs) |
| Verificação estrita de endereço | `open_url` só conta como verificado se o endereço e o documento carregado baterem, com caminho, consulta e fragmento | Todos | [browser_url.rs](../../../apps/desktop/crates/eyes/src/browser_url.rs) |
| Compactação e busca no histórico | Remove mensagens antigas em bloco, guarda um arquivo em memória e oferece `recall_session_history` | Cascata | [llm.ts](../../../apps/desktop/src/engine/cascade/llm.ts), [history-archive.ts](../../../apps/desktop/src/engine/cascade/history-archive.ts) |
| Reflexão após falha | Depois de uma ação que falhou ou não mudou nada, um passo usa mais raciocínio | Cascata, com OpenAI, OpenRouter, Anthropic ou Gemini | [cascade/index.ts](../../../apps/desktop/src/engine/cascade/index.ts) |
| whisper.cpp com Vulkan | Script que compila o backend para GPU; o lançador volta para CPU se faltar | Transcrição local | [build-whisper-vulkan.ps1](../../../scripts/build-whisper-vulkan.ps1) |

Nenhuma dessas mudanças tem comparação antes/depois registrada nestas notas.

## O que não entrou

| Ideia | Situação e motivo |
|---|---|
| Roteador de decisão em camadas (modelo local ou na nuvem escolhendo intenção, alvo e risco) | Chegou a ser começado e foi removido. Não havia modelo avaliado em pt-BR nem medição de ganho. |
| Cache de macros (repetir sequências que deram certo) | Removido. Repetir passos numa tela que mudou é frágil e pode repetir um envio ou uma exclusão. |
| Buffer circular de quadros e eventos UIA para o assentamento | O buffer foi removido; os eventos UIA não foram feitos. Exigem máscara de senhas nos pixels e medição própria. |
| Cache de endereços | Removido. A verificação lê o navegador a cada vez. |
| Modelo pequeno generativo para decidir localmente | Não. No PC de teste, só um Qwen de 1,7B levou 731 ms para 128 tokens de entrada e 16 de saída ([nota 08](08-rust-tauri-local-inference.md)). |
| Modelo de visão local | Não. Os modelos com melhores resultados publicados são grandes demais para o PC de teste ([nota 05](05-gui-action-grounding-models.md)). |

Regra que vale para qualquer tentativa futura: um modelo pode **aumentar** o risco de uma ação, nunca diminuir. Parar, confirmar e bloquear ações perigosas continuam em regras locais.

## O que está aberto

1. **Medir.** Falta um A/B do fim da fala até a primeira ação, por provedor, contra a v2.1.0.
2. **Gemini Live.** O fim de turno é do servidor (500 ms de silêncio configurados). Smart Turn e comandos locais de ação não atuam nele.
3. **Cascata sem Smart Turn.** Os tempos continuam 340/520/1150 ms. Se a transcrição demorar mais que a folga entre 340 e 520 ms, a resposta antecipada não começa e a extensão por conectivo final não se aplica.
4. **Whisper local.** O app já reduz `audio_ctx` em trechos de até 15 s quando o servidor está neste computador. Numa RX 580, com Vulkan e voz sintética, a mediana caiu de 2.405 para 1.624 ms ([nota 06](06-streaming-voice-eou-speculation.md)). Falta medir com voz real e em outras placas.
5. **Modelo de decisão.** Se voltar, começar em modo sombra e avaliar com frases em pt-BR. Há um conjunto de frases escritas para teste em [eval-decision-300.json](../../../apps/desktop/tests/live/eval-decision-300.json), que hoje testa as regras locais.

## Notas

| Nota | Assunto |
|---|---|
| [01](01-jev-typesafe-deep-dive.md) | Jev (TypeSafe AI) |
| [02](02-open-source-decision-models.md) | Modelos abertos de decisão |
| [03](03-fast-cheap-cloud-decision-apis.md) | APIs de decisão na nuvem |
| [04](04-miniskydive-full-duplex-cua.md) | MiniSkydive e agentes full-duplex |
| [05](05-gui-action-grounding-models.md) | Modelos que localizam alvos na tela |
| [06](06-streaming-voice-eou-speculation.md) | Transcrição e fim de fala |
| [07](07-semantic-reflex-action-cache.md) | Comandos locais e macros |
| [08](08-rust-tauri-local-inference.md) | Inferência local em Rust/Windows |
| [09](09-windows-native-execution-speed.md) | Execução nativa no Windows |
| [10](10-lowfly-10x-architecture-budget.md) | Proposta de roteador em camadas (não adotada) |

## Sobre as fontes

Parte dos links foi aberta e conferida na revisão: MiniSkydive (artigo e repositório), Smart Turn (modelo, repositório e benchmark), Jev (anúncio e estudo em português), Cloudflare Clef (modelo, preço e changelog), THX-01, GLiNER2.5, Parakeet, quantização do ONNX Runtime, AWM, OmniParser e a API Decisions da OpenAI. **As demais não foram reconferidas.** Preços e cotas mudam; confira antes de usar.
