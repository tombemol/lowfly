# Comandos locais e cache de macros

Nota de pesquisa, 01/2027.

## Comandos locais (existem)

[reflex.ts](../../../apps/desktop/src/engine/reflex.ts), em pt-BR, en-US e es-ES:

- rotinas do usuário por frase exata, ditado e cancelamento;
- volume, mídia e janelas;
- atalhos de aba, recarregar, voltar e trocar janela; rolagem;
- `abre <app>`, busca no Google ou YouTube, perfil do GitHub (o usuário vem de um campo `github:` no perfil da memória);
- clique quando o rótulo dito é igual ao de um único controle lido agora.

Se houver pergunta, aspas, negação ou frase composta, a regra não age e o pedido segue para o modelo. Risco e confirmação continuam valendo. Em modelos de voz em tempo real, as ações ficam com o modelo.

Não há modelo de intenção por trás: são regras. Reconhecer uma frase leva cerca de 0,02 ms na mediana (1.131 frases, 50 repetições, PC de teste, `npm run bench:tiers`). Executar a ação no Windows leva bem mais que isso.

## Cache de macros (removido)

A ideia: guardar sequências que deram certo e repeti-las sem chamar o modelo. Saiu antes desta versão.

Riscos que a própria pesquisa levantou:

- tela que mudou torna coordenada e número de marca inválidos;
- repetir a sequência depois de uma falha parcial pode enviar ou apagar duas vezes;
- gravar ações pode gravar texto digitado e outros dados pessoais.

Se voltar, precisa de: alvo resolvido de novo a cada passo, condição antes e depois, parada na primeira falha, mesma confirmação de risco e nada de texto do usuário no disco.

## Trabalhos relacionados

- [Agent Workflow Memory](https://arxiv.org/abs/2409.07429): reutilizar rotinas melhorou o sucesso relativo em 24,6% (Mind2Web) e 51,1% (WebArena). É acerto em agentes web, não velocidade no LowFly.
- [SkillWeaver](https://arxiv.org/abs/2504.07079), [Voyager](https://arxiv.org/abs/2305.16291), [DiLogics](https://arxiv.org/abs/2308.05828): bibliotecas de habilidades reutilizáveis (não reconferidos).
- A [documentação da UIA](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-cachingforclients) trata o cache de propriedades como uma foto, que precisa ser renovada quando a tela muda.
