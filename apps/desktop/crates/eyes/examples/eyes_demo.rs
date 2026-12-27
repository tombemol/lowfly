//! Read-only demo: never moves the mouse, types or touches windows.
//!   eyes_demo capture <out.jpg> | find <label> [x y] | at <x> <y> | read | focused | bench

use std::time::{Duration, Instant};

use lowfly_eyes::{Query, active_monitor, capture, focused, monitors, read_screen, resolve, wait_settled};

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn show(query: &Query, budget: Duration) {
    let start = Instant::now();
    let res = resolve(query, budget);
    let took = ms(start);
    match res.hit {
        Some(hit) => println!(
            "{took:6.1} ms  {:?} -> ({}, {}) {:?} role={} name={:?} rect={:?} score={:.2}",
            query.label, hit.x, hit.y, hit.source, hit.role, hit.name, hit.rect.map(|r| (r.x, r.y, r.width, r.height)), hit.score
        ),
        None => println!("{took:6.1} ms  {:?} -> nada. candidatos: {:?}", query.label, res.candidates),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let monitor = active_monitor();
    match args.first().map(String::as_str) {
        Some("capture") => {
            let out = args.get(1).expect("uso: capture <out.jpg>");
            let start = Instant::now();
            let frame = capture(&monitor, 1280, 70).expect("captura");
            println!("{:.1} ms  {}x{}  {} bytes  hash={:016x}", ms(start), frame.width, frame.height, frame.jpeg.len(), frame.hash);
            std::fs::write(out, &frame.jpeg).expect("gravar");
        }
        Some("find") => {
            let label = args.get(1).cloned();
            let point = match (args.get(2).and_then(|v| v.parse().ok()), args.get(3).and_then(|v| v.parse().ok())) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => None,
            };
            let query = Query { label, point, editable: args.iter().any(|a| a == "--edit") };
            show(&query, Duration::from_millis(900));
            show(&query, Duration::from_millis(900));
        }
        Some("at") => {
            let point = (args[1].parse().expect("x"), args[2].parse().expect("y"));
            show(&Query { label: None, point: Some(point), editable: false }, Duration::from_millis(600));
        }
        Some("read") => {
            let start = Instant::now();
            let items = read_screen(120, Duration::from_millis(1500));
            let took = ms(start);
            for i in &items {
                println!("{:4} {:4}  {:<10} {}{}", i.x, i.y, i.role, i.name, i.value.as_ref().map(|v| format!(" = {v:?}")).unwrap_or_default());
            }
            println!("{} itens em {took:.1} ms", items.len());
        }
        Some("focused") => {
            let start = Instant::now();
            let item = focused();
            println!("{:.1} ms  {item:?}", ms(start));
        }
        Some("bench") => {
            println!("monitores: {:?}", monitors());
            let mut times: Vec<f64> = (0..30)
                .map(|_| {
                    let start = Instant::now();
                    let _ = capture(&monitor, 1280, 70).expect("captura");
                    ms(start)
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("capture 1280 q70: min {:.1}  mediana {:.1}  max {:.1} ms", times[0], times[15], times[29]);
            let start = Instant::now();
            let settled = wait_settled(&monitor, Duration::from_millis(120), Duration::from_millis(1500), &|| false);
            println!("wait_settled: {settled} em {:.1} ms", ms(start));
            let start = Instant::now();
            let n = read_screen(200, Duration::from_millis(2000)).len();
            println!("read_screen: {n} itens em {:.1} ms", ms(start));
            let start = Instant::now();
            let _ = focused();
            println!("focused: {:.1} ms", ms(start));
        }
        _ => eprintln!("uso: eyes_demo capture <out.jpg> | find <label> [x y] [--edit] | at <x> <y> | read | focused | bench"),
    }
}
