# Proposta de roteador em camadas (não adotada)

Nota de pesquisa, 01/2027. **Esta arquitetura não existe no LowFly.** O começo dela foi removido. Fica como registro do desenho.

## A proposta

| Camada | Papel |
|---|---|
| 0 | regras locais e correspondência exata |
| 1 | modelo de decisão local ou na nuvem (intenção, alvo, fim de fala, conversa paralela, verificação) |
| 2 | o modelo principal, com visão, como hoje |

Na dúvida, no erro ou no prazo estourado, a camada 1 passaria o pedido à camada 2.

Da proposta, existem hoje só partes que não dependem dela: regras locais, `snapshot_uia` e, na Cascata, o Smart Turn.

## Regras que deveriam valer se voltar

1. Falha ou demora do modelo nunca perde o comando: volta ao caminho normal.
2. O modelo só pode aumentar o risco. Aprovação e bloqueio ficam no Rust.
3. Em "Somente local", nenhum backend na nuvem.
4. Primeiro em modo sombra; agir só depois de calibrar em pt-BR.
5. Telemetria sem fala, título de janela ou rótulos.

## Sobre o "10×"

Era a meta. O documento original calculava razões a partir de latências estimadas do modelo, da transcrição em streaming e da ação nativa. **Nada disso foi medido**, e várias peças não foram construídas.

O raciocínio que continua válido: se só a etapa de decisão ficar instantânea, o ganho total é limitado pelo que sobra (fim de fala, transcrição, ação e verificação).

## Como provar um ganho

Comparar versões alternadas na mesma rede e no mesmo horário, com o mesmo áudio, medindo do fim da fala até a primeira ação e até o resultado verificado, com p50 e p95 e várias repetições. Critério antes de velocidade: nenhuma confirmação de risco pulada e acerto igual ou melhor.
