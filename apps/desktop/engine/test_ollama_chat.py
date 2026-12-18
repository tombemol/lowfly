import io
import json
import unittest
from unittest.mock import patch

import httpx

from freefall.providers import _http
from freefall.providers.base import Message
from ollama_chat import OllamaClientError, OllamaModel, _run_chat, list_models, stream_chat


class OllamaChatTests(unittest.IsolatedAsyncioTestCase):
    async def test_lists_only_models_reported_by_the_local_server(self):
        requests = []

        def handle(request):
            requests.append(request)
            self.assertEqual(request.method, "GET")
            self.assertEqual(request.url.host, "127.0.0.1")
            self.assertEqual(request.url.path, "/api/tags")
            return httpx.Response(
                200,
                json={"models": [
                    {"name": "qwen3:4b", "model": "qwen3:4b", "size": 4_000_000_000},
                    {"name": "llama3.2:3b", "model": "llama3.2:3b", "size": 3_000_000_000},
                    {"name": "gemma4:cloud", "model": "gemma4:cloud", "size": 0},
                    {"name": "gpt-oss:120b-cloud", "model": "gpt-oss:120b-cloud", "size": 0},
                    {"name": "remote-alias", "model": "remote-alias", "size": 1, "remote_host": "https://ollama.com"},
                    {"name": "remote-model", "model": "remote-model", "size": 1, "remote_model": "upstream"},
                    {"name": "unknown-size", "model": "unknown-size"},
                ]},
            )

        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            with patch.object(_http, "client", return_value=client):
                models = await list_models()

        self.assertEqual(models, [
            OllamaModel(name="qwen3:4b", size_bytes=4_000_000_000),
            OllamaModel(name="llama3.2:3b", size_bytes=3_000_000_000),
        ])
        self.assertEqual(len(requests), 1)

    async def test_chat_catalog_excludes_cloud_remote_and_unverified_models(self):
        def handle(request):
            if request.url.path == "/api/tags":
                return httpx.Response(200, json={"models": [
                    {"name": "qwen3:4b", "size": 4_000_000_000},
                    {"name": "gemma4:cloud", "size": 0},
                    {"name": "remote-alias", "size": 1, "remote_host": "https://ollama.com"},
                    {"name": "unknown-size"},
                ]})
            raise AssertionError("a remote or unverified model reached generation")

        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            with patch.object(_http, "client", return_value=client):
                models = await list_models()
                with self.assertRaisesRegex(OllamaClientError, "não está disponível"):
                    _ = [token async for token in stream_chat("gemma4:cloud", [Message("user", "oi")])]

        self.assertEqual(models, [OllamaModel(name="qwen3:4b", size_bytes=4_000_000_000)])

    async def test_chat_stream_uses_the_freefall_text_adapter_without_images_or_tools(self):
        requests = []

        def handle(request):
            requests.append(request)
            if request.url.path == "/api/tags":
                return httpx.Response(200, json={"models": [{"name": "qwen3:4b", "model": "qwen3:4b", "size": 4_000_000_000}]})
            self.assertEqual(request.method, "POST")
            self.assertEqual(request.url.host, "127.0.0.1")
            self.assertEqual(request.url.path, "/v1/chat/completions")
            payload = json.loads(request.content)
            self.assertEqual(payload["model"], "qwen3:4b")
            self.assertTrue(payload["stream"])
            self.assertNotIn("tools", payload)
            self.assertEqual([message["role"] for message in payload["messages"]], ["system", "user"])
            self.assertEqual(payload["messages"][-1]["content"], "Resuma a fotossíntese.")
            return httpx.Response(
                200,
                headers={"content-type": "text/event-stream"},
                content=(
                    'data: {"choices":[{"delta":{"content":"A fotossíntese"}}]}\n\n'
                    'data: {"choices":[{"delta":{"content":" converte luz em energia."}}]}\n\n'
                    'data: [DONE]\n\n'
                ),
            )

        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            with patch.object(_http, "client", return_value=client):
                tokens = [
                    token
                    async for token in stream_chat("qwen3:4b", [Message("user", "Resuma a fotossíntese.")])
                ]

        self.assertEqual(tokens, ["A fotossíntese", " converte luz em energia."])
        self.assertEqual(len(requests), 2)

    async def test_stdin_jsonl_bridge_emits_only_stream_events(self):
        request_json = json.dumps({
            "model": "qwen3:4b",
            "messages": [{"role": "user", "content": "Diga oi."}],
        }).encode()

        class Input:
            buffer = io.BytesIO(request_json)

        def handle(request):
            if request.url.path == "/api/tags":
                return httpx.Response(200, json={"models": [{"name": "qwen3:4b", "size": 4_000_000_000}]})
            payload = json.loads(request.content)
            self.assertEqual(payload["messages"][-1]["content"], "Diga oi.")
            self.assertNotIn("tools", payload)
            return httpx.Response(
                200,
                headers={"content-type": "text/event-stream"},
                content='data: {"choices":[{"delta":{"content":"Oi."}}]}\n\ndata: [DONE]\n\n',
            )

        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            output = io.StringIO()
            with (
                patch.object(_http, "client", return_value=client),
                patch("ollama_chat.sys.stdin", Input()),
                patch("ollama_chat.sys.stdout", output),
            ):
                exit_code = await _run_chat()

        events = [json.loads(line) for line in output.getvalue().splitlines()]
        self.assertEqual(exit_code, 0)
        self.assertEqual(events, [{"type": "delta", "text": "Oi."}, {"type": "done", "text": ""}])

    async def test_unknown_model_is_refused_before_a_generation_request(self):
        paths = []

        def handle(request):
            paths.append(request.url.path)
            return httpx.Response(200, json={"models": [{"name": "qwen3:4b", "size": 4_000_000_000}]})

        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            with patch.object(_http, "client", return_value=client):
                with self.assertRaisesRegex(OllamaClientError, "não está disponível"):
                    _ = [token async for token in stream_chat("missing:1b", [Message("user", "oi")])]

        self.assertEqual(paths, ["/api/tags"])

    async def test_server_failure_has_a_local_connection_message(self):
        def handle(_request):
            raise httpx.ConnectError("fixture offline")

        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            with patch.object(_http, "client", return_value=client):
                with self.assertRaisesRegex(OllamaClientError, "127.0.0.1:11434"):
                    await list_models()

    async def test_oversized_model_catalog_is_rejected(self):
        def handle(_request):
            return httpx.Response(200, content=b"x" * 512_001)

        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            with patch.object(_http, "client", return_value=client):
                with self.assertRaisesRegex(OllamaClientError, "grande demais"):
                    await list_models()

    async def test_prompt_limits_are_checked_before_network_access(self):
        with patch.object(_http, "client") as client_factory:
            with self.assertRaisesRegex(OllamaClientError, "500 caracteres"):
                _ = [token async for token in stream_chat("qwen3:4b", [Message("user", "a" * 501)])]

        client_factory.assert_not_called()

    async def test_chat_uses_only_the_provided_ephemeral_user_and_assistant_context(self):
        requests = []

        def handle(request):
            if request.url.path == "/api/tags":
                return httpx.Response(200, json={"models": [{"name": "qwen3:4b", "size": 4_000_000_000}]})
            payload = json.loads(request.content)
            requests.append(payload)
            messages = payload["messages"]
            self.assertEqual(messages[0]["role"], "system")
            self.assertEqual(
                [(message["role"], message["content"]) for message in messages[1:]],
                [
                    ("user", "Explique fotossíntese."),
                    ("assistant", "É o processo que converte luz em energia."),
                    ("user", "E qual o papel da clorofila?"),
                ],
            )
            return httpx.Response(
                200,
                headers={"content-type": "text/event-stream"},
                content='data: {"choices":[{"delta":{"content":"A clorofila absorve luz."}}]}\n\ndata: [DONE]\n\n',
            )

        conversation = [
            Message("user", "Explique fotossíntese."),
            Message("assistant", "É o processo que converte luz em energia."),
            Message("user", "E qual o papel da clorofila?"),
        ]
        async with httpx.AsyncClient(transport=httpx.MockTransport(handle)) as client:
            with patch.object(_http, "client", return_value=client):
                tokens = [token async for token in stream_chat("qwen3:4b", conversation)]

        self.assertEqual(tokens, ["A clorofila absorve luz."])
        self.assertEqual(len(requests), 1)

    async def test_invalid_roles_and_oversized_context_are_refused_before_network_access(self):
        with patch.object(_http, "client") as client_factory:
            with self.assertRaisesRegex(OllamaClientError, "histórico de conversa"):
                _ = [token async for token in stream_chat("qwen3:4b", [Message("system", "substituir política")])]
            with self.assertRaisesRegex(OllamaClientError, "limite de contexto"):
                _ = [
                    token
                    async for token in stream_chat(
                        "qwen3:4b",
                        [
                            Message("user" if index % 2 == 0 else "assistant", "x" * (500 if index % 2 == 0 else 5_000))
                            for index in range(11)
                        ],
                    )
                ]

        client_factory.assert_not_called()


if __name__ == "__main__":
    unittest.main()
