# Avisos de terceiros

## Freefall

O diretório `vendor/freefall` é um submódulo do projeto [walidboulanouar/freefall](https://github.com/walidboulanouar/freefall), fixado no commit `2a563a4d4ed8cb9bc462d7e97de3753e4363d534`. O upstream está sob licença MIT; mantenha seu arquivo `LICENSE` e avisos de copyright ao redistribuir componentes derivados.

## DeskDive (`apps/lowfly`)

O código em `apps/lowfly/` tem como base `lymvista/DeskDive` v0.4.1, commit
`d602aeef` (https://github.com/lymvista/DeskDive). O upstream é oferecido sob
`MIT OR Apache-2.0`; esta cópia preserva e usa a alternativa MIT, incluindo o
aviso de copyright e o texto de licença em `apps/lowfly/LICENSE-MIT`.

O aviso upstream foi mantido em `apps/lowfly/NOTICE`. Atribuições e textos de
licenças das dependências incluídas pelo upstream estão em
`apps/lowfly/THIRD_PARTY_LICENSES/`.

## Dependências nativas

O cliente Freefall para Windows usa `windows-rs` da Microsoft sob licença MIT ou Apache-2.0. Consulte os manifestos e avisos em `vendor/freefall/clients` para o inventário e as licenças transitivas exatas.

## O que o executável do LowFly Desktop contém

O instalador leva as crates Rust de `apps/desktop/src-tauri/Cargo.lock`, ligadas estaticamente, e a interface, que usa pacotes do npm. Este comando mostra todas as crates, com a versão e a licença. O texto e o copyright de cada uma acompanham o pacote em [crates.io](https://crates.io).

```powershell
cargo tree --manifest-path apps/desktop/src-tauri/Cargo.toml --target x86_64-pc-windows-msvc -e normal,no-proc-macro --prefix none -f "{p} {l}"
```

- **MIT, na interface:** `react`, `react-dom` e `scheduler`, Copyright (c) Meta Platforms, Inc. and affiliates; `@tauri-apps/api`, Copyright (c) 2017 - Present Tauri Apps Contributors. O texto da licença é o mesmo do arquivo [`LICENSE`](LICENSE).
- **MIT, sozinha ou à escolha:** todas as crates que não aparecem nos itens seguintes, como `tauri`, `wry`, `windows`, `tokio`, `reqwest`, `rustls`, `ort`, `ndarray` e `rustfft`.
- **Apache-2.0:** `tao`, `sync_wrapper`, `dunce` e partes de `dpi` e `ring`.
- **BSD-3-Clause:** carregador do WebView2, Copyright (C) Microsoft Corporation; `subtle`, Copyright (c) 2016-2024 Isis Agora Lovecruft, Henry de Valence; `alloc-no-stdlib`, `alloc-stdlib` e `brotli`, Copyright (c) 2016 Dropbox, Inc.; `encoding_rs`, em parte, Copyright © WHATWG (Apple, Google, Mozilla, Microsoft); `moxcms` e `pxfm`, Copyright (c) Radzivon Bartoshyk.
- **ISC:** `ring`, em parte, `rustls-webpki` e `untrusted`, Copyright 2015-2025 Brian Smith; `libloading`, Copyright © 2015, Simonas Kazlauskas.
- **Unicode-3.0:** `icu_*`, `litemap`, `potential_utf`, `tinystr`, `writeable`, `yoke`, `zerofrom`, `zerotrie` e `zerovec`, Copyright © 2020-2024 Unicode, Inc.
- **CDLA-Permissive-2.0:** `webpki-roots`, a lista de certificados raiz da Mozilla.
- **MPL-2.0:** `option-ext`, sem alterações. O código-fonte está em <https://crates.io/crates/option-ext>.
- **IJG:** `jpeg-encoder`, em parte. This software is based in part on the work of the Independent JPEG Group.

A BSD-3-Clause tem o texto da BSD-2-Clause da próxima seção e mais esta condição:

```text
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.
```

Texto da ISC:

```text
Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHORS DISCLAIM ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHORS BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

## Extração de características do Smart Turn

O extrator log-mel em `apps/desktop/crates/decide` segue a implementação do [Pipecat](https://github.com/pipecat-ai/pipecat), sob BSD-2-Clause, que por sua vez segue a extração de características Whisper do [Hugging Face Transformers](https://github.com/huggingface/transformers), sob Apache-2.0.

```text
BSD 2-Clause License

Copyright (c) 2024–2026, Daily

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Baixados na máquina do usuário

O instalador do LowFly não contém os itens abaixo. Os scripts em `scripts/` os baixam, a pedido do usuário, diretamente da origem.

| Componente | Usado por | Licença |
| --- | --- | --- |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime) 1.22.0 | `setup-local-voice.ps1` | MIT |
| [Smart Turn v3.2](https://huggingface.co/pipecat-ai/smart-turn-v3) (modelo) | `setup-local-voice.ps1` | BSD-2-Clause |
| [whisper.cpp](https://github.com/ggml-org/whisper.cpp) b5907 (binário ou código-fonte) | `setup-local-voice.ps1`, `build-whisper-vulkan.ps1` | MIT |
| [Modelos Whisper em formato ggml](https://huggingface.co/ggerganov/whisper.cpp), convertidos do [Whisper da OpenAI](https://github.com/openai/whisper) | `setup-local-voice.ps1` | MIT |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) b13894 (opcional) | `setup-local-voice.ps1 -WithLocalVlm` | MIT |
| [Qwen3-VL-2B-Instruct-GGUF](https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF) (opcional) | `setup-local-voice.ps1 -WithLocalVlm` | Apache-2.0 |
