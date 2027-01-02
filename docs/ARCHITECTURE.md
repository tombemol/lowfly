# LowFly — Arquitetura do motor antigo

> Esta página descreve só o motor de linha de comando, em `apps/lowfly`. O aplicativo para Windows funciona de outro jeito: veja [a arquitetura dele](../apps/desktop/ARCHITECTURE.md). A máscara preta sobre campos de senha, descrita abaixo, existe só no motor antigo. O aplicativo envia a tela sem máscara: veja [SECURITY.md](SECURITY.md).

LowFly se baseia no fork `lymvista/DeskDive` v0.4.1, licenciado sob MIT; consulte [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) e `NOTICE` para a atribuição da origem. O crate nativo está em `apps/lowfly`. Esta página descreve o código desse crate e separa testes determinísticos de sessões que precisam de serviços, chaves ou modelos instalados.

## Visão geral

apps/lowfly concentra o ciclo de sessão: recebe configuração TOML, escolhe rotas de modelo, captura o alvo autorizado, processa voz, envia os dados ao provedor selecionado, interpreta respostas e delega a execução ao backend de desktop. As rotas de rede são escolhidas pela configuração; uma chamada para um provedor remoto pode enviar texto, áudio ou imagem para fora da máquina.

## Captura e privacidade no Windows

### Captura de tela

O backend Windows usa Windows.Graphics.Capture para capturar a área de trabalho ou uma janela alvo. Captura escopada ao alvo exige WGC. O backend mede as coordenadas em pixels físicos e mapeia a geometria da imagem capturada para as regiões da área de trabalho.

### UI Automation e campos sensíveis

IUIAutomation coleta informações estruturais dos controles quando a rota pede a árvore de UI. Antes e depois da captura, o backend identifica regiões que podem conter senha. A segunda leitura cobre mudanças que aconteçam enquanto a imagem está sendo adquirida.

IsPassword=true marca o controle como protegido. Um valor desconhecido é tratado com cautela; o código também inspeciona estilos nativos de campos de senha, inclusive quando um provedor UIA informa incorretamente IsPassword=false. O app não lê valores dos campos protegidos nem enumera seus descendentes. Texto de controles que sobreponham regiões protegidas é removido.

A imagem recebe uma máscara sólida preta e opaca sobre cada região protegida, com margem de dois pixels. A máscara é aplicada antes de entregar a captura e reaplicada depois de redimensionar a imagem, reduzindo vazamento por filtragem de pixels.

### HUD

As janelas do HUD recebem WDA_EXCLUDEFROMCAPTURE por SetWindowDisplayAffinity. O backend consulta o valor aplicado e considera a exclusão inválida se a chamada falhar ou o valor lido não corresponder. Captura é interrompida se o estado não puder ser confirmado ou mudar durante a aquisição da imagem.

## Voz e ciclo de áudio

A captura de microfone usa o pipeline de áudio do aplicativo. A rota Whisper pode apontar para uma API de transcrição compatível ou para Whisper.cpp local. O onboarding configura a transcrição em português com o identificador de idioma pt.

No Windows, o TTS usa WinRT SpeechSynthesizer e procura uma voz instalada correspondente ao idioma pedido, como pt-BR. O WAV retornado pela API é decodificado e convertido em frames PCM mono de 24 kHz para a saída. A saída possui suporte a barge-in: uma entrada do usuário interrompe a reprodução e a sessão mantém o ponto efetivamente reproduzido para a lógica de retomada.

O caminho Whisper.cpp depende dos executáveis e pesos locais. A ferramenta de preparação os baixa somente quando o usuário autoriza e confere os hashes fixados. Nenhum teste de script, por si só, comprova que um modelo baixado transcreve fala real no hardware do usuário.

## Provedores e roteamento

O catálogo e os adaptadores cobrem estes protocolos e engines:

| Serviço ou engine | Uso implementado no catálogo |
|---|---|
| Gemini Live | Sessão realtime multimodal, configurável para voz e imagem |
| OpenAI Realtime | Sessão realtime de voz e eventos de áudio |
| Qwen Omni | Realtime via DashScope |
| Anthropic | Mensagens e respostas de chat |
| DeepSeek | Chat compatível com os modelos DeepSeek |
| OpenRouter | Endpoint compatível com OpenAI configurável |
| Ollama | Chat local via endpoint configurado |
| llama.cpp | Servidor local compatível com API OpenAI; preset Vulkan para Qwen3-VL na RX 580 |

O catálogo associa capacidades às rotas. A lista acima não significa que cada modelo ofereça todas as capacidades nem que todos os caminhos tenham sido exercitados com credenciais reais. O servidor local também precisa estar disponível e ter o modelo apropriado.

### Probe de capacidades

models/probe.rs executa consultas ativas ao endpoint e modelo configurados para estimar suporte a texto, visão, ferramentas e modo JSON, além de verificar se o modelo foi encontrado quando a API permite. Não é uma verificação puramente local: se a rota aponta para serviço remoto, as consultas chegam ao serviço. O cache evita repetir probes idênticos dentro do processo. Respostas e erros de transporte não são ecoados no diagnóstico.

### Normalização de coordenadas

CoordSpace representa coordenadas em escala normalizada de 0 a 1, de 0 a 1000 ou em pixels da imagem enviada. A inferência por família de modelo sugere o formato; os valores são convertidos para 0–1. Coordenadas não finitas, negativas, fora dos limites ou sem geometria necessária são rejeitadas em vez de reinterpretadas como alvos válidos.

### Set of Marks

som.rs filtra controles UIA interativos, habilitados e dentro da captura, ordena-os por posição e atribui IDs até o limite de 120. annotate_frame desenha caixas e números sobre uma cópia da imagem, preservando o frame original. Esse caminho fornece referências visuais para elementos existentes na árvore UIA; não é um detector universal de controles apenas por pixels.

## Sidecars e arquivos locais

SidecarSupervisor lê as definições de Whisper e llama.cpp na configuração. Sem configuração de sidecar, não tenta iniciar esses serviços. Para um serviço configurado, exige que executável e modelo existam no runtime, inicia o processo em loopback, aguarda resposta de saúde e aplica o endpoint descoberto à configuração.

No Windows, o supervisor cria um Job Object com JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE e associa o processo filho ao job. Fechar o supervisor fecha o job e encerra os processos associados, reduzindo a chance de workers órfãos. O script run-lowfly.ps1 também encerra os workers que ele próprio iniciou ao sair.

O runtime padrão do crate é $HOME\.config\lowfly\runtime. Para usar outra pasta ou outro disco, passe RuntimeDir ao setup-local-voice.ps1 e defina a variável de usuário LOWFLY_RUNTIME_DIR, que os scripts, o motor e o aplicativo leem. Sem ela, se a pasta padrão não existe, eles usam a antiga, $HOME\.config\deskdive\runtime, quando ela existe. Os programas dessa pasta são executados, então só a sua conta deve poder gravar nela.

## Configuração e onboarding

configure-lowfly.ps1 oferece presets para Gemini Live, OpenAI Realtime, API com Whisper local e execução local para RX 580. Pode gerar OpenRouter, Anthropic, OpenAI, Gemini HTTP e DeepSeek no preset API + Whisper. DryRun não grava arquivos e não pede chave. Fora do DryRun, a chave é opcional; quando informada, é guardada no arquivo env com ACL restrita ao usuário atual. A configuração contém o nome da variável de ambiente, não a chave em texto no TOML.

setup-local-voice.ps1 lista estado e tamanho dos binários/modelos, valida SHA-256 e exige autorização antes de instalar downloads. CheckOnly e DryRun não instalam os arquivos.

test-onboarding.ps1 valida a sintaxe PowerShell, os caminhos de configuração e TOML de exemplo e gerados. Com -SkipBuild, não compila nem valida o schema do app; sem a opção, compila lowfly.exe e valida os arquivos com config show --json. A passagem não implica que uma API-key tenha sido usada nem que pesos tenham sido baixados.

## Evidências e limites

As suítes unitárias cobrem regras de normalização, serialização, máscara de senha, planejamento de captura, roteamento e protocolos com fixtures. Isso testa funções e contratos locais; não equivale a testar todas as APIs ao vivo.

test-voice-e2e.py tem dois modos. --self-test exercita o harness Python sem binário ou desktop. --binary usa um binário Windows, serviços simulados em loopback e uma janela fixture para checar diagnóstico, captura e dry-run. O fluxo de produto nessa verificação é text-only; não comprova STT com pesos Whisper instalados, fala audível no WinRT, uma sessão realtime com chave real ou inferência na RX 580.

A verificação live de provedores, modelos baixados, áudio real, desempenho GPU e variantes de Windows permanece um gate separado. Consulte [docs/ROADMAP.md](ROADMAP.md).
