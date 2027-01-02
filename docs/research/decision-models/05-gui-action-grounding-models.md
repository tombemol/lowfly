# Modelos que localizam alvos na tela

Nota de pesquisa, 01/2027. **Nenhum foi integrado.** O LowFly localiza alvos pela árvore de acessibilidade do Windows (UIA), pelo OCR do Windows e pelo modelo principal, que vê a captura.

## Como o LowFly marca a tela

As marcas numeradas (`look` com `som`) vêm de elementos que a UIA expõe, ligados a um `frame_id`. Elas não criam alvos para canvas, jogos ou ícones sem rótulo. ([observe.rs](../../../apps/desktop/src-tauri/src/observe.rs), [uia.rs](../../../apps/desktop/crates/eyes/src/uia.rs))

## Modelos vistos

Números dos autores, em protocolos diferentes. Localizar um ponto não é concluir uma tarefa. Não foram reconferidos, exceto o OmniParser.

| Modelo | Nota |
|---|---|
| [GUI-Actor](https://github.com/microsoft/GUI-Actor) | 2B a 7B, MIT; ScreenSpot-Pro 36,7 no 2B; exemplo usa CUDA |
| [UGround](https://osu-nlp-group.github.io/UGround/) | 2B a 72B, Apache-2.0 |
| [OS-Atlas](https://github.com/OS-Copilot/OS-Atlas) | 4B e 7B, Apache-2.0 |
| [UI-TARS](https://huggingface.co/ByteDance-Seed/UI-TARS-1.5-7B) | agente de 7B, Apache-2.0 |
| [UI-Venus](https://github.com/inclusionAI/UI-Venus) | 9B e 27B; ver a licença dos pesos |
| [OmniParser V2](https://huggingface.co/microsoft/OmniParser-v2.0) | analisador de tela; o fornecedor informa 0,6 s por quadro numa A100, sem descrever a medição; o detector antigo é AGPL e o v3 é MIT |

## Por que não rodar local

Conta de memória só dos pesos: um modelo de 2B em BF16 ocupa uns 4 GB; um de 7B, uns 14 GB, antes do restante da execução. Não há latência publicada para uma RX 580. Quantizados menores podem caber, mas ninguém testou.

## Conclusão

UIA como caminho normal. Um modelo de pixels só como reserva para alvo sem rótulo, depois de medir em telas do próprio LowFly, sempre com quadro novo antes de agir. Uma API de visão na nuvem evita o peso local, mas envia a tela para fora.
