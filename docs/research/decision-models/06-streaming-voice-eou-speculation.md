# Transcrição e fim de fala

Nota de pesquisa, 01/2027, sobre o caminho de voz e o PC de teste (Ryzen 5 5500, RX 580, rede no Brasil).

## Como está hoje

**Cascata.** Detector de voz por volume e tom, transcrição em lote, modelo de chat e voz. A transcrição começa numa pausa curta, antes do fim confirmado, e os efeitos ficam retidos até o fim. Tempos: 340 ms para começar, 520 ms para fechar, 1150 ms quando a frase termina em conectivo ([cascade/index.ts](../../../apps/desktop/src/engine/cascade/index.ts)).

**Com Smart Turn ligado** (opção desligada por padrão): o modelo é consultado com 200 ms de silêncio. Probabilidade de 0,9 ou mais fecha a fala, se ela durou pelo menos 0,7 s; abaixo de 0,35 estende para 1150 ms; no meio, vale a pausa normal. Sem o modelo ou com erro, vale o silêncio. A transcrição já iniciada é reaproveitada mesmo quando demora.

**Gemini Live.** O fim de turno é do servidor, com 500 ms de silêncio configurados ([gemini.ts](../../../apps/desktop/src/engine/gemini.ts)). O Smart Turn não atua.

**OpenAI Realtime.** Fim de turno do servidor. As ferramentas são entregues assim que cada chamada termina ([openai.ts](../../../apps/desktop/src/engine/openai.ts)).

## Smart Turn v3.2

[Modelo](https://huggingface.co/pipecat-ai/smart-turn-v3) de áudio, BSD-2-Clause, cerca de 8 MB em INT8, 23 idiomas ([repositório](https://github.com/pipecat-ai/smart-turn)).

- Português: 94,49% de acerto em 1.398 amostras, segundo o [benchmark do autor](https://huggingface.co/pipecat-ai/smart-turn-v3/raw/main/benchmarks/smart-turn-v3.2-cpu.md).
- Tempo em CPU: de 12,6 a 94,8 ms conforme a máquina, medido para a versão v3 ([anúncio](https://www.daily.co/blog/announcing-smart-turn-v3-with-cpu-inference-in-just-12ms/)).
- Não há medição registrada com a voz e o microfone de um usuário do LowFly.

Instalação: `scripts/setup-local-voice.ps1` baixa o modelo e o ONNX Runtime com hash fixo (`-DecisionOnly` para só isso). O app confere o SHA-256 antes de carregar ([crates/decide](../../../apps/desktop/crates/decide/src/lib.rs)).

Alternativas descartadas: LiveKit Turn Detector (depende de texto, é maior e tem licença própria), TEN VAD (licença com restrições). Silero VAD (MIT) ficou como ideia para o detector de voz; não foi integrado.

## Whisper local

Medido no PC de teste com `whisper-bench`, modelo `large-v3-turbo-q5_0`, 6 threads, contexto de 30 s: **14.483 ms só de codificação na CPU**. A pasta instalada não tinha o backend Vulkan.

Agora há [build-whisper-vulkan.ps1](../../../scripts/build-whisper-vulkan.ps1), e o lançador usa a GPU quando os arquivos existem. Em trechos de até 15 s num servidor deste computador, o app pede `audio_ctx` 1024 ([stt.ts](../../../apps/desktop/src/engine/cascade/stt.ts)). Se o servidor recusar o campo ou o texto vier repetido, ele volta ao contexto inteiro.

Medido com Vulkan na RX 580, com 21 frases de voz sintética e uma rodada cada: mediana de **2.405 ms** com o contexto inteiro e **1.624 ms** com 1024. Não há medição com voz real. [bench-whisper.ts](../../../apps/desktop/tests/live/bench-whisper.ts) compara valores.

## Rede do Brasil

Sondas HTTPS com conexão quente, numa sessão, número de repetições não registrado: OpenAI 154 a 187 ms; Groq 257 a 264 ms; API do Gemini 350 a 354 ms. Vale como ordem de grandeza.

## Transcrição por streaming (não feita)

| Opção | Ponto principal |
|---|---|
| Deepgram, AssemblyAI, OpenAI Realtime Transcription | streaming de verdade; exigem adaptador e, em alguns casos, liberar um host novo |
| [Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) | local, CC-BY-4.0; WER em português de 4,76% (FLEURS) e 3,96% (CoVoST); o cartão avisa que o treino é em português europeu |
| Groq Whisper | só em lote |

Moonshine e SenseVoice ficaram de fora por não terem português nos pesos oficiais (não reconferido).

## Regras para agir cedo

- Nunca clicar, digitar, enviar tecla ou abrir processo antes do fim confirmado da fala.
- Ler a tela antes é permitido.
- "Pare" e "cancele" agem na hora, por regra local.
