#!/usr/bin/env python3
"""Deterministic browser and window control verification for LowFly.

The self-test uses only the Python 3.11+ standard library and needs neither a
LowFly binary nor a desktop. The optional Windows mode uses a loopback
OpenAI-compatible Brain, a private temporary browser profile (when requested),
and a fixture window owned by this script.

Usage:
  python scripts/ci/test-opera-control.py --self-test
  python scripts/ci/test-opera-control.py --binary path\\to\\lowfly.exe
  python scripts/ci/test-opera-control.py --binary path\\to\\lowfly.exe --browser opera --live-window
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import io
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import tkinter as tk
import tkinter.ttk as ttk
import unittest
from collections import deque
from contextlib import contextmanager
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable, Iterator
from urllib.error import HTTPError
from urllib.request import Request, urlopen


CANARY_SECRET = "lowfly-opera-control-canary-5481"
SAFE_BRAIN_REPLY = "The controlled window sequence completed."
MODEL_ID = "opera-control-mock"
MAX_REQUEST_BYTES = 8 * 1024 * 1024
WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
CUSTOM_CANVAS_HTML = """<!doctype html>
<meta charset="utf-8">
<title>{token}-TAB-A</title>
<style>
  body {{ margin: 32px; font: 16px "Segoe UI", sans-serif; background: #f4f4f4; }}
  canvas {{ display: block; width: 240px; height: 100px; background: #c00000; }}
  #fallback {{ box-sizing: border-box; width: 240px; height: 60px; margin-top: 24px;
    padding: 18px; background: #205080; color: white; outline: 2px solid #102030; }}
</style>
<canvas id="canvas-control" tabindex="0" aria-label="visual tile"></canvas>
<div id="fallback" tabindex="0">Focusable custom control</div>
<script>
  const token = "{token}-TAB-A";
  const canvas = document.getElementById("canvas-control");
  const context = canvas.getContext("2d");
  function paintCanvas(color) {{
    context.fillStyle = color;
    context.fillRect(0, 0, canvas.width, canvas.height);
  }}
  paintCanvas("#c00000");
  canvas.addEventListener("click", () => {{
    paintCanvas("#00a040");
    canvas.dataset.clicked = "true";
    document.title = token + "-CANVAS-CLICKED";
  }});
  const fallback = document.getElementById("fallback");
  fallback.addEventListener("click", () => {{
    fallback.style.background = "#00a040";
    fallback.dataset.clicked = "true";
    document.title = token + "-CANVAS-CLICKED-DIV-CLICKED";
  }});
</script>
"""


@dataclass(frozen=True)
class PlannedAction:
    """One high-level fixture operation and the function call that represents it."""

    operation: str
    function: str
    arguments: dict[str, Any]


def self_test_actions() -> list[PlannedAction]:
    fixture = "LowFly Opera Control Self Test"
    return [
        PlannedAction(
            "launch_app",
            "semantic_action",
            {
                "intent": "launch_app",
                "target": "LowFly Controlled Fixture",
                "expected_effect": "the controlled fixture is available",
            },
        ),
        PlannedAction(
            "focus_window",
            "semantic_action",
            {
                "intent": "focus_window",
                "target": fixture,
                "expected_effect": "the controlled fixture has focus",
            },
        ),
        PlannedAction("browser_tab", "key", {"chord": ["Ctrl", "Tab"]}),
        PlannedAction("close_window", "key", {"chord": ["Ctrl", "W"]}),
    ]


def custom_canvas_html(token: str) -> str:
    """Return a browser page with canvas and focusable div controls only."""
    return CUSTOM_CANVAS_HTML.format(token=token)


def custom_canvas_actions(
    tools: list[dict[str, Any]], fixture: Any
) -> list[PlannedAction]:
    names = {tool.get("name") for tool in tools if isinstance(tool, dict)}
    if not {"move", "click"}.issubset(names):
        return []
    canvas, fallback = fixture.custom_targets()
    return [
        PlannedAction("canvas_hover", "move", {"target": {"point": {"x": canvas[0], "y": canvas[1]}}}),
        PlannedAction("canvas_click", "click", {"target": {"point": {"x": canvas[0], "y": canvas[1]}}}),
        PlannedAction("div_hover", "move", {"target": {"point": {"x": fallback[0], "y": fallback[1]}}}),
        PlannedAction("div_click", "click", {"target": {"point": {"x": fallback[0], "y": fallback[1]}}}),
    ]


class MockState:
    """Request summaries and deterministic actions; raw bodies and headers stay unrecorded."""

    def __init__(
        self,
        actions: list[PlannedAction] | None = None,
        action_factory: Callable[[list[dict[str, Any]]], list[PlannedAction]] | None = None,
        action_guard: Callable[[PlannedAction], str | None] | None = None,
    ) -> None:
        self.lock = threading.Lock()
        self.actions = deque(actions or [])
        self.action_factory = action_factory
        self.action_guard = action_guard
        self.action_factory_used = False
        self.brain_requests: list[dict[str, Any]] = []
        self.served_actions: list[str] = []
        self.realtime_events: list[str] = []
        self.errors: list[str] = []

    def snapshot(self, name: str) -> list[Any]:
        with self.lock:
            return list(getattr(self, name))

    def next_action(self, tools: list[dict[str, Any]]) -> PlannedAction | None:
        with self.lock:
            names = {tool.get("name") for tool in tools}
            if self.action_factory is not None and not self.action_factory_used:
                if not names.intersection({"semantic_action", "key", "browser_tab", "close_window"}):
                    if not names.intersection({"move", "click"}):
                        return None
                try:
                    self.actions.extend(self.action_factory(tools))
                except Exception as error:
                    self.errors.append(type(error).__name__)
                    return None
                self.action_factory_used = True
            if not self.actions or self.actions[0].function not in names:
                return None
            if self.action_guard is not None:
                failure = self.action_guard(self.actions[0])
                if failure is not None:
                    self.errors.append(failure)
                    self.actions.clear()
                    return None
            action = self.actions.popleft()
            self.served_actions.append(action.operation)
            return action

    def record_request(self, summary: dict[str, Any]) -> None:
        with self.lock:
            self.brain_requests.append(summary)

    def record_realtime(self, event_type: str) -> None:
        with self.lock:
            self.realtime_events.append(event_type)

    def record_error(self, error: str) -> None:
        with self.lock:
            self.errors.append(error)


def make_config(brain_endpoint: str, execution_mode: str = "standard") -> str:
    if execution_mode not in {"standard", "dry_run"}:
        raise ValueError("execution mode must be standard or dry_run")
    quote = lambda value: json.dumps(value, ensure_ascii=False)
    return f'''# Temporary loopback-only configuration generated by test-opera-control.py.
version = 1

[providers.mock_brain]
kind = "openai-compat"
endpoint = {quote(brain_endpoint)}
model = "{MODEL_ID}"
thinking = false

[routing]
speech = "disabled"
tts = "disabled"
brain = "mock_brain"
decide = "local"
motor = "direct"
verify = "os"

[control]
execution_mode = "{execution_mode}"
'''


def parse_doctor_json(text: str) -> dict[str, Any]:
    """Validate LowFly's stable `doctor --json` report shape."""
    try:
        value = json.loads(text)
    except json.JSONDecodeError as error:
        raise ValueError("doctor output is not valid JSON") from error
    if not isinstance(value, dict) or value.get("status") not in {"ok", "issues"}:
        raise ValueError("doctor output has no valid status")
    checks = value.get("checks")
    next_steps = value.get("next_steps")
    if not isinstance(checks, list) or not isinstance(next_steps, list):
        raise ValueError("doctor output is missing checks or next_steps")
    for check in checks:
        if (
            not isinstance(check, dict)
            or not isinstance(check.get("name"), str)
            or not isinstance(check.get("ok"), bool)
            or not isinstance(check.get("detail"), str)
            or (check.get("fix") is not None and not isinstance(check.get("fix"), str))
        ):
            raise ValueError("doctor output contains an invalid check")
    if not all(isinstance(step, str) for step in next_steps):
        raise ValueError("doctor next_steps must contain strings")
    return value


def parse_lowfly_json(text: str) -> dict[str, Any]:
    """Validate successful and error JSON from LowFly's self-check command."""
    try:
        value = json.loads(text)
    except json.JSONDecodeError as error:
        raise ValueError("LowFly output is not valid JSON") from error
    if not isinstance(value, dict):
        raise ValueError("LowFly output must be a JSON object")
    if isinstance(value.get("ok"), bool):
        if "error" in value and value["error"] is not None and not isinstance(value["error"], str):
            raise ValueError("LowFly error must be a string or null")
        if "detail" in value and not isinstance(value["detail"], str):
            raise ValueError("LowFly detail must be a string")
        return value
    check_fields = ("captured", "hud_visible", "capture_excluded", "monitor_healthy")
    if not all(isinstance(value.get(field), bool) for field in check_fields):
        raise ValueError("LowFly self-check output has an invalid shape")
    return value


def _tools_from_request(payload: dict[str, Any]) -> list[dict[str, Any]]:
    raw = payload.get("tools")
    if not isinstance(raw, list):
        return []
    tools: list[dict[str, Any]] = []
    for item in raw:
        if not isinstance(item, dict):
            continue
        function = item.get("function")
        if isinstance(function, dict) and isinstance(function.get("name"), str):
            tools.append(function)
        elif isinstance(item.get("name"), str):
            tools.append(item)
    return tools


def _decode_jpeg_windows(image: bytes) -> bool:
    import ctypes
    from ctypes import wintypes

    class _GdiplusStartupInput(ctypes.Structure):
        _fields_ = [
            ("GdiplusVersion", wintypes.UINT),
            ("DebugEventCallback", ctypes.c_void_p),
            ("SuppressBackgroundThread", wintypes.BOOL),
            ("SuppressExternalCodecs", wintypes.BOOL),
        ]

    class _Guid(ctypes.Structure):
        _fields_ = [
            ("Data1", wintypes.DWORD),
            ("Data2", wintypes.WORD),
            ("Data3", wintypes.WORD),
            ("Data4", ctypes.c_ubyte * 8),
        ]

    jpeg_guid = b"\xae\x3c\x6b\xb9\x28\x07\xd3\x11\x9d\x7b\x00\x00\xf8\x1e\xf3\x2e"
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    ole32 = ctypes.WinDLL("ole32", use_last_error=True)
    gdiplus = ctypes.WinDLL("gdiplus", use_last_error=True)

    kernel32.GlobalAlloc.argtypes = [wintypes.UINT, ctypes.c_size_t]
    kernel32.GlobalAlloc.restype = wintypes.HGLOBAL
    kernel32.GlobalFree.argtypes = [wintypes.HGLOBAL]
    kernel32.GlobalFree.restype = wintypes.HGLOBAL
    kernel32.GlobalLock.argtypes = [wintypes.HGLOBAL]
    kernel32.GlobalLock.restype = ctypes.c_void_p
    kernel32.GlobalUnlock.argtypes = [wintypes.HGLOBAL]
    kernel32.GlobalUnlock.restype = wintypes.BOOL
    ole32.CreateStreamOnHGlobal.argtypes = [
        wintypes.HGLOBAL,
        wintypes.BOOL,
        ctypes.POINTER(ctypes.c_void_p),
    ]
    ole32.CreateStreamOnHGlobal.restype = ctypes.c_long
    gdiplus.GdiplusStartup.argtypes = [
        ctypes.POINTER(ctypes.c_size_t),
        ctypes.POINTER(_GdiplusStartupInput),
        ctypes.c_void_p,
    ]
    gdiplus.GdiplusShutdown.argtypes = [ctypes.c_size_t]
    gdiplus.GdipCreateBitmapFromStream.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    gdiplus.GdipDisposeImage.argtypes = [ctypes.c_void_p]
    gdiplus.GdipGetImageRawFormat.argtypes = [ctypes.c_void_p, ctypes.POINTER(_Guid)]
    gdiplus.GdipGetImageWidth.argtypes = [ctypes.c_void_p, ctypes.POINTER(wintypes.UINT)]
    gdiplus.GdipGetImageHeight.argtypes = [ctypes.c_void_p, ctypes.POINTER(wintypes.UINT)]
    gdiplus.GdipBitmapGetPixel.argtypes = [
        ctypes.c_void_p,
        wintypes.INT,
        wintypes.INT,
        ctypes.POINTER(wintypes.DWORD),
    ]

    token = ctypes.c_size_t(0)
    startup = _GdiplusStartupInput(1, None, False, False)
    if gdiplus.GdiplusStartup(ctypes.byref(token), ctypes.byref(startup), None) != 0:
        return False
    stream = ctypes.c_void_p()
    bitmap = ctypes.c_void_p()
    handle = kernel32.GlobalAlloc(0x0002, len(image))
    if not handle:
        gdiplus.GdiplusShutdown(token)
        return False
    try:
        ptr = kernel32.GlobalLock(handle)
        if not ptr:
            kernel32.GlobalFree(handle)
            return False
        ctypes.memmove(ptr, image, len(image))
        kernel32.GlobalUnlock(handle)
        if ole32.CreateStreamOnHGlobal(handle, True, ctypes.byref(stream)) != 0 or not stream.value:
            kernel32.GlobalFree(handle)
            return False
        handle = None
        if gdiplus.GdipCreateBitmapFromStream(stream, ctypes.byref(bitmap)) != 0 or not bitmap.value:
            return False
        fmt = _Guid()
        width = wintypes.UINT(0)
        height = wintypes.UINT(0)
        pixel = wintypes.DWORD(0)
        if (
            gdiplus.GdipGetImageRawFormat(bitmap, ctypes.byref(fmt)) != 0
            or ctypes.string_at(ctypes.byref(fmt), 16) != jpeg_guid
            or gdiplus.GdipGetImageWidth(bitmap, ctypes.byref(width)) != 0
            or gdiplus.GdipGetImageHeight(bitmap, ctypes.byref(height)) != 0
            or width.value == 0
            or height.value == 0
        ):
            return False
        return (
            gdiplus.GdipBitmapGetPixel(bitmap, 0, 0, ctypes.byref(pixel)) == 0
            and gdiplus.GdipBitmapGetPixel(bitmap, width.value - 1, height.value - 1, ctypes.byref(pixel)) == 0
        )
    finally:
        if bitmap.value:
            gdiplus.GdipDisposeImage(bitmap)
        if stream.value:
            vtable = ctypes.cast(stream.value, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
            release = ctypes.WINFUNCTYPE(wintypes.ULONG, ctypes.c_void_p)(vtable[2])
            release(stream)
        gdiplus.GdiplusShutdown(token)


def _is_decodable_jpeg(image: bytes) -> bool:
    if not (image.startswith(b"\xff\xd8") and image.endswith(b"\xff\xd9")):
        return False
    try:
        from PIL import Image
    except ImportError:
        if sys.platform == "win32":
            return _decode_jpeg_windows(image)
        return _has_jpeg_frame_and_scan(image)
    try:
        with Image.open(io.BytesIO(image)) as verified:
            if verified.format != "JPEG":
                return False
            verified.verify()
        with Image.open(io.BytesIO(image)) as loaded:
            loaded.load()
            width, height = loaded.size
            return width > 0 and height > 0
    except Exception:
        return False


def _has_jpeg_frame_and_scan(image: bytes) -> bool:
    index = 2
    limit = len(image) - 2
    saw_dqt = False
    saw_sof = False
    while index < limit:
        if image[index] != 0xFF:
            return False
        while index < limit and image[index] == 0xFF:
            index += 1
        if index >= limit:
            return False
        marker = image[index]
        index += 1
        if marker in (0x00, 0x01) or 0xD0 <= marker <= 0xD7:
            continue
        if marker == 0xD9:
            return False
        if index + 2 > limit:
            return False
        segment_len = int.from_bytes(image[index : index + 2], "big")
        if segment_len < 2 or index + segment_len > limit:
            return False
        if marker == 0xDB:
            saw_dqt = True
        if marker in (0xC0, 0xC1, 0xC2):
            if segment_len < 7:
                return False
            height = int.from_bytes(image[index + 3 : index + 5], "big")
            width = int.from_bytes(image[index + 5 : index + 7], "big")
            components = image[index + 7]
            saw_sof = width > 0 and height > 0 and components in (1, 3, 4)
        if marker == 0xDA:
            if not (saw_dqt and saw_sof):
                return False
            scan = image[index + segment_len : limit]
            if not scan:
                return False
            pos = 0
            while pos < len(scan):
                if scan[pos] == 0xFF:
                    if pos + 1 >= len(scan):
                        return False
                    stuffed = scan[pos + 1]
                    if stuffed != 0x00 and not (0xD0 <= stuffed <= 0xD7):
                        return False
                    pos += 2
                else:
                    pos += 1
            return True
        index += segment_len
    return False


def _sample_valid_jpeg() -> bytes:
    try:
        from PIL import Image

        buf = io.BytesIO()
        Image.new("RGB", (4, 4), (40, 120, 210)).save(buf, format="JPEG", quality=85)
        return buf.getvalue()
    except ImportError:
        return (
            b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00"
            b"\xff\xdb\x00C\x00\x03\x02\x02\x03\x02\x02\x03\x03\x03\x03\x04\x03\x03\x04\x05"
            b"\x08\x05\x05\x04\x04\x05\n\x07\x07\x06\x08\x0c\n\x0c\x0c\x0b\n\x0b\x0b\r\x0e"
            b"\x12\x10\r\x0e\x11\x0e\x0b\x0b\x10\x16\x10\x11\x13\x14\x15\x15\x15\x0c\x0f\x17"
            b"\x18\x16\x14\x18\x12\x14\x15\x14"
            b"\xff\xc0\x00\x0b\x08\x00\x01\x00\x01\x01\x01\x11\x00"
            b"\xff\xc4\x00\x14\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\t"
            b"\xff\xc4\x00\x14\x10\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00"
            b"\xff\xda\x00\x08\x01\x01\x00\x00?\x00\xd2\xcf \xff\xd9"
        )


def _image_counts(payload: dict[str, Any]) -> tuple[int, int]:
    total = 0
    valid_jpeg = 0
    for message in payload.get("messages", []):
        if not isinstance(message, dict) or not isinstance(message.get("content"), list):
            continue
        for part in message["content"]:
            if not isinstance(part, dict) or part.get("type") != "image_url":
                continue
            total += 1
            image_url = part.get("image_url")
            url = image_url.get("url") if isinstance(image_url, dict) else None
            if not isinstance(url, str) or not url.startswith("data:image/jpeg;base64,"):
                continue
            try:
                image = base64.b64decode(url.partition(",")[2], validate=True)
            except (ValueError, base64.binascii.Error):
                continue
            if _is_decodable_jpeg(image):
                valid_jpeg += 1
    return total, valid_jpeg


def _sse_response(action: PlannedAction | None) -> bytes:
    if action is None:
        chunk: dict[str, Any] = {
            "choices": [
                {
                    "index": 0,
                    "delta": {"content": SAFE_BRAIN_REPLY},
                    "finish_reason": "stop",
                }
            ]
        }
    else:
        chunk = {
            "choices": [
                {
                    "index": 0,
                    "delta": {
                        "tool_calls": [
                            {
                                "index": 0,
                                "id": f"opera-control-{action.operation}",
                                "type": "function",
                                "function": {
                                    "name": action.function,
                                    "arguments": json.dumps(action.arguments, ensure_ascii=False),
                                },
                            }
                        ]
                    },
                    "finish_reason": "tool_calls",
                }
            ]
        }
    lines = ["data: " + json.dumps(chunk, ensure_ascii=False), "data: [DONE]", ""]
    return ("\n\n".join(lines) + "\n").encode("utf-8")


def _json_chat_response(payload: dict[str, Any]) -> dict[str, Any]:
    tools = _tools_from_request(payload)
    ping = next((tool for tool in tools if tool.get("name") == "ping"), None)
    if ping is not None:
        message = {
            "role": "assistant",
            "content": "",
            "tool_calls": [
                {
                    "id": "mock-probe-ping",
                    "type": "function",
                    "function": {"name": "ping", "arguments": "{\"ok\":true}"},
                }
            ],
        }
        finish_reason = "tool_calls"
    elif isinstance(payload.get("response_format"), dict):
        message = {"role": "assistant", "content": "{\"ok\":true}"}
        finish_reason = "stop"
    else:
        message = {"role": "assistant", "content": SAFE_BRAIN_REPLY}
        finish_reason = "stop"
    return {
        "id": "mock-chat-completion",
        "object": "chat.completion",
        "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
    }


def _read_body(handler: BaseHTTPRequestHandler) -> bytes:
    try:
        size = int(handler.headers.get("Content-Length", "0"))
    except ValueError as error:
        raise ValueError("invalid content length") from error
    if size < 0 or size > MAX_REQUEST_BYTES:
        raise ValueError("request body size out of range")
    body = handler.rfile.read(size)
    if len(body) != size:
        raise ValueError("truncated request body")
    return body


def _read_exact(stream: Any, size: int) -> bytes:
    chunks = bytearray()
    while len(chunks) < size:
        part = stream.read(size - len(chunks))
        if not part:
            raise EOFError("truncated WebSocket frame")
        chunks.extend(part)
    return bytes(chunks)


def _read_ws_frame(stream: Any) -> tuple[int, bytes, bool]:
    first, second = _read_exact(stream, 2)
    opcode = first & 0x0F
    masked = bool(second & 0x80)
    length = second & 0x7F
    if length == 126:
        length = struct.unpack("!H", _read_exact(stream, 2))[0]
    elif length == 127:
        length = struct.unpack("!Q", _read_exact(stream, 8))[0]
    if length > MAX_REQUEST_BYTES:
        raise ValueError("WebSocket frame is too large")
    mask = _read_exact(stream, 4) if masked else b""
    payload = _read_exact(stream, length)
    if masked:
        payload = bytes(value ^ mask[index % 4] for index, value in enumerate(payload))
    return opcode, payload, masked


def _write_ws_text(stream: Any, value: dict[str, Any]) -> None:
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    if len(payload) < 126:
        header = bytes((0x81, len(payload)))
    elif len(payload) <= 0xFFFF:
        header = bytes((0x81, 126)) + struct.pack("!H", len(payload))
    else:
        header = bytes((0x81, 127)) + struct.pack("!Q", len(payload))
    stream.write(header + payload)
    stream.flush()


class QuietHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server: ThreadingHTTPServer

    def log_message(self, _format: str, *_args: Any) -> None:
        # The server never logs request headers, which may include credentials.
        return

    @property
    def state(self) -> MockState:
        return self.server.state  # type: ignore[attr-defined, no-any-return]

    def _json(self, status: int, value: object) -> None:
        body = json.dumps(value, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)


class BrainHandler(QuietHandler):
    def do_GET(self) -> None:
        if self.path == "/v1/models":
            self._json(200, {"object": "list", "data": [{"id": MODEL_ID, "object": "model"}]})
            return
        if self.path in ("/v1", "/health", "/healthz"):
            self._json(200, {"status": "ok"})
            return
        if self.path.split("?", 1)[0] == "/v1/realtime":
            self._serve_realtime()
            return
        self._json(404, {"error": "not found"})

    def do_POST(self) -> None:
        if self.path != "/v1/chat/completions":
            self._json(404, {"error": "not found"})
            return
        try:
            raw_body = _read_body(self)
            payload = json.loads(raw_body.decode("utf-8"))
            if not isinstance(payload, dict) or not isinstance(payload.get("messages"), list):
                raise ValueError("missing chat messages")
            tools = _tools_from_request(payload)
            streaming = payload.get("stream") is True
            action = self.state.next_action(tools) if streaming else None
            if action is not None and action.function not in {tool.get("name") for tool in tools}:
                self.state.record_error("unsupported_tool")
                raise ValueError("mock action selected a tool not declared by LowFly")
            image_count, valid_image_count = _image_counts(payload)
            self.state.record_request(
                {
                    "path": self.path,
                    "model": payload.get("model"),
                    "stream": payload.get("stream"),
                    "message_count": len(payload["messages"]),
                    "tool_names": [tool["name"] for tool in tools],
                    "image_count": image_count,
                    "valid_image_count": valid_image_count,
                    "canary_in_body": CANARY_SECRET.encode("utf-8") in raw_body,
                    "action": action.operation if action else None,
                }
            )
            if streaming:
                body = _sse_response(action)
                content_type = "text/event-stream; charset=utf-8"
            else:
                body = json.dumps(_json_chat_response(payload), ensure_ascii=False).encode("utf-8")
                content_type = "application/json; charset=utf-8"
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)
        except (ValueError, UnicodeDecodeError, json.JSONDecodeError) as error:
            self.state.record_error(type(error).__name__)
            self._json(400, {"error": "invalid mock request"})

    def _serve_realtime(self) -> None:
        key = self.headers.get("Sec-WebSocket-Key", "")
        try:
            decoded_key = base64.b64decode(key, validate=True)
        except (ValueError, base64.binascii.Error):
            self._json(400, {"error": "invalid WebSocket key"})
            return
        connection_tokens = {
            token.strip().lower()
            for token in self.headers.get("Connection", "").split(",")
        }
        if (
            self.headers.get("Upgrade", "").lower() != "websocket"
            or "upgrade" not in connection_tokens
            or len(decoded_key) != 16
            or self.headers.get("Sec-WebSocket-Version") != "13"
        ):
            self._json(400, {"error": "invalid WebSocket upgrade"})
            return
        accept = base64.b64encode(hashlib.sha1((key + WEBSOCKET_GUID).encode("ascii")).digest()).decode("ascii")
        self.send_response_only(101, "Switching Protocols")
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", accept)
        self.end_headers()
        self.wfile.flush()
        self.close_connection = True
        try:
            _write_ws_text(self.wfile, {"type": "session.created", "session": {"id": "mock-session"}})
            while True:
                opcode, frame, masked = _read_ws_frame(self.rfile)
                if opcode == 8:
                    return
                if opcode != 1 or not masked:
                    raise ValueError("client WebSocket messages must be masked text frames")
                event = json.loads(frame.decode("utf-8"))
                if not isinstance(event, dict) or not isinstance(event.get("type"), str):
                    raise ValueError("Realtime event has no type")
                event_type = event["type"]
                self.state.record_realtime(event_type)
                if event_type == "session.update":
                    session = event.get("session", {})
                    if not isinstance(session, dict):
                        session = {}
                    _write_ws_text(self.wfile, {"type": "session.updated", "session": session})
                elif event_type == "response.create":
                    _write_ws_text(self.wfile, {"type": "response.created", "response": {"id": "mock-response"}})
                    _write_ws_text(
                        self.wfile,
                        {
                            "type": "response.function_call_arguments.done",
                            "call_id": "mock-realtime-call",
                            "name": "semantic_action",
                            "arguments": json.dumps(
                                {
                                    "intent": "focus_window",
                                    "target": "LowFly Realtime Fixture",
                                    "expected_effect": "the fixture has focus",
                                }
                            ),
                        },
                    )
                    return
        except (EOFError, OSError, ValueError, UnicodeDecodeError, json.JSONDecodeError):
            self.state.record_error("realtime_protocol")


class MockServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, state: MockState) -> None:
        super().__init__(("127.0.0.1", 0), BrainHandler)
        self.state = state

    @property
    def base_url(self) -> str:
        host, port = self.server_address
        return f"http://{host}:{port}"


@contextmanager
def running_server(state: MockState | None = None) -> Iterator[MockServer]:
    server = MockServer(state or MockState())
    thread = threading.Thread(target=server.serve_forever, name="lowfly-opera-control-mock", daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


def _http_post(
    url: str,
    data: bytes,
    content_type: str = "application/json",
    extra_headers: dict[str, str] | None = None,
) -> tuple[int, dict[str, str], bytes]:
    headers = {"Content-Type": content_type}
    if extra_headers:
        headers.update(extra_headers)
    request = Request(url, data=data, headers=headers, method="POST")
    try:
        with urlopen(request, timeout=5) as response:
            return response.status, dict(response.headers.items()), response.read()
    except HTTPError as error:
        return error.code, dict(error.headers.items()), error.read()


def _http_get(url: str) -> tuple[int, bytes]:
    with urlopen(url, timeout=5) as response:
        return response.status, response.read()


def _sse_tool_call(body: bytes) -> tuple[str | None, dict[str, Any] | None, str]:
    text_parts: list[str] = []
    for line in body.decode("utf-8").splitlines():
        if not line.startswith("data: ") or line[6:] == "[DONE]":
            continue
        chunk = json.loads(line[6:])
        choices = chunk.get("choices", []) if isinstance(chunk, dict) else []
        if not isinstance(choices, list) or not choices:
            continue
        delta = choices[0].get("delta", {})
        if isinstance(delta.get("content"), str):
            text_parts.append(delta["content"])
        calls = delta.get("tool_calls", [])
        if calls:
            function = calls[0].get("function", {})
            name = function.get("name")
            raw_arguments = function.get("arguments", "{}")
            arguments = json.loads(raw_arguments) if isinstance(raw_arguments, str) else raw_arguments
            return name, arguments, "".join(text_parts)
    return None, None, "".join(text_parts)


def _read_http_headers(sock: socket.socket) -> bytes:
    result = bytearray()
    while not result.endswith(b"\r\n\r\n"):
        chunk = sock.recv(1)
        if not chunk:
            raise EOFError("WebSocket handshake ended early")
        result.extend(chunk)
        if len(result) > 16 * 1024:
            raise ValueError("oversized HTTP headers")
    return bytes(result)


def _send_ws_client_text(sock: socket.socket, value: dict[str, Any]) -> None:
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    mask = os.urandom(4)
    size = len(payload)
    if size < 126:
        header = bytes((0x81, 0x80 | size))
    elif size <= 0xFFFF:
        header = bytes((0x81, 0xFE)) + struct.pack("!H", size)
    else:
        header = bytes((0x81, 0xFF)) + struct.pack("!Q", size)
    masked = bytes(value ^ mask[index % 4] for index, value in enumerate(payload))
    sock.sendall(header + mask + masked)


def _read_ws_client_event(stream: Any) -> dict[str, Any]:
    opcode, payload, masked = _read_ws_frame(stream)
    if opcode != 1 or masked:
        raise ValueError("expected an unmasked server text frame")
    value = json.loads(payload.decode("utf-8"))
    if not isinstance(value, dict):
        raise ValueError("Realtime server event must be an object")
    return value


def _test_realtime_mock(server: MockServer) -> None:
    host, port = server.server_address
    key = base64.b64encode(os.urandom(16)).decode("ascii")
    with socket.create_connection((host, port), timeout=5) as sock:
        sock.settimeout(5)
        reader = sock.makefile("rb", buffering=0)
        request = (
            f"GET /v1/realtime?model={MODEL_ID} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            "Sec-WebSocket-Version: 13\r\n"
            f"Sec-WebSocket-Key: {key}\r\n\r\n"
        )
        sock.sendall(request.encode("ascii"))
        headers = _read_http_headers(sock).decode("ascii")
        if not headers.startswith("HTTP/1.1 101"):
            raise AssertionError(f"Realtime mock did not complete the WebSocket handshake: {headers!r}")
        if f"Sec-WebSocket-Accept: {base64.b64encode(hashlib.sha1((key + WEBSOCKET_GUID).encode()).digest()).decode()}" not in headers:
            raise AssertionError("Realtime mock returned an invalid WebSocket accept key")
        created = _read_ws_client_event(reader)
        if created.get("type") != "session.created":
            raise AssertionError("Realtime mock omitted session.created")
        _send_ws_client_text(sock, {"type": "session.update", "session": {"instructions": "test"}})
        updated = _read_ws_client_event(reader)
        if updated.get("type") != "session.updated":
            raise AssertionError("Realtime mock omitted session.updated")
        _send_ws_client_text(sock, {"type": "response.create", "response": {"modalities": ["text"]}})
        response = _read_ws_client_event(reader)
        call = _read_ws_client_event(reader)
        if response.get("type") != "response.created":
            raise AssertionError("Realtime mock omitted response.created")
        if (
            call.get("type") != "response.function_call_arguments.done"
            or call.get("name") != "semantic_action"
        ):
            raise AssertionError("Realtime mock returned an unexpected function call")


class HarnessUnitTests(unittest.TestCase):
    def test_doctor_json_parser_checks_expected_lowfly_shape(self) -> None:
        report = parse_doctor_json(
            json.dumps(
                {
                    "status": "ok",
                    "checks": [{"name": "http://127.0.0.1:1234", "ok": True, "detail": "Connected", "fix": None}],
                    "next_steps": ["lowfly run --text-only"],
                }
            )
        )
        self.assertEqual(report["status"], "ok")
        self.assertTrue(report["checks"][0]["ok"])
        with self.assertRaises(ValueError):
            parse_doctor_json('{"status":"ok","checks":[{"name":"x","ok":"yes"}],"next_steps":[]}')

    def test_lowfly_json_parser_checks_result_and_error_shapes(self) -> None:
        ready = parse_lowfly_json('{"ok":true,"detail":"ready"}')
        self.assertTrue(ready["ok"])
        self.assertTrue(
            parse_lowfly_json(
                '{"captured":true,"hud_visible":true,"capture_excluded":true,"monitor_healthy":true}'
            )["captured"]
        )
        failed = parse_lowfly_json('{"ok":false,"error":"unavailable","detail":"no display"}')
        self.assertEqual(failed["error"], "unavailable")
        with self.assertRaises(ValueError):
            parse_lowfly_json('{"status":"ok"}')

    def test_openai_mock_sequences_actions_and_never_keeps_canary(self) -> None:
        actions = self_test_actions()
        state = MockState(actions)
        with running_server(state) as server:
            status, models = _http_get(server.base_url + "/v1/models")
            self.assertEqual(status, 200)
            self.assertEqual(json.loads(models)["data"][0]["id"], MODEL_ID)
            tools = [
                {"type": "function", "function": {"name": "semantic_action"}},
                {"type": "function", "function": {"name": "key"}},
            ]
            observed: list[PlannedAction] = []
            for index, expected in enumerate(actions):
                payload = {"model": MODEL_ID, "stream": True, "messages": [{"role": "user", "content": "safe fixture"}], "tools": tools}
                headers = {"Authorization": f"Bearer {CANARY_SECRET}"} if index == 0 else None
                code, response_headers, response = _http_post(
                    server.base_url + "/v1/chat/completions",
                    json.dumps(payload).encode("utf-8"),
                    extra_headers=headers,
                )
                self.assertEqual(code, 200)
                self.assertIn("text/event-stream", response_headers["Content-Type"])
                name, arguments, _ = _sse_tool_call(response)
                self.assertEqual(name, expected.function)
                self.assertEqual(arguments, expected.arguments)
                observed.append(expected)
                self.assertNotIn(CANARY_SECRET, response.decode("utf-8"))
            payload = {"model": MODEL_ID, "stream": True, "messages": [{"role": "user", "content": "safe fixture"}], "tools": tools}
            _, _, final_response = _http_post(server.base_url + "/v1/chat/completions", json.dumps(payload).encode("utf-8"))
            self.assertEqual(_sse_tool_call(final_response), (None, None, SAFE_BRAIN_REPLY))
        self.assertEqual([step.operation for step in observed], ["launch_app", "focus_window", "browser_tab", "close_window"])
        self.assertEqual(state.snapshot("served_actions"), [step.operation for step in actions])
        self.assertTrue(all(not item["canary_in_body"] for item in state.snapshot("brain_requests")))
        self.assertNotIn(CANARY_SECRET, repr(state.snapshot("brain_requests")))
        self.assertEqual(state.snapshot("errors"), [])

    def test_custom_canvas_and_focusable_div_use_mouse_actions_and_deliver_frames(self) -> None:
        html = custom_canvas_html("LowFlyCustomUiSelfTest")
        self.assertIn("<canvas", html.lower())
        self.assertIn('<div id="fallback" tabindex="0">', html)
        self.assertNotRegex(html, r"(?i)<\s*button\b")

        class FixtureStub:
            def custom_targets(self) -> tuple[tuple[float, float], tuple[float, float]]:
                return (0.42, 0.31), (0.42, 0.48)

        tools = [
            {"type": "function", "function": {"name": "move"}},
            {"type": "function", "function": {"name": "click"}},
        ]
        actions = custom_canvas_actions(_tools_from_request({"tools": tools}), FixtureStub())
        self.assertEqual(
            [action.operation for action in actions],
            ["canvas_hover", "canvas_click", "div_hover", "div_click"],
        )
        self.assertEqual([action.function for action in actions], ["move", "click", "move", "click"])

        state = MockState(actions)
        valid_jpeg = _sample_valid_jpeg()
        image = "data:image/jpeg;base64," + base64.b64encode(valid_jpeg).decode("ascii")
        stub_jpeg = b"\xff\xd8\xff\xe0\x00\x02\xff\xd9"
        corrupt_scan = bytearray(valid_jpeg)
        corrupt_scan[-4] = 0xFF
        corrupt_scan[-3] = 0x10
        self.assertFalse(_is_decodable_jpeg(stub_jpeg))
        self.assertFalse(_has_jpeg_frame_and_scan(stub_jpeg))
        self.assertFalse(_has_jpeg_frame_and_scan(bytes(corrupt_scan)))
        self.assertTrue(_is_decodable_jpeg(valid_jpeg))
        self.assertTrue(_has_jpeg_frame_and_scan(valid_jpeg))
        if sys.platform == "win32":
            self.assertFalse(_decode_jpeg_windows(stub_jpeg))
            self.assertTrue(_decode_jpeg_windows(valid_jpeg))
        with running_server(state) as server:
            for expected in actions:
                payload = {
                    "model": MODEL_ID,
                    "stream": True,
                    "messages": [
                        {
                            "role": "user",
                            "content": [
                                {"type": "text", "text": "click the visible custom UI fixture"},
                                {"type": "image_url", "image_url": {"url": image}},
                            ],
                        }
                    ],
                    "tools": tools,
                }
                status, _, response = _http_post(
                    server.base_url + "/v1/chat/completions",
                    json.dumps(payload).encode("utf-8"),
                )
                self.assertEqual(status, 200)
                self.assertEqual(_sse_tool_call(response)[:2], (expected.function, expected.arguments))

        requests = state.snapshot("brain_requests")
        self.assertEqual(state.snapshot("served_actions"), [action.operation for action in actions])
        self.assertTrue(all(request["image_count"] == 1 for request in requests))
        self.assertTrue(all(request["valid_image_count"] == 1 for request in requests))
        self.assertEqual(state.snapshot("errors"), [])

    def test_openai_mock_answers_nonstreaming_doctor_capability_probes(self) -> None:
        with running_server() as server:
            tools = [{"type": "function", "function": {"name": "ping"}}]
            for extra in ({}, {"tools": tools}, {"response_format": {"type": "json_object"}}):
                payload = {"model": MODEL_ID, "stream": False, "messages": [{"role": "user", "content": "test"}], **extra}
                status, headers, body = _http_post(
                    server.base_url + "/v1/chat/completions",
                    json.dumps(payload).encode("utf-8"),
                )
                response = json.loads(body)
                self.assertEqual(status, 200)
                self.assertIn("application/json", headers["Content-Type"])
                self.assertEqual(response["choices"][0]["finish_reason"], "tool_calls" if extra.get("tools") else "stop")
                if extra.get("tools"):
                    self.assertEqual(
                        response["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
                        "ping",
                    )
                if extra.get("response_format"):
                    self.assertEqual(json.loads(response["choices"][0]["message"]["content"]), {"ok": True})

    def test_realtime_mock_handshake_and_function_call(self) -> None:
        state = MockState()
        with running_server(state) as server:
            _test_realtime_mock(server)
        self.assertEqual(state.snapshot("realtime_events"), ["session.update", "response.create"])
        self.assertEqual(state.snapshot("errors"), [])

    def test_config_sets_only_loopback_brain_and_requested_mode(self) -> None:
        config = make_config("http://127.0.0.1:5001/v1", "dry_run")
        self.assertIn('endpoint = "http://127.0.0.1:5001/v1"', config)
        self.assertIn('execution_mode = "dry_run"', config)
        self.assertNotIn("api_key", config)
        with self.assertRaises(ValueError):
            make_config("http://127.0.0.1:5001/v1", "guide")

    def test_live_action_plan_uses_declared_tools_and_test_only_targets(self) -> None:
        class FixtureStub:
            token = "LowFlyControlFixture-test"
            tab_b = "LowFlyControlFixture-test-TAB-B"

        tools = [
            {"name": "semantic_action", "parameters": {"properties": {}, "required": []}},
            {"name": "key", "parameters": {"properties": {"chord": {"type": "array"}}, "required": ["chord"]}},
            {
                "name": "browser_tab",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["next", "previous", "close", "new", "select"]},
                        "window": {"type": "string"},
                    },
                    "required": ["action"],
                },
            },
            {
                "name": "close_window",
                "parameters": {
                    "type": "object",
                    "properties": {"target": {"type": "string"}},
                    "required": ["target"],
                },
            },
        ]
        actions = binary_actions(tools, FixtureStub(), live_window=True)  # type: ignore[arg-type]
        self.assertEqual(
            [action.operation for action in actions],
            ["focus_window", "browser_tab", "close_test_tab", "close_window"],
        )
        self.assertEqual(actions[1].arguments, {"action": "next", "window": FixtureStub.token})
        self.assertEqual(actions[2].arguments, {"action": "close", "window": FixtureStub.token})
        self.assertEqual(actions[3].arguments, {"target": FixtureStub.token})


def _assert_no_canary(label: str, text: str) -> None:
    if CANARY_SECRET in text:
        raise AssertionError(f"{label} contained the fixture canary")


def _stop_process(process: subprocess.Popen[Any], timeout: float = 3) -> None:
    if process.poll() is not None:
        return
    try:
        process.terminate()
        process.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        if os.name == "nt":
            subprocess.run(
                ["taskkill", "/PID", str(process.pid), "/T", "/F"],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
                timeout=5,
            )
        else:
            process.kill()
        process.wait(timeout=timeout)


def run_child(
    command: list[str],
    fixture: "TestWindow",
    isolated_home: Path,
    timeout_seconds: float = 90,
) -> tuple[int, str]:
    # LowFly resolves its private credentials file under the home directory.
    # Keep both CLI children in a fresh temporary home so no user config/env is read.
    child_env = os.environ.copy()
    child_env["HOME"] = str(isolated_home)
    child_env["USERPROFILE"] = str(isolated_home)
    drive, home_path = os.path.splitdrive(str(isolated_home))
    child_env["HOMEDRIVE"] = drive
    child_env["HOMEPATH"] = home_path
    for key_name in (
        "OPENAI_API_KEY",
        "DEEPSEEK_API_KEY",
        "GEMINI_API_KEY",
        "QWEN_API_KEY",
    ):
        child_env.pop(key_name, None)
    process = subprocess.Popen(
        command,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=child_env,
    )
    output: list[str] = []

    def collect_output() -> None:
        assert process.stdout is not None
        output.extend(process.stdout)

    reader = threading.Thread(target=collect_output, name="lowfly-opera-control-output", daemon=True)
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


def _browser_path(browser: str) -> Path | None:
    executable_names = {
        "opera": ("launcher.exe", "opera.exe"),
        "edge": ("msedge.exe",),
        "chrome": ("chrome.exe",),
    }[browser]
    for name in executable_names:
        found = shutil.which(name)
        if found:
            return Path(found).resolve()
    roots: list[Path] = []
    for key in ("LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"):
        value = os.environ.get(key)
        if value:
            roots.append(Path(value))
    relative_paths = {
        "opera": (
            Path("Programs/Opera/launcher.exe"),
            Path("Programs/Opera GX/launcher.exe"),
            Path("Opera/launcher.exe"),
        ),
        "edge": (Path("Microsoft/Edge/Application/msedge.exe"),),
        "chrome": (Path("Google/Chrome/Application/chrome.exe"),),
    }[browser]
    for root in roots:
        for relative in relative_paths:
            candidate = root / relative
            if candidate.is_file():
                return candidate.resolve()
    return None


def _windows_with_title(fragment: str) -> list[tuple[int, str, int]]:
    if os.name != "nt":
        return []
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.WinDLL("user32", use_last_error=True)
    windows: list[tuple[int, str, int]] = []
    enum_callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user32.EnumWindows.argtypes = [enum_callback, wintypes.LPARAM]
    user32.EnumWindows.restype = wintypes.BOOL
    user32.IsWindowVisible.argtypes = [wintypes.HWND]
    user32.GetWindowTextLengthW.argtypes = [wintypes.HWND]
    user32.GetWindowTextLengthW.restype = ctypes.c_int
    user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]

    def callback(hwnd: int, _data: int) -> bool:
        if not user32.IsWindowVisible(hwnd):
            return True
        length = user32.GetWindowTextLengthW(hwnd)
        if length <= 0:
            return True
        title = ctypes.create_unicode_buffer(length + 1)
        user32.GetWindowTextW(hwnd, title, length + 1)
        if fragment.casefold() in title.value.casefold():
            pid = wintypes.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            windows.append((int(hwnd), title.value, int(pid.value)))
        return True

    user32.EnumWindows(enum_callback(callback), 0)
    return windows


def _is_foreground_title(fragment: str) -> bool:
    if os.name != "nt":
        return False
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.GetForegroundWindow.restype = wintypes.HWND
    user32.GetWindowTextLengthW.argtypes = [wintypes.HWND]
    user32.GetWindowTextLengthW.restype = ctypes.c_int
    user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    hwnd = user32.GetForegroundWindow()
    if not hwnd:
        return False
    length = user32.GetWindowTextLengthW(hwnd)
    title = ctypes.create_unicode_buffer(length + 1)
    user32.GetWindowTextW(hwnd, title, length + 1)
    return fragment.casefold() in title.value.casefold()


def _wait_until(predicate: Callable[[], bool], timeout: float = 12) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.1)
    return predicate()


class TestWindow:
    """A two-tab Tk fixture or a two-tab browser with a private temporary profile."""

    def __init__(self, browser: str | None, temp_dir: Path, custom_canvas: bool = False) -> None:
        self.token = f"LowFlyControlFixture-{os.getpid()}-{int(time.time() * 1000)}"
        self.requested_browser = browser
        self.custom_canvas = custom_canvas
        self.browser = browser if browser and _browser_path(browser) is not None else None
        self.browser_fallback = browser is not None and self.browser is None
        self.process: subprocess.Popen[Any] | None = None
        self.browser_pids: set[int] = set()
        self.root: tk.Tk | None = None
        self.notebook: ttk.Notebook | None = None
        self.pages: dict[str, ttk.Frame] = {}
        self.closed = False
        self.profile_dir: Path | None = None
        self.html_dir = temp_dir / "pages"
        self.html_dir.mkdir()
        self.tab_a = self.token + "-TAB-A"
        self.tab_b = self.token + "-TAB-B"
        tab_a_html = (
            custom_canvas_html(self.token)
            if custom_canvas
            else f"<!doctype html><meta charset='utf-8'><title>{self.tab_a}</title><body><h1>{self.tab_a}</h1><p>Local test page A.</p></body>"
        )
        (self.html_dir / "tab-a.html").write_text(tab_a_html, encoding="utf-8")
        (self.html_dir / "tab-b.html").write_text(
            f"<!doctype html><meta charset='utf-8'><title>{self.tab_b}</title><body><h1>{self.tab_b}</h1><p>Local test page B.</p></body>",
            encoding="utf-8",
        )
        try:
            if self.browser:
                executable = _browser_path(self.browser)
                assert executable is not None
                self._start_browser(executable)
                if self.custom_canvas:
                    self._position_custom_browser()
            else:
                self._start_tk()
        except BaseException:
            self.close()
            raise

    def _start_tk(self) -> None:
        self.root = tk.Tk()
        self.root.title(self.tab_a)
        self.root.geometry("480x220+80+80")
        self.root.resizable(False, False)
        self.notebook = ttk.Notebook(self.root)
        self.notebook.pack(fill="both", expand=True, padx=12, pady=12)
        for suffix, label in (("A", self.tab_a), ("B", self.tab_b)):
            frame = ttk.Frame(self.notebook, padding=18)
            ttk.Label(frame, text=label, font=("Segoe UI", 12, "bold")).pack(anchor="w")
            ttk.Label(frame, text="Local LowFly control fixture; no external content.").pack(anchor="w", pady=(8, 0))
            self.notebook.add(frame, text=f"Test tab {suffix}")
            self.pages[suffix] = frame
        self.notebook.select(self.pages["A"])
        self.notebook.bind("<<NotebookTabChanged>>", self._on_tk_tab_change)
        self.root.bind_all("<Control-Tab>", self._on_tk_next_tab)
        self.root.bind_all("<Control-w>", self._on_tk_close_tab)
        self.root.bind_all("<Control-W>", self._on_tk_close_tab)
        self.root.attributes("-topmost", True)
        self.root.deiconify()
        self.root.lift()
        self.root.update_idletasks()
        self.root.update()

    def _on_tk_tab_change(self, _event: Any) -> None:
        if self.root is None or self.notebook is None or self.closed:
            return
        selected = self.notebook.select()
        suffix = "A" if selected == str(self.pages.get("A")) else "B"
        self.root.title(self.tab_a if suffix == "A" else self.tab_b)

    def _on_tk_next_tab(self, _event: Any) -> str:
        if self.notebook is not None and not self.closed:
            current = self.notebook.select()
            self.notebook.select(self.pages["B"] if current == str(self.pages["A"]) else self.pages["A"])
        return "break"

    def _on_tk_close_tab(self, _event: Any) -> str:
        if self.notebook is None or self.root is None or self.closed:
            return "break"
        current = self.notebook.select()
        if current:
            self.notebook.forget(current)
        if not self.notebook.tabs():
            self.closed = True
            self.root.destroy()
        else:
            self.notebook.select(self.notebook.tabs()[0])
        return "break"

    def _start_browser(self, executable: Path) -> None:
        self.profile_dir = self.html_dir.parent / "browser-profile"
        self.profile_dir.mkdir()
        existing_pids = {pid for _, _, pid in _windows_with_title("")}
        command = [
            str(executable),
            f"--user-data-dir={self.profile_dir}",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--disable-background-networking",
            "--new-window",
            (self.html_dir / "tab-b.html").as_uri(),
            (self.html_dir / "tab-a.html").as_uri(),
        ]
        creationflags = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
        self.process = subprocess.Popen(
            command,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            creationflags=creationflags,
        )
        if not _wait_until(lambda: bool(_windows_with_title(self.token)), timeout=20):
            raise RuntimeError(f"{self.browser} did not open the controlled local fixture")
        spawned_pids = {pid for _, _, pid in _windows_with_title(self.token)} - existing_pids
        if self.process.pid not in existing_pids:
            spawned_pids.add(self.process.pid)
        self.browser_pids = spawned_pids

    def _position_custom_browser(self) -> None:
        if os.name != "nt":
            raise RuntimeError("--custom-canvas requires a Windows browser window")
        windows = _windows_with_title(self.token)
        if not windows:
            raise RuntimeError("custom canvas browser window disappeared during setup")
        import ctypes
        from ctypes import wintypes

        user32 = ctypes.WinDLL("user32", use_last_error=True)
        user32.SetWindowPos.argtypes = [
            wintypes.HWND,
            wintypes.HWND,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_int,
            wintypes.UINT,
        ]
        user32.SetWindowPos.restype = wintypes.BOOL
        hwnd = wintypes.HWND(windows[0][0])
        if not user32.SetWindowPos(hwnd, None, 70, 70, 760, 560, 0x0040):
            raise ctypes.WinError(ctypes.get_last_error())

    def custom_targets(self) -> tuple[tuple[float, float], tuple[float, float]]:
        if not self.custom_canvas or self.browser is None or os.name != "nt":
            raise RuntimeError("custom canvas coordinates require the live browser fixture")
        windows = _windows_with_title(self.token)
        if not windows:
            raise RuntimeError("custom canvas browser window is not visible")
        import ctypes
        from ctypes import wintypes

        user32 = ctypes.WinDLL("user32", use_last_error=True)
        user32.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
        user32.GetClientRect.restype = wintypes.BOOL
        user32.ClientToScreen.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.POINT)]
        user32.ClientToScreen.restype = wintypes.BOOL
        user32.GetSystemMetrics.argtypes = [ctypes.c_int]
        user32.GetSystemMetrics.restype = ctypes.c_int
        hwnd = wintypes.HWND(windows[0][0])
        client = wintypes.RECT()
        origin = wintypes.POINT(0, 0)
        if not user32.GetClientRect(hwnd, ctypes.byref(client)):
            raise ctypes.WinError(ctypes.get_last_error())
        if not user32.ClientToScreen(hwnd, ctypes.byref(origin)):
            raise ctypes.WinError(ctypes.get_last_error())
        if client.right - client.left < 350 or client.bottom - client.top < 260:
            raise RuntimeError("custom canvas browser viewport is too small")

        left = user32.GetSystemMetrics(76)
        top = user32.GetSystemMetrics(77)
        width = user32.GetSystemMetrics(78)
        height = user32.GetSystemMetrics(79)
        if width <= 1 or height <= 1:
            raise RuntimeError("virtual desktop bounds are unavailable")

        def normalized(client_x: int, client_y: int) -> tuple[float, float]:
            screen_x = origin.x + client_x
            screen_y = origin.y + client_y
            return (
                (screen_x - left) / (width - 1),
                (screen_y - top) / (height - 1),
            )

        # The fixture stylesheet places the canvas at (32, 32), then the div
        # 124 pixels below it. These points land well inside both hit regions.
        canvas = normalized(32 + 120, 32 + 50)
        fallback = normalized(32 + 120, 32 + 100 + 24 + 30)
        return canvas, fallback

    def custom_controls_clicked(self) -> bool:
        if not self.custom_canvas:
            return False
        titles = [title for _, title, _ in _windows_with_title(self.token)]
        return any("-CANVAS-CLICKED-DIV-CLICKED" in title for title in titles)

    def pump(self) -> None:
        if self.root is None or self.closed:
            return
        try:
            self.root.update()
        except tk.TclError:
            self.closed = True

    def has_window(self) -> bool:
        if self.root is not None:
            self.pump()
            return not self.closed
        return bool(_windows_with_title(self.token))

    def active_tab_is_b(self) -> bool:
        if self.root is not None:
            return bool(self.root and self.tab_b in self.root.title())
        return _wait_until(lambda: any(self.tab_b in title for _, title, _ in _windows_with_title(self.token)), 5)

    def active_tab_is_a(self) -> bool:
        if self.root is not None:
            return bool(self.root and self.tab_a in self.root.title())
        return _wait_until(lambda: any(self.tab_a in title for _, title, _ in _windows_with_title(self.token)), 5)

    def focused(self) -> bool:
        return _is_foreground_title(self.token)

    def close(self) -> None:
        if self.root is not None:
            try:
                self.root.destroy()
            except tk.TclError:
                pass
            self.closed = True
        window_pids = set(self.browser_pids)
        for hwnd, _title, pid in _windows_with_title(self.token):
            if pid in self.browser_pids:
                window_pids.add(pid)
            if os.name == "nt":
                import ctypes
                from ctypes import wintypes

                user32 = ctypes.WinDLL("user32", use_last_error=True)
                user32.PostMessageW.argtypes = [
                    wintypes.HWND,
                    wintypes.UINT,
                    wintypes.WPARAM,
                    wintypes.LPARAM,
                ]
                user32.PostMessageW(hwnd, 0x0010, 0, 0)  # WM_CLOSE
        for pid in window_pids:
            subprocess.run(
                ["taskkill", "/PID", str(pid), "/T", "/F"],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
                timeout=5,
            )
        if self.process is not None and self.process.poll() is None:
            _stop_process(self.process)
        if not _wait_until(lambda: not _windows_with_title(self.token), timeout=5):
            raise AssertionError("controlled fixture window survived cleanup")


def _browser_action_arguments(
    function: dict[str, Any],
    choices: tuple[str, ...],
    target_value: str,
) -> dict[str, Any] | None:
    parameters = function.get("parameters")
    if not isinstance(parameters, dict):
        return None
    properties = parameters.get("properties", {})
    required = parameters.get("required", [])
    if not isinstance(properties, dict) or not isinstance(required, list):
        return None
    arguments: dict[str, Any] = {}
    for name, schema in properties.items():
        if name not in required and name not in {
            "direction",
            "action",
            "command",
            "operation",
            "target",
            "title",
            "query",
            "window",
            "window_title",
            "index",
            "tab_index",
            "position",
        }:
            continue
        if name in required and not isinstance(schema, dict):
            return None
        if not isinstance(schema, dict):
            continue
        enum = schema.get("enum")
        if isinstance(enum, list):
            fallback_terms = (
                ("close", "close_window", "close_tab")
                if any("close" in choice for choice in choices)
                else ("next", "switch", "forward", "advance", "activate")
            )
            selected = next(
                (choice for choice in choices if choice in enum),
                next(
                    (
                        value
                        for value in enum
                        if isinstance(value, str)
                        and any(term in value.casefold() for term in fallback_terms)
                    ),
                    None,
                ),
            )
            if selected is None:
                return None
            arguments[name] = selected
        elif name in {"direction", "action", "command", "operation"}:
            arguments[name] = choices[0]
        elif name in {"target", "title", "query", "window", "window_title"}:
            arguments[name] = target_value
        elif name in {"index", "tab_index", "position"}:
            description = str(schema.get("description", "")).casefold()
            arguments[name] = 2 if "1-based" in description or "one-based" in description else 1
        elif name in required:
            return None
    return arguments


def binary_actions(
    tools: list[dict[str, Any]],
    fixture: TestWindow,
    live_window: bool,
    custom_canvas: bool = False,
) -> list[PlannedAction]:
    available = {tool.get("name"): tool for tool in tools if isinstance(tool.get("name"), str)}
    if custom_canvas:
        return custom_canvas_actions(list(available.values()), fixture)
    if "semantic_action" not in available:
        return []
    actions = [
        PlannedAction(
            "focus_window",
            "semantic_action",
            {
                "intent": "focus_window",
                "target": fixture.token,
                "expected_effect": "the uniquely named controlled fixture has focus",
            },
        )
    ]
    if not live_window:
        return actions
    browser_tool = available.get("browser_tab")
    browser_arguments = (
        _browser_action_arguments(
            browser_tool,
            ("next", "next_tab", "forward", "switch_next", "activate_next"),
            fixture.token,
        )
        if browser_tool
        else None
    )
    if browser_tool is not None and browser_arguments is not None:
        actions.append(PlannedAction("browser_tab", "browser_tab", browser_arguments))
    else:
        return actions
    close_tab_arguments = _browser_action_arguments(
        browser_tool,
        ("close", "close_tab"),
        fixture.token,
    )
    if close_tab_arguments is not None:
        actions.append(PlannedAction("close_test_tab", "browser_tab", close_tab_arguments))
    close_tool = available.get("close_window")
    close_arguments = (
        _browser_action_arguments(close_tool, ("close", "close_window"), fixture.token)
        if close_tool
        else None
    )
    if close_tool is not None and close_arguments is not None:
        actions.append(PlannedAction("close_window", "close_window", close_arguments))
    return actions


def _assert_doctor_endpoint(report: dict[str, Any], endpoint: str) -> None:
    origin = endpoint.split("/v1", 1)[0]
    matching = [check for check in report["checks"] if check["name"] == origin]
    if not matching or matching[-1]["ok"] is not True:
        raise AssertionError(f"doctor did not confirm loopback Brain origin {origin}")


def run_binary(
    binary: Path,
    browser: str | None,
    dry_run: bool,
    live_window: bool,
    custom_canvas: bool = False,
) -> int:
    if os.name != "nt":
        raise RuntimeError("--binary is a Windows desktop verification mode")
    binary = binary.expanduser().resolve()
    if not binary.is_file():
        raise FileNotFoundError(f"LowFly binary not found: {binary}")
    if dry_run and live_window:
        raise ValueError("--dry-run and --live-window cannot be combined")
    if custom_canvas and (dry_run or live_window):
        raise ValueError("--custom-canvas cannot be combined with --dry-run or --live-window")
    if custom_canvas and browser is None:
        raise ValueError("--custom-canvas requires --browser opera, edge, or chrome")

    def _guard_live_action(action: PlannedAction) -> str | None:
        if live_window and action.operation in {"browser_tab", "close_test_tab", "close_window"}:
            if not fixture.focused():
                return f"fixture_not_focused_before_{action.operation}"
        return None

    state = MockState(
        action_factory=lambda tools: binary_actions(tools, fixture, live_window, custom_canvas),
        action_guard=_guard_live_action,
    )
    with tempfile.TemporaryDirectory(prefix="lowfly-opera-control-") as temp_name:
        temp_dir = Path(temp_name)
        isolated_home = temp_dir / "isolated-home"
        isolated_home.mkdir()
        fixture = TestWindow(browser, temp_dir, custom_canvas)
        try:
            if fixture.browser_fallback:
                print(f"{browser} not found; using a private two-tab Tk test window")
            if custom_canvas and fixture.browser is None:
                raise RuntimeError(f"{browser} was not found; a live Chromium browser is required for --custom-canvas")
            mode = "dry_run" if dry_run else "standard"
            with running_server(state) as brain:
                endpoint = brain.base_url + "/v1"
                config_path = temp_dir / "lowfly.toml"
                config_path.write_text(make_config(endpoint, mode), encoding="utf-8")
                doctor_code, doctor_output = run_child(
                    [str(binary), "--config", str(config_path), "doctor", "--probe", "--json"],
                    fixture,
                    isolated_home,
                )
                _assert_no_canary("doctor output", doctor_output)
                if doctor_code != 0:
                    raise RuntimeError(f"doctor --probe --json exited {doctor_code}: {doctor_output.strip()}")
                doctor_report = parse_doctor_json(doctor_output)
                _assert_doctor_endpoint(doctor_report, endpoint)

                if custom_canvas:
                    prompt = (
                        f"Use only the custom UI page in {fixture.token}. Move onto the canvas tile and click it, "
                        "then move onto the focusable div and click it. Do not use keyboard or window controls."
                    )
                else:
                    prompt = (
                        f"Use only the controlled test window {fixture.token}. Focus it. "
                        + ("Switch to the next test tab, close that test tab, then close the remaining test window." if live_window else "Do not change tabs or close the window.")
                    )
                run_code, run_output = run_child(
                    [
                        str(binary),
                        "--config",
                        str(config_path),
                        "run",
                        "--text-only",
                        "--headless",
                        "--prompt",
                        prompt,
                    ],
                    fixture,
                    isolated_home,
                )
                _assert_no_canary("run output", run_output)
                if run_code != 0:
                    details = run_output.strip()
                    suffix = f":\n{details}" if details else ""
                    raise RuntimeError(f"run --text-only exited {run_code}{suffix}")

                requests = state.snapshot("brain_requests")
                if not requests:
                    raise AssertionError("MockBrain did not receive a chat completion request")
                if any(request["model"] != MODEL_ID for request in requests):
                    raise AssertionError("MockBrain received an unexpected LowFly request")
                if any(request["action"] and request["stream"] is not True for request in requests):
                    raise AssertionError("LowFly action requests must use the streaming tool-call path")
                if any(request["canary_in_body"] for request in requests):
                    raise AssertionError("fixture canary appeared in a Brain request")
                if custom_canvas:
                    if any(request["image_count"] != request["valid_image_count"] for request in requests):
                        raise AssertionError("custom UI request contained an undecodable JPEG frame")
                    if not all(
                        request["valid_image_count"] >= 1
                        for request in requests
                        if request["action"]
                    ):
                        raise AssertionError("custom UI screenshot was not delivered as a valid JPEG frame")
                if state.snapshot("errors"):
                    raise AssertionError("MockBrain rejected a request")
                served = state.snapshot("served_actions")
                if custom_canvas:
                    expected = ["canvas_hover", "canvas_click", "div_hover", "div_click"]
                else:
                    expected = ["focus_window"] if not live_window else ["focus_window", "browser_tab", "close_test_tab", "close_window"]
                if served != expected:
                    raise AssertionError(f"MockBrain action sequence differed: {served!r} != {expected!r}")

                if custom_canvas:
                    if not _wait_until(fixture.custom_controls_clicked, 6):
                        raise AssertionError("canvas and focusable div did not both receive their clicks")
                    print("custom canvas and focusable div: PASS (mouse moves and clicks executed)")
                    print("desktop capture: PASS (a valid JPEG frame reached MockBrain)")
                elif dry_run:
                    if not fixture.has_window():
                        raise AssertionError("dry-run unexpectedly closed the controlled fixture")
                    print("doctor --probe --json: PASS (loopback Brain check succeeded)")
                    print("run --text-only --headless: PASS (dry-run plan parsed; fixture untouched)")
                elif live_window:
                    if "browser_tab" in state.snapshot("served_actions") and not fixture.active_tab_is_b():
                        # A named browser_tab tool may use a different direction convention; the
                        # observable page change remains the success criterion.
                        raise AssertionError("browser_tab did not activate the second local test tab")
                    if not _wait_until(lambda: fixture.active_tab_is_a() and fixture.has_window(), 6):
                        raise AssertionError("closing the test tab did not leave only test tab A")
                    if not _wait_until(lambda: not fixture.has_window(), 12):
                        raise AssertionError("close_window did not close the controlled test window")
                    print("focus_window: PASS (the uniquely named fixture received focus)")
                    print("browser_tab: PASS (only the controlled local test tab was selected)")
                    print("close_window: PASS (the controlled test window disappeared)")
                else:
                    if not fixture.focused():
                        raise AssertionError("focus_window did not activate the controlled fixture")
                    print("doctor --probe --json: PASS (loopback Brain check succeeded)")
                    print("focus_window: PASS (the uniquely named fixture received focus)")
                print("MockBrain: PASS (deterministic OpenAI-compatible tool-call sequence; no canary leak)")
                return 0
        finally:
            fixture.close()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Run deterministic LowFly browser and window control checks.")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--self-test", action="store_true", help="run stdlib tests without a desktop or LowFly binary")
    mode.add_argument("--binary", type=Path, metavar="LOWFLY.EXE", help="run the Windows check against a compiled binary")
    parser.add_argument("--browser", choices=("opera", "edge", "chrome"), help="use a private browser profile for the test tabs")
    action_mode = parser.add_mutually_exclusive_group()
    action_mode.add_argument("--dry-run", action="store_true", help="configure LowFly with execution_mode = dry_run")
    action_mode.add_argument("--live-window", action="store_true", help="switch and close only the fixture's local test tabs")
    action_mode.add_argument(
        "--custom-canvas",
        action="store_true",
        help="exercise canvas and focusable div controls in a private browser window",
    )
    args = parser.parse_args(argv)
    if sys.version_info < (3, 11):
        parser.error("Python 3.11 or later is required")
    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(HarnessUnitTests)
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1
    try:
        return run_binary(
            args.binary,
            args.browser,
            args.dry_run,
            args.live_window,
            args.custom_canvas,
        )
    except Exception as error:
        print(f"Browser/control verification failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
