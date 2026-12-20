#![cfg(target_os = "linux")]

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_lowfly");

/// Both session environment names travel with the printed command. LowFly's
/// name takes precedence, and the legacy name still works. An explicit flag wins.
#[test]
fn printed_mcp_config_keeps_a_session_chosen_through_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let print = |name: &str, value: &str, args: &[&str]| {
        Command::new(BIN)
            .args(["mcp", "--print-config"])
            .args(args)
            .env("HOME", dir.path())
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("LOWFLY_SESSION")
            .env_remove("DESKDIVE_SESSION")
            .env(name, value)
            .output()
            .unwrap()
    };
    let command = |output: &std::process::Output| -> Vec<String> {
        let config: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        serde_json::from_value(config["mcp"]["servers"]["lowfly"]["command"].clone()).unwrap()
    };
    let output = print("DESKDIVE_SESSION", "WL", &[]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(command(&output)[1..], ["mcp", "--session", "wayland"]);

    let mut primary = Command::new(BIN);
    let output = primary
        .args(["mcp", "--print-config"])
        .env("HOME", dir.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("LOWFLY_SESSION", "wayland")
        .env("DESKDIVE_SESSION", "x11")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(command(&output)[1..], ["mcp", "--session", "wayland"]);

    let output = print("DESKDIVE_SESSION", "wayland", &["--session", "x11"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(command(&output)[1..], ["mcp", "--session", "x11"]);

    // Printing config still works when the environment names no valid session.
    let output = print("DESKDIVE_SESSION", "not-a-session", &[]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(command(&output)[1..], ["mcp"]);
}
