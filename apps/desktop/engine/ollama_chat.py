"""Text-only bridge to the user's local Ollama server.

This module uses the pinned Freefall OpenAI-compatible provider directly.
It never creates a Freefall task session, reads screen/audio, or supplies
tools to a model.
"""

from __future__ import annotations

import asyncio
import json
import re
import sys
from dataclasses import dataclass
from typing import AsyncIterator, Sequence

import httpx

from freefall.providers import _http
from freefall.providers.base import Message, ProviderError
from freefall.providers.openai_compatible import OpenAICompatibleProvider

OLLAMA_ORIGIN = "http://127.0.0.1:11434"
OLLAMA_BASE_URL = f"{OLLAMA_ORIGIN}/v1"
MAX_PROMPT_CHARS = 500
MAX_MESSAGES = 12
MAX_CONTEXT_CHARS = 12_000
MAX_ASSISTANT_MESSAGE_CHARS = 5_000
MAX_MODEL_CHARS = 160
MAX_MODELS = 200
MAX_MODEL_LIST_BYTES = 512_000
MODEL_LIST_TIMEOUT_S = 3.0
MAX_REQUEST_BYTES = 65_536
MAX_OUTPUT_CHARS = 16_000

SYSTEM_PROMPT = (
    "Você é TENET, um assistente pessoal que conversa em português brasileiro. "
    "Responda com clareza e não diga que executou ações no computador. "
    "Neste modo você só conversa por texto e não controla aplicativos."
)


class OllamaClientError(RuntimeError):
    """A short, safe error suitable for the product interface."""


@dataclass(frozen=True)
class OllamaModel:
    name: str
    size_bytes: int | None


def _model_name(value: object) -> str | None:
    if not isinstance(value, dict):
        return None
    name = value.get("model") or value.get("name")
    if not isinstance(name, str):
        return None
    name = name.strip()
    if not name or len(name) > MAX_MODEL_CHARS or any(ord(char) < 32 for char in name):
        return None
    return name


def _is_local_model(value: object, name: str) -> bool:
    """Fail closed for models the Ollama catalog identifies as remote/unknown."""
    if not isinstance(value, dict):
        return False
    remote_model = value.get("remote_model")
    remote_host = value.get("remote_host")
    size = value.get("size")
    cloud_tag = re.search(r"(?:^|[:.-])cloud(?:$|[:.-])", name.casefold())
    return (
        not (isinstance(remote_model, str) and remote_model.strip())
        and not (isinstance(remote_host, str) and remote_host.strip())
        and not cloud_tag
        and isinstance(size, int)
        and not isinstance(size, bool)
        and size > 0
    )


async def list_models() -> list[OllamaModel]:
    """Return models Ollama already lists; this never pulls or downloads one."""
    client = _http.client(OLLAMA_ORIGIN)
    try:
        async with client.stream(
            "GET",
            f"{OLLAMA_ORIGIN}/api/tags",
            timeout=MODEL_LIST_TIMEOUT_S,
        ) as response:
            if response.status_code >= 400:
                raise OllamaClientError(f"Ollama recusou a consulta de modelos (HTTP {response.status_code}).")
            body = bytearray()
            async for chunk in response.aiter_bytes():
                if len(body) + len(chunk) > MAX_MODEL_LIST_BYTES:
                    raise OllamaClientError("Ollama retornou uma lista de modelos grande demais.")
                body.extend(chunk)
        payload = json.loads(body)
    except OllamaClientError:
        raise
    except httpx.HTTPError as exc:
        raise OllamaClientError(
            "Ollama não respondeu em 127.0.0.1:11434. Inicie o servidor local e tente novamente."
        ) from exc
    except ValueError as exc:
        raise OllamaClientError("Ollama retornou uma lista de modelos inválida.") from exc
    if not isinstance(payload, dict) or not isinstance(payload.get("models"), list):
        raise OllamaClientError("Ollama retornou uma lista de modelos inválida.")

    models: list[OllamaModel] = []
    seen: set[str] = set()
    for item in payload["models"]:
        name = _model_name(item)
        if not name or name in seen or not _is_local_model(item, name):
            continue
        size = item.get("size") if isinstance(item, dict) else None
        size_bytes = size
        models.append(OllamaModel(name=name, size_bytes=size_bytes))
        seen.add(name)
        if len(models) == MAX_MODELS:
            break
    return models


def validate_chat_input(model: str, messages: Sequence[Message]) -> tuple[str, list[Message]]:
    if not isinstance(model, str):
        raise OllamaClientError("Selecione um modelo local válido do Ollama.")
    model = model.strip()
    if not model or len(model) > MAX_MODEL_CHARS or any(ord(char) < 32 for char in model):
        raise OllamaClientError("Selecione um modelo local válido do Ollama.")
    if not isinstance(messages, (list, tuple)) or not messages or len(messages) > MAX_MESSAGES:
        raise OllamaClientError("O histórico de conversa enviado é inválido.")

    normalized: list[Message] = []
    total_chars = 0
    for index, message in enumerate(messages):
        if not isinstance(message, Message) or message.role not in ("user", "assistant") or not isinstance(message.content, str):
            raise OllamaClientError("O histórico de conversa enviado é inválido.")
        content = message.content.strip()
        if not content:
            raise OllamaClientError("O histórico de conversa enviado é inválido.")
        if message.role == "user" and len(content) > MAX_PROMPT_CHARS:
            raise OllamaClientError("Cada mensagem do usuário pode ter até 500 caracteres.")
        if message.role == "assistant" and len(content) > MAX_ASSISTANT_MESSAGE_CHARS:
            raise OllamaClientError("O histórico de conversa enviado é inválido.")
        expected_role = "user" if index % 2 == 0 else "assistant"
        if message.role != expected_role:
            raise OllamaClientError("O histórico de conversa enviado é inválido.")
        total_chars += len(content)
        normalized.append(Message(message.role, content))

    if normalized[-1].role != "user":
        raise OllamaClientError("O histórico de conversa enviado é inválido.")
    if total_chars > MAX_CONTEXT_CHARS:
        raise OllamaClientError("A conversa excedeu o limite de contexto temporário.")
    return model, normalized


async def stream_chat(model: str, messages: Sequence[Message]) -> AsyncIterator[str]:
    """Stream a text-only answer from an installed local Ollama model."""
    model, messages = validate_chat_input(model, messages)
    models = await list_models()
    if not any(item.name == model for item in models):
        raise OllamaClientError("Esse modelo não está disponível no Ollama. Atualize a lista e escolha outro.")

    provider = OpenAICompatibleProvider(
        model=model,
        api_key=None,
        base_url=OLLAMA_BASE_URL,
        vendor="ollama",
        think_off=True,
    )
    output_chars = 0
    try:
        async for token in provider.stream(
            [Message("system", SYSTEM_PROMPT), *messages],
            images=(),
            tools=(),
            max_tokens=600,
        ):
            output_chars += len(token)
            if output_chars > MAX_OUTPUT_CHARS:
                raise OllamaClientError("A resposta excedeu o limite de tamanho do chat local.")
            yield token
    except OllamaClientError:
        raise
    except httpx.ConnectError as exc:
        raise OllamaClientError("A conexão com Ollama foi interrompida. Verifique o servidor local.") from exc
    except httpx.TimeoutException as exc:
        raise OllamaClientError("O Ollama excedeu o tempo limite. Tente novamente ou escolha outro modelo.") from exc
    except httpx.TransportError as exc:
        raise OllamaClientError("A conexão com Ollama foi interrompida. Verifique o servidor local.") from exc
    except ProviderError as exc:
        if exc.status == 404:
            message = "O Ollama não conseguiu usar esse modelo. Atualize a lista e escolha um modelo compatível."
        elif exc.status in (401, 403):
            message = "O servidor Ollama recusou a solicitação. TENET não envia credenciais nesta versão."
        elif exc.status is not None:
            message = f"O Ollama respondeu com erro HTTP {exc.status}. Verifique o servidor local."
        else:
            message = "O Ollama não conseguiu responder. Verifique o servidor local e tente novamente."
        raise OllamaClientError(message) from exc


def _write_event(event: dict[str, str]) -> None:
    sys.stdout.write(json.dumps(event, ensure_ascii=False, separators=(",", ":")) + "\n")
    sys.stdout.flush()


async def _run_list() -> int:
    try:
        models = await list_models()
    except OllamaClientError as exc:
        _write_event({"type": "error", "message": str(exc)})
        return 2
    sys.stdout.write(
        json.dumps(
            {"models": [{"name": model.name, "sizeBytes": model.size_bytes} for model in models]},
            ensure_ascii=False,
            separators=(",", ":"),
        )
        + "\n"
    )
    sys.stdout.flush()
    return 0


async def _run_chat() -> int:
    try:
        raw = sys.stdin.buffer.read(MAX_REQUEST_BYTES + 1)
        if len(raw) > MAX_REQUEST_BYTES:
            raise OllamaClientError("A solicitação do chat excedeu o limite permitido.")
        request = json.loads(raw)
        if not isinstance(request, dict) or set(request) != {"model", "messages"}:
            raise OllamaClientError("A solicitação do chat está incompleta.")
        if not isinstance(request["model"], str) or not isinstance(request["messages"], list):
            raise OllamaClientError("A solicitação do chat está incompleta.")
        messages: list[Message] = []
        for item in request["messages"]:
            if not isinstance(item, dict) or set(item) != {"role", "content"}:
                raise OllamaClientError("O histórico de conversa enviado é inválido.")
            if not isinstance(item["role"], str) or not isinstance(item["content"], str):
                raise OllamaClientError("O histórico de conversa enviado é inválido.")
            messages.append(Message(item["role"], item["content"]))
        async for token in stream_chat(request["model"], messages):
            _write_event({"type": "delta", "text": token})
    except (OllamaClientError, json.JSONDecodeError, UnicodeDecodeError) as exc:
        message = str(exc) if isinstance(exc, OllamaClientError) else "A solicitação do chat não pôde ser lida."
        _write_event({"type": "error", "message": message})
        return 2
    _write_event({"type": "done", "text": ""})
    return 0


def main(argv: list[str] | None = None) -> int:
    args = argv if argv is not None else sys.argv[1:]
    if args == ["list"]:
        return asyncio.run(_run_list())
    if args == ["chat"]:
        return asyncio.run(_run_chat())
    _write_event({"type": "error", "message": "Modo do bridge local inválido."})
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
