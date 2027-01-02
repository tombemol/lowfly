// Deterministic local reflex & routine matcher (0 LLM tokens, < 5 ms).
import type { Action, AppConfig, Language, ScreenItem, VoiceRoutine } from "../shared/types.ts";
import { describe } from "./tools.ts";

export type LocalCommand =
  | { kind: "action"; action: Action; label: string }
  | { kind: "routine"; routine: VoiceRoutine; label: string }
  | { kind: "dictation"; active: boolean; label: string }
  | { kind: "cancel"; label: string };

export interface ReflexContext {
  items?: readonly ScreenItem[];
  frameId?: number;
  githubLogin?: string | null;
}

const GITHUB_LOGIN_RE = /^[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,37}[a-zA-Z0-9])?$/;
const GITHUB_RESERVED_PATHS = new Set([
  "about",
  "codespaces",
  "collections",
  "contact",
  "copilot",
  "enterprise",
  "events",
  "explore",
  "features",
  "issues",
  "join",
  "login",
  "marketplace",
  "new",
  "notifications",
  "organizations",
  "orgs",
  "pricing",
  "pulls",
  "repositories",
  "search",
  "security",
  "settings",
  "signup",
  "sponsors",
  "topics",
  "trending",
]);

/**
 * Normalizes a GitHub login or profile/repository URL into the canonical profile overview URL
 * (`https://github.com/<login>`). Always strips `?tab=repositories`, `/repositories`, query params, and fragments.
 */
export function normalizeGithubProfileUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || /\s/.test(trimmed)) return null;

  let login: string | null = null;

  if (/^https?:\/\//i.test(trimmed) || /^(?:www\.)?github\.com(?:\/|$|\?|#)/i.test(trimmed)) {
    const withScheme = /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
    let parsed: URL;
    try {
      parsed = new URL(withScheme);
    } catch {
      return null;
    }
    const host = parsed.hostname.toLowerCase();
    if ((host !== "github.com" && host !== "www.github.com") || parsed.username || parsed.password || parsed.port) return null;
    const segments = parsed.pathname.split("/").filter(Boolean);
    login = segments[0] ?? null;
  } else if (!trimmed.includes(":")) {
    const withoutAt = trimmed.startsWith("@") ? trimmed.slice(1) : trimmed;
    const withoutQueryOrHash = withoutAt.split(/[?#]/, 1)[0] ?? "";
    const segments = withoutQueryOrHash.split("/").filter(Boolean);
    if (segments.length === 1 || (segments.length === 2 && segments[1]?.toLowerCase() === "repositories")) {
      login = segments[0] ?? null;
    } else {
      return null;
    }
  }

  if (!login) return null;
  const cleanedLogin = login.startsWith("@") ? login.slice(1) : login;
  if (!GITHUB_LOGIN_RE.test(cleanedLogin) || cleanedLogin.includes("--")) return null;
  if (GITHUB_RESERVED_PATHS.has(cleanedLogin.toLowerCase())) return null;

  return `https://github.com/${cleanedLogin}`;
}

const EDGE_PUNCT = /^[\s.,!;:—–]+|[\s.,!;:—–]+$/g;

const normalizePhrase = (text: string): string =>
  text.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase().replace(EDGE_PUNCT, "").replace(/\s+/g, " ").trim();

const POLITE = [
  /^(?:[ôo][\s,]+)?low[\s-]?fly[\s,.!]+/i,
  /^(?:ei|hey|oi|ol[áa]|por favor|pfv|pf|please|pls|porfa)[\s,.!]+/i,
  /[\s,.!]+(?:por favor|pfv|pf|please|pls|porfa|obrigad[oa]|valeu|thanks|thank you|low[\s-]?fly)$/i,
];
const TAIL = /[\s,]+(?:a[íi]|a[êe]|pra mim|para mim|agora)$/i;
const CHATTY = [
  ...POLITE,
  // With its comma: "tá mudo" says that there is no sound.
  /^(?:t[áa],|ok(?:ay)?|beleza|agora|pode(?= \S+[aei]r\b)|quero(?= abrir )|me(?= (?:abr|mostr)))[\s,]+/i,
  // After "no YouTube" they may be the end of a title: "Volta pra mim", "Tô nem aí".
  new RegExp(`(?<! (?:youtube|google|web|internet)\\b.+)${TAIL.source}`, "i"),
  // "abre aí o Chrome": the word after the verb goes only when the object follows.
  /(?<=^\S+) (?:a[íi]|l[áa]|pra mim|para mim)(?=,? (?:o|a|os|as|um|uma|n[oa]|em|mais|a[íi]|pr[ao]|para|ess[ea]|est[ea]|meu|minha) )/i,
];

/** The spelling and the case of what remains stay as they were, for app names and searches. Nothing remains of a pasted text. */
function strip(text: string, fillers: readonly RegExp[]): string {
  if (text.length > 512) return "";
  let out = text.normalize("NFC").replace(/\s+/g, " ").replace(EDGE_PUNCT, "");
  for (let before = ""; before !== out; ) {
    before = out;
    for (const filler of fillers) out = out.replace(filler, "").replace(EDGE_PUNCT, "");
  }
  return out;
}

const vocabulary = (entries: Record<string, string>) =>
  new Map(Object.entries(entries).flatMap(([word, same]) => same.split(" ").map((other) => [other, word] as const)));

/** Words that ask for the same thing. "baixa" and "baja" are apart from "abaixa": they also mean to download. */
const VERBS = vocabulary({
  abaixa: "abaixe abaixar lower",
  abre: "abra abrir inicia inicie iniciar executa execute executar open launch start",
  ativa: "ative ativar enable activa activar",
  atualiza: "atualize atualizar actualiza actualizar",
  aumenta: "aumente aumentar increase raise",
  baixa: "baixe baixar",
  baja: "baje bajar",
  coloca: "coloque colocar bota bote botar poe ponha por set pon poner",
  comeca: "comece comecar begin empieza empezar",
  continua: "continue continuar",
  da: "dar dale",
  deixa: "deixe deixar",
  desativa: "desative desativar disable desactiva desactivar",
  desce: "desca descer",
  desliga: "desligue desligar",
  desmuta: "desmute desmutar unmute desmutear",
  despausa: "despause despausar unpause",
  diminui: "diminua diminuir reduz reduza reduzir decrease reduce disminuye disminuir",
  encerra: "encerre encerrar end",
  fecha: "feche fechar close cierra cierre cerrar",
  liga: "ligue ligar",
  maximiza: "maximize maximise maximizar",
  minimiza: "minimize minimise minimizar",
  mostra: "mostre mostrar show",
  muta: "mute mutar mutear silencia silencie silenciar",
  pare: "parar stop deten detener",
  passa: "passe passar pasa pasar",
  pausa: "pause pausar",
  pula: "pule pular skip salta saltar",
  recarrega: "recarregue recarregar refresh reload recargar",
  restaura: "restaure restaurar restore",
  retoma: "retome retomar reanuda reanudar",
  rola: "role rolar scrolla scrollar scroll",
  sai: "saia sair exit sal salir",
  sobe: "suba subir sube",
  termina: "termine terminar finaliza finalize finalizar",
  tira: "tire tirar quita quitar",
  toca: "toque tocar",
  troca: "troque trocar muda mude mudar alterna alterne alternar switch cambia cambiar",
  volta: "volte voltar vuelve volver",
});
const WORDS = vocabulary({
  aba: "tab pestana",
  anterior: "previous prev",
  ditado: "dictation dictado",
  em: "at en",
  faixa: "track",
  filme: "movie film pelicula",
  isso: "it",
  janela: "window ventana",
  musica: "music song cancion",
  nova: "new nueva",
  pagina: "page",
  para: "pra pro to",
  proxima: "next siguiente",
  som: "sound sonido",
  uma: "una",
  volume: "volumen vol",
});

/** One wording for each request: "diminuir o volume" and "reduce the volume" become "diminui volume". */
function canonical(phrase: string): string {
  const [first = "", ...rest] = normalizePhrase(phrase.replace(/\bmás\b/gi, "mais"))
    .replace(/\b(?:(?:so )?um (?:pouco|pouquinho|tiquinho)|a little(?: bit)?|a bit|un poc[oa]|un poquito)\b/g, "um pouco")
    // Without an article it is the other "para": "pra música", "fone para música".
    .replace(/^para (?=(?:o|a|el|la|ess[ea]|est[ea]) )/, "pare ")
    // In Portuguese and Spanish "resume o vídeo" asks for a summary.
    .replace(/^resume (?=the )/, "retoma ")
    // Only this tab is closed here: "fecha a aba" may go on with "do YouTube".
    .replace(/ (?:ess[ea]|est[ea]|this) (aba|tab|pestana)\b/, " $1 atual")
    // Not at the start: "a próxima música" is the beginning of a sentence about it.
    .replace(/ (?:o|a|el|la|the|ess[ea]|est[ea]|this)(?= )/g, "")
    .split(" ");
  return [VERBS.get(first) ?? WORDS.get(first) ?? first, ...rest.map((word) => WORDS.get(word) ?? word)].join(" ");
}

const BIT = "(?: mais| um pouco| mais um pouco| um pouco mais)?";
const OF_PC = "(?: do (?:computador|pc|notebook|windows))?";
const SOUND = `(?:volume|som)${OF_PC}`;
const MUTED = "(?:som|audio|volume|computador|pc)";
const MEDIA = "(?:musica|faixa|video|filme|som|audio|podcast|playlist|episodio|serie)";
const TRACK = "(?:musica|faixa)";
const HERE = "(?: aqui| atual)?";

/** In `canonical` words. What is not certain is left out: the model is slower, but it knows what was going on. */
const COMMANDS = ([
  [{ kind: "system", action: "volume_up" }, `(?:aumenta|sobe)${BIT} ${SOUND}${BIT}|aumenta audio|da uma aumentad(?:a|inha) no ${SOUND}|(?:(?:coloca|deixa) )?${SOUND} (?:um pouco )?mais alto|(?:coloca )?mais volume|volume up|turn up ${SOUND}${BIT}|turn ${SOUND} up${BIT}`],
  [{ kind: "system", action: "volume_down" }, `(?:abaixa|diminui|baixa|baja|desce)${BIT} ${SOUND}${BIT}|(?:abaixa|diminui) audio|da uma (?:a?baixad|diminuid|reduzid)(?:a|inha) no ${SOUND}|(?:(?:coloca|deixa) )?${SOUND} (?:um pouco )?mais baixo|menos volume|volume down|turn down ${SOUND}${BIT}|turn ${SOUND} down${BIT}`],
  [{ kind: "system", action: "mute" }, `muta(?: ${MUTED})?|mudo|(?:coloca|deixa)(?: ${MUTED})? (?:(?:no |em )?mudo|sem som)|(?:tira|desliga|corta) som${OF_PC}`],
  [{ kind: "system", action: "unmute" }, `desmuta(?: ${MUTED})?|tira(?: ${MUTED})? do mudo|(?:volta(?: com)?|liga|ativa|restaura) som${OF_PC}|tira silencio`],
  [{ kind: "system", action: "pause" }, `pausa(?: ${MEDIA}| isso)?|pare ${MEDIA}|desliga musica|da (?:um )?pause(?: n[oa] ${MEDIA})?|da uma pausa n[oa] ${MEDIA}|(?:coloca|deixa)(?: ${MEDIA})? (?:(?:no|em) )?(?:pause|pausa)`],
  [{ kind: "system", action: "play" }, `play|(?:despausa|retoma)(?: ${MEDIA})?|continua ${MEDIA}|(?:da|coloca) (?:um )?play(?: n[oa] ${MEDIA})?|tira (?:d[oa] )?(?:pause|pausa)`],
  [{ kind: "system", action: "play_pause" }, `play[ /]pause`],
  [{ kind: "system", action: "next_track" }, `(?:(?:passa|pula|vai|troca) para |(?:toca|coloca|passa) )?proxima ${TRACK}|toca proxima|pula ${TRACK}|troca (?:de )?musica|avancar? (?:uma )?faixa`],
  [{ kind: "system", action: "previous_track" }, `(?:volta (?:para )?|toca |coloca )?(?:${TRACK} anterior|anterior ${TRACK})|toca anterior|volta uma ${TRACK}`],
  [{ kind: "system", action: "show_desktop" }, `mostra (?:area de trabalho|desktop)|muestra escritorio|minimiza (?:tudo|todo|everything|all windows|(?:todas )?as janelas(?: abertas)?)`],
  [{ kind: "system", action: "task_view" }, `(?:(?:abre|mostra) )?(?:visao de tarefas|task view|vista de tareas)|mostra (?:todas as janelas(?: abertas)?|as janelas abertas|all windows)`],
  [{ kind: "window", action: "minimize" }, `(?:minimiza (?:janela|tela|isso)|esconder? janela)${HERE}`],
  [{ kind: "window", action: "maximize" }, `maximiza(?: (?:janela|tela|isso)${HERE})?`],
  [{ kind: "window", action: "restore" }, `restaura janela${HERE}`],
  [{ kind: "key", keys: "alt+tab" }, `troca (?:de )?janela|troca windows|volta para janela anterior`],
  [{ kind: "key", keys: "ctrl+t" }, `(?:abre (?:uma )?)?nova (?:aba|guia)|abre (?:mais )?uma (?:aba|guia)(?: nova)?`],
  [{ kind: "key", keys: "ctrl+w" }, `fecha aba (?:aqui|atual(?: aqui)?)`],
  [{ kind: "key", keys: "f5" }, `(?:recarrega|recarga|atualiza) (?:pagina|aba)${HERE}|(?:da um |aperta )?f5|da um refresh(?: n[oa] pagina)?`],
  [{ kind: "key", keys: "alt+left" }, `volta (?:uma )?pagina|volta (?:para )?pagina (?:anterior|de antes)|go back (?:one |para anterior )?pagina`],
  [{ kind: "scroll", direction: "down" }, `(?:desce|baja)${BIT} (?:pagina|tela)${BIT}|desce (?:mais|um pouco|mais um pouco|um pouco mais)|rola(?: pagina| tela)?${BIT} para baixo${BIT}|rola down${BIT}`],
  [{ kind: "scroll", direction: "up" }, `sobe${BIT} (?:pagina|tela)${BIT}|rola(?: pagina| tela)?${BIT} para cima${BIT}|rola up${BIT}`],
] satisfies [Action, string][]).map(([action, said]): [Action, RegExp] => [action, new RegExp(`^(?:${said})$`)]);

const DICTATION_START = /^(?:(?:abre|comeca|ativa|liga|entra no) (?:modo )?ditado|modo (?:de )?ditado|(?:ativa )?ditado mode)$/;
const DICTATION_STOP = /^(?:(?:par[ae]|encerra|termina|desativa|desliga|sai|sai do|sai del|fim do) (?:modo )?ditado)$/;
/** Matched with its articles: "para a", "para lá" and "chega aqui" are not for the assistant to stop. */
const CANCEL = /^(?:(?:pode )?(?:para|parar|pare|cancela|cancelar|cancele)|para(?:,? para)+|(?:para|pare|cancela) (?:tudo|ai)|cancela isso|deixa (?:para|pra) la|esquece|chega|stop|cancel|abort|never ?mind|deten|detente|detener)$/;

const PERCENT: Record<string, number> = { zero: 0, dez: 10, vinte: 20, trinta: 30, quarenta: 40, cinquenta: 50, sessenta: 60, setenta: 70, oitenta: 80, noventa: 90, cem: 100, maximo: 100, metade: 50, mitad: 50 };
const VOLUME_SET = new RegExp(`^(?:(?:(?:coloca|deixa|ajusta|ajustar|define|definir|troca) )?${SOUND}(?: em| n[oa]| pela| ao| al| para| ate)?|(?:aumenta|sobe|abaixa|diminui|baixa|baja) ${SOUND} (?:para|ate|al|ao|no(?= maximo))) (\\d{1,3}|${Object.keys(PERCENT).join("|")})( ?%| por cento| por ciento| percent)?$`);

function volumeSet(said: string): Action | null {
  const [, amount, percent] = VOLUME_SET.exec(said) ?? [];
  if (!amount) return null;
  const value = PERCENT[amount] ?? Number(amount);
  // On other assistants the scale ends at 10, so "volume 5" may be half.
  return value > 100 || (value > 0 && value <= 10 && !percent) ? null : { kind: "system", action: "volume_set", value };
}

function dictationLabel(active: boolean, language: Language): string {
  if (language === "en-US") return active ? "Starting dictation" : "Stopping dictation";
  if (language === "es-ES") return active ? "Iniciando dictado" : "Deteniendo dictado";
  return active ? "Iniciando ditado" : "Parando ditado";
}

/** "ativa o modo foco", "roda a rotina pausa geral" */
const ACTIVATE = /^(?:(?:ativa|liga|abre|roda) rotina|ativa|liga|entra n[oa]) /;

/** Matches exact safe local commands and enabled user routines without calling an LLM. */
export function matchLocalCommand(text: string, config: AppConfig): LocalCommand | null {
  const polite = strip(text, POLITE);
  const clean = normalizePhrase(polite);
  if (!clean) return null;
  const whole = normalizePhrase(text);
  const said = canonical(strip(text, CHATTY));
  const activated = ACTIVATE.test(said) ? said.replace(ACTIVATE, "") : null;
  const routine = (config.routines ?? []).find(
    ({ enabled, trigger }) => enabled && ([whole, clean].includes(normalizePhrase(trigger)) || activated === canonical(trigger)),
  );
  if (routine) return { kind: "routine", routine, label: routine.name.trim() || routine.trigger.trim() };
  // "Pará" is a place, "paré" is the past.
  if (CANCEL.test(clean) && !/^par[áé]/i.test(polite)) return { kind: "cancel", label: config.language === "en-US" ? "Cancelled" : "Cancelado" };

  const active = DICTATION_START.test(said);
  if (active || DICTATION_STOP.test(said)) return { kind: "dictation", active, label: dictationLabel(active, config.language) };
  // Speech recognition writes "..." when the sentence was left open.
  if (/\.\.|…/.test(text)) return null;
  const found = volumeSet(said) ?? COMMANDS.find(([, pattern]) => pattern.test(said))?.[0];
  if (!found) return null;
  const action = found.kind === "scroll" ? { ...found, amount: said.includes("um pouco") ? 3 : 5 } : found;
  return { kind: "action", action, label: describe(action, config.language) };
}

/**
 * Names nobody uses for anything else. The shell opens the closest name installed, so "abre a porta" and "abre o editor"
 * would open something. A name that is not installed goes to the model, which knows the site.
 */
const APPS = new Set(`
  calculadora|calculator|bloco de notas|notepad|paint|explorador de arquivos|file explorer|gerenciador de tarefas|task manager
  painel de controle|control panel|configuracoes do windows|windows settings|prompt de comando|command prompt|cmd|powershell
  windows terminal|terminal do windows|microsoft store|loja da microsoft|ferramenta de captura|snipping tool|notas autoadesivas|sticky notes
  navegador|browser|chrome|google chrome|edge|microsoft edge|firefox|brave|opera|opera gx|vivaldi
  word|excel|powerpoint|power point|outlook|onenote|teams|microsoft word|microsoft excel|microsoft powerpoint|microsoft outlook|microsoft teams
  whatsapp|zap|telegram|discord|zoom|spotify|deezer|vlc|netflix|obs|obs studio|audacity|capcut|davinci resolve
  vs code|vscode|visual studio code|cursor|docker|docker desktop|postman|android studio|intellij|pycharm|claude|chatgpt|notion|obsidian
  figma|photoshop|illustrator|premiere|after effects|lightroom|gimp|blender|corel draw|coreldraw|autocad|anydesk|teamviewer
  steam|epic games|minecraft|roblox|valorant|fortnite|league of legends
`.trim().split(/\s*[|\n]\s*/));
/** "Entra no Discord" is left out: it is for a friend. */
const APP = /^(?:abre|(?:vai|volta|troca) para) (?:(?:as|meu|minha|my) )?(?:(?:app|aplicativo|programa) (?:d[oa] )?)?(.+)$/;

const PERSONAL_PROFILE = /^(?:abre|mostra|ve|(?:vai|go) para) (?:meu|my|mi) (?:perfil (?:d[oe]|no) )?github(?: profile)?$/;
const NAMED_PROFILE = /^(?:(?:abre|abra|abrir|open) (?:o |el )?)?(?:perfil (?:d[oe] |no )?)?github(?: profile)? (?:(?:de|do|da|of|for) )?(@[a-z0-9-]+)$/i;

const SITE = "(youtube|google|web|internet)";
const FILLER = "(?:pra mim|para mim|por favor|a[íi])";
const SEARCH = new RegExp(
  `^(?:(pesquisa|busca|procura)|pesquise|pesquisar|busque|buscar|procure|procurar|search(?: for)?|joga(?=.* google\\b)) ` +
    `(?:(?:no|na|on|en) ${SITE}[,:]? (?:${FILLER},? )?(.+)|(.+?)(?: ${FILLER})? (?:no|na|on|en) ${SITE})$`,
  "i",
);
const word = (...source: string[]) => new RegExp(`(?<![\\p{L}\\p{N}])(?:${source.join("|")})(?![\\p{L}\\p{N}])`, "iu");
/** The words typed in the search box would not be what was meant. */
const NOT_A_QUERY = [
  /[?¿"“”'‘’`«»,;:]|\.\s/,
  word(
    // points at the screen, at a person or at something said before
    "[dn]?(?:isso|isto|aquilo|ess[ea]s?|est[ea]s?|aquel[ea]s?|el[ea]s?)|aqui|ali|lá|eu|voc[êe]s?|[mst]eus?|minhas?|[st]uas?|nome|tela|this|that|these|those|it|here|my|screen|es[oa]|esto|aquello|mi|pantalla",
    "a gente|que (?:[oa]|quiser|puder|(?!\\p{L}*[ao]i(?!\\p{L}))\\p{L}+[ií])|mandou|enviou|falou|comentou|postou|mostrou|tocando|abert[oa]|aparecendo|de (?:ontem|hoje)|op[çc](?:[ãa]o|[õo]es)",
    "também|mais tarde|de novo|outr[oa]s?|mesm[oa]s?|coisas?|also|again|another|other|same|también|otr[oa]s?|mism[oa]s?",
    // corrects itself or carries a second request
    "n[ãa]o|nunca|quer dizer|digo|ali[áa]s|ou melhor|ops|not|never|i mean",
    "abr[ea]|fecha|coloca|bota|toca|clica|manda|envia|me|antes|depois|open|close|play|click|send|then|youtube|google|web|internet",
    "e (?:j[áa] )?(?:v[êe]|ver|veja|l[êe]|ler|leia|diz|fala|conta|traz|salva|copia|baixa|compra|escolhe|pega|d[áa]|tira|faz|escreve|entra|vai|volta|p[õo]e|assiste|ouve|anota|resume|pe[çc]a|confira|conhe[çc]a|descubra|saiba|compre|aproveite)",
    // "Pesquisa Datafolha aponta alta de golpes na internet", but not "como se diz saudade em inglês"
    "mostra|aponta|revela|indica|(?<!se )diz|cresce|dispara|lidera|bate recorde",
  ),
  // "o erro", "a letra da música", "o primeiro link", "o clipe novo", "um vídeo", "quanto custa": half a question, or about something in front of the user
  /^(?:[oa]s? (?:primeir|segund|terceir)[oa]s? .+|[oa]s? .+ (?:nov|cert|corret|inteir|tod)[oa]s?|(?:[oa]s?|uma?s?|uns|algum[ao]?s?|alguns|the|an?|el|l[ao]s|una) (?:.* d[oa]s? )?\p{Ll}+|quant[oa]s?(?: \p{Ll}+){0,2}|(?:quando|onde|como(?: é que)?(?: se)?|quem|qual|quais|o que|what|who|how|where)(?: \p{L}+)?)$/u,
  // how, when or why to search, not what. With a capital it is a title: "De Volta para o Futuro"
  /^(?:e|ou|mas|que|porque|enquanto|mais|bem|s[óo]|somente|apenas|em|com|sem|at[ée]|para|pra|à|d[eoa]s?|n[oa]s?|pel[oa]s?|o (?:quanto|mais)|agora|hoje|amanh[ãa]|sempre|cada|tod[oa]s?|igual|feito|quantas vezes|(?:assim|logo) que|(?:quando|se) \p{L}+r|and|or|but|if|when|before|after|because|like|y|si|cuando)(?: |$)|^(?:melhor|direto|direito|r[áa]pido|rapidinho|primeiro|tudo|algo|sozinho|better|harder)$/u,
  // what comes of it: "busca no Google sai mais barato", "pesquisar no Google é fácil", "busca na web mudou"
  /^(?:é|es|is|was|foi|t[áa]|est[áa]|tem|d[áa]|vai|pode|faz|fica|sai|vira|custa|parece|ajuda|resolve|funciona|cai|sobe|dobra|(?!museu|pneu)\p{Ll}+[eio]u)(?: |$)/u,
  /(?:^| )(?:e|ou|mas|o|a|os|as|um|uma|d[eoa]s?|em|n[oa]s?|com|para|pr[ao]|por|que|and|or|but|of|for|the|to|y|del|el)$/i,
];
/** "Pesquisa no Google, mãe", "pesquisa no Google né": one word after the site is a query when it is a name. */
const ONE_WORD = /(?:[Yy]ou[Tt]ube|[Gg]oogle|[Ww]eb|[Ii]nternet)(?:, \S+| \p{Ll}\S*)$/u;
/** "pesquisa", "busca" and "procura" are also nouns: "busca por ansiedade bate recorde no Google". */
const NOUN_PHRASE = /^(?:por|sobre|feita|realizada) /i;
const OTHER_SITE = /^(?:drive|maps|mapas|fotos|photos|docs|documentos|planilhas|sheets|agenda|calendar|tradutor|translate|play|earth|acad[êe]mico|scholar|chrome|meet|keep|shopping|not[íi]cias|news|imagens|images|lens|voos|flights|music|studio|kids|tv) /i;

function searchUrl(phrase: string): string | null {
  const [, noun, firstSite, after, before, lastSite] = SEARCH.exec(phrase) ?? [];
  const query = after ?? before;
  if (!query || ONE_WORD.test(phrase) || NOT_A_QUERY.some((pattern) => pattern.test(query.replace(TAIL, "")))) return null;
  // "no Google Drive", "no YouTube Music"
  if ((after && OTHER_SITE.test(`${after} `)) || (noun && NOUN_PHRASE.test(query))) return null;
  const base = (firstSite ?? lastSite)!.toLowerCase() === "youtube" ? "https://www.youtube.com/results?search_query=" : "https://www.google.com/search?q=";
  return base + encodeURIComponent(query.replace(/^(?:por|sobre) /i, "").replace(/[\uD800-\uDFFF]/gu, "\uFFFD"));
}

const CLICK = /^(?:clica|clicar|(?:da um )?(?:clique|click)|tap|(?:haz )?clic|(aperta|aperte|apertar|pulsa)) (?:(n?[oa]|(?:on )?the|en (?:el|la)) |(?:em|on|en) )?(?:(?:botao|boton|button) (?:d[oea] )?)?(.+)$/;
const KEY = /^(?:enter|esc|escape|tab|espaco|space|delete|del|backspace|home|end|insert)$/;
/** Each one is also the name of some control: "clica no arquivo" is a file in the list, "clica em Arquivo" is the menu. */
const THING = /^(?:link|botao|icone|imagem|foto|video|arquivo|pasta|mensagem|e-?mail|texto|campo|item|opcao|resultado|button|icon|image|picture|file|folder|message|text|field|option|result)$/;

export function clickLabel(utterance: string): string | null {
  const [, press, article, label] = CLICK.exec(normalizePhrase(strip(utterance, CHATTY))) ?? [];
  // "X" is the close button, a number is a badge, and "não" in "clica em... não" is a change of mind.
  if (!label || label.length < 2 || /^\d+$|\bnao\b|[?,;:"]/.test(label)) return null;
  // The name is still to come, or the user points: "clica no", "clica aqui", "clica no primeiro".
  if (/^(?:em|n[oa]|on|en|the|aqui|here|outr[oa]|other|(?:primeir|segund|terceir|ultim)[oa]|first|last|direito|esquerdo|meio)$/.test(label)) return null;
  return (press && KEY.test(label)) || (article && THING.test(label)) ? null : label;
}

function exactClick(label: string, { items = [], frameId = 0 }: ReflexContext): Action | null {
  if (!Number.isSafeInteger(frameId) || frameId < 1) return null;
  const matches = items.filter((item) => normalizePhrase(item.name) === label);
  const item = matches[0];
  if (matches.length !== 1 || !item?.id || !Number.isSafeInteger(item.id) || item.id < 1) return null;
  if (items.some((other) => other !== item && other.id === item.id)) return null;
  return { kind: "click", id: item.id, frameId, target: item.name, x: item.x, y: item.y };
}

/** The one local policy: the check before the end of speech and the execution both call this. */
export function decideLocal(text: string, config: AppConfig, ctx: ReflexContext = {}): LocalCommand | null {
  const fixed = matchLocalCommand(text, config);
  if (fixed || /\.\.|…/.test(text)) return fixed;
  const action = slotAction(strip(text, CHATTY), ctx);
  return action && { kind: "action", action, label: describe(action, config.language) };
}

/** Commands with a name, a label or a query in them. */
function slotAction(phrase: string, ctx: ReflexContext): Action | null {
  const label = clickLabel(phrase);
  if (label) return exactClick(label, ctx);
  const said = canonical(phrase);
  const login = NAMED_PROFILE.exec(phrase)?.[1] ?? (PERSONAL_PROFILE.test(said) ? ctx.githubLogin : null);
  const url = login ? normalizeGithubProfileUrl(login) : searchUrl(phrase);
  if (url) return { kind: "open_url", url };
  // The browser is "o Opera". "Vai pra ópera" is about the theatre.
  const app = /(?:pra|para a) [óo]pera$/i.test(phrase) ? null : APP.exec(said)?.[1];
  return app && APPS.has(app) ? { kind: "open_app", name: phrase.split(" ").slice(-app.split(" ").length).join(" ") } : null;
}
