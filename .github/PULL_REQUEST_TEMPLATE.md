## Resumo

Descreva de forma objetiva o que foi alterado e por quê.

## Relação com o roadmap / gate

- Fase relacionada (ex.: Fase 1, Fase 2):
- Muda algum gate `GO` / `NO-GO`? Se sim, registre evidência real nos docs.

## Verificações executadas

- [ ] `.\scripts\ci\check-docs.ps1`
- [ ] `.\.venv\Scripts\python.exe -m unittest discover -s apps/desktop/engine -p 'test_*.py' -v`
- [ ] `npm --prefix apps/desktop run build`
- [ ] `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked`
- [ ] `cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --locked --all-targets -- -D warnings`
- [ ] `python .\scripts\ci\test-demo.py` (quando aplicável)

## Segurança e privacidade

- [ ] Nenhum segredo, token, credencial ou dado sensível foi incluído em código, logs, fixtures ou histórico.
- [ ] Nenhuma capacidade não verificada foi marcada como pronta na UI ou na documentação.
