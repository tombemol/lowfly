import { test } from "node:test";
import assert from "node:assert/strict";
import { DEFAULT_CONFIG, type ScreenItem } from "../src/shared/types.ts";
import { clickLabel, decideLocal, matchLocalCommand, normalizeGithubProfileUrl, type ReflexContext } from "../src/engine/reflex.ts";
import { describe, toAction } from "../src/engine/tools.ts";

function action(said: string, ctx?: ReflexContext) {
  const result = decideLocal(said, DEFAULT_CONFIG, ctx);
  return result?.kind === "action" ? result.action : null;
}

function modelDecides(...said: string[]) {
  for (const s of said) assert.equal(decideLocal(s, DEFAULT_CONFIG, ctx), null, s);
}

const google = (query: string) => ({ kind: "open_url", url: "https://www.google.com/search?q=" + encodeURIComponent(query) });
const youtube = (query: string) => ({ kind: "open_url", url: "https://www.youtube.com/results?search_query=" + encodeURIComponent(query) });

const button: ScreenItem = { id: 5, name: "Configurações", role: "button", x: 24, y: 42, editable: false };
const ctx = { items: [button], frameId: 41 };

test("exact local commands in PT, EN and ES keep app names and search accents", () => {
  assert.deepEqual(action("LowFly, abre o VS Code, por favor."), { kind: "open_app", name: "VS Code" });
  assert.deepEqual(action("open Calculator please"), { kind: "open_app", name: "Calculator" });
  assert.deepEqual(action("abre o bloco de notas"), { kind: "open_app", name: "bloco de notas" });
  assert.deepEqual(action("inicia la Calculadora"), { kind: "open_app", name: "Calculadora" });
  assert.deepEqual(action("pesquisa ação & reação no YouTube"), { kind: "open_url", url: "https://www.youtube.com/results?search_query=a%C3%A7%C3%A3o%20%26%20rea%C3%A7%C3%A3o" });
  assert.deepEqual(action("busca playas en Google"), { kind: "open_url", url: "https://www.google.com/search?q=playas" });
  for (const s of ["desce a página", "scroll down", "baja la página"]) {
    assert.deepEqual(action(s), { kind: "scroll", direction: "down", amount: 5 });
  }
  assert.deepEqual(action("nova aba"), { kind: "key", keys: "ctrl+t" });
  assert.deepEqual(action("troca de janela"), { kind: "key", keys: "alt+tab" });
});

test("no guessed identity, explicit GitHub profiles always use the overview", () => {
  for (const s of ["abre meu perfil do GitHub", "vai pro meu github", "open my github profile", "abre mi perfil de github"]) {
    assert.equal(action(s), null, s);
    assert.deepEqual(action(s, { githubLogin: "octo-cat" }), { kind: "open_url", url: "https://github.com/octo-cat" }, s);
  }
  for (const s of ["perfil do github @octo-cat", "abre o GitHub do @octo-cat"]) {
    assert.deepEqual(action(s), { kind: "open_url", url: "https://github.com/octo-cat" }, s);
  }
  assert.equal(normalizeGithubProfileUrl("github.com/exemplo/repositories?tab=repositories#top"), "https://github.com/exemplo");
  for (const bad of ["https://github.com.bad.test/a", "a b", "bad--name", "https://foo@github.com/a", "github.com/settings", "http://github.com:8080/a"]) {
    assert.equal(normalizeGithubProfileUrl(bad), null, bad);
  }
});

test("UIA shortcuts need a single exact label, a badge and a fresh frame ID", () => {
  for (const s of ["clica em Configuracoes", "click on Configurações", "clic en configurações"]) {
    assert.deepEqual(action(s, ctx), { kind: "click", id: 5, frameId: 41, x: 24, y: 42, target: button.name });
  }
  assert.equal(action("clica em configurações", { items: [button] }), null);
  assert.equal(action("clica em configurações", { ...ctx, items: [button, { ...button, id: 7 }] }), null);
  assert.equal(action("clica em configurações", { ...ctx, items: [{...button, id: undefined}] }), null);
  assert.equal(action("clica em config", ctx), null);
});

test("negations, questions, paths, quotes, and compound commands fall through", () => {
  for (const s of ["não abre o Chrome", "abre o Chrome?", "open this", "abre o menu", "abre sobre isso", "open C:\\Temp", "abre https://example.com", "open calc.exe --test", "abre o Chrome e manda mensagem", "abre o Chrome e depois clica", "abra o Spotify se possível", "clica em Configurações?", "no abras Chrome", "abre o seu perfil", "abre aquele arquivo", "abre minha conta", "procura x e manda no google", "pesquisa 'x' no google", "no click on Configurações"]) {
    assert.equal(action(s, ctx), null, s);
  }
});

test("'abre' opens a known app here; any other noun is for the model", () => {
  modelDecides(
    "Abre a porta.", "Abre a Ana.", "Abre às nove.", "Abre o editor", "Abre a nota", "Abre o primeiro", "Abre uma", "Abre o crime.",
    "Abre o Excel da empresa", "Abre a calculadora do celular", "Abre o Chrome mais tarde", "Abre o Chrome sozinho toda hora",
    "Abre o Chrome abre o Spotify", "Abre o Chrome quer dizer o Edge", "Abre o Chrome não", "Abre o Word em tela cheia",
    // An installed app with a longer name would win over the site: YouTube Music, Google Drive, GitHub Desktop.
    "Abre o YouTube", "Abre o Google", "Abre o GitHub", "Abre as configurações", "Abre o terminal", "Abre a câmera",
    // Places where people go or meet.
    "Vai pro banco", "Volte para o banco!", "Abre o banco", "Vai pra ópera", "Vai para a ópera", "Entra no carro", "Entra no Discord", "Entra no Zoom",
  );
  for (const s of ["Abre o Opera", "Volta pro Opera", "Vai para o Opera"]) assert.deepEqual(action(s), { kind: "open_app", name: "Opera" }, s);
});

test("a word that may be meant for the assistant or for somebody else does nothing here", () => {
  modelDecides(
    "Continua.", "Continuar", "Toca", "Toca aqui!", "Próxima.", "Anterior.", "Pula!", "Skip", "Siguiente",
    "Silêncio!", "Quieto!", "Chega aqui.", "Sem som.", "Volta a música", "Restaura.", "Área de trabalho.", "Página anterior", "Go back",
    "Baixa o áudio", "Sobe o áudio", "Aumenta um pouquinho", "Abaixa só um pouquinho aí", "Aumenta mais um pouco", "Sobe um pouco", "Baixa um pouco", "Diminui um pouco", "Reduz um pouquinho", "Aumenta a letra um pouquinho", "Liga o som da TV",
    // Spanish commands, other things in Portuguese: a top-up, a clue, the office.
    "Recarga", "Próxima pista", "Mostra o escritório",
    // To the driver, and about a new belt.
    "Muda de faixa", "Troca de faixa",
    // In film dialogue these are for the singer, the phone and the gun.
    "Mais alto!", "Um pouco mais alto.", "Mais baixo, por favor", "Louder!", "A little softer", "¡Más alto!", "Recarrega!", "Reload!",
  );
});

test("pausing and playing are two requests, and neither one stops the task", () => {
  for (const [expected, ...said] of [
    ["pause", "Pausa", "Pausa a música.", "Pausa aí", "Pausa esse vídeo", "Pausa isso", "Pode pausar o filme", "Dá um pause", "Dá pause aí", "Dá uma pausa na música", "Bota no pause", "Coloca a música no pause", "Tá, pausa a música",
      "Para a música", "Para essa música aí, por favor", "Pode parar o vídeo", "Pare o filme", "Desliga a música",
      "Pause the movie", "Pause it", "Stop the music", "Pausa la película", "Pon pausa", "Para la música", "Detén el video"],
    ["play", "Play", "Dá play", "Dá o play", "Dá um play no vídeo", "Pode dar play", "Ok, dá play", "Despausa", "Despausa o vídeo", "Retoma", "Retoma a música", "Continua a música", "Continua o filme", "Tira do pause", "Tira da pausa",
      "Unpause", "Resume the video", "Continue the music", "Dale play", "Reanuda la canción", "Continúa la película", "Quita la pausa"],
    ["play_pause", "Play pause", "Play/pause"],
  ] as const) for (const s of said) assert.deepEqual(action(s), { kind: "system", action: expected }, s);
  for (const s of ["Para", "Para aí", "Pode parar", "Stop"]) assert.equal(decideLocal(s, DEFAULT_CONFIG)?.kind, "cancel", s);
  modelDecides(
    // "for", not "stop"
    "Pra música", "Pro vídeo", "Para música", "Para a", "Para o", "Para a música brasileira foi um bom ano",
    // A summary in Portuguese, a break, and something else that runs.
    "Resume", "Resume o vídeo", "Resume esse vídeo pra mim", "Dá uma pausa", "Pausa o download", "Para a gravação", "Para de tocar", "Continua o download",
    "Não para a música", "Não pausa", "Dá play não", "Passa a música pra mim",
  );
});

test("the model can ask for play and pause, in the three languages", () => {
  assert.deepEqual(toAction("system", { action: "play" }), { kind: "system", action: "play" });
  assert.deepEqual(toAction("system", { action: "pause" }), { kind: "system", action: "pause" });
  assert.deepEqual(toAction("system", { action: "play_pause" }), { kind: "system", action: "play_pause" }, "saved routines");
  const label = (name: "play" | "pause", language: "pt-BR" | "en-US" | "es-ES") => describe({ kind: "system", action: name }, language);
  assert.deepEqual((["pt-BR", "en-US", "es-ES"] as const).map((l) => [label("play", l), label("pause", l)]), [["Dando play", "Pausando"], ["Playing", "Pausing"], ["Reproduciendo", "Pausando"]]);
  assert.equal(describe({ kind: "window", action: "minimize" }, "es-ES"), "Minimizando la ventana");
});

test("half a sentence does nothing: hiding and closing need the object", () => {
  modelDecides(
    "Minimiza", "Minimiza o", "Fecha", "Fecha a", "Fecha essa", "Fecha essa aba...", "Fecha aquela aba", "Fecha as abas",
    // A closed tab may take a form with it, and the sentence may go on: "fecha a aba... do YouTube".
    "Fecha a aba", "Close the tab", "Fecha a aba do YouTube",
    "Fecha o guia", "Abre a outra aba", "Pausa o", "Muta o", "Volume mais", "Aumenta o volume…", "Aumenta o volume mas",
  );
});

test("a volume number counts only when it is clearly a percentage of the whole", () => {
  for (const [said, value] of [["Deixa o volume em 40", 40], ["Abaixa o volume pra 20", 20], ["Aumenta o volume até 80%", 80], ["Volume em 5%", 5],
    ["Coloca o volume em cinquenta por cento", 50], ["Coloca o volume na metade", 50], ["Volume no máximo", 100], ["Volume zero", 0], ["Sube el volumen al 50 por ciento", 50]] as const) {
    assert.deepEqual(action(said), { kind: "system", action: "volume_set", value }, said);
  }
  // Ten is the loudest on other assistants, and "em 10" after "aumenta" is a step.
  modelDecides("Volume 5", "Volume 10", "Aumenta o volume em 10", "Aumenta o volume 50", "Volume 50 quer dizer 30", "Volume em 15%, 50%", "Volume 2 do mangá chegou", "Volume 101");
});

test("a search runs here only when the sentence holds the whole query", () => {
  for (const [said, expected] of [
    ["Pesquisa no Google receita de bolo de cenoura", google("receita de bolo de cenoura")],
    ["Busca aí no Google, hotel em Gramado.", google("hotel em Gramado")],
    ["Joga no Google receita de pudim", google("receita de pudim")],
    ["Pesquisa como está o trânsito no Google pra mim", google("como está o trânsito")],
    ["Procura La Casa de Papel no YouTube", youtube("La Casa de Papel")],
    ["Procure no YouTube por aula de violão", youtube("aula de violão")],
    ["Pesquisa no Google pra mim o melhor celular", google("o melhor celular")],
    ["Pesquisa receita de bolo pra mim no Google", google("receita de bolo")],
    ["Procura a Anitta no YouTube", youtube("a Anitta")],
    // The end of a title, not a courtesy.
    ["Procura no YouTube Volta pra mim", youtube("Volta pra mim")],
    // A title, by its capital: in lower case these words say how, when or what came of it.
    ["Procura no YouTube De Volta para o Futuro", youtube("De Volta para o Futuro")],
    ["Pesquisa no YouTube É o Tchan", youtube("É o Tchan")],
    ["Procura no YouTube Alceu Valença", youtube("Alceu Valença")],
    ["Pesquisa no Google quando é o carnaval", google("quando é o carnaval")],
    ["Pesquisa como se diz saudade em inglês no Google", google("como se diz saudade em inglês")],
    ["Procura no YouTube Anitta", youtube("Anitta")],
  ] as const) assert.deepEqual(action(said), expected, said);
  modelDecides(
    "Pesquisa no Google", "Pesquisa pra mim no Google", "Pesquisa o no Google", "Pesquisa receita de no Google", "Pesquisa uma coisa no Google",
    "Pesquisa isso no Google", "Pesquisa o nome dele no Google", "Procura aquele vídeo no YouTube", "Busca o que eu copiei no Google", "Pesquisa também no YouTube",
    "Pesquisa gato, não, cachorro no Google", "Pesquisa gato quer dizer cachorro no Google", "Pesquisa gatos no YouTube e no Google", "Busca no Google e no Bing",
    "Pesquisa gatos e coloca no YouTube", "Pesquisa gatos no Google e abre o primeiro", "Procura no Google Drive o contrato", "Joga xadrez na internet",
    "Pesquisa mostra que brasileiro passa nove horas no YouTube", "Busca por ansiedade bate recorde no Google", "Pesquisa Datafolha aponta alta de golpes na internet", "Pesquisa eleitoral bate recorde de acessos na internet",
    // Said about what is on the screen or came before: the words alone find nothing.
    "Pesquisa o erro no Google", "Pesquisa a letra da música no Google", "Pesquisa quanto custa no Google", "Procura um vídeo no YouTube", "Pesquisa a segunda opção no YouTube",
    "Pesquisa direto no Google", "Search harder on Google", "Pesquisa em português no Google", "Pesquisa no Google mais tarde", "Pesquisa no Google amanhã", "Pesquisa só iPhone no Google",
    "Pesquisa a música que tá tocando no YouTube", "Pesquisa o filme que o João indicou no YouTube", "Pesquisa o endereço que adicionei ontem no Google",
    "Procurar no Google Shopping teclado mecânico", "Pesquisa no Google o filme novo e vê a nota", "Pesquise no Google por Casa do Pão e peça já",
    // Said to somebody: when, why and how to search, or what comes of it.
    "Joga no Google que aparece", "Pesquisa no Google que você acha", "Procura no Google aí você vê", "Pesquisa no Google quando chegar em casa", "Procura no Google se tiver dúvida",
    "Pesquisa no Google todo dia", "Pesquisa no Google igual todo mundo", "Pesquisa no Google tudo que quiser", "Pesquisa no Google, mãe", "Pesquisa no Google, João", "Pesquisa no Google né", "Search on Google if you want",
    "Busca no Google cresce trinta por cento", "Pesquisar no Google é fácil", "Busca no Google sai mais barato", "Busca na web mudou com a inteligência artificial", "Pesquisa no YouTube perdeu um filtro",
    "Pesquisa preço antes de comprar na internet", "Pesquisa na internet o quanto antes", "Pesquisa no YouTube um vídeo pra mim",
    // A question about something the user did not name.
    "Pesquisa no Google como se escreve", "Pesquisa no Google como é que faz", "Pesquisa no Google quanto tempo demora", "Pesquisa no Google quanto tá custando",
    "Procura no YouTube o clipe novo", "Pesquisa a resposta certa no Google", "Pesquisa no Google a notícia de hoje", "Procura no YouTube o dia inteiro",
  );
});

test("a GitHub profile needs the sign: a description is not a login", () => {
  modelDecides("Perfil do GitHub dele", "Perfil do GitHub da empresa", "GitHub profile page");
});

test("clicks: the close button, a badge number, a key and a cut list are not labels", () => {
  const on = (said: string, ...names: string[]) => action(said, { frameId: 41, items: names.map((name, i) => ({ ...button, id: i + 1, name })) });
  assert.equal(on("clica no X", "X", "Salvar"), null);
  assert.equal(on("clica no botão X", "X", "Salvar"), null);
  assert.equal(on("clica no 3", "3", "Salvar"), null);
  assert.equal(on("aperta Delete", "Delete", "Salvar"), null);
  assert.equal(on("clica no botão direito", "Direito"), null);
  assert.equal(on("clica em não", "Sim", "Não"), null);
  assert.equal(on("click on", "On", "Off"), null, "the name of the button is still to come");
  // The page has a control with that very name, and the user points at something else.
  for (const [said, name] of [["clica aqui", "aqui"], ["clica no primeiro", "Primeiro"], ["clica no outro", "Outro"], ["clica no arquivo", "Arquivo"], ["click the link", "Link"]] as const) {
    assert.equal(on(said, name, "Salvar"), null, said);
  }
  for (const s of ["clica no botão Salvar", "clica no botão de salvar", "dá um clique em Salvar"]) assert.equal((on(s, "Abrir", "Salvar") as { id: number }).id, 2, s);
  assert.equal((on("clica aí em Entrar com o Google pra mim", "Entrar", "Entrar com o Google") as { id: number }).id, 2);
  assert.equal((on("clica em O que há de novo", "O que há de novo") as { id: number }).id, 1);
  assert.equal((on("clica em Arquivo", "Arquivo", "Editar") as { id: number }).id, 1, "the menu, not a file");
  assert.equal(clickLabel("clica no X"), null, "a typed click does not read the screen for nothing");
  const pasted = `clica em ${".".repeat(50_000)} fim`;
  const started = performance.now();
  assert.equal(clickLabel(pasted), null);
  assert.ok(performance.now() - started < 100, "a pasted text is not a command");
});

test("routines come first, and a realtime session understands the name and the politeness", () => {
  const routine = { id: "r", name: "Foco", trigger: "não perturbe", enabled: true, steps: [] };
  const config = { ...DEFAULT_CONFIG, routines: [routine, { ...routine, id: "s", trigger: "pausa" }, { ...routine, id: "m", trigger: "Modo foco" }] };
  for (const [said, id] of [["Não perturbe.", "r"], ["LowFly, não perturbe", "r"], ["Pausa", "s"], ["Modo foco, por favor", "m"], ["Ativa o modo foco", "m"], ["Entra no modo foco aí", "m"]] as const) {
    const hit = matchLocalCommand(said, config);
    assert.equal(hit?.kind === "routine" && hit.routine.id, id, said);
  }
  for (const s of ["Não", "perturbe", "Não perturbe ninguém", "Desativa o modo foco", "Modo foco?"]) assert.equal(matchLocalCommand(s, config), null, s);
  for (const s of ["LowFly, modo ditado", "Começa o ditado", "Ativa o modo ditado, por favor"]) {
    assert.deepEqual(matchLocalCommand(s, DEFAULT_CONFIG), { kind: "dictation", active: true, label: "Iniciando ditado" }, s);
  }
  for (const s of ["Para o ditado.", "Para ditado", "Encerra o ditado", "Pode parar o ditado"]) {
    assert.deepEqual(matchLocalCommand(s, DEFAULT_CONFIG), { kind: "dictation", active: false, label: "Parando ditado" }, s);
  }
  for (const s of ["Para.", "Pare, por favor", "LowFly, cancela", "Para aí", "Para, para, para!", "Cancela isso", "Pode parar", "Deixa pra lá", "Esquece", "Never mind", "Chega!"]) {
    assert.equal(matchLocalCommand(s, DEFAULT_CONFIG)?.kind, "cancel", s);
  }
  for (const s of ["Para com isso, menino!", "Para lá", "Chega mais", "Cancela a reunião de amanhã", "Para agora", "Pará.", "Esquece isso"]) assert.equal(matchLocalCommand(s, DEFAULT_CONFIG), null, s);
});

test("the way Brazilians ask for it", () => {
  const system = (name: string) => ({ kind: "system", action: name });
  const key = (keys: string) => ({ kind: "key", keys });
  for (const [expected, ...said] of [
    [system("volume_up"), "Aumenta aí um pouco o som", "Dá uma aumentada no som", "Dá uma aumentadinha no volume", "Deixa o som mais alto", "Pode aumentar o volume do computador", "Tá, aumenta o volume", "Beleza, aumenta o som"],
    [system("volume_down"), "Abaixa o som só um pouquinho aí", "Diminui o volume um pouco, por favor", "Volume mais baixo", "Reduz o som", "Dá uma baixada no volume"],
    [system("mute"), "Bota no mudo", "Coloca o som no mudo", "Desliga o som", "Deixa o computador sem som"],
    [system("unmute"), "Tira do mudo aí", "Volta com o som", "Ligar o som"],
    [system("next_track"), "Pula essa música", "Passa pra próxima música", "Toca a próxima", "Troca de música", "Troca essa música", "Muda a música", "Avança uma faixa", "Pasa a la siguiente canción"],
    [system("previous_track"), "Volta uma música", "Volta pra música anterior"],
    [system("show_desktop"), "Me mostra a área de trabalho", "Minimiza tudo", "Muestra el escritorio"],
    [system("task_view"), "Mostra todas as janelas"],
    [{ kind: "window", action: "minimize" }, "Minimiza essa janela aqui pra mim", "Minimiza isso"],
    [{ kind: "window", action: "maximize" }, "Maximiza a tela", "Maximiza"],
    [key("ctrl+t"), "Abre uma nova aba", "Abre uma aba nova aí", "Nova guia"],
    [key("ctrl+w"), "Fecha essa aba", "Fecha aí essa aba", "Pode fechar esta aba aqui", "Fecha a aba atual", "Close this tab"],
    [key("f5"), "Atualiza a página", "Dá um refresh", "Dá um refresh na página", "Recarrega a página", "Recarga la página"],
    [key("alt+left"), "Volta a página", "Volta uma página", "Volta pra página de antes"],
    [key("alt+tab"), "Troca de janela", "Muda de janela aí"],
    [{ kind: "scroll", direction: "down", amount: 3 }, "Desce mais um pouco", "Rola a página um pouquinho pra baixo", "Baja un poco la página"],
    [{ kind: "scroll", direction: "up", amount: 5 }, "Rola a tela pra cima", "Sobe a página"],
    [{ kind: "open_app", name: "Spotify" }, "Abre aí o Spotify", "Abre o Spotify pra mim", "Me abre o Spotify", "Quero abrir o Spotify", "Low Fly, abre o aplicativo do Spotify", "Volta pro Spotify", "LowFly. Abre o Spotify.", "Ok, abre o Spotify"],
    [{ kind: "open_app", name: "WhatsApp" }, "Abre pra mim o WhatsApp", "Agora abre meu WhatsApp"],
  ] as [object, ...string[]][]) for (const s of said) assert.deepEqual(action(s), expected, s);
});
