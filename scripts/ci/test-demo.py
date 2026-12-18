"""Offline end-to-end check for the pinned Freefall fake Windows client."""

from __future__ import annotations

import os
import queue
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
PYTHON = Path(os.environ.get("TENET_PYTHON", ROOT / ".venv" / "Scripts" / "python.exe"))
CLIENT = Path(
    os.environ.get(
        "TENET_FREEFALL_CLIENT",
        ROOT / "vendor" / "freefall" / "clients" / "target" / "debug" / "freefall-windows.exe",
    )
)


def safe_environment(profile: Path) -> dict[str, str]:
    env = {key: os.environ[key] for key in (
        "SYSTEMROOT", "WINDIR", "TEMP", "TMP", "PROGRAMDATA", "COMSPEC", "PATH"
    ) if key in os.environ}
    env.update(
        USERPROFILE=str(profile),
        HOME=str(profile),
        APPDATA=str(profile / "AppData" / "Roaming"),
        LOCALAPPDATA=str(profile / "AppData" / "Local"),
        PYTHONNOUSERSITE="1",
        PYTHONUTF8="1",
    )
    return env


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def reader(stream, output: queue.Queue[str]) -> None:
    for line in iter(stream.readline, ""):
        output.put(line.rstrip())


def main() -> int:
    if not PYTHON.is_file():
        raise SystemExit(f"Python do venv não encontrado: {PYTHON}")
    if not CLIENT.is_file():
        raise SystemExit(f"Cliente Freefall não compilado: {CLIENT}")

    with tempfile.TemporaryDirectory(prefix="tenet-demo-test-") as temporary:
        profile = Path(temporary) / "profile"
        data = Path(temporary) / "engine-data"
        profile.mkdir()
        data.mkdir()
        (profile / "AppData" / "Roaming").mkdir(parents=True)
        (profile / "AppData" / "Local").mkdir(parents=True)
        config = Path(temporary) / "demo.toml"
        config.write_text(
            'provider = "fake:demo"\n'
            'decider = "local"\n'
            'app_notes = false\n'
            f'data_dir = "{str(data).replace(chr(92), chr(92) * 2)}"\n'
            'log_sessions = false\n',
            encoding="utf-8",
        )
        port = free_port()
        url = f"ws://127.0.0.1:{port}/v1/session"
        token = secrets.token_hex(32)
        env = safe_environment(profile)
        env["FREEFALL_OWNER_TOKEN"] = token

        engine = subprocess.Popen(
            [str(PYTHON), "-m", "freefall", "serve", "--host", "127.0.0.1", "--port", str(port),
             "--config", str(config), "--app-provider", "fake:demo", "--decider", "local",
             "--only-named-hosted"],
            cwd=ROOT,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
        )
        assert engine.stdout is not None
        lines: queue.Queue[str] = queue.Queue()
        threading.Thread(target=reader, args=(engine.stdout, lines), daemon=True).start()
        ready_line = None
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            if engine.poll() is not None:
                break
            try:
                line = lines.get(timeout=0.2)
            except queue.Empty:
                continue
            if line.startswith("brain listening on ws://127.0.0.1:"):
                ready_line = line
                break
        if ready_line is None:
            engine.kill()
            engine.wait(timeout=5)
            raise SystemExit("Motor Freefall não iniciou em 20 segundos.")

        try:
            unauthenticated_env = safe_environment(profile)
            unauthenticated = subprocess.run(
                [str(CLIENT), "--fake", "--mode", "dry-run", "--brain", url, "--text", "não enviar sem sessão"],
                env=unauthenticated_env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=10,
                check=False,
            )
            if unauthenticated.returncode == 0 or "say:" in unauthenticated.stdout:
                raise AssertionError("O motor aceitou um cliente sem a prova de proprietário.")

            client_env = safe_environment(profile)
            client_env["FREEFALL_OWNER_BRAIN"] = url
            client_env["FREEFALL_OWNER_TOKEN"] = token
            result = subprocess.run(
                [str(CLIENT), "--fake", "--mode", "dry-run", "--brain", url,
                 "--text", "Simule uma tarefa local", "--seconds", "15"],
                env=client_env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=20,
                check=False,
            )
            if result.returncode != 0:
                raise AssertionError(f"Cliente fake saiu com {result.returncode}: {result.stderr}\n{result.stdout}")
            if "brain verified: it is the brain this launch started" not in result.stdout:
                raise AssertionError("O cliente não verificou o motor local iniciado para esta sessão.")
            if "This is a dry run. I plan every click and key, and post nothing." not in result.stdout:
                raise AssertionError("O provedor Demo não concluiu a resposta roteirizada.")
            print("PASS: cliente sem token recusado antes de enviar tela.")
            print("PASS: provedor fake respondeu pela sessão autenticada.")
            print("PASS: captura e entrada usaram apenas backends fake em dry-run.")
            return 0
        finally:
            engine.terminate()
            try:
                engine.wait(timeout=5)
            except subprocess.TimeoutExpired:
                engine.kill()
                engine.wait(timeout=5)


if __name__ == "__main__":
    sys.exit(main())
