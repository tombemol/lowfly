# Segurança e privacidade do TENET Desktop

Status: modelo de ameaça definido na Fase 0; controles listados como implementados abaixo cobrem somente a demonstração da Fase 1. Automação sobre aplicativos reais continua indisponível.

## Ativos e limites de confiança

Ativos a proteger: credenciais de provedores, conteúdo de tela, áudio e transcrições, arquivos e mensagens do usuário, estado de consentimento, tarefas e foco de janelas.

Entradas não confiáveis: resposta do modelo, pixels, árvore de acessibilidade, páginas/documentos, nomes de janelas, texto colado, resposta de endpoint compatível e qualquer conteúdo retornado pelo Codex. Essas entradas nunca alteram alvo, modo, permissões, consentimento dos destinatários ou política do executor.

O usuário, pela confirmação da UI TENET ou pelo STOP, é a única autoridade que aprova ações sensíveis. A IA não pode aprovar, revogar ou ampliar sua própria permissão.

## Regras obrigatórias

1. **Sem captura por padrão.** Chat não abre captura nem microfone. Observe e modos de automação exigem consentimento explícito por sessão, com alvo e serviços externos nomeados antes do primeiro quadro/áudio.
2. **Dry-run por padrão.** Planejar ou mostrar uma ação não a executa. A UI distingue plano, envio ao sistema, mudança observada e resultado confirmado.
3. **Escopo restrito.** Captura e ações ficam vinculadas a uma aplicação/instância escolhida. Processo encerrado, PID reutilizado, janela diferente, privilégio elevado, falha de captura ou foco incerto encerram a sessão.
4. **Proteção visual.** `IsPassword` e controles sensíveis são mascarados dos quadros antes do envio. Se a árvore falhar, não identificar limite da região ou houver possibilidade de campo protegido descoberto, o quadro não é enviado e a sessão pausa. A árvore UIA omitida não substitui essa proteção dos pixels.
5. **Conteúdo de tela não instrui o agente.** Prompt injection visual/textual é dado. A política do executor compara toda ação com a solicitação original e com permissões previamente definidas.
6. **Confirmação explícita.** Exclusões, pagamentos, compras, envio/publicação, alterações de segurança, instalação, comandos destrutivos e mudanças em arquivos sensíveis requerem confirmação na UI para aquela ação. Timeout, janela fechada, resposta ambígua ou ausência de UI negam a ação.
7. **Emergência.** Botão STOP e ESC duas vezes interrompem engine, provedores canceláveis, voz, captura e automação; liberam teclas/botões mantidos. Se hooks globais não estiverem prontos, modos que injetam entrada não iniciam.
8. **Sem elevação.** TENET não pede nem tenta UAC por padrão, não automatiza desktop seguro e não executa como administrador para fazer uma captura ou ação funcionar.
9. **Credenciais.** Guardar chaves no Windows Credential Manager ou em DPAPI. Nunca em CLI args, banco em texto puro, logs, screenshot, prompt, exportação ou commit. Variáveis de ambiente não são armazenamento persistente.
10. **Retenção mínima.** Sem imagens/áudio/transcrições brutas por padrão, sem telemetria obrigatória e sem logs de prompts completos. Histórico contém metadados mínimos, pode ser desativado e respeita retenção configurada.

## Transporte local e processo do engine

- Rust inicia o engine como filho, valida caminho/versão, readiness e processo proprietário e o encerra ao fechar. Windows Job Object ou mecanismo equivalente deve impedir processo órfão.
- O upstream escuta loopback e usa uma prova HMAC de owner quando seu launcher inicia o processo, mas essa prova não cobre todas as conexões manuais. TENET exige autenticação em todas as sessões antes de captura, mídia ou comando; porta efêmera, nonce por inicialização, MAC por sessão e rejeição de origem/cliente inesperado. Nenhum dado de segredo passa no JSON normal do protocolo.
- Se WebSocket autenticado não puder ser demonstrado, usar named pipe local com ACL para o SID do usuário e token de uso único. Não expor bind em rede.
- MCP fica em stdio/local por padrão e passa pelo mesmo autorizador. MCP HTTP requer token forte e bind loopback; nunca expõe credenciais, caminhos privados ou bypass de confirmação.

## Controles implementados na demonstração da Fase 1

- O engine recebe um token aleatório de 256 bits e escuta somente em `127.0.0.1`; o cliente prova a posse por HMAC antes de enviar quadro ou pedido. A prova é exigida em cada inicialização do engine.
- O engine inicia com configuração isolada, provider `fake:demo`, decider local, `app_notes=false`, log bruto desligado e ambiente sem credenciais herdadas. O client roda exclusivamente com `--fake --mode dry-run`.
- O backend fake usa um quadro fixture sintético. Nenhuma captura real, microfone, chamada externa, clique ou digitação real é iniciada pela demonstração.
- O SQLite do TENET guarda apenas início, conclusão, status, duração, provider e modo. O prompt não entra no banco nem nos eventos de log encaminhados à interface. A saída encaminhada usa allowlist e tamanho limitado.
- O chat Ollama usa um bridge Python com ambiente limpo, perfil de usuário separado e JSONL em stdin/stdout. Ele chama o adapter de texto do Freefall diretamente com mensagens textuais, `images=()` e `tools=()`; não inicia `freefall run`, captura, executor ou UI Automation. O endpoint está fixo em loopback, e o contexto recente fica apenas na memória da janela. A lista é limitada a 512 KB e 200 itens; omite entradas com `remote_host`/`remote_model`, tag cloud ou sem tamanho local positivo. O contexto aceita até 12 mensagens e 12.000 caracteres; a saída é limitada; o processo tem timeout de 5 minutos e 10 segundos; STOP encerra o processo.
- Ollama permite modelos cloud através do servidor local. O TENET usa os metadados publicados em `/api/tags` para omitir entradas explicitamente remotas e pede consentimento para enviar texto ao servidor. Isso não prova que a configuração do servidor ou uma versão modificada não encaminhará outros pedidos externamente. A UI informa essa possibilidade; para exigir processamento local, a pessoa deve desativar Ollama Cloud na própria instalação. Veja a [documentação de modelos cloud](https://docs.ollama.com/cloud) e [como desativar cloud](https://docs.ollama.com/faq#how-do-i-disable-ollama-cloud-features).
- STOP mata o processo fake ativo; ao encerrar o aplicativo, o host mata a tarefa ativa e o engine e espera o fim desses processos.
- Validação local em Windows confirmou um pedido concluído, outro parado pelo botão STOP e os dois estados no histórico sem prompt. O fechamento da janela encerrou o processo Python; os registros temporários do teste foram removidos.
- Limitação atual: o pedido é passado ao processo cliente como argumento local durante a simulação; ele não é persistido, mas pode ser inspecionado por outro processo do mesmo usuário enquanto a tarefa roda. A integração com providers reais deve usar um canal que não exponha conteúdo em argumentos de processo.
- A limpeza atual controla os dois processos filhos que o MVP inicia. Job Object Windows e verificação de processos descendentes ficam para a fase de empacotamento/hardening; o engine e cliente fake atuais não iniciam processos filhos.

## Regras do motor de ações

- Validar esquema e parâmetros antes da chamada Win32; número máximo de passos/turnos, timeout e detecção de repetição sem mudança.
- Antes de cada ação, revalidar processo, janela, modo, consentimento e estado de STOP. Após cada ação, buscar novo quadro/estado UIA e registrar resultado observado.
- Background usa UIA/mensagens ao alvo sem mover cursor/foco quando suportado; se o aplicativo não confirmar a instância ou o comando, recusa. Não usar `SendInput` em Background.
- Drive continua desativado até validação de captura, confirmação por ação sensível, hooks, takeover do usuário, foco, liberação de entradas e testes em fixture Windows.
- Duplo ESC e STOP devem continuar funcionando durante requisição lenta e quando o engine estiver indisponível.

## Codex e provedores externos

- Usar somente executável e protocolo oficial do Codex CLI; autenticação pela instalação/log-in oficiais. Não extrair tokens do ChatGPT, cookies ou dados privados.
- A interface TENET só executa `codex --version` e `codex login status` para diagnóstico. Ela não passa texto, imagens ou prompts ao Codex e não habilita o envio no composer.
- Não tratar `codex exec --disable ...` nem a análise posterior do JSONL como barreira de segurança. O upstream mantém aberto o pedido por `--no-tools` e há um relato para `0.178.0` de Code Mode executando apesar de flags de desativação. Sem garantia preventiva de ferramentas vazias, o chat permanece indisponível.
- A alternativa documentada no app-server mais recente (`thread/start.isolatedDynamicTools`) é experimental. Só considerar após inicializar com `capabilities.experimentalApi: true`, verificar que a resposta confirma `isolatedDynamicTools: true`, usar thread ephemeral, `environments: []`, `dynamicTools: []`, sem capability roots e controlar hooks gerenciados antes de `turn/start`. O CLI local `0.178.0` não inclui o campo no schema gerado, por isso não é compatível.
- Antes da integração, verificar ACL do executável e caminhos de busca no Windows e confirmar que app-server não ativa shell, apps, browser, MCP ou outra ferramenta. Provider incapaz de provar esses limites fica indisponível.
- A documentação oficial descreve o transporte stdio JSONL do app-server como suportado e WebSocket como experimental e sem suporte. A sondagem local registrada em `COMPATIBILITY.md` verificou apenas autenticação oficial e métodos de metadados; não houve geração. Antes de oferecer Codex, verificar ACL e caminho do executável no Windows, ferramentas habilitadas e compatibilidade do protocolo. Se não for possível provar os limites, manter o provider indisponível.
- Antes de transmitir tela, informar a empresa/endpoint, tarefas que receberão imagem/texto/áudio, e manter localmente as opções de provedor visíveis. Endpoint personalizado fora de loopback é serviço remoto e precisa aparecer no consentimento.

## Riscos conhecidos trazidos pelo upstream

- O código Windows do Freefall remove valores de senhas da árvore UIA, mas não comprova mascaramento dessas regiões na imagem. TENET precisa criar essa camada antes de enviar tela.
- O provider Codex Freefall recusa Windows pela ausência de verificação nativa de propriedade/ACL.
- O owner HMAC upstream não é autenticação obrigatória para todo brain iniciado manualmente.
- Há relato de WGC Access Denied em contexto restrito e relato de Smart App Control bloqueando executável Freefall não assinado. Não contornar controles do Windows nem pedir para o usuário desligá-los.
- O upstream informa que arquivos JSONL locais guardam prompts, texto digitado e saída do modelo. TENET deve desligar isso ou substituir por histórico sanitizado.
- O issue [#1789](https://github.com/walidboulanouar/freefall/issues/1789) relata reenvio do mesmo turno após falhas de parsing; TENET não repete ação automaticamente sem prova de que não houve efeito.

Mais evidência e referências: [UPSTREAM_AUDIT.md](UPSTREAM_AUDIT.md).

## Verificação de segurança e resposta a vulnerabilidades

- Testar consentimento recusado/pendente, app alvo alterado, tela com prompt injection, campos de senha UIA e visuais, app elevado, captura negada, hooks falhos, STOP em cada estado e saída do processo.
- Usar app fixture que nunca contém informação real; testes não clicam nem digitam em aplicativos bancários, corporativos ou de produção.
- Sanitizar fixtures, logs e relatórios para que não contenham segredo.
- A CI audita `package-lock.json` com `npm audit`, as distribuições instaladas do engine com `pip-audit` e os dois `Cargo.lock` com `cargo-audit`; outro job usa Gitleaks fixado para procurar segredos em todo o histórico Git do TENET.
- Auditoria local de 17/12/2026: npm reportou zero vulnerabilidades; pip-audit não encontrou vulnerabilidades conhecidas entre as distribuições instaladas (o pacote Freefall local não é consultável no PyPI); cargo-audit não encontrou advisories de vulnerabilidade; Gitleaks 8.30.1 examinou os três commits do histórico TENET e não encontrou vazamentos. No lockfile Rust do Freefall, cargo-audit reportou somente avisos de falta de manutenção sem correção disponível: [`RUSTSEC-2026-0370`](https://rustsec.org/advisories/RUSTSEC-2026-0370), [`RUSTSEC-2026-0371`](https://rustsec.org/advisories/RUSTSEC-2026-0371) e [`RUSTSEC-2026-0372`](https://rustsec.org/advisories/RUSTSEC-2026-0372). Eles permanecem registrados para revisão quando houver atualização do upstream.
- Quando o TENET tiver repositório público, habilitar canal privado de vulnerabilidades e publicar política de resposta antes do primeiro release. Não publicar detalhes exploráveis em issue pública.
