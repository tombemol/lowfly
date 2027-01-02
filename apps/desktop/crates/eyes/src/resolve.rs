//! Turns the model's rough label + rough point into the exact pixel, merging UIA and OCR.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use crate::capture::{active_monitor, grab_bgra, monitor_for};
use crate::text::{ACCEPT, Label, RoleHint, label_score, normalize};
use crate::uia::clickable;
use crate::worker::{OCR_POOL, UIA_POOL};
use crate::{Elem, Hit, Monitor, Query, Rect, Resolution, ScreenItem, Source, ocr, remaining, uia, win};

const OCR_DELAY: Duration = Duration::from_millis(45);
const MIN_CONFIDENCE: f32 = 0.55;
const MIN_MARGIN: f32 = 0.04;

enum Msg {
    AtPoint(Vec<Elem>, bool),
    Found(Vec<Elem>),
    UiaNamed,
    UiaDone,
    OcrDone,
}

/// Text score of an element against the label and, for OCR lines, the words that carry it.
fn text_match(label: &Label, elem: &Elem) -> (f32, Rect, Option<String>) {
    let whole = label_score(label, &normalize(&elem.name));
    let mut best = (whole, elem.rect, None);
    if elem.words.len() > 1 && whole < 0.99 {
        let wanted = label.core.split(' ').count();
        let words = &elem.words[..elem.words.len().min(48)];
        for len in wanted.saturating_sub(1).max(1)..=(wanted + 1).min(words.len()) {
            for window in words.windows(len) {
                let phrase = window.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" ");
                // A phrase inside a longer line is a little less sure than a line that is the label.
                let score = label_score(label, &normalize(&phrase)) * 0.97;
                if score > best.0 {
                    let rect = window.iter().skip(1).fold(window[0].1, |acc, (_, r)| acc.union(r));
                    best = (score, rect, Some(phrase));
                }
            }
        }
    }
    best
}

struct Scene<'a> {
    label: Option<&'a Label>,
    point: Option<(i32, i32)>,
    editable: bool,
    monitor: &'a Monitor,
}

/// Where to click inside an element: the centre, except for wide rows and text areas, where the
/// model's own point (when it is inside) says which part it meant.
pub(crate) fn click_point(rect: &Rect, role: &str, point: Option<(i32, i32)>) -> (i32, i32) {
    let (cx, cy) = rect.center();
    let Some((px, py)) = point else { return (cx, cy) };
    if !rect.contains(px, py) {
        return (cx, cy);
    }
    let wide = rect.width > 480 || (matches!(role, "listitem" | "dataitem" | "treeitem" | "edit" | "document") && rect.width > 280);
    let tall = rect.height > 90;
    if !wide && !tall {
        return (cx, cy);
    }
    let inset = |v: i32, lo: i32, hi: i32| if hi - lo > 12 { v.clamp(lo + 5, hi - 6) } else { (lo + hi) / 2 };
    let x = if wide { inset(px, rect.x, rect.right()) } else { cx };
    let y = if tall { inset(py, rect.y, rect.bottom()) } else { cy };
    (x, y)
}

/// How far from the model's point a loose text match may be (physical pixels at 100 % scale).
const LOOSE_REACH: f64 = 260.0;

/// A loose match (partial words, typo, short word inside the label) far from the point is more
/// likely another element than the one the model meant: the point wins there.
fn too_far(scene: &Scene, text: f32, rect: &Rect) -> bool {
    let Some((px, py)) = scene.point else { return false };
    text < 0.7 && rect.distance_to(px, py) > LOOSE_REACH * scene.monitor.scale.max(1.0)
}

fn total_score(scene: &Scene, elem: &Elem, text: f32, rect: &Rect) -> f32 {
    let m = scene.monitor;
    let mut score = text;
    if let Some((px, py)) = scene.point {
        let diagonal = ((m.width as f64).powi(2) + (m.height as f64).powi(2)).sqrt().max(1.0);
        // An exact name can be trusted far from the point; a partial one much less.
        let weight = if text >= 0.9 { 0.45 } else { 0.9 };
        score -= ((rect.distance_to(px, py) / diagonal).min(1.0) * weight) as f32;
    }
    let hint = scene.label.map(|l| l.hint).unwrap_or(RoleHint::None);
    score += match elem.role {
        r if clickable(r) => 0.06,
        "text" | "image" | "custom" | "element" => 0.0,
        _ => -0.08,
    };
    score += match (hint, elem.role) {
        (RoleHint::Button, "button" | "splitbutton")
        | (RoleHint::Tab, "tab")
        | (RoleHint::Menu, "menuitem" | "menu")
        | (RoleHint::Link, "link")
        | (RoleHint::Icon, "button" | "image") => 0.05,
        _ => 0.0,
    };
    if scene.editable || hint == RoleHint::Field {
        score += if elem.editable { 0.2 } else { -0.03 };
    }
    let share = rect.area() as f32 / (m.width as f32 * m.height as f32).max(1.0);
    score -= (share * 0.6).min(0.15);
    if !elem.enabled {
        score -= 0.15;
    }
    if rect.intersect(&m.rect()).is_none() {
        score -= 0.3;
    }
    if elem.source == Source::Uia {
        score += 0.03;
    }
    score
}

fn make_hit(scene: &Scene, elem: &Elem, rect: Rect, name: Option<String>, score: f32) -> Hit {
    let (x, y) = click_point(&rect, elem.role, scene.point);
    Hit {
        x,
        y,
        name: name.unwrap_or_else(|| elem.name.clone()),
        role: elem.role.to_string(),
        source: elem.source,
        rect: Some(rect),
        editable: elem.editable,
        score,
        automation_id: elem.automation_id.clone(),
    }
}

fn same_spot(a: &Rect, b: &Rect) -> bool {
    let (acx, acy) = a.center();
    let (bcx, bcy) = b.center();
    a.contains(bcx, bcy) || b.contains(acx, acy)
}

/// Best labelled match over everything collected so far, with its raw text score.
/// Excludes disabled, offscreen and off-monitor controls before scoring, and requires both
/// a minimum combined confidence and margin over distinct competing candidates.
fn pick(scene: &Scene, elems: &[Elem]) -> Option<(Hit, f32)> {
    let label = scene.label?;
    let screen = scene.monitor.rect();
    let mut ranked: Vec<(Hit, f32, f32, Rect)> = Vec::new();
    for elem in elems {
        if elem.name.is_empty() || !elem.enabled || elem.offscreen || elem.rect.intersect(&screen).is_none() {
            continue;
        }
        let (text, rect, phrase) = text_match(label, elem);
        if text < ACCEPT || too_far(scene, text, &rect) {
            continue;
        }
        let total = total_score(scene, elem, text, &rect);
        if total < MIN_CONFIDENCE {
            continue;
        }
        ranked.push((make_hit(scene, elem, rect, phrase, total), text, total, rect));
    }
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2));
    let (best_hit, best_text, best_total, best_rect) = ranked.first()?.clone();
    if let Some((_, _, runner_total, runner_rect)) =
        ranked.iter().skip(1).find(|(_, _, _, rect)| !same_spot(&best_rect, rect))
        && best_total - *runner_total < MIN_MARGIN
    {
        let disambiguated_by_point = if let Some((px, py)) = scene.point {
            best_text >= 0.85
                && runner_rect.distance_to(px, py) - best_rect.distance_to(px, py)
                    >= 4.0 * scene.monitor.scale.max(1.0)
        } else {
            false
        };
        if !disambiguated_by_point {
            return None;
        }
    }
    Some((best_hit, best_text))
}

/// Names of clickable non-editable UIA ancestors containing the point, so nested images/labels cannot mask risky buttons
/// without letting editable inputs trigger false confirmation prompts.
fn ancestor_names(chain: &[Elem], point: Option<(i32, i32)>) -> Vec<String> {
    let Some((px, py)) = point else { return Vec::new() };
    chain
        .iter()
        .filter(|e| clickable(e.role) && !e.editable && !e.name.trim().is_empty() && e.rect.contains(px, py))
        .map(|e| e.name.clone())
        .collect()
}

/// The element under the point when it is something one would click.
fn under_point(scene: &Scene, chain: &[Elem]) -> Option<Hit> {
    let (px, py) = scene.point?;
    let screen = scene.monitor.rect();
    let limit = screen.area() / 5;
    chain
        .iter()
        .take(3)
        .find(|e| {
            e.enabled
                && !e.offscreen
                && e.rect.intersect(&screen).is_some()
                && (clickable(e.role) || (e.role == "image" && !e.name.is_empty()))
                && e.rect.contains(px, py)
                && e.rect.area() < limit
        })
        .map(|e| make_hit(scene, e, e.rect, None, 0.3))
}

fn near_point(scene: &Scene, hit: &Hit) -> bool {
    match (scene.point, hit.rect) {
        (Some((px, py)), Some(rect)) => rect.distance_to(px, py) <= 200.0 * scene.monitor.scale.max(1.0),
        _ => true,
    }
}

fn raw_point(point: (i32, i32)) -> Hit {
    Hit {
        x: point.0,
        y: point.1,
        name: String::new(),
        role: "point".into(),
        source: Source::Point,
        rect: None,
        editable: false,
        score: 0.0,
        automation_id: String::new(),
    }
}

/// The eight visible names closest to what was asked.
fn closest_names(scene: &Scene, elems: &[Elem]) -> Vec<String> {
    let mut scored: Vec<(f32, String, &str)> = Vec::new();
    for elem in elems {
        let norm = normalize(&elem.name);
        if norm.is_empty() || elem.name.chars().count() > 60 || scored.iter().any(|(_, n, _)| *n == norm) {
            continue;
        }
        let mut score = scene.label.map(|l| text_match(l, elem).0).unwrap_or(0.0);
        if clickable(elem.role) {
            score += 0.05;
        }
        if let Some((px, py)) = scene.point {
            score -= (elem.rect.distance_to(px, py) / 4000.0).min(0.2) as f32;
        }
        scored.push((score, norm, elem.name.as_str()));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().take(8).map(|(_, _, name)| name.to_string()).collect()
}

fn uia_job(query: Query, deadline: Instant, cancel: Arc<AtomicBool>, tx: Sender<Msg>) {
    let stale = || cancel.load(Ordering::Relaxed) || Instant::now() >= deadline;
    let done = uia::with(|ctx| {
        ctx.set_timeouts(remaining(deadline).as_millis() as u32);
        if let Some((x, y)) = query.point {
            let (chain, complete) = ctx.at_point(x, y);
            let _ = tx.send(Msg::AtPoint(chain, complete));
        }
        let Some(raw) = query.label.as_deref().filter(|l| !l.trim().is_empty()) else { return };
        let windows = win::search_windows(query.point);
        let mut named = 0usize;
        if let Some(key) = Label::search_key(raw) {
            for w in &windows {
                if stale() {
                    return;
                }
                let found = ctx.find_named(w.hwnd, &key);
                named += found.len();
                let _ = tx.send(Msg::Found(found));
            }
        }
        let _ = tx.send(Msg::UiaNamed);
        // A name found is usually enough: leave the caller a moment to cancel the full scan below.
        for _ in 0..if named > 0 { 4 } else { 0 } {
            if stale() {
                return;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        for (i, w) in windows.iter().enumerate() {
            if stale() {
                return;
            }
            let mut found = ctx.find_all(w.hwnd, false);
            // Chromium and Electron build their tree only after the first client connects.
            if i == 0 && named == 0 && found.len() < 4 && remaining(deadline) > Duration::from_millis(160) {
                std::thread::sleep(Duration::from_millis(90));
                found = ctx.find_all(w.hwnd, false);
            }
            let _ = tx.send(Msg::Found(found));
        }
    });
    if done.is_none() {
        let _ = tx.send(Msg::UiaNamed);
    }
    let _ = tx.send(Msg::UiaDone);
}

fn target_rect(point: Option<(i32, i32)>, monitor: &Monitor) -> Rect {
    let tops = win::top_windows();
    let fg = win::foreground_hwnd();
    let window = match point {
        Some((x, y)) => tops.iter().find(|w| w.rect.contains(x, y)),
        None => tops.iter().find(|w| w.hwnd == fg),
    };
    window.and_then(|w| w.rect.intersect(&monitor.rect())).unwrap_or(monitor.rect())
}

fn crop_bgra(src: &[u8], area: Rect, sub: Rect) -> Option<Vec<u8>> {
    if sub.x < area.x || sub.y < area.y || sub.right() > area.right() || sub.bottom() > area.bottom() {
        return None;
    }
    let src_stride = area.width as usize * 4;
    let dst_stride = sub.width as usize * 4;
    let ox = (sub.x - area.x) as usize * 4;
    let oy = (sub.y - area.y) as usize;
    let mut out = Vec::with_capacity(dst_stride * sub.height as usize);
    for row in 0..sub.height as usize {
        let start = (oy + row) * src_stride + ox;
        out.extend_from_slice(src.get(start..start + dst_stride)?);
    }
    Some(out)
}

fn ocr_job(point: Option<(i32, i32)>, monitor: Monitor, deadline: Instant, cancel: Arc<AtomicBool>, tx: Sender<Msg>) {
    if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
        let _ = tx.send(Msg::OcrDone);
        return;
    }
    win::dpi_aware();
    let area = target_rect(point, &monitor);
    let zoom = if monitor.scale < 1.4 { 1.5 } else { 1.0 };
    let near = point.and_then(|(px, py)| Rect::new(px - 480, py - 270, 960, 540).intersect(&area));
    let need_both = near.is_some_and(|n| n != area);
    if need_both
        && let Some(near) = near
        && let Ok(full_bgra) = grab_bgra(area)
    {
        if let Some(near_bgra) = crop_bgra(&full_bgra, area, near) {
            let found =
                ocr::recognize_with_pixels(near, Some((&near_bgra, near.width, near.height)), zoom, deadline, &cancel);
            let _ = tx.send(Msg::Found(found));
        }
        if !cancel.load(Ordering::Relaxed) && remaining(deadline) > Duration::from_millis(90) {
            let full_zoom = if area.area() < 700_000 { zoom } else { 1.0 };
            let found = ocr::recognize_with_pixels(
                area,
                Some((&full_bgra, area.width, area.height)),
                full_zoom,
                deadline,
                &cancel,
            );
            let _ = tx.send(Msg::Found(found));
        }
        let _ = tx.send(Msg::OcrDone);
        return;
    }
    let mut full = true;
    if let Some(near) = near {
        full = near != area;
        let _ = tx.send(Msg::Found(ocr::recognize(near, zoom, deadline, &cancel)));
    }
    if full && !cancel.load(Ordering::Relaxed) && remaining(deadline) > Duration::from_millis(90) {
        let full_zoom = if area.area() < 700_000 { zoom } else { 1.0 };
        let _ = tx.send(Msg::Found(ocr::recognize(area, full_zoom, deadline, &cancel)));
    }
    let _ = tx.send(Msg::OcrDone);
}

fn verify_resolved_point(
    hit: &Hit,
    current_chain: &[Elem],
    current_checked: bool,
    current_point: Option<(i32, i32)>,
    deadline: Instant,
) -> (Vec<String>, bool) {
    if current_point == Some((hit.x, hit.y)) && current_checked {
        return (ancestor_names(current_chain, current_point), true);
    }
    let wait = remaining(deadline);
    if wait.is_zero() {
        return (Vec::new(), false);
    }
    let (x, y) = (hit.x, hit.y);
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let result = uia::with(|ctx| {
            ctx.set_timeouts(remaining(deadline).as_millis().clamp(1, 2000) as u32);
            ctx.at_point(x, y)
        })
        .unwrap_or_else(|| (Vec::new(), false));
        let _ = tx.send(result);
    }) {
        return (Vec::new(), false);
    }
    let wait = remaining(deadline);
    if wait.is_zero() {
        return (Vec::new(), false);
    }
    match rx.recv_timeout(wait) {
        Ok((chain, complete)) => (ancestor_names(&chain, Some((x, y))), complete),
        Err(_) => (Vec::new(), false),
    }
}

/// Finds the pixel for a label and/or a rough point. Never takes longer than `budget`.
pub fn resolve(query: &Query, budget: Duration) -> Resolution {
    let now = Instant::now();
    // Single absolute deadline with verification time reserved inside it (no post-deadline overrun).
    let margin = (budget / 16).clamp(Duration::from_millis(10), Duration::from_millis(40)).min(budget);
    let deadline = now + budget.saturating_sub(margin);
    let verify_reserve = (budget / 5)
        .clamp(Duration::from_millis(60), Duration::from_millis(220))
        .min(budget / 3);
    let search_deadline = deadline.checked_sub(verify_reserve).unwrap_or(now).max(now);
    let has_label = query.label.as_deref().is_some_and(|s| !s.trim().is_empty());
    let label = query.label.as_deref().map(Label::parse).filter(|l| !l.is_empty());
    if !has_label && query.point.is_none() {
        return Resolution::default();
    }
    let monitor = match query.point {
        Some((x, y)) => monitor_for(&Rect::new(x, y, 1, 1)),
        None => active_monitor(),
    };
    let scene = Scene { label: label.as_ref(), point: query.point, editable: query.editable, monitor: &monitor };
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel::<Msg>();
    let mut uia_done = false;
    let mut uia_named = false;
    {
        let (q, c, t) = (query.clone(), cancel.clone(), tx.clone());
        if !UIA_POOL.submit(move || uia_job(q, search_deadline, c, t)) {
            uia_named = true;
            uia_done = true;
        }
    }
    let ocr_needed = label.is_some();
    let mut ocr_tx = ocr_needed.then(|| tx.clone());
    let mut ocr_launched = false;
    let mut ocr_done = !ocr_needed;
    let ocr_start_at = now + OCR_DELAY;
    drop(tx);

    let mut chain: Vec<Elem> = Vec::new();
    let mut elems: Vec<Elem> = Vec::new();
    let mut at_point_checked = false;
    let mut early: Option<Hit> = None;
    while !(uia_done && ocr_done) {
        if ocr_needed && !ocr_launched && (uia_done || Instant::now() >= ocr_start_at) {
            ocr_launched = true;
            if let Some(t) = ocr_tx.take()
                && remaining(search_deadline) > Duration::from_millis(30)
            {
                let (c, m, p) = (cancel.clone(), monitor.clone(), query.point);
                if !OCR_POOL.submit(move || ocr_job(p, m, search_deadline, c, t)) {
                    ocr_done = true;
                }
            } else {
                ocr_done = true;
            }
            if uia_done && ocr_done {
                break;
            }
        }
        let wait = if ocr_needed && !ocr_launched {
            remaining(search_deadline).min(ocr_start_at.saturating_duration_since(Instant::now()))
        } else {
            remaining(search_deadline)
        };
        let msg = match rx.recv_timeout(wait) {
            Ok(msg) => msg,
            Err(RecvTimeoutError::Timeout) => {
                if ocr_needed && !ocr_launched && Instant::now() < search_deadline {
                    continue;
                }
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match msg {
            Msg::AtPoint(found, complete) => {
                at_point_checked = complete;
                chain = found;
                if label.is_none() {
                    break;
                }
                // Fast path: the model pointed at an element that carries the label.
                if let Some((hit, text)) = pick(&scene, &chain)
                    && text >= 0.9
                {
                    early = Some(hit);
                    break;
                }
                continue;
            }
            Msg::Found(found) => elems.extend(found),
            Msg::UiaNamed => uia_named = true,
            Msg::UiaDone => {
                uia_named = true;
                uia_done = true;
            }
            Msg::OcrDone => ocr_done = true,
        }
        // A sure match, once every window was asked for that name, needs no more waiting.
        if uia_named
            && let Some((hit, text)) = pick(&scene, &elems)
            && text >= 0.9
        {
            early = Some(hit);
            break;
        }
        // Every window was listed and one element fits well near the point: OCR adds nothing.
        if uia_done
            && !ocr_done
            && let Some((hit, text)) = pick(&scene, &elems)
            && hit.source == Source::Uia
            && text >= 0.75
            && near_point(&scene, &hit)
        {
            early = Some(hit);
            break;
        }
    }
    drop(ocr_tx);
    cancel.store(true, Ordering::Relaxed);
    if let Some(hit) = early {
        let (ancestors, checked) = verify_resolved_point(&hit, &chain, at_point_checked, scene.point, deadline);
        return Resolution { hit: Some(hit), candidates: Vec::new(), at_point_checked: checked, ancestor_names: ancestors };
    }
    elems.extend(chain.iter().cloned());
    if let Some((hit, _)) = pick(&scene, &elems) {
        let (ancestors, checked) = verify_resolved_point(&hit, &chain, at_point_checked, scene.point, deadline);
        return Resolution { hit: Some(hit), candidates: Vec::new(), at_point_checked: checked, ancestor_names: ancestors };
    }
    let ancestors = ancestor_names(&chain, scene.point);
    if has_label {
        return Resolution { hit: None, candidates: closest_names(&scene, &elems), at_point_checked, ancestor_names: ancestors };
    }
    Resolution {
        hit: under_point(&scene, &chain).or(query.point.map(raw_point)),
        candidates: Vec::new(),
        at_point_checked,
        ancestor_names: ancestors,
    }
}

fn to_item(elem: &Elem, monitor: &Monitor) -> ScreenItem {
    let (cx, cy) = elem.rect.center();
    let (x, y) = monitor.to_normalized(cx, cy);
    ScreenItem {
        name: elem.name.clone(),
        role: elem.role.to_string(),
        x,
        y,
        rect: elem.rect,
        editable: elem.editable,
        value: if elem.password { None } else { elem.value.clone() },
        automation_id: elem.automation_id.clone(),
        enabled: elem.enabled,
        can_invoke: elem.can_invoke,
    }
}

/// Interactive UIA elements plus OCR lines they do not cover, in reading order.
pub(crate) fn compose_screen(uia: &[Elem], ocr: &[Elem], monitor: &Monitor, max_items: usize) -> Vec<ScreenItem> {
    let screen = monitor.rect();
    let mut kept: Vec<(&Elem, String, u8)> = Vec::new();
    for e in uia {
        let Some(visible) = e.rect.intersect(&screen) else { continue };
        if e.offscreen
            || !(clickable(e.role) || e.editable)
            || e.rect.width < 4
            || e.rect.height < 4
            || visible.width < 4
            || visible.height < 4
        {
            continue;
        }
        let norm = normalize(&e.name);
        let label = if norm.is_empty() && e.editable { normalize(e.role) } else { norm };
        if label.is_empty() {
            continue;
        }
        let (cx, cy) = e.rect.center();
        if kept.iter().any(|(k, n, _)| *n == label && k.rect.contains(cx, cy)) {
            continue;
        }
        kept.push((e, label, 2));
    }
    let named: Vec<(Rect, String)> = uia.iter().map(|e| (e.rect, normalize(&e.name))).filter(|(_, n)| !n.is_empty()).collect();
    for line in ocr {
        let norm = normalize(&line.name);
        let Some(visible) = line.rect.intersect(&screen) else { continue };
        if norm.len() < 2
            || line.rect.width < 4
            || line.rect.height < 4
            || visible.width < 4
            || visible.height < 4
        {
            continue;
        }
        let (cx, cy) = line.rect.center();
        let covered = named.iter().any(|(r, n)| r.contains(cx, cy) && r.area() < line.rect.area() * 12 && (n.contains(&norm) || norm.contains(n.as_str())))
            || kept.iter().any(|(k, n, _)| *n == norm && k.rect.distance_to(cx, cy) < 8.0);
        if !covered {
            kept.push((line, norm, 1));
        }
    }
    if kept.len() > max_items {
        kept.sort_by_key(|(e, _, rank)| (std::cmp::Reverse(*rank), !e.enabled));
        kept.truncate(max_items);
    }
    // Reading order: rows of ~24 px, then left to right.
    kept.sort_by_key(|(e, _, _)| ((e.rect.center().1 - screen.y) / 24, e.rect.x));
    kept.into_iter()
        .map(|(e, _, _)| {
            let visible = e.rect.intersect(&screen).expect("kept screen item intersects monitor");
            let mut item = to_item(e, monitor);
            item.rect = visible;
            (item.x, item.y) = monitor.to_normalized(visible.center().0, visible.center().1);
            if item.name.trim().is_empty() {
                item.name = e.role.to_string();
            }
            item
        })
        .collect()
}

/// Controls a spoken label can click. A label used twice could mean either one, and the cut to `max_items` must not
/// hide that.
pub(crate) fn unique_controls(mut uia: Vec<Elem>, monitor: &Monitor, max_items: usize) -> Vec<ScreenItem> {
    // A field without a name is listed under its role, and would make an "Edit" button look used twice.
    uia.retain(|e| !normalize(&e.name).is_empty());
    let mut uses: HashMap<String, u32> = HashMap::new();
    for item in compose_screen(&uia, &[], monitor, usize::MAX) {
        *uses.entry(normalize(&item.name)).or_default() += 1;
    }
    uia.retain(|e| uses.get(&normalize(&e.name)) == Some(&1));
    compose_screen(&uia, &[], monitor, max_items)
}

/// What is on the given monitor, compact enough to hand to a language model.
pub fn read_screen_on(monitor: &Monitor, max_items: usize, budget: Duration) -> Vec<ScreenItem> {
    let deadline = Instant::now() + budget.saturating_sub(Duration::from_millis(3));
    let monitor = monitor.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel::<(Source, Option<Vec<Elem>>)>();
    let mut open = 0;
    {
        let (c, t) = (cancel.clone(), tx.clone());
        if UIA_POOL.submit(move || {
            uia::with(|ctx| {
                ctx.set_timeouts(remaining(deadline).as_millis() as u32);
                for w in win::search_windows(None).iter().filter(|w| w.class != "Progman") {
                    if c.load(Ordering::Relaxed) || Instant::now() >= deadline {
                        break;
                    }
                    let _ = t.send((Source::Uia, Some(ctx.find_all(w.hwnd, true))));
                }
            });
            let _ = t.send((Source::Uia, None));
        }) {
            open += 1;
        }
    }
    {
        let (c, t, m) = (cancel.clone(), tx.clone(), monitor.clone());
        if OCR_POOL.submit(move || {
            win::dpi_aware();
            let area = target_rect(None, &m);
            let _ = t.send((Source::Ocr, Some(ocr::recognize(area, 1.0, deadline, &c))));
            let _ = t.send((Source::Ocr, None));
        }) {
            open += 1;
        }
    }
    drop(tx);
    let (mut uia_elems, mut ocr_lines) = (Vec::new(), Vec::new());
    while open > 0 {
        match rx.recv_timeout(remaining(deadline)) {
            Ok((Source::Uia, Some(found))) => uia_elems.extend(found),
            Ok((_, Some(found))) => ocr_lines.extend(found),
            Ok((_, None)) => open -= 1,
            Err(_) => break,
        }
    }
    cancel.store(true, Ordering::Relaxed);
    compose_screen(&uia_elems, &ocr_lines, &monitor, max_items)
}

/// What is on the active monitor, compact enough to hand to a language model.
pub fn read_screen(max_items: usize, budget: Duration) -> Vec<ScreenItem> {
    read_screen_on(&active_monitor(), max_items, budget)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FocusedLookupError;

/// Strict focused-element lookup: returns an error if UIA times out or omits name/control-type metadata.
pub fn focused_checked() -> Result<Option<ScreenItem>, FocusedLookupError> {
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let found = uia::with(|ctx| {
            ctx.set_timeouts(400);
            ctx.focused_strict().map_err(|_| FocusedLookupError)
        })
        .unwrap_or(Err(FocusedLookupError));
        let _ = tx.send(found);
    }) {
        return Err(FocusedLookupError);
    }
    let maybe_elem = rx
        .recv_timeout(Duration::from_millis(450))
        .map_err(|_| FocusedLookupError)??;
    Ok(maybe_elem.map(|elem| {
        let monitor = monitor_for(&elem.rect);
        to_item(&elem, &monitor)
    }))
}

/// The element with keyboard focus. `value` is never returned for password fields.
pub fn focused() -> Option<ScreenItem> {
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let found = uia::with(|ctx| {
            ctx.set_timeouts(400);
            ctx.focused()
        })
        .flatten();
        let _ = tx.send(found);
    }) {
        return None;
    }
    let elem = rx.recv_timeout(Duration::from_millis(450)).ok().flatten()?;
    let monitor = monitor_for(&elem.rect);
    let mut item = to_item(&elem, &monitor);
    if item.name.is_empty() {
        item.name = elem.role.to_string();
    }
    Some(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> Monitor {
        Monitor { index: 0, x: 0, y: 0, width: 2560, height: 1080, scale: 1.0, primary: true }
    }

    fn el(name: &str, role: &'static str, x: i32, y: i32, w: u32, h: u32) -> Elem {
        Elem {
            name: name.into(),
            automation_id: String::new(),
            role,
            rect: Rect::new(x, y, w, h),
            source: Source::Uia,
            enabled: true,
            offscreen: false,
            editable: matches!(role, "edit" | "combobox"),
            password: false,
            can_invoke: false,
            can_toggle: false,
            can_scroll: false,
            can_value: false,
            toggle_state: None,
            scroll_v_percent: None,
            value: None,
            words: Vec::new(),
        }
    }

    fn ocr_line(words: &[(&str, i32)], y: i32) -> Elem {
        let words: Vec<(String, Rect)> = words.iter().map(|(t, x)| (t.to_string(), Rect::new(*x, y, t.len() as u32 * 9, 18))).collect();
        let rect = words.iter().skip(1).fold(words[0].1, |a, (_, r)| a.union(r));
        Elem {
            name: words.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" "),
            automation_id: String::new(),
            role: "text",
            rect,
            source: Source::Ocr,
            enabled: true,
            offscreen: false,
            editable: false,
            password: false,
            can_invoke: false,
            can_toggle: false,
            can_scroll: false,
            can_value: false,
            toggle_state: None,
            scroll_v_percent: None,
            value: None,
            words,
        }
    }

    fn find(label: &str, point: Option<(i32, i32)>, editable: bool, elems: &[Elem]) -> Option<Hit> {
        let m = monitor();
        let label = Label::parse(label);
        let scene = Scene { label: Some(&label), point, editable, monitor: &m };
        pick(&scene, elems).map(|(hit, _)| hit)
    }

    #[test]
    fn point_decides_between_equal_labels() {
        let elems: Vec<Elem> = (0..12).map(|i| el("Instalar", "button", 300, 100 + i * 80, 120, 32)).collect();
        for i in [0, 5, 11] {
            let target = 100 + i * 80 + 16;
            // The model is off by 30 px vertically and 150 px horizontally.
            let hit = find("instalar", Some((510, target + 30)), false, &elems).unwrap();
            assert_eq!((hit.x, hit.y), (360, target), "row {i}");
        }
    }

    #[test]
    fn exact_label_beats_a_closer_partial_one() {
        let elems = [el("Biblioteca de jogos antigos", "link", 100, 100, 240, 24), el("Biblioteca", "tab", 900, 40, 110, 30)];
        let hit = find("Biblioteca", Some((150, 110)), false, &elems).unwrap();
        assert_eq!(hit.name, "Biblioteca");
        assert_eq!((hit.x, hit.y), (955, 55));
    }

    #[test]
    fn accents_case_and_plural_are_ignored() {
        let elems = [el("Configurações", "button", 10, 10, 100, 30), el("Comunidade", "tab", 200, 10, 100, 30)];
        assert_eq!(find("configuracoes", None, false, &elems).unwrap().name, "Configurações");
        assert_eq!(find("CONFIGURAÇÃO", None, false, &elems).unwrap().name, "Configurações");
        assert!(find("Loja", None, false, &elems).is_none());
    }

    #[test]
    fn descriptions_resolve_to_the_right_role() {
        let elems = [
            el("Pesquisar", "text", 100, 10, 80, 20),
            el("Pesquisar", "edit", 200, 10, 300, 30),
            el("Enviar", "button", 600, 10, 80, 30),
            el("Enviar comentários", "link", 600, 300, 160, 20),
        ];
        assert_eq!(find("campo de pesquisa", None, false, &elems).unwrap().role, "edit");
        assert_eq!(find("Pesquisar", None, true, &elems).unwrap().role, "edit");
        assert_eq!(find("botão enviar", None, false, &elems).unwrap().role, "button");
        assert_eq!(find("ícone de lupa", None, false, &elems).unwrap().name, "Pesquisar");
    }

    #[test]
    fn clickable_small_and_enabled_win() {
        let mut disabled = el("Salvar", "button", 100, 100, 80, 30);
        disabled.enabled = false;
        let elems = [el("Salvar", "pane", 0, 0, 2000, 900), disabled, el("Salvar", "button", 400, 100, 80, 30)];
        let hit = find("salvar", None, false, &elems).unwrap();
        assert_eq!((hit.x, hit.y), (440, 115));
    }

    #[test]
    fn ocr_phrase_inside_a_line_is_located() {
        let line = ocr_line(&[("LOJA", 100), ("BIBLIOTECA", 180), ("COMUNIDADE", 320)], 40);
        let hit = find("Biblioteca", Some((150, 50)), false, &[line]).unwrap();
        assert_eq!(hit.source, Source::Ocr);
        assert_eq!(hit.rect.unwrap(), Rect::new(180, 40, 90, 18));
        assert_eq!((hit.x, hit.y), (225, 49));
    }

    #[test]
    fn loose_match_far_from_the_point_is_refused() {
        // "Nova" is only part of the label and sits at the other side of the screen.
        let far = [el("Nova", "button", 2300, 900, 60, 30)];
        assert!(find("Nova guia anônima", Some((200, 100)), false, &far).is_none());
        // The same loose match next to the point is taken, and so is one with no point at all.
        let near = [el("Nova", "button", 260, 90, 60, 30)];
        assert!(find("Nova guia anônima", Some((200, 100)), false, &near).is_some());
        assert!(find("Nova guia anônima", None, false, &far).is_some());
        // An exact name is still found anywhere.
        let exact = [el("Nova guia anônima", "button", 2300, 900, 160, 30)];
        assert!(find("nova guia anonima", Some((200, 100)), false, &exact).is_some());
    }

    #[test]
    fn partial_label_prefers_the_element_at_the_point() {
        let elems = [
            el("Abrir o arquivo de configuração do sistema agora", "button", 1900, 800, 300, 30),
            el("Abrir o arquivo de configuracao", "listitem", 100, 100, 260, 24),
        ];
        let hit = find("Abrir o arquivo", Some((240, 140)), false, &elems).unwrap();
        assert_eq!(hit.role, "listitem");
    }

    #[test]
    fn english_labels_find_portuguese_elements() {
        let elems = [el("Arquivo", "menuitem", 10, 0, 60, 24), el("Editar", "menuitem", 80, 0, 60, 24), el("Configurações", "button", 400, 0, 40, 40)];
        assert_eq!(find("File menu", Some((30, 30)), false, &elems).unwrap().name, "Arquivo");
        assert_eq!(find("Edit", Some((100, 30)), false, &elems).unwrap().name, "Editar");
        assert_eq!(find("Settings button", Some((430, 50)), false, &elems).unwrap().name, "Configurações");
    }

    #[test]
    fn uia_wins_over_the_same_ocr_text() {
        let elems = [ocr_line(&[("Entrar", 100)], 100), el("Entrar", "button", 90, 92, 80, 34)];
        assert_eq!(find("entrar", Some((120, 105)), false, &elems).unwrap().source, Source::Uia);
    }

    #[test]
    fn click_point_uses_the_model_point_in_wide_rows() {
        let row = Rect::new(0, 100, 1800, 40);
        assert_eq!(click_point(&row, "listitem", Some((300, 110))), (300, 120));
        assert_eq!(click_point(&row, "listitem", Some((300, 500))), (900, 120));
        assert_eq!(click_point(&row, "listitem", None), (900, 120));
        let area = Rect::new(100, 100, 1000, 600);
        assert_eq!(click_point(&area, "edit", Some((150, 650))), (150, 650));
        assert_eq!(click_point(&area, "edit", Some((101, 101))), (105, 105));
        let button = Rect::new(10, 10, 80, 30);
        assert_eq!(click_point(&button, "button", Some((12, 12))), (50, 25));
    }

    #[test]
    fn coordinate_fallbacks_without_a_match() {
        let m = monitor();
        let scene = Scene { label: None, point: Some((120, 105)), editable: false, monitor: &m };
        let chain = [el("", "text", 110, 100, 20, 10), el("Entrar", "button", 90, 92, 80, 34), el("", "pane", 0, 0, 2560, 1080)];
        let hit = under_point(&scene, &chain).unwrap();
        assert_eq!((hit.source, hit.x, hit.y), (Source::Uia, 130, 109));
        let names = ancestor_names(&chain, scene.point);
        assert!(names.contains(&"Entrar".to_string()));
        assert!(under_point(&scene, &chain[2..]).is_none());
        let names: Vec<Elem> = (0..20).map(|i| el(&format!("Item {i}"), "button", i * 50, 0, 40, 20)).collect();
        let listed = closest_names(&scene, &names);
        assert_eq!(listed.len(), 8);
        assert_eq!(listed[0], "Item 2");
    }

    #[test]
    fn screen_list_is_ordered_deduplicated_and_normalized() {
        let m = monitor();
        let uia = [
            el("Enviar", "button", 1280, 540, 100, 40),
            el("Loja", "tab", 100, 10, 60, 30),
            el("Loja", "text", 110, 15, 40, 20),
            el("", "button", 5, 5, 20, 20),
            el("Busca", "edit", 400, 10, 300, 30),
        ];
        let ocr = [ocr_line(&[("Loja", 112)], 16), ocr_line(&[("Promoções", 300), ("da", 400), ("semana", 430)], 300)];
        let items = compose_screen(&uia, &ocr, &m, 50);
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Loja", "Busca", "Promoções da semana", "Enviar"]);
        assert_eq!((items[3].x, items[3].y), (520, 519));
        assert!(items[1].editable);
        assert_eq!(compose_screen(&uia, &ocr, &m, 2).len(), 2);
    }

    #[test]
    fn a_label_used_twice_is_left_out_even_when_the_list_is_cut() {
        let names = |max_items| {
            let elems = vec![
                el("Fechar", "button", 0, 0, 40, 40),
                el("Salvar", "button", 100, 0, 40, 40),
                el("Abrir", "link", 200, 0, 90, 40),
                el("Abrir", "button", 205, 5, 80, 30),
                el("fechar", "button", 400, 0, 40, 40),
                el("Edit", "button", 500, 0, 40, 40),
                el("", "edit", 600, 0, 300, 40),
            ];
            unique_controls(elems, &monitor(), max_items).into_iter().map(|i| i.name).collect::<Vec<_>>()
        };
        assert_eq!(names(80), ["Salvar", "Abrir", "Edit"]);
        assert_eq!(names(1), ["Salvar"]);
    }
}
