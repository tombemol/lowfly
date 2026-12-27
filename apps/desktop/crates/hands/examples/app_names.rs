//! Prints what each spoken app name would open on this PC. Read-only: it never launches or focuses anything.
//!
//! `cargo run --example app_names` checks the built-in list; `cargo run --example app_names -- zap, crome` checks yours.

use lowfly_hands::apps;

/// What a Brazilian says, and what speech recognition makes of it.
const NAMES: &[&str] = &[
    "bloco de notas",
    "bloco de nota",
    "explorador de arquivos",
    "esplorador de arquivos",
    "minhas pastas",
    "meus arquivos",
    "configurações",
    "configuração",
    "calculadora",
    "calculadoura",
    "navegador",
    "internet",
    "chrome",
    "crome",
    "google",
    "opera",
    "ópera gx",
    "whatsapp",
    "whats up",
    "zap",
    "discord",
    "discorde",
    "spotify",
    "spotifai",
    "word",
    "excel",
    "excell",
    "painel de controle",
    "gerenciador de tarefas",
    "gerenciador de tarefa",
    "câmera",
    "camara",
    "loja",
    "steam",
    "estim",
    "epic",
    "epic games",
    "minecraft",
    "maincraft",
    "mine craft",
    "vs code",
    "vscode",
    "visual studio code",
    "terminal",
    "paint",
    "ferramenta de captura",
    "captura de tela",
    "o aplicativo que não existe",
    "blender",
];

fn main() {
    let said: Vec<String> = std::env::args().skip(1).collect();
    let said = said.join(" ");
    let names: Vec<&str> = if said.trim().is_empty() { NAMES.to_vec() } else { said.split(',').map(str::trim).collect() };
    println!("{} apps on this PC; default browser: {:?}\n", apps::list().len(), apps::default_browser());
    let mut missing = 0;
    for name in names {
        match apps::find(name) {
            Ok(app) => println!("{name:<28} -> {:<36} {}", app.name, app.id),
            Err(error) => {
                missing += 1;
                println!("{name:<28} -- {error}");
            }
        }
    }
    println!("\n{missing} without a match");
}
