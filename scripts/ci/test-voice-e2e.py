#!/usr/bin/env python3
"""Deterministic loopback voice and desktop verification harness.

This Python 3.11+ script uses only the standard library. The self-test runs
without a LowFly build or a desktop. The optional Windows binary mode starts
loopback Whisper, OpenAI-compatible Brain, and PCM TTS fixtures, writes a
temporary v1 lowfly.toml, and runs ``doctor --probe --json`` and a text-only command
with ``execution_mode = "dry_run"``. It keeps a small Tk window visible so a
screen capture can be checked for an image and for the masked password canary.

Usage:
  python scripts/ci/test-voice-e2e.py --self-test
  python scripts/ci/test-voice-e2e.py --binary path\\to\\lowfly.exe
"""

from __future__ import annotations

import argparse
import base64
import email.policy
import io
import json
import math
import os
import re
import struct
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import tkinter as tk
import unittest
import wave
import uuid
from contextlib import contextmanager
from dataclasses import dataclass
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Iterator
from urllib.error import HTTPError
from urllib.request import Request, urlopen


CANARY_SECRET = "lowfly-canary-secret-991"
FIXTURE_TITLE = "lowfly-e2e-fixture"
TRANSCRIPTION_TEXT = "clique no botão Confirmar"
SAFE_BRAIN_REPLY = "The fixture is visible; no controls were changed."
EXPECTED_PROMPT = (
    "Describe the lowfly-e2e-fixture window and its visible controls. "
    "Do not interact with it."
)
MAX_REQUEST_BYTES = 32 * 1024 * 1024


@dataclass(frozen=True)
class GeminiLiveToolCall:
    call_id: str
    name: str
    arguments: dict[str, object]


@dataclass(frozen=True)
class HistoryRecordFixture:
    timestamp_ms: int
    session_id: str
    generation_id: int
    turn_id: int
    state: str
    elapsed_ms: int
    outcome: str | None = None
    pause_reason: str | None = None
    repeat_blocks: int = 0


def _normalize_live_target(target: object) -> None:
    if not isinstance(target, dict) or not isinstance(target.get("point"), dict):
        return
    point = target["point"]
    x = point.get("x")
    y = point.get("y")
    if (
        isinstance(x, bool)
        or isinstance(y, bool)
        or not isinstance(x, (int, float))
        or not isinstance(y, (int, float))
        or not 0 <= x <= 1_000
        or not 0 <= y <= 1_000
        or not math.isfinite(x)
        or not math.isfinite(y)
    ):
        raise ValueError("Gemini Live points must use finite coordinates in [0,1000]")
    point["x"] = x / 1_000
    point["y"] = y / 1_000


def parse_gemini_live_tool_calls(payload: str | dict[str, object]) -> list[GeminiLiveToolCall]:
    """Parse the Live toolCall envelope and normalize Gemini's [0,1000] points."""
    value = json.loads(payload) if isinstance(payload, str) else payload
    tool_call = value.get("toolCall") if isinstance(value, dict) else None
    calls = tool_call.get("functionCalls") if isinstance(tool_call, dict) else None
    if not isinstance(calls, list) or not calls:
        raise ValueError("Gemini Live payload needs a nonempty toolCall.functionCalls list")
    parsed: list[GeminiLiveToolCall] = []
    for call in calls:
        if not isinstance(call, dict) or not isinstance(call.get("name"), str):
            raise ValueError("Gemini Live function call is missing its name")
        arguments = call.get("args", {})
        if not isinstance(arguments, dict):
            raise ValueError("Gemini Live function call arguments must be an object")
        arguments = json.loads(json.dumps(arguments))

        def normalize_nested(value: object) -> None:
            if isinstance(value, dict):
                for key, child in value.items():
                    if key in {"target", "from", "to"}:
                        _normalize_live_target(child)
                    normalize_nested(child)
            elif isinstance(value, list):
                for child in value:
                    normalize_nested(child)

        normalize_nested(arguments)
        call_id = call.get("id", "")
        if not isinstance(call_id, str):
            raise ValueError("Gemini Live function call id must be a string")
        parsed.append(GeminiLiveToolCall(call_id, call["name"], arguments))
    return parsed


def parse_history_record(payload: str | dict[str, object]) -> HistoryRecordFixture:
    """Decode the privacy-safe HistoryRecord fields, including serde defaults."""
    value = json.loads(payload) if isinstance(payload, str) else payload
    if not isinstance(value, dict):
        raise ValueError("HistoryRecord must be a JSON object")
    fields = {
        "timestamp_ms",
        "session_id",
        "generation_id",
        "turn_id",
        "state",
        "elapsed_ms",
        "steps",
        "outcome",
        "pause_reason",
        "repeat_blocks",
    }
    if set(value) - fields:
        raise ValueError("HistoryRecord contains unknown fields")
    required = {"timestamp_ms", "session_id", "generation_id", "turn_id", "state", "elapsed_ms"}
    if not required.issubset(value):
        raise ValueError("HistoryRecord is missing required fields")
    for name in ("timestamp_ms", "generation_id", "turn_id", "elapsed_ms"):
        if isinstance(value[name], bool) or not isinstance(value[name], int) or value[name] < 0:
            raise ValueError(f"HistoryRecord {name} must be a nonnegative integer")
    session_id = value["session_id"]
    if not isinstance(session_id, str):
        raise ValueError("HistoryRecord session_id must be a UUID string")
    try:
        session_id = str(uuid.UUID(session_id))
    except ValueError as error:
        raise ValueError("HistoryRecord session_id must be a UUID string") from error
    states = {"ready", "listening", "running", "paused", "editing", "reviewing", "terminated"}
    state = value["state"]
    if not isinstance(state, str) or state not in states:
        raise ValueError("HistoryRecord state is invalid")
    outcomes = {"completed", "planned", "applied_unverified", "cancelled", "failed", "stopped"}
    outcome = value.get("outcome")
    if outcome is not None and (not isinstance(outcome, str) or outcome not in outcomes):
        raise ValueError("HistoryRecord outcome is invalid")
    pause_reasons = {
        "user_escape", "physical_takeover", "voice_cancel", "operator_paused", "stricter_mode",
        "model_cancelled", "malformed_tool_limit", "transport_error", "deadline_exceeded",
        "progress_stalled", "verify_exhausted", "spending_limit", "monitor_failed", "audio_error",
        "desktop_error", "elevated_target", "review_timeout", "review_cancelled", "review_drift",
        "other_error",
    }
    pause_reason = value.get("pause_reason")
    if pause_reason is not None and (not isinstance(pause_reason, str) or pause_reason not in pause_reasons):
        raise ValueError("HistoryRecord pause_reason is invalid")
    repeat_blocks = value.get("repeat_blocks", 0)
    if isinstance(repeat_blocks, bool) or not isinstance(repeat_blocks, int) or not 0 <= repeat_blocks <= 0xFFFF_FFFF:
        raise ValueError("HistoryRecord repeat_blocks must be a u32")
    if "steps" in value and not isinstance(value["steps"], list):
        raise ValueError("HistoryRecord steps must be an array")
    return HistoryRecordFixture(
        timestamp_ms=value["timestamp_ms"],
        session_id=session_id,
        generation_id=value["generation_id"],
        turn_id=value["turn_id"],
        state=state,
        elapsed_ms=value["elapsed_ms"],
        outcome=outcome,
        pause_reason=pause_reason,
        repeat_blocks=repeat_blocks,
    )


class MockState:
    """Thread-safe summaries of mock requests; never retain full image bodies."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.transcriptions: list[dict[str, object]] = []
        self.brain_requests: list[dict[str, object]] = []
        self.tts_requests: list[dict[str, object]] = []
        self.errors: list[str] = []

    def snapshot(self, name: str) -> list[dict[str, object]]:
        with self.lock:
            return list(getattr(self, name))

    def record_error(self, error: str) -> None:
        with self.lock:
            self.errors.append(error)


def make_wav(samples: list[int] | None = None, sample_rate: int = 16_000) -> bytes:
    """Build deterministic little-endian, mono, PCM16 WAV bytes."""
    if samples is None:
        samples = [0, 1_000, -1_000, 2_000, -2_000, 0] * 32
    if not samples:
        raise ValueError("WAV sample data must not be empty")
    if any(sample < -32_768 or sample > 32_767 for sample in samples):
        raise ValueError("WAV samples must be signed 16-bit values")
    output = io.BytesIO()
    with wave.open(output, "wb") as wav_file:
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(sample_rate)
        wav_file.writeframes(struct.pack(f"<{len(samples)}h", *samples))
    return output.getvalue()


def parse_multipart(
    content_type: str, body: bytes
) -> tuple[dict[str, str], dict[str, dict[str, object]]]:
    """Parse multipart/form-data with the stdlib MIME parser."""
    if not content_type.lower().startswith("multipart/form-data;"):
        raise ValueError("expected multipart/form-data")
    message = BytesParser(policy=email.policy.default).parsebytes(
        b"Content-Type: "
        + content_type.encode("ascii")
        + b"\r\nMIME-Version: 1.0\r\n\r\n"
        + body
    )
    if not message.is_multipart() or message.defects:
        raise ValueError("invalid multipart body")

    fields: dict[str, str] = {}
    files: dict[str, dict[str, object]] = {}
    for part in message.iter_parts():
        name = part.get_param("name", header="content-disposition")
        if not isinstance(name, str) or not name:
            raise ValueError("multipart part has no field name")
        payload = part.get_payload(decode=True)
        if payload is None:
            payload = b""
        filename = part.get_filename()
        if filename is None:
            if name in fields or name in files:
                raise ValueError("duplicate multipart field")
            fields[name] = payload.decode("utf-8")
        else:
            if name in fields or name in files:
                raise ValueError("duplicate multipart file")
            files[name] = {
                "filename": filename,
                "content_type": part.get_content_type(),
                "data": payload,
            }
    return fields, files


def make_multipart(
    fields: dict[str, str], file_name: str, file_data: bytes
) -> tuple[str, bytes]:
    boundary = "lowfly-e2e-boundary-991"
    pieces: list[bytes] = []
    for name, value in fields.items():
        pieces.append(
            f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"'
            f"\r\n\r\n{value}\r\n".encode("utf-8")
        )
    pieces.append(
        (
            f'--{boundary}\r\nContent-Disposition: form-data; name="file"; '
            f'filename="{file_name}"\r\nContent-Type: audio/wav\r\n\r\n'
        ).encode("ascii")
        + file_data
        + b"\r\n"
    )
    pieces.append(f"--{boundary}--\r\n".encode("ascii"))
    return f"multipart/form-data; boundary={boundary}", b"".join(pieces)


def _wav_details(data: bytes) -> tuple[int, int, int, int]:
    with wave.open(io.BytesIO(data), "rb") as wav_file:
        details = (
            wav_file.getframerate(),
            wav_file.getnchannels(),
            wav_file.getsampwidth(),
            wav_file.getnframes(),
        )
        if wav_file.getcomptype() != "NONE":
            raise ValueError("WAV must use uncompressed PCM")
        return details


def make_tts_pcm(sample_rate: int = 24_000, duration_ms: int = 20) -> bytes:
    """Return a deterministic 24 kHz mono PCM16 sine tone, without a WAV header."""
    count = sample_rate * duration_ms // 1_000
    samples = [
        int(3_000 * math.sin(2 * math.pi * 440 * index / sample_rate))
        for index in range(count)
    ]
    return struct.pack(f"<{len(samples)}h", *samples)


def make_config(
    brain_endpoint: str,
    whisper_endpoint: str,
    tts_endpoint: str,
    tts_kind: str = "openai-speech",
) -> str:
    """Generate the v1 config contract used by this checkout."""
    quote = lambda value: json.dumps(value, ensure_ascii=False)
    if tts_kind == "windows-tts":
        tts_provider = '''[providers.win_tts]
kind = "windows-tts"
language = "pt-BR"
'''
        tts_route = "windows-tts"
    elif tts_kind == "openai-speech":
        tts_provider = f'''[providers.mock_tts]
kind = "openai-speech"
endpoint = {quote(tts_endpoint)}
model = "tts-1"
'''
        tts_route = "mock_tts"
    else:
        raise ValueError(f"unsupported TTS provider kind: {tts_kind}")
    return f'''# Temporary loopback-only configuration generated by test-voice-e2e.py.
# TTS mock endpoint: {tts_endpoint}
version = 1

[providers.mock_brain]
kind = "openai-compat"
endpoint = {quote(brain_endpoint)}
model = "voice-e2e-mock"
thinking = false

[providers.mock_whisper]
kind = "openai-transcribe"
endpoint = {quote(whisper_endpoint)}
model = "whisper-1"
language = "pt"
stream_sse = false

{tts_provider}

[routing]
speech = "mock_whisper"
tts = "{tts_route}"
brain = "mock_brain"
decide = "local"
motor = "direct"
verify = "os"

[control]
execution_mode = "dry_run"
'''


def _text_from_message(message: object) -> str:
    if isinstance(message, str):
        return message
    if isinstance(message, list):
        return " ".join(
            str(part.get("text", ""))
            for part in message
            if isinstance(part, dict) and isinstance(part.get("text"), str)
        )
    return ""


def _image_urls(value: object) -> Iterator[str]:
    if isinstance(value, dict):
        if value.get("type") == "image_url":
            image_url = value.get("image_url")
            if isinstance(image_url, dict) and isinstance(image_url.get("url"), str):
                yield image_url["url"]
        for child in value.values():
            yield from _image_urls(child)
    elif isinstance(value, list):
        for child in value:
            yield from _image_urls(child)


def _valid_jpeg_data_url(url: str) -> bool:
    prefix = "data:image/jpeg;base64,"
    if not url.startswith(prefix):
        return False
    try:
        image_bytes = base64.b64decode(url[len(prefix) :], validate=True)
    except (ValueError, base64.binascii.Error):
        return False
    return image_bytes.startswith(b"\xff\xd8") and image_bytes.endswith(b"\xff\xd9")


class QuietHandler(BaseHTTPRequestHandler):
    server: ThreadingHTTPServer

    def log_message(self, _format: str, *_args: object) -> None:
        # Do not log request bodies, which may contain an image of the fixture.
        return

    @property
    def state(self) -> MockState:
        return self.server.state  # type: ignore[attr-defined, no-any-return]

    def _read_body(self) -> bytes:
        try:
            size = int(self.headers.get("Content-Length", "0"))
        except ValueError as error:
            raise ValueError("invalid content length") from error
        if size < 0 or size > MAX_REQUEST_BYTES:
            raise ValueError("request body size out of range")
        body = self.rfile.read(size)
        if len(body) != size:
            raise ValueError("truncated request body")
        return body

    def _send(self, status: int, body: bytes, content_type: str) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def _json(self, status: int, value: object) -> None:
        self._send(
            status,
            json.dumps(value, ensure_ascii=False).encode("utf-8"),
            "application/json; charset=utf-8",
        )

    def _invalid_request(self, error: Exception) -> None:
        self.state.record_error(type(error).__name__)
        self._json(400, {"error": "invalid mock request"})


class WhisperHandler(QuietHandler):
    def do_GET(self) -> None:
        if self.path in ("/v1", "/v1/models", "/health", "/healthz"):
            self._json(200, {"status": "ok", "data": []})
        else:
            self._json(404, {"error": "not found"})

    def do_POST(self) -> None:
        if self.path != "/v1/audio/transcriptions":
            self._json(404, {"error": "not found"})
            return
        try:
            fields, files = parse_multipart(
                self.headers.get("Content-Type", ""), self._read_body()
            )
            upload = files.get("file")
            if upload is None or not isinstance(upload.get("data"), bytes):
                raise ValueError("missing WAV file")
            rate, channels, width, frames = _wav_details(upload["data"])
            if rate != 16_000 or channels != 1 or width != 2 or frames <= 0:
                raise ValueError("expected non-empty 16 kHz mono PCM16 WAV")
            language = fields.get("language")
            if language is not None and not re.fullmatch(
                r"[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})*", language
            ):
                raise ValueError("invalid language field")
            summary = {
                "path": self.path,
                "model": fields.get("model", ""),
                "language": language,
                "wav_rate": rate,
                "wav_channels": channels,
                "wav_width": width,
                "wav_frames": frames,
            }
            with self.state.lock:
                self.state.transcriptions.append(summary)
            self._json(200, {"text": TRANSCRIPTION_TEXT})
        except (ValueError, UnicodeDecodeError, wave.Error) as error:
            self._invalid_request(error)


class BrainHandler(QuietHandler):
    def do_GET(self) -> None:
        if self.path == "/v1/models":
            self._json(
                200,
                {"object": "list", "data": [{"id": "voice-e2e-mock", "object": "model"}]},
            )
        elif self.path in ("/v1", "/health", "/healthz"):
            self._json(200, {"status": "ok"})
        else:
            self._json(404, {"error": "not found"})

    def do_POST(self) -> None:
        if self.path != "/v1/chat/completions":
            self._json(404, {"error": "not found"})
            return
        try:
            raw_body = self._read_body()
            payload = json.loads(raw_body.decode("utf-8"))
            if not isinstance(payload, dict) or not isinstance(payload.get("messages"), list):
                raise ValueError("missing chat messages")
            user_text = "\n".join(
                _text_from_message(message.get("content"))
                for message in payload["messages"]
                if isinstance(message, dict) and message.get("role") == "user"
            )
            urls = list(_image_urls(payload))
            valid_images = sum(_valid_jpeg_data_url(url) for url in urls)
            if valid_images != len(urls):
                raise ValueError("invalid JPEG image payload")
            summary = {
                "path": self.path,
                "model": payload.get("model"),
                "stream": payload.get("stream"),
                "user_text": user_text,
                "image_count": len(urls),
                "valid_image_count": valid_images,
                "canary_leaked": CANARY_SECRET.encode("utf-8") in raw_body
                or CANARY_SECRET in user_text,
                "request_bytes": len(raw_body),
            }
            with self.state.lock:
                self.state.brain_requests.append(summary)
            stream = "".join(
                "data: " + json.dumps(record, ensure_ascii=False) + "\n\n"
                for record in (
                    {
                        "choices": [
                            {
                                "index": 0,
                                "delta": {"content": SAFE_BRAIN_REPLY},
                                "finish_reason": None,
                            }
                        ]
                    },
                    {
                        "choices": [
                            {"index": 0, "delta": {}, "finish_reason": "stop"}
                        ]
                    },
                    {"choices": [], "usage": {"prompt_tokens": 1, "completion_tokens": 1}},
                )
            ) + "data: [DONE]\n\n"
            self._send(200, stream.encode("utf-8"), "text/event-stream; charset=utf-8")
        except (ValueError, UnicodeDecodeError, json.JSONDecodeError) as error:
            self._invalid_request(error)


class TTSHandler(QuietHandler):
    def do_GET(self) -> None:
        if self.path in ("/v1", "/v1/models", "/health", "/healthz"):
            self._json(200, {"status": "ok"})
        else:
            self._json(404, {"error": "not found"})

    def do_POST(self) -> None:
        if self.path != "/v1/audio/speech":
            self._json(404, {"error": "not found"})
            return
        try:
            payload = json.loads(self._read_body().decode("utf-8"))
            if not isinstance(payload, dict):
                raise ValueError("expected a JSON object")
            summary = {
                "path": self.path,
                "model": payload.get("model"),
                "input_present": isinstance(payload.get("input"), str),
            }
            with self.state.lock:
                self.state.tts_requests.append(summary)
            self._send(
                200,
                make_tts_pcm(),
                "audio/pcm; rate=24000; channels=1; bit-depth=16",
            )
        except (ValueError, UnicodeDecodeError, json.JSONDecodeError) as error:
            self._invalid_request(error)


class MockServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, handler: type[QuietHandler], state: MockState) -> None:
        super().__init__(("127.0.0.1", 0), handler)
        self.state = state

    @property
    def base_url(self) -> str:
        host, port = self.server_address
        return f"http://{host}:{port}"


@contextmanager
def running_server(
    handler: type[QuietHandler], state: MockState | None = None
) -> Iterator[MockServer]:
    server = MockServer(handler, state or MockState())
    thread = threading.Thread(target=server.serve_forever, name="lowfly-e2e-mock", daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


class SafeDesktopFixture:
    """Visible, harmless target window with a masked canary password entry."""

    def __init__(self) -> None:
        self.root = tk.Tk()
        self.root.title(FIXTURE_TITLE)
        self.root.geometry("480x230+80+80")
        self.root.resizable(False, False)
        self.click_count = 0
        tk.Label(self.root, text=FIXTURE_TITLE, font=("Segoe UI", 14, "bold")).pack(
            padx=16, pady=(14, 8), anchor="w"
        )
        tk.Label(self.root, text="Normal entry").pack(padx=16, anchor="w")
        self.normal_entry = tk.Entry(self.root, width=48)
        self.normal_entry.insert(0, "Safe E2E fixture text")
        self.normal_entry.pack(padx=16, pady=(2, 8), anchor="w")
        tk.Label(self.root, text="Masked password entry").pack(padx=16, anchor="w")
        self.password_entry = tk.Entry(self.root, width=48, show="*")
        self.password_entry.insert(0, CANARY_SECRET)
        self.password_entry.pack(padx=16, pady=(2, 8), anchor="w")
        tk.Button(self.root, text="Testar", command=self._record_click).pack(
            padx=16, pady=(4, 12), anchor="w"
        )
        self.root.attributes("-topmost", True)
        self.root.deiconify()
        self.root.lift()
        self.root.update_idletasks()
        self.root.update()

    def _record_click(self) -> None:
        self.click_count += 1

    def pump(self) -> None:
        self.root.update()

    def close(self) -> None:
        try:
            self.root.destroy()
        except tk.TclError:
            pass


def _stop_process(process: subprocess.Popen[str]) -> None:
    if process.poll() is not None:
        return
    try:
        process.terminate()
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        if os.name == "nt":
            subprocess.run(
                ["taskkill", "/PID", str(process.pid), "/T", "/F"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
                timeout=5,
            )
        else:
            process.kill()
        process.wait(timeout=3)


def run_child(
    command: list[str], fixture: SafeDesktopFixture, timeout_seconds: float = 90
) -> tuple[int, str]:
    process = subprocess.Popen(
        command,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    output: list[str] = []

    def collect_output() -> None:
        assert process.stdout is not None
        output.extend(process.stdout)

    reader = threading.Thread(target=collect_output, name="lowfly-e2e-output", daemon=True)
    reader.start()
    deadline = time.monotonic() + timeout_seconds
    try:
        while process.poll() is None:
            fixture.pump()
            if time.monotonic() >= deadline:
                raise TimeoutError(f"command timed out after {timeout_seconds:g}s")
            time.sleep(0.03)
        return_code = process.wait()
        reader.join(timeout=3)
        return return_code, "".join(output)
    except BaseException:
        _stop_process(process)
        raise
    finally:
        if process.poll() is None:
            _stop_process(process)
        reader.join(timeout=3)


def _post(url: str, data: bytes, content_type: str) -> tuple[int, dict[str, str], bytes]:
    request = Request(url, data=data, headers={"Content-Type": content_type}, method="POST")
    try:
        with urlopen(request, timeout=3) as response:
            return response.status, dict(response.headers.items()), response.read()
    except HTTPError as error:
        return error.code, dict(error.headers.items()), error.read()


def _get(url: str) -> tuple[int, bytes]:
    with urlopen(url, timeout=3) as response:
        return response.status, response.read()


class HarnessUnitTests(unittest.TestCase):
    def test_gemini_live_tool_payload_normalizes_1000_points_and_history_defaults(self) -> None:
        payload = {
            "toolCall": {
                "functionCalls": [
                    {
                        "id": "live-move-1",
                        "name": "move",
                        "args": {"target": {"point": {"x": 500, "y": 250}}},
                    },
                    {
                        "id": "live-click-2",
                        "name": "click",
                        "args": {"target": {"point": {"x": 1_000, "y": 0}}},
                    },
                ]
            }
        }
        calls = parse_gemini_live_tool_calls(json.dumps(payload))
        self.assertEqual([call.name for call in calls], ["move", "click"])
        self.assertEqual(calls[0].arguments["target"]["point"], {"x": 0.5, "y": 0.25})  # type: ignore[index]
        self.assertEqual(calls[1].arguments["target"]["point"], {"x": 1.0, "y": 0.0})  # type: ignore[index]
        with self.assertRaises(ValueError):
            parse_gemini_live_tool_calls(
                {"toolCall": {"functionCalls": [{"name": "click", "args": {"target": {"point": {"x": 1001, "y": 0}}}}]}}
            )

        required_record = {
            "timestamp_ms": 1_800_000_000_000,
            "session_id": "11111111-2222-4333-8444-555555555555",
            "generation_id": 7,
            "turn_id": 3,
            "state": "paused",
            "elapsed_ms": 900,
        }
        legacy = parse_history_record(required_record)
        self.assertIsNone(legacy.outcome)
        self.assertIsNone(legacy.pause_reason)
        self.assertEqual(legacy.repeat_blocks, 0)
        extended = parse_history_record(
            {
                **required_record,
                "outcome": "stopped",
                "pause_reason": "elevated_target",
                "repeat_blocks": 2,
            }
        )
        self.assertEqual(extended.outcome, "stopped")
        self.assertEqual(extended.pause_reason, "elevated_target")
        self.assertEqual(extended.repeat_blocks, 2)

    def test_wav_generator_emits_16khz_mono_pcm16(self) -> None:
        payload = make_wav()
        self.assertTrue(payload.startswith(b"RIFF"))
        self.assertEqual(_wav_details(payload)[:3], (16_000, 1, 2))
        self.assertGreater(_wav_details(payload)[3], 0)

    def test_multipart_parser_reads_file_and_optional_language(self) -> None:
        content_type, body = make_multipart(
            {"model": "whisper-1", "language": "pt", "stream": "false"},
            "audio.wav",
            make_wav(),
        )
        fields, files = parse_multipart(content_type, body)
        self.assertEqual(fields["language"], "pt")
        self.assertEqual(fields["model"], "whisper-1")
        self.assertEqual(files["file"]["filename"], "audio.wav")
        self.assertEqual(_wav_details(files["file"]["data"])[0], 16_000)  # type: ignore[arg-type]

    def test_whisper_mock_parses_upload_and_returns_transcript(self) -> None:
        state = MockState()
        with running_server(WhisperHandler, state) as server:
            content_type, body = make_multipart(
                {"model": "whisper-1", "language": "pt"}, "audio.wav", make_wav()
            )
            status, _, response = _post(
                server.base_url + "/v1/audio/transcriptions", body, content_type
            )
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(response), {"text": TRANSCRIPTION_TEXT})
        requests = state.snapshot("transcriptions")
        self.assertEqual(requests[0]["language"], "pt")
        self.assertEqual(requests[0]["wav_rate"], 16_000)

    def test_brain_mock_checks_text_and_jpeg_payload(self) -> None:
        state = MockState()
        # The mock validates the data URL, base64, and JPEG marker envelope.
        tiny_jpeg = b"\xff\xd8\xff\xe0\x00\x02\xff\xd9"
        image = "data:image/jpeg;base64," + base64.b64encode(tiny_jpeg).decode("ascii")
        payload = {
            "model": "voice-e2e-mock",
            "stream": True,
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": EXPECTED_PROMPT},
                                                 {"type": "image_url", "image_url": {"url": image}}]},
            ],
        }
        with running_server(BrainHandler, state) as server:
            status, headers, response = _post(
                server.base_url + "/v1/chat/completions",
                json.dumps(payload).encode("utf-8"),
                "application/json",
            )
        text = response.decode("utf-8")
        self.assertEqual(status, 200)
        self.assertIn("text/event-stream", headers["Content-Type"])
        self.assertIn(SAFE_BRAIN_REPLY, text)
        request = state.snapshot("brain_requests")[0]
        self.assertEqual(request["user_text"], EXPECTED_PROMPT)
        self.assertEqual(request["valid_image_count"], 1)
        self.assertFalse(request["canary_leaked"])

    def test_brain_mock_serves_health_and_models_endpoints(self) -> None:
        with running_server(BrainHandler) as server:
            for path in ("/v1", "/v1/models", "/health", "/healthz"):
                status, body = _get(server.base_url + path)
                self.assertEqual(status, 200)
                response = json.loads(body)
                if path == "/v1/models":
                    self.assertEqual(response["data"][0]["id"], "voice-e2e-mock")
                else:
                    self.assertEqual(response["status"], "ok")

    def test_tts_mock_returns_24khz_mono_pcm16(self) -> None:
        with running_server(TTSHandler) as server:
            status, headers, payload = _post(
                server.base_url + "/v1/audio/speech",
                json.dumps({"model": "tts-1", "input": "fixture"}).encode("utf-8"),
                "application/json",
            )
        self.assertEqual(status, 200)
        self.assertIn("rate=24000", headers["Content-Type"])
        self.assertIn("channels=1", headers["Content-Type"])
        self.assertIn("bit-depth=16", headers["Content-Type"])
        self.assertGreater(len(payload), 0)
        self.assertEqual(len(payload) % 2, 0)
        self.assertEqual(len(payload), 24_000 * 20 // 1_000 * 2)

    def test_config_generator_matches_v1_schema_and_tts_providers(self) -> None:
        config_text = make_config(
            "http://127.0.0.1:5001/v1",
            "http://127.0.0.1:5002/v1",
            "http://127.0.0.1:5003/v1",
        )
        config = tomllib.loads(config_text)
        self.assertEqual(config["version"], 1)
        self.assertEqual(config["providers"]["mock_brain"]["kind"], "openai-compat")
        self.assertEqual(config["providers"]["mock_whisper"]["kind"], "openai-transcribe")
        self.assertEqual(config["providers"]["mock_whisper"]["language"], "pt")
        self.assertIs(config["providers"]["mock_whisper"]["stream_sse"], False)
        self.assertEqual(config["providers"]["mock_tts"]["kind"], "openai-speech")
        self.assertEqual(config["providers"]["mock_tts"]["endpoint"], "http://127.0.0.1:5003/v1")
        self.assertEqual(config["routing"]["brain"], "mock_brain")
        self.assertEqual(config["routing"]["speech"], "mock_whisper")
        self.assertEqual(config["routing"]["tts"], "mock_tts")
        self.assertEqual(config["control"]["execution_mode"], "dry_run")
        self.assertIn("TTS mock endpoint: http://127.0.0.1:5003/v1", config_text)

        windows_config = tomllib.loads(
            make_config(
                "http://127.0.0.1:5001/v1",
                "http://127.0.0.1:5002/v1",
                "http://127.0.0.1:5003/v1",
                tts_kind="windows-tts",
            )
        )
        self.assertEqual(windows_config["providers"]["win_tts"]["kind"], "windows-tts")
        self.assertEqual(windows_config["providers"]["win_tts"]["language"], "pt-BR")
        self.assertEqual(windows_config["routing"]["tts"], "windows-tts")


def _assert_no_canary(label: str, text: str) -> None:
    if CANARY_SECRET in text:
        raise AssertionError(f"{label} contained the fixture canary secret")


def run_binary(binary: Path) -> int:
    if os.name != "nt":
        raise RuntimeError("--binary is a Windows desktop verification mode")
    binary = binary.expanduser().resolve()
    if not binary.is_file():
        raise FileNotFoundError(f"LowFly binary not found: {binary}")

    state = MockState()
    with running_server(BrainHandler, state) as brain, running_server(
        WhisperHandler, state
    ) as whisper, running_server(TTSHandler, state) as tts:
        with tempfile.TemporaryDirectory(prefix="lowfly-voice-e2e-") as temp_dir:
            config_path = Path(temp_dir) / "lowfly.toml"
            config_path.write_text(
                make_config(
                    brain.base_url + "/v1",
                    whisper.base_url + "/v1",
                    tts.base_url + "/v1",
                ),
                encoding="utf-8",
            )
            fixture = SafeDesktopFixture()
            try:
                doctor_code, doctor_output = run_child(
                    [str(binary), "--config", str(config_path), "doctor", "--probe", "--json"],
                    fixture,
                )
                _assert_no_canary("doctor output", doctor_output)
                if doctor_code != 0:
                    raise RuntimeError(f"doctor --json exited {doctor_code}")
                try:
                    doctor_report = json.loads(doctor_output)
                except json.JSONDecodeError as error:
                    raise RuntimeError("doctor --json did not return JSON") from error
                checks = doctor_report.get("checks", [])
                checked_names = {
                    check.get("name"): check.get("ok")
                    for check in checks
                    if isinstance(check, dict)
                }
                for endpoint in (brain.base_url, whisper.base_url):
                    if checked_names.get(endpoint) is not True:
                        raise AssertionError(f"doctor did not confirm loopback provider {endpoint}")

                run_code, run_output = run_child(
                    [
                        str(binary),
                        "--config",
                        str(config_path),
                        "run",
                        "--text-only",
                        "--headless",
                        "--prompt",
                        EXPECTED_PROMPT,
                    ],
                    fixture,
                )
                _assert_no_canary("run output", run_output)
                if run_code != 0:
                    details = run_output.strip()
                    suffix = f":\n{details}" if details else ""
                    raise RuntimeError(f"run --text-only exited {run_code}{suffix}")
                if SAFE_BRAIN_REPLY not in run_output:
                    raise AssertionError("run output did not contain the deterministic mock reply")

                requests = state.snapshot("brain_requests")
                if not requests:
                    raise AssertionError("mock Brain did not receive a chat completion request")
                matching = [request for request in requests if EXPECTED_PROMPT in str(request["user_text"])]
                if not matching:
                    raise AssertionError("mock Brain did not receive the requested prompt")
                request = matching[-1]
                if request["model"] != "voice-e2e-mock" or request["stream"] is not True:
                    raise AssertionError("mock Brain received an unexpected chat request")
                if request["canary_leaked"]:
                    raise AssertionError("fixture canary appeared in the Brain request")
                if request["image_count"] < 1 or request["valid_image_count"] < 1:
                    raise AssertionError("desktop screenshot was not attached as a valid JPEG")
                if fixture.click_count != 0:
                    raise AssertionError("the safe fixture button was unexpectedly clicked")
                if state.snapshot("errors"):
                    raise AssertionError("a mock server rejected an E2E request")

                print("doctor --probe --json: PASS (loopback Brain and Whisper checks succeeded)")
                print("run --text-only --headless --prompt: PASS (dry-run reply received)")
                print(
                    "desktop capture: PASS "
                    f"({request['valid_image_count']} JPEG image; canary absent; no clicks)"
                )
                print("child processes and temporary config: cleaned up")
                return 0
            finally:
                fixture.close()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run deterministic loopback Voice + Desktop verification for LowFly."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--self-test",
        action="store_true",
        help="run stdlib unit tests; no LowFly binary or display is required",
    )
    mode.add_argument(
        "--binary",
        type=Path,
        metavar="LOWFLY.EXE",
        help="run the full Windows E2E check against a compiled binary",
    )
    args = parser.parse_args(argv)
    if sys.version_info < (3, 11):
        parser.error("Python 3.11 or later is required")
    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(HarnessUnitTests)
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1
    try:
        return run_binary(args.binary)
    except Exception as error:
        print(f"E2E verification failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
