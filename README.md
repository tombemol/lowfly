# LowFly

LowFly reúne captura e automação de desktop, rotas de voz e provedores de IA em um único aplicativo Rust. LowFly se baseia no fork `lymvista/DeskDive` v0.4.1, licenciado sob MIT; consulte [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), `NOTICE` e os avisos de terceiros para a atribuição da origem.

O crate em `apps/lowfly` declara MIT OR Apache-2.0. O binário principal é `lowfly.exe`.

## Estado

A implementação inclui captura com Windows.Graphics.Capture, leitura de controles com IUIAutomation, proteção de campos de senha, HUD excluído da captura, áudio, supervisão de sidecars locais e adaptadores para provedores locais e remotos.

A presença de um adaptador ou de um teste com fixture não comprova uma sessão real com serviço externo, chave de usuário, modelo baixado ou GPU Radeon RX 580. As verificações de onboarding são determinísticas e validam scripts, TOML e schema da configuração. As execuções de modelo e as chamadas reais a serviços precisam ser verificadas separadamente.

## Componentes principais

- **Captura e UI Automation no Windows:** captura por Windows.Graphics.Capture e coleta opcional da árvore de controles por IUIAutomation. A propriedade IsPassword e estilos nativos de campo de senha identificam regiões sensíveis. A imagem recebe máscara preta opaca, com margem de segurança; propriedades de texto e filhos de controles protegidos não são expostos.
- **Proteção do HUD:** o app aplica WDA_EXCLUDEFROMCAPTURE às janelas do HUD e confirma a afinidade. A captura falha se a exclusão não puder ser confirmada.
- **Voz:** o Whisper local fornece STT com idioma configurado para português. No Windows, a síntese usa a API WinRT SpeechSynthesizer e vozes de sistema instaladas; o áudio de saída é normalizado para PCM mono de 24 kHz. A sessão de áudio suporta interrupção da fala em reprodução (barge-in).
- **Sidecars locais:** SidecarSupervisor inicia serviços Whisper e llama.cpp configurados, verifica prontidão e, no Windows, associa cada processo a um Job Object com encerramento ao fechar o job. Os arquivos de runtime podem ficar em E:\lowfly-runtime ou no padrão $HOME\.config\lowfly\runtime.
- **Provedores:** Gemini Live, OpenAI Realtime, Qwen Omni, Anthropic, DeepSeek, OpenRouter, Ollama e llama.cpp. A capacidade de texto, visão, ferramentas e áudio depende do protocolo, modelo, rota e servidor configurados.
- **Visão e coordenadas:** CoordSpace converte coordenadas normalizadas (0–1 ou 0–1000) e coordenadas em pixels enviados para a geometria da captura, rejeitando valores inválidos. probe.rs consulta capacidades do endpoint configurado. som.rs seleciona e numera controles interativos visíveis e pode desenhar marcas sobre uma cópia da imagem.

Consulte [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) para o fluxo e os limites de cada componente.

## Onboarding no Windows

Os scripts de preparação e execução ficam em scripts:

1. setup-local-voice.ps1 verifica os binários/modelos locais e prepara o download de Whisper.cpp e, opcionalmente, llama.cpp Vulkan e Qwen3-VL. A opção CheckOnly ou DryRun não instala arquivos; downloads exigem consentimento explícito ou AcceptDownloads e passam por verificação SHA-256.
2. configure-lowfly.ps1 grava a configuração em $HOME\.config\lowfly\lowfly.toml. Quando solicitado, guarda a chave em $HOME\.config\lowfly\env com ACL restrita ao usuário do Windows.
3. run-lowfly.ps1 verifica a configuração, inicia os sidecars locais que forem necessários e inicia `lowfly.exe`. O runtime pode ser escolhido com LOWFLY_RUNTIME_DIR; sem essa variável, o launcher usa E:\lowfly-runtime quando a pasta existe e, caso contrário, $HOME\.config\lowfly\runtime.

Exemplo para consultar o estado dos arquivos sem baixar modelos:

    .\scripts\setup-local-voice.ps1 -CheckOnly -WhisperModel base -RuntimeDir 'E:\lowfly-runtime'

Para optar por instalar Whisper e os arquivos locais para RX 580:

    .\scripts\setup-local-voice.ps1 -WithLocalVlm -AcceptDownloads -RuntimeDir 'E:\lowfly-runtime'

A configuração local para RX 580 usa llama.cpp com Vulkan, Qwen3-VL-2B, uma vaga de execução e cache KV Q8. Esse preset descreve uma configuração proposta; o teste de onboarding não mede desempenho ou execução real na GPU.

## Verificações

Execute na raiz do repositório:

    .\scripts\ci\check-docs.ps1
    .\scripts\ci\test-onboarding.ps1 -SkipBuild
    .\.venv\Scripts\python.exe .\scripts\ci\test-voice-e2e.py --self-test

test-onboarding.ps1 analisa os scripts PowerShell, executa os modos CheckOnly e DryRun e valida 10 exemplos e configurações TOML. `-SkipBuild` omite a compilação e a validação do schema; sem essa opção, o script compila `lowfly.exe` e valida cada arquivo com `config show --json`. O padrão de CARGO_TARGET_DIR é `apps\lowfly\target`; um valor já definido é mantido. Para testes Rust, direcione o alvo ao SSD e limite o paralelismo:

    $env:CARGO_TARGET_DIR = Join-Path $PWD 'apps\lowfly\target'
    $env:CARGO_BUILD_JOBS = '2'
    cargo test --manifest-path apps\lowfly\Cargo.toml --locked
    cargo clippy --manifest-path apps\lowfly\Cargo.toml --locked --all-targets -- -D warnings

test-voice-e2e.py --self-test executa testes do harness com a biblioteca padrão do Python. O modo --binary, disponível no Windows, usa serviços HTTP de fixture em loopback e uma janela de teste; não usa chaves de usuário nem modelos reais. Seu comando de produto é text-only e dry-run, portanto também não comprova síntese ou transcrição com um modelo Whisper instalado.

## Documentação

- [Arquitetura](docs/ARCHITECTURE.md)
- [Roadmap e gates de verificação](docs/ROADMAP.md)
- [Segurança e privacidade](docs/SECURITY.md)
- [Compatibilidade](docs/COMPATIBILITY.md)
- [Avisos de terceiros](THIRD_PARTY_NOTICES.md)
