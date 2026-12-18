# TENET Desktop

Assistente pessoal de IA para Windows, com motor Python derivado do [Freefall](https://github.com/walidboulanouar/freefall), cliente nativo em Rust e interface própria em React/Tauri.

> **Estado atual:** Fase 1 (MVP offline) concluída e verificada em Windows. A demonstração usa o provedor roteirizado do Freefall, funciona sem chave e só executa em `--fake` + `dry-run`. Ainda não há instalador MSI. Ela não captura a tela nem envia cliques ou teclas para aplicativos.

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

## Verificações

```powershell
.\scripts\ci\check-docs.ps1
python .\scripts\ci\test-demo.py
```

O teste de demonstração requer a instalação Python e o cliente Rust compilado pelos comandos acima. A CI Windows também executa o build e os testes.

## Documentação

- [Arquitetura](docs/ARCHITECTURE.md)
- [Auditoria do Freefall](docs/UPSTREAM_AUDIT.md)
- [Segurança](docs/SECURITY.md)
- [Roadmap](docs/ROADMAP.md)
- [Compatibilidade](docs/COMPATIBILITY.md)

O código do Freefall está fixado no submódulo `vendor/freefall`. Consulte o `LICENSE` upstream e [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) para avisos de terceiros.
