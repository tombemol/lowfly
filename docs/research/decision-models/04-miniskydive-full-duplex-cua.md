# MiniSkydive e agentes full-duplex

Nota de pesquisa, 01/2027. Fonte principal: [artigo](https://arxiv.org/abs/2612.35593) e [código](https://github.com/MiG-NJU/MiniSkydive) (Apache-2.0). Números são dos autores; não foram reproduzidos.

## A ideia

Um só modelo multimodal faz dois papéis sobre o mesmo histórico:

- modo rápido, sem raciocínio, que age enquanto o texto chega;
- modo de revisão, com pouco raciocínio, depois de uma sequência de ações ou de um erro.

Em volta disso: escuta contínua, pausa imediata quando a pessoa fala, ações reversíveis antes do fim da frase, compactação do histórico e busca no que saiu dele.

## Resultados publicados ([texto completo](https://arxiv.org/html/2612.35593v1))

- OSWorld-Verified, 360 tarefas: nota média 47,5 contra 47,2 do agente que raciocina antes, com 16,8 contra 20,6 passos.
- Subconjunto de 20 tarefas: latência mediana da primeira ação por passo de 806 ms contra 2.702 ms; os dois com 75% de sucesso.
- Sem contexto compartilhado entre os dois modos: 185,3 pontos a menos (de 1.000) no Skydive-Arena.

São resultados com outro modelo, outro executor e outro sistema. Não indicam o ganho no LowFly.

## O que o LowFly aproveitou (só na Cascata)

- Compactação do histórico em bloco e a ferramenta `recall_session_history` ([llm.ts](../../../apps/desktop/src/engine/cascade/llm.ts), [history-archive.ts](../../../apps/desktop/src/engine/cascade/history-archive.ts)).
- Um passo com mais raciocínio depois de falha ou de ação sem efeito ([cascade/index.ts](../../../apps/desktop/src/engine/cascade/index.ts)). É bem mais simples que o revisor do artigo.

## O que não foi adotado

- Vídeo contínuo durante a ação.
- Clicar antes do fim da fala. No artigo, a lista de ações antecipadas inclui clique sem olhar o alvo, e a proteção depende do modelo. No LowFly, efeitos especulativos ficam retidos até a fala terminar.
- Pausa suave da fila de ações ao começar a falar.
- Arquivo de tela e áudio em disco.

## Outros trabalhos citados

[DuplexGUI](https://arxiv.org/abs/2612.26760) (correções no meio da tarefa muitas vezes não chegam a quem executa), [DuplexCUA-Bench](https://arxiv.org/abs/2612.32416) (parar e ignorar conversa paralela variam muito entre modelos), [HybridSpec-CUA](https://arxiv.org/abs/2612.00870) (checar irreversibilidade antes de especular). Não reconferidos.

O [OpenAI Skydive](https://openai.com/index/meet-skydive/) é fechado; as alegações de velocidade dele são do fornecedor.
