# TENET Desktop

Assistente pessoal de IA para Windows, com motor Python derivado do [Freefall](https://github.com/walidboulanouar/freefall), cliente nativo em Rust e interface própria em React/Tauri.

> **Estado atual:** Fase 1 (MVP offline) concluída e verificada em Windows. A Fase 2 inclui um caminho experimental de chat por texto para modelos listados pelo Ollama local. Ele não captura mídia nem executa comandos. A Fase 2 segue **NO-GO**: Ollama e modelo real não estavam disponíveis neste ambiente, então a geração foi verificada com fixtures, não com resposta real. O Demo `--fake` + `dry-run` continua disponível. Ainda não há instalador MSI.

## Desenvolvimento no Windows

Pré-requisitos: Windows 10 1803+ ou Windows 11, Python 3.11, Rust MSVC, Microsoft C++ Build Tools com Windows SDK, Node.js 22.12+ e WebView2.

```powershell
git clone --recurse-submodules <url-do-repositório>
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -e vendor/freefall
cargo build --manifest-path vendor/freefall/clients/Cargo.toml -p freefall-windows --bin freefall-windows
cd apps/desktop
npm ci
npm run tauri dev
```

O host espera o motor Freefall em `127.0.0.1` com token de proprietário por sessão e executa somente o cliente fake. Histórico local guarda metadados, sem o texto do pedido. `TENET_PYTHON` e `TENET_FREEFALL_CLIENT` podem apontar para executáveis de desenvolvimento alternativos.

No painel, selecione **Ollama · servidor 127.0.0.1** para consultar `127.0.0.1:11434` e escolher um modelo que o servidor reporte com pesos locais. O TENET omite modelos marcados como remotos, tags cloud e modelos sem tamanho local reportado; não baixa modelos. A lista não prova a configuração do servidor: Ollama pode encaminhar pedidos à nuvem. Antes de usar este caminho como somente local, desative Ollama Cloud no servidor (por exemplo, `OLLAMA_NO_CLOUD=1`) e confirme a autorização da sessão. Até 12 mensagens recentes ficam apenas na memória da janela; nenhuma conversa é salva no banco. `STOP` encerra o processo Python do chat. A integração ainda não foi exercitada contra Ollama ou modelo real neste ambiente. Consulte [modelos em nuvem do Ollama](https://docs.ollama.com/cloud) e [como desativar recursos cloud](https://docs.ollama.com/faq#how-do-i-disable-ollama-cloud-features).

## Verificações

```powershell
.\scripts\ci\check-docs.ps1
python .\scripts\ci\test-demo.py
.\.venv\Scripts\python.exe -m unittest discover -s apps/desktop/engine -p 'test_*.py' -v
```

O teste de demonstração requer a instalação Python e o cliente Rust compilado pelos comandos acima. A CI Windows também executa o build e os testes.

## Documentação

- [Arquitetura](docs/ARCHITECTURE.md)
- [Auditoria do Freefall](docs/UPSTREAM_AUDIT.md)
- [Segurança](docs/SECURITY.md)
- [Roadmap](docs/ROADMAP.md)
- [Compatibilidade](docs/COMPATIBILITY.md)

O código do Freefall está fixado no submódulo `vendor/freefall`. Consulte o `LICENSE` upstream e [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) para avisos de terceiros.
