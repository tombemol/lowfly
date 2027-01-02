# Execução nativa no Windows

Nota de pesquisa, 01/2027.

## Números de partida (v2.1.0)

Vieram de fora da pesquisa; **o arquivo bruto não foi guardado** e não foram refeitos. Use como ordem de grandeza.

| Medida | Resultado |
|---|---|
| captura JPEG 1280 px, q70, 30 execuções | mediana 33,6 ms |
| foco via UIA | 4,0 ms |
| leitura de tela via UIA, até 200 itens | 179,8 ms |
| esperar a tela assentar, desktop em movimento, teto de 1.500 ms | 1.291,7 ms |
| clique | p50 389 ms, p95 463 ms, 6 amostras |
| digitar | p50 431 ms, p95 640 ms, 3 amostras |
| `open_url` | p50 457 ms, p95 501 ms, 2 amostras |

Com tão poucas amostras, o p95 não diz muito.

## O que foi feito

- [`act_and_observe`](../../../apps/desktop/src-tauri/src/act.rs): ação e captura seguinte numa só chamada. Ainda há uma captura e uma codificação; o ganho não foi medido.
- [`snapshot_uia`](../../../apps/desktop/src-tauri/src/observe.rs): controles da janela da frente sem imagem, sem valores de campos.
- [Verificação estrita de endereço](../../../apps/desktop/crates/eyes/src/browser_url.rs): sem confirmação do navegador, o resultado fica como não verificado.

## O que não foi feito

- **Buffer contínuo de quadros (WGC/DXGI).** Removido. Além do trabalho, exigiria mascarar campos de senha nos pixels: hoje a UIA omite o *valor* de campos de senha, mas a captura copia a tela como está.
- **Assentamento guiado por eventos UIA.** Continua baseado em eventos de janela e comparação de quadros ([run.rs](../../../apps/desktop/src-tauri/src/run.rs), [capture.rs](../../../apps/desktop/crates/eyes/src/capture.rs)). A Microsoft avisa que nem todo provedor emite todos os [eventos](https://learn.microsoft.com/en-us/windows/desktop/WinAuto/uiauto-eventsforclients).
- **Macros nativas de vários passos.** Fica uma mudança de tela por vez.

## Para retomar

Medir separadamente captura, codificação, assentamento e ação, antes e depois, com mais amostras. Referências: [Desktop Duplication](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api), [SetWindowDisplayAffinity](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity) (a própria Microsoft diz que não é barreira de segurança).
