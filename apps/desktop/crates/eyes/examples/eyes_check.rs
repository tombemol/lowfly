//! Read-only self check on whatever is on screen now. Never moves the mouse, types or touches
//! windows, and never prints screen content: only counts, timings and pass/fail.
//!   eyes_check [speed] [accuracy]

use std::time::{Duration, Instant};

use lowfly_eyes::text::normalize;
use lowfly_eyes::{
    Query, Rect, ScreenItem, Source, active_monitor, capture, read_foreground_items, read_screen, resolve, wait_settled,
};

const BUDGET: Duration = Duration::from_millis(900);

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn stats(label: &str, mut times: Vec<f64>) {
    if times.is_empty() {
        println!("{label}: no samples");
        return;
    }
    times.sort_by(f64::total_cmp);
    let pick = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
    println!(
        "{label}: n={} min {:.1}  median {:.1}  p90 {:.1}  max {:.1} ms",
        times.len(),
        times[0],
        pick(0.5),
        pick(0.9),
        times[times.len() - 1]
    );
}

fn speed() {
    let monitor = active_monitor();
    println!("monitor {}x{} scale {:.2}", monitor.width, monitor.height, monitor.scale);
    for (width, quality) in [(1280u32, 72u8), (160, 30)] {
        let mut bytes = 0;
        let times = (0..30)
            .map(|_| {
                let start = Instant::now();
                bytes = capture(&monitor, width, quality).map(|f| f.jpeg.len()).unwrap_or(0);
                ms(start)
            })
            .collect();
        stats(&format!("capture+jpeg w{width} q{quality} ({bytes} bytes)"), times);
    }
    let mut settled = 0;
    let times = (0..6)
        .map(|_| {
            let start = Instant::now();
            settled += usize::from(wait_settled(&monitor, Duration::from_millis(90), Duration::from_millis(1500), &|| false));
            ms(start)
        })
        .collect();
    stats(&format!("wait_settled min 90 max 1500 (settled {settled}/6)"), times);
    let mut count = 0;
    let times = (0..4)
        .map(|_| {
            let start = Instant::now();
            count = read_screen(200, Duration::from_millis(1500)).len();
            ms(start)
        })
        .collect();
    stats(&format!("read_screen 200 ({count} items)"), times);
    let times = (0..30)
        .map(|_| {
            let start = Instant::now();
            count = read_foreground_items(&monitor, 80, Duration::from_millis(350)).len();
            ms(start)
        })
        .collect();
    stats(&format!("read_foreground_items 80 ({count} items)"), times);
}

/// Small deterministic generator: offsets must be the same on every run.
struct Rng(u64);
impl Rng {
    fn next(&mut self, span: i32) -> i32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % (2 * span as u64 + 1)) as i32 - span
    }
}

fn strip_accents(name: &str) -> String {
    // Same letters, no accents, original case and punctuation.
    name.chars()
        .map(|c| {
            let lower = normalize(&c.to_string());
            match lower.chars().next() {
                Some(l) if lower.chars().count() == 1 && c.is_alphabetic() => {
                    if c.is_uppercase() { l.to_ascii_uppercase() } else { l }
                }
                _ => c,
            }
        })
        .collect()
}

const ENGLISH: &[(&str, &str)] = &[
    ("pesquisar", "Search"),
    ("fechar", "Close"),
    ("configuracoes", "Settings"),
    ("voltar", "Back"),
    ("minimizar", "Minimize"),
    ("maximizar", "Maximize"),
    ("salvar", "Save"),
    ("biblioteca", "Library"),
    ("loja", "Store"),
    ("iniciar", "Start"),
    ("arquivo", "File"),
    ("editar", "Edit"),
    ("exibir", "View"),
    ("ajuda", "Help"),
    ("nova guia", "New tab"),
    ("atualizar", "Refresh"),
    ("recarregar", "Reload"),
    ("avancar", "Forward"),
    ("copiar", "Copy"),
    ("colar", "Paste"),
    ("excluir", "Delete"),
    ("abrir", "Open"),
    ("cancelar", "Cancel"),
    ("downloads", "Downloads"),
    ("historico", "History"),
    ("favoritos", "Favorites"),
    ("extensoes", "Extensions"),
    ("pesquisa", "Search"),
    ("restaurar", "Restore"),
    ("terminal", "Terminal"),
];

#[derive(Default)]
struct Tally {
    total: usize,
    pass: usize,
    not_nearest: usize,
    wrong: usize,
    point: usize,
    none: usize,
    over_budget: usize,
    times: Vec<f64>,
    notes: Vec<String>,
}

impl Tally {
    fn report(&mut self, name: &str) {
        println!(
            "{name}: {}/{} pass  (other same name {}, wrong place {}, fell back to point {}, nothing {}, over budget {})",
            self.pass, self.total, self.not_nearest, self.wrong, self.point, self.none, self.over_budget
        );
        stats(&format!("  {name} resolve"), std::mem::take(&mut self.times));
        for note in self.notes.iter().take(12) {
            println!("    {note}");
        }
    }
}

struct Target<'a> {
    item: &'a ScreenItem,
    norm: String,
    point: (i32, i32),
}

/// Runs one labelled query and files the result. Prints nothing about the label itself.
fn probe(tally: &mut Tally, items: &[(String, &ScreenItem)], target: &Target, label: String) {
    let (px, py) = target.point;
    let start = Instant::now();
    let res = resolve(&Query { label: Some(label.clone()), point: Some(target.point), editable: false }, BUDGET);
    let took = ms(start);
    tally.total += 1;
    tally.times.push(took);
    if took > BUDGET.as_secs_f64() * 1000.0 + 5.0 {
        tally.over_budget += 1;
    }
    // Was the element seen at all? Tells a search miss from a scoring miss.
    let listed = res.candidates.iter().any(|c| normalize(c) == target.norm);
    let listed = format!("candidates={} listed={listed}", res.candidates.len());
    let Some(hit) = res.hit else {
        tally.none += 1;
        return;
    };
    let same: Vec<&Rect> = items.iter().filter(|(n, _)| *n == target.norm).map(|(_, i)| &i.rect).collect();
    let nearest = same.iter().map(|r| r.distance_to(px, py)).fold(f64::MAX, f64::min);
    let inside_nearest = same.iter().any(|r| r.contains(hit.x, hit.y) && r.distance_to(px, py) <= nearest + 2.0);
    // A hit on a closer element that carries the same text is right too (label next to its button).
    let hit_norm = normalize(&hit.name);
    let same_text_closer = hit.source != Source::Point
        && hit_norm == normalize(&label)
        && hit.rect.is_some_and(|r| r.distance_to(px, py) <= nearest + 2.0);
    let detail = || {
        format!(
            "role={} chars={} words={} size={}x{} same={} {listed} -> {:?} role={} score={:.2} hit_chars={} off=({}, {}) from_point={:.0} {:.0} ms",
            target.item.role,
            target.norm.chars().count(),
            target.norm.split(' ').count(),
            target.item.rect.width,
            target.item.rect.height,
            same.len(),
            hit.source,
            hit.role,
            hit.score,
            hit_norm.chars().count(),
            hit.x - target.item.rect.center().0,
            hit.y - target.item.rect.center().1,
            ((hit.x - px) as f64).hypot((hit.y - py) as f64),
            took
        )
    };
    if inside_nearest || same_text_closer {
        tally.pass += 1;
    } else if hit.source == Source::Point {
        tally.point += 1;
        tally.notes.push(format!("point  {}", detail()));
    } else if same.iter().any(|r| r.contains(hit.x, hit.y)) {
        tally.not_nearest += 1;
        tally.notes.push(format!("other  {}", detail()));
    } else {
        tally.wrong += 1;
        tally.notes.push(format!("wrong  {}", detail()));
    }
}

fn accuracy() {
    let monitor = active_monitor();
    let screen = monitor.rect();
    let all = read_screen(400, Duration::from_millis(2000));
    let items: Vec<(String, &ScreenItem)> = all.iter().map(|i| (normalize(&i.name), i)).collect();
    // Things a person would name: a few letters, not a paragraph, fully on screen.
    let mut usable: Vec<&(String, &ScreenItem)> = items
        .iter()
        .filter(|(n, i)| {
            let chars = n.chars().count();
            (3..=40).contains(&chars)
                && n.chars().filter(|c| c.is_alphabetic()).count() >= 3
                && i.rect.width <= 700
                && i.rect.height <= 120
                && i.rect.intersect(&screen) == Some(i.rect)
        })
        .collect();
    let uia = usable.iter().filter(|(_, i)| i.role != "text").count();
    println!("read_screen: {} items, {} usable ({} uia, {} ocr text)", all.len(), usable.len(), uia, usable.len() - uia);
    // Spread the sample over the whole list.
    let step = (usable.len() / 40).max(1);
    usable = usable.into_iter().step_by(step).take(40).collect();
    let mut rng = Rng(0x10f1);
    let targets: Vec<Target> = usable
        .iter()
        .map(|(norm, item)| {
            let (cx, cy) = item.rect.center();
            let point = ((cx + rng.next(40)).clamp(screen.x, screen.right() - 1), (cy + rng.next(40)).clamp(screen.y, screen.bottom() - 1));
            Target { item, norm: norm.clone(), point }
        })
        .collect();
    let repeated = targets.iter().filter(|t| items.iter().filter(|(n, _)| *n == t.norm).count() > 1).count();
    println!("sample: {} targets, {} with a repeated label, point up to 40 px off", targets.len(), repeated);

    let mut exact = Tally::default();
    let mut upper = Tally::default();
    let mut lower = Tally::default();
    let mut plain = Tally::default();
    let mut partial = Tally::default();
    let mut english = Tally::default();
    for t in &targets {
        probe(&mut exact, &items, t, t.item.name.clone());
    }
    for t in targets.iter().step_by(2) {
        probe(&mut upper, &items, t, t.item.name.to_uppercase());
        probe(&mut lower, &items, t, t.item.name.to_lowercase());
    }
    for t in targets.iter().filter(|t| strip_accents(&t.item.name) != t.item.name).take(20) {
        probe(&mut plain, &items, t, strip_accents(&t.item.name));
    }
    for t in &targets {
        // Partial label: the first two words of a longer name.
        let words: Vec<&str> = t.item.name.split_whitespace().collect();
        if words.len() >= 3 && normalize(&words[..2].join(" ")).chars().count() >= 5 {
            probe(&mut partial, &items, t, words[..2].join(" "));
        }
    }
    for (norm, item) in &items {
        let Some((_, en)) = ENGLISH.iter().find(|(pt, _)| pt == norm) else { continue };
        if english.total >= 12 || item.rect.intersect(&screen) != Some(item.rect) {
            continue;
        }
        let (cx, cy) = item.rect.center();
        let t = Target { item, norm: norm.clone(), point: (cx + rng.next(30), cy + rng.next(30)) };
        probe(&mut english, &items, &t, en.to_string());
    }
    exact.report("exact label");
    upper.report("UPPER CASE");
    lower.report("lower case");
    plain.report("no accents");
    partial.report("partial label");
    english.report("english label");

    // A label that is nowhere: the hit must stay at the point (or the element under it).
    let (mut total, mut near, mut far, mut over) = (0, 0, 0, 0);
    let mut times = Vec::new();
    let mut sources = [0usize; 3];
    for (i, t) in targets.iter().step_by(2).enumerate() {
        let label = if i % 2 == 0 { "Zyqvoxu Brumpfel" } else { "ícone de foguete roxo" };
        let start = Instant::now();
        let res = resolve(&Query { label: Some(label.into()), point: Some(t.point), editable: false }, BUDGET);
        let took = ms(start);
        times.push(took);
        total += 1;
        over += usize::from(took > BUDGET.as_secs_f64() * 1000.0 + 5.0);
        match res.hit {
            Some(hit) => {
                sources[hit.source as usize] += 1;
                let ok = (hit.x, hit.y) == t.point || hit.rect.is_some_and(|r| r.contains(t.point.0, t.point.1));
                if ok {
                    near += 1;
                } else {
                    far += 1;
                    println!(
                        "    far    {:?} role={} score={:.2} from_point={:.0}",
                        hit.source,
                        hit.role,
                        hit.score,
                        ((hit.x - t.point.0) as f64).hypot((hit.y - t.point.1) as f64)
                    );
                }
            }
            None => far += 1,
        }
    }
    println!("absent label: {near}/{total} stay at the point, {far} far, over budget {over} (uia {}, ocr {}, point {})", sources[0], sources[1], sources[2]);
    stats("  absent label resolve", times);

    // A tight budget must be respected too.
    let mut worst: f64 = 0.0;
    for t in targets.iter().take(10) {
        let start = Instant::now();
        let _ = resolve(&Query { label: Some("Zyqvoxu Brumpfel".into()), point: Some(t.point), editable: false }, Duration::from_millis(150));
        worst = worst.max(ms(start));
    }
    println!("budget 150 ms: worst {worst:.1} ms");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let want = |name: &str| args.is_empty() || args.iter().any(|a| a == name);
    if want("speed") {
        speed();
    }
    if want("accuracy") {
        accuracy();
    }
}
