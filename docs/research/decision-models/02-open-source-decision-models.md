# Modelos abertos de decisão

Nota de pesquisa, 01/2027. **Nenhum destes modelos foi integrado nem medido no LowFly.** O único modelo local que existe é o Smart Turn, de fim de fala ([nota 06](06-streaming-voice-eou-speculation.md)).

PC de teste considerado: Ryzen 5 5500 (AVX2), 16 GB de RAM, Radeon RX 580 (sem CUDA).

## Candidatos

| Modelo | O que a fonte diz | Ressalva |
|---|---|---|
| [THX-01](https://huggingface.co/doofz/THX-01) | 322M parâmetros, Apache-2.0, respostas de escolha, sim/não e nota; erro de calibração 0,003 num teste de chamados em 4 idiomas (autor) | **Português não está entre os 18 idiomas do pós-treino.** O suporte vem só do codificador. Resultados do próprio autor |
| [GLiNER2.5-multi-Decide](https://huggingface.co/fastino/GLiNER2.5-multi-Decide) | 287M, Apache-2.0, classificação com rótulos definidos na hora; 56,7% de acerto exato no conjunto do autor | O conjunto de avaliação é só em inglês |
| [SetFit](https://arxiv.org/abs/2209.11055) sobre `multilingual-e5-small` | Treina com poucos exemplos por classe | Só serve para classes fixas |
| [Qwen3.5-0.8B](https://huggingface.co/Qwen/Qwen3.5-0.8B) | Decidir lendo a probabilidade de um único token | Precisa de calibração; latência não medida |
| [Qwen3-Reranker-0.6B](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B) | Feito para sim/não por token ([arXiv:2506.05176](https://arxiv.org/abs/2506.05176)) | Avalia um item por vez |

Outros vistos e deixados de lado: [von](https://huggingface.co/wfzyx/von) (só inglês), T-Decision-1 (inglês e russo), rerankers da Jina (licença não comercial), [Arch-Router](https://huggingface.co/katanemo/Arch-Router-1.5B) (licença restritiva), roteadores por semelhança de embeddings (não entendem negação: "não aumenta o volume" fica perto de "aumenta o volume").

## Como avaliar, se um dia for feito

1. Conjunto congelado em pt-BR e en-US, incluindo negações, correções, conversa de fundo e casos sem resposta.
2. Medir p50/p95, memória, acerto, **falsas aprovações de enviar, apagar e pagar** e calibração.
3. Rodar primeiro em modo sombra, sem agir.
4. As regras locais de parada, confirmação e risco continuam valendo acima do modelo.

Em CPU AVX2 sem VNNI, cuidado com a quantização INT8 ([nota 08](08-rust-tauri-local-inference.md)).
