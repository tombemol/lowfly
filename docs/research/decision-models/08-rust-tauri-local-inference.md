# Inferência local em Rust no Windows

Nota de pesquisa, 01/2027.

## O que foi construído

[crates/decide](../../../apps/desktop/crates/decide/src/lib.rs) roda o Smart Turn em CPU com `ort` (ONNX Runtime carregado de uma DLL baixada à parte, com SHA-256 conferido). É o único modelo dentro do app. Não há DirectML, Vulkan nem processo auxiliar no desktop para isso.

## Medição que orientou a decisão

PC de teste: Ryzen 5 5500, RX 580 8 GB. `llama-bench` (build 13559, 3 repetições), `Qwen3VL-2B-Instruct-Q4_K_M` (1,72B parâmetros de texto):

| | RX 580, Vulkan | CPU, 6 threads |
|---|---:|---:|
| 128 tokens de entrada (tok/s) | 499,66 | 189,80 |
| geração, 16 tokens (tok/s) | 33,66 | 14,61 |
| 128 de entrada + 16 de saída, somado das taxas | 731 ms | 1.769 ms |

Conclusão: um modelo generativo antes do modelo principal acrescentaria centenas de milissegundos. Modelos menores não foram medidos.

## Cuidados que valem para este tipo de PC

- **INT8 em CPU AVX2 sem VNNI:** o formato U8S8 pode saturar e perder acerto. Testar e, se preciso, exportar com `reduce_range` ou usar U8U8 ([documentação](https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html)).
- **RX 580:** sem CUDA; o `ggml_vulkan` informa `fp16: 0` e nenhum núcleo de matrizes.
- **Camadas Vulkan de terceiros** (sobreposições, gravadores) podem interferir; `VK_LOADER_LAYERS_DISABLE=~implicit~` isola o processo.
- **`llama-server` local** sem chave aceita pedidos de qualquer página do navegador (o próprio servidor avisa). Usar `--api-key` se o app passar a gerenciá-lo.

## Opções avaliadas (análise, sem medição no LowFly)

| Opção | Resultado |
|---|---|
| `ort` em CPU | escolhida |
| `ort` com DirectML | não: partida lenta e pouco ganho para uma entrada pequena nesta GPU |
| `candle` | não: sem caminho de GPU nesta máquina |
| `fastembed` | não: feito para embeddings e reranking |
| sidecar `llama.cpp` | só para o modo local com modelo generativo, fora do app desktop |
| Ollama embutido | não: instalador muito grande; RX 580 sem suporte ROCm |
| WebView2 com ONNX Web | não: exige afrouxar a CSP e ocupa memória na janela do HUD |
| `rten`, `tract`, `burn` | alternativas em Rust puro, não testadas |
