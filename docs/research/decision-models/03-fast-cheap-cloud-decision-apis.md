# APIs de decisão na nuvem

Nota de pesquisa, 01/2027. **O LowFly não chama nenhuma API de decisão.** Nada aqui foi medido do Brasil nem com frases do LowFly. Preços e cotas mudam.

## Opções principais

| API | Preço por milhão de tokens de entrada | Latência publicada | Observação |
|---|---|---|---|
| [Cloudflare Clef-flash](https://developers.cloudflare.com/workers-ai/models/clef-flash/) | US$ 0,038; saída não cobrada | mediana 38,8 ms, p95 122,4 ms (fornecedor, [changelog](https://developers.cloudflare.com/changelog/product/workers-ai/)) | contexto de 24 mil tokens |
| [Cloudflare Clef](https://developers.cloudflare.com/workers-ai/models/clef/) | US$ 0,24 | mediana 209,3 ms no lançamento; 152 ms com cerca de 800 tokens após 09/10/2026 | mais preciso em parte dos testes |
| [OpenAI Decisions](https://developers.openai.com/api/docs/guides/decisions) | US$ 0,10; saída não cobrada | "cerca de 10× mais rápida que a Responses" (alegação do fornecedor, sem benchmark) | `gpt-6-luna`, aceita imagem |
| [Jev](01-jev-typesafe-deep-dive.md) | US$ 0,042 | 70 a 500 ms (fornecedor) | sem cota grátis conhecida |
| [Gemini Decision](https://docs.cloud.google.com/gemini/platform/models/gemini/decision) | não reconferido | não publicada | em prévia, via Vertex |

A Cloudflare dá 10.000 Neurons grátis por dia; o Clef-flash consome 3.455 por milhão de tokens ([preços](https://developers.cloudflare.com/workers-ai/platform/pricing/)). Conta: cerca de 5.800 chamadas de 500 tokens por dia.

## Precisão

No teste da própria Cloudflare ([changelog](https://developers.cloudflare.com/changelog/product/workers-ai/)):

| Teste | Clef | Clef-flash | Jev |
|---|---:|---:|---:|
| BFCL (caso exato) | 98,47 | 98,76 | 95,75 |
| BANKING77 (macro-F1) | 94,20 | 90,93 | 79,74 |
| CLINC150+OOS (macro-F1) | 97,43 | 66,77 | 89,27 |

O Clef-flash vai mal no CLINC150. Não deve ser filtro de segurança sem avaliação própria. Nenhum desses testes é em comandos em pt-BR.

## Chat rápido

Groq, Cerebras e outros geram texto rápido, mas velocidade de geração não é tempo até a primeira resposta. Foram levantados e não viraram trabalho.

## Se um dia for testado

Precisa de adaptador próprio (não é o formato de chat), prazo curto com volta ao caminho normal, bloqueio no modo "Somente local" e chave só no lado nativo.
