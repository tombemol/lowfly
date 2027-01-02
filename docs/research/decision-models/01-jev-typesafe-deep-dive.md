# Jev (TypeSafe AI)

Nota de pesquisa, 01/2027. **O LowFly não usa o Jev.** Ver o [resumo](00-SUMMARY-AND-ARCHITECTURE.md).

## O que é

Modelo proprietário e hospedado, anunciado em 15/09/2026. Recebe um estado e perguntas tipadas e devolve respostas com probabilidades, sem gerar texto. A empresa não publicou pesos nem detalhes internos. [Anúncio](https://typesafe.ai/blog/introducing-system-one-models-and-jev), [API](https://docs.typesafe.ai/api/system-one)

| Pergunta | Resposta |
|---|---|
| [`Choice`](https://docs.typesafe.ai/primitives/choice) | uma entre até 255 opções (sempre escolhe uma: inclua "nenhuma") |
| [`Score`](https://docs.typesafe.ai/primitives/score) | nota numa escala de 2 a 10 níveis |
| [`Noul`](https://docs.typesafe.ai/primitives/noul) | probabilidade de uma afirmação ser verdadeira |
| [`Box`](https://docs.typesafe.ai/primitives/box) | retângulo numa imagem (experimental) |

Formato válido não garante resposta certa.

## Preço e latência (números do fornecedor)

- US$ 0,042 por milhão de tokens de entrada; saída grátis ([anúncio](https://typesafe.ai/blog/introducing-system-one-models-and-jev)). Conta: 1.000 decisões de 540 tokens custam cerca de US$ 0,023.
- 70 a 500 ms de ponta a ponta, medidos pela própria empresa a partir da costa oeste dos EUA, onde o serviço ficava. A Cloudflare, no teste dela, mediu mediana de 524 ms para o Jev ([changelog](https://developers.cloudflare.com/changelog/product/workers-ai/)). Os dois não são comparáveis.
- Do Brasil: não medido.

## Português

Um estudo independente avaliou o Jev em julgamento de relevância em português do Brasil: concordância exata de 53% a 65%, com pelo menos 94% a até um nível de distância ([arXiv:2610.23346](https://arxiv.org/abs/2610.23346)). Isso mede busca de documentos, não comandos de voz. Não serve como expectativa para o LowFly.

## Nomes parecidos

- `dev-0.4b` é um projeto aberto sem ligação com a TypeSafe ([repositório](https://github.com/mpnikhil/dev-0.4b)). Não há suporte documentado para a GPU do PC de teste.
- "DIVE" aparece em artigos de pesquisa, não como modelo do catálogo da TypeSafe.

## Se um dia for testado

O uso que fazia mais sentido era escolher entre controles já lidos pela árvore de acessibilidade, com opção "nenhum", mantendo a verificação nativa do alvo. Parada, confirmação e risco não devem depender dele.
