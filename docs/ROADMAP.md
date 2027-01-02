# LowFly — Roadmap e gates de verificação

> Este roteiro é do motor antigo, em `apps/lowfly`. O aplicativo para Windows, em `apps/desktop`, já é publicado na [página de Releases](https://github.com/tombemol/lowfly/releases).

LowFly se baseia no fork `lymvista/DeskDive` v0.4.1, licenciado sob MIT; consulte [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) e `NOTICE` para a atribuição da origem.

## Estado atual

O fork Rust nativo em apps/lowfly implementa os caminhos de captura, privacidade, voz, roteamento de provedores, automação de desktop e sidecars descritos em [ARCHITECTURE.md](ARCHITECTURE.md). O onboarding e as verificações locais facilitam instalar configurações e validar contratos.

Um script que passa em CheckOnly ou DryRun não comprova execução de um modelo real. Um teste de protocolo com fixture não comprova uma chamada com chave de usuário, uma resposta de serviço remoto, um modelo local baixado ou desempenho em uma Radeon RX 580.

## Implementado no código

| Área | Implementação |
|---|---|
| Captura Windows | Windows.Graphics.Capture, UI Automation e projeção de geometria da captura |
| Proteção visual | Redação preta opaca para IsPassword e estilos nativos de senha; HUD com WDA_EXCLUDEFROMCAPTURE confirmado |
| Voz | STT por endpoint compatível com Whisper e opção de Whisper.cpp local; TTS WinRT no Windows, saída PCM de 24 kHz e suporte a barge-in |
| Processos locais | SidecarSupervisor para Whisper e llama.cpp; no Windows, Job Object encerra os filhos ao fechar o job |
| Provedores | Gemini Live, OpenAI Realtime, Qwen Omni, Anthropic, DeepSeek, OpenRouter, Ollama e llama.cpp |
| Visão | CoordSpace normaliza pontos de modelos; probe.rs consulta capacidades do endpoint; som.rs anota controles UIA visíveis |
| Onboarding | setup-local-voice.ps1, configure-lowfly.ps1 e run-lowfly.ps1 |
| Verificação | check-docs.ps1, test-onboarding.ps1 e test-voice-e2e.py |

## Evidência local e fronteiras

### O que os checks determinísticos verificam

- check-docs.ps1 valida documentos obrigatórios e links Markdown locais.
- test-onboarding.ps1 analisa scripts PowerShell, exercita CheckOnly e DryRun, gera exemplos de configuração e valida a sintaxe TOML com Python. Sem -SkipBuild, também compila lowfly.exe e chama o parser de configuração do binário; com -SkipBuild, essa compilação e validação de schema são omitidas.
- test-voice-e2e.py --self-test testa funções do harness sem abrir serviços reais. Seu modo --binary usa servidores de fixture em loopback e uma janela temporária; a execução do binário é text-only e dry-run.

Essas etapas não pedem chave de API nem precisam baixar pesos de inferência. O setup em CheckOnly só confere os arquivos que já estão no computador. Ele não usa a rede e não instala binário ou modelo.

### O que precisa de uma sessão real

| Verificação pendente | Evidência necessária |
|---|---|
| Whisper.cpp local | Baixar o executável e um modelo com autorização, conferir os hashes e transcrever fala portuguesa em hardware Windows |
| TTS WinRT | Selecionar uma voz pt-BR instalada, ouvir a fala e interromper playback para conferir barge-in no dispositivo |
| Gemini Live, OpenAI Realtime e Qwen Omni | Configurar a chave e modelo, executar uma sessão autorizada e registrar endpoint, capacidades e resultado sem armazenar a chave |
| Anthropic, DeepSeek e OpenRouter | Configurar cada serviço separadamente, executar chamadas autorizadas e verificar modelo, streaming, limites e custos |
| Ollama local | Instalar ou iniciar Ollama, baixar um modelo local, verificar a rota selecionada e confirmar separadamente a política de cloud do servidor |
| llama.cpp Vulkan na RX 580 | Baixar binário e modelos, executar a sessão no hardware RX 580 e observar compatibilidade Vulkan, memória e estabilidade |
| Captura em desktop real | Verificar WGC, exclusão do HUD, redaction de senha e comportamento de DPI/monitores em uma sessão Windows interativa |
| Distribuição | Definir e validar empacotamento, assinatura, atualização, reversão e instalação limpa |

As sessões remotas podem incorrer em custo e transmitir os dados previstos pela rota configurada. Cada serviço deve ser verificado com autorização e credenciais próprias. O probe de capacidades também é uma chamada ativa ao endpoint.

## Próximos marcos

1. **Validar instalação local em Windows.** Usar os scripts de onboarding com runtime escolhido; repetir diagnóstico e teste de voz com pesos reais instalados.
2. **Validar provedores um a um.** Registrar serviço, modelo, protocolo, capacidades observadas, custo e resultado; não inferir cobertura real de uma entrada no catálogo ou de uma fixture.
3. **Validar Radeon RX 580.** Exercitar a variante Vulkan e quantificar o comportamento de memória e estabilidade com os arquivos exatos usados.
4. **Fechar validação de desktop.** Cobrir captura interativa, campos de senha, exclusão do HUD, escalas DPI e múltiplos monitores no Windows suportado.
5. **Definir release.** Só marcar release como pronto após o instalador, licenças, assinatura, atualização e desinstalação passarem por verificação separada.

O gate de release continua aberto até que as verificações reais acima sejam registradas. As verificações de documentação e onboarding são necessárias, mas não substituem as sessões com hardware, modelos e serviços correspondentes.
