use futures::FutureExt;
use serde::Serialize;

use crate::models::{Ctx, ModelError, ProfileConfig};

use super::{Tts, frame, parse_pcm_response, request_timeout};

const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

pub struct OpenAiSpeechHttp {
    client: reqwest::Client,
    endpoint: String,
    model: String,
    voice: String,
    api_key: Option<String>,
}

#[derive(Serialize)]
struct SpeechRequest<'a> {
    model: &'a str,
    input: &'a str,
    voice: &'a str,
    response_format: &'static str,
}

impl OpenAiSpeechHttp {
    pub fn new(profile: &ProfileConfig, api_key: Option<&str>) -> Result<Self, ModelError> {
        let endpoint = profile.endpoint_url()?.trim_end_matches('/').to_owned();
        let url = url::Url::parse(&endpoint)
            .map_err(|_| ModelError::Config("Invalid TTS endpoint".into()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ModelError::Config("TTS requires an HTTP endpoint".into()));
        }
        let model = profile.model.clone().unwrap_or_else(|| "tts-1".into());
        let voice = if model.eq_ignore_ascii_case("kokoro")
            && profile
                .language
                .as_deref()
                .is_some_and(|language| language.eq_ignore_ascii_case("pt-BR"))
        {
            "pf_dora"
        } else {
            "alloy"
        };
        Ok(Self {
            client: reqwest::Client::new(),
            endpoint,
            model,
            voice: voice.into(),
            api_key: api_key.map(str::to_owned),
        })
    }

    fn synthesize_inner(
        &self,
        ctx: Ctx,
        text: String,
    ) -> futures::future::BoxFuture<'static, Result<Vec<Vec<i16>>, ModelError>> {
        let client = self.client.clone();
        let endpoint = format!("{}/audio/speech", self.endpoint);
        let model = self.model.clone();
        let voice = self.voice.clone();
        let api_key = self.api_key.clone();
        async move {
            if ctx.cancellation_token.is_cancelled() {
                return Err(ModelError::Cancelled);
            }
            let request = client.post(endpoint).json(&SpeechRequest {
                model: &model,
                input: &text,
                voice: &voice,
                response_format: "pcm",
            });
            let request = if let Some(key) = api_key {
                request.bearer_auth(key)
            } else {
                request
            };
            let response = tokio::select! {
                biased;
                _ = ctx.cancellation_token.cancelled() => return Err(ModelError::Cancelled),
                response = tokio::time::timeout(request_timeout(&ctx), request.send()) => {
                    response.map_err(|_| ModelError::DeadlineExceeded)?
                        .map_err(|error| ModelError::Transport(error.to_string()))?
                }
            };
            if !response.status().is_success() {
                return Err(ModelError::Transport(format!(
                    "TTS HTTP {}",
                    response.status()
                )));
            }
            let bytes = tokio::select! {
                biased;
                _ = ctx.cancellation_token.cancelled() => return Err(ModelError::Cancelled),
                bytes = tokio::time::timeout(request_timeout(&ctx), read_response_body(response)) => {
                    bytes.map_err(|_| ModelError::DeadlineExceeded)??
                }
            };
            if ctx.cancellation_token.is_cancelled() {
                return Err(ModelError::Cancelled);
            }
            Ok(frame(parse_pcm_response(&bytes)?))
        }
        .boxed()
    }
}

async fn read_response_body(mut response: reqwest::Response) -> Result<Vec<u8>, ModelError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(ModelError::Protocol(
            "TTS response exceeds the 16 MiB limit".into(),
        ));
    }
    let initial_capacity = response
        .content_length()
        .unwrap_or(0)
        .min(MAX_RESPONSE_BYTES as u64) as usize;
    let mut bytes = Vec::with_capacity(initial_capacity);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| ModelError::Transport(error.to_string()))?
    {
        let new_len = bytes
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| ModelError::Protocol("TTS response is too large".into()))?;
        if new_len > MAX_RESPONSE_BYTES {
            return Err(ModelError::Protocol(
                "TTS response exceeds the 16 MiB limit".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

impl Tts for OpenAiSpeechHttp {
    fn synthesize(
        &self,
        ctx: Ctx,
        text: String,
    ) -> futures::future::BoxFuture<'static, Result<Vec<Vec<i16>>, ModelError>> {
        self.synthesize_inner(ctx, text)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_RESPONSE_BYTES, OpenAiSpeechHttp, Tts};
    use crate::{
        control::ExecutionMode,
        models::{Ctx, ModelError, ProfileConfig},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;

    fn test_context() -> Ctx {
        Ctx {
            budget: None,
            memory: Default::default(),
            execution_mode: ExecutionMode::default(),
            command_origin: None,
            session_id: "test".into(),
            generation_id: 1,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            cancellation_token: CancellationToken::new(),
        }
    }

    fn test_profile(endpoint: String) -> ProfileConfig {
        ProfileConfig {
            adapter: "openai-speech".into(),
            model: Some("fixture-tts".into()),
            endpoint: Some(endpoint),
            api_key_env: None,
            language: None,
            stream_sse: None,
            thinking: None,
            reasoning_effort: None,
            cache: None,
            timeout_secs: None,
            vision_max_edge: None,
        }
    }

    #[test]
    fn kokoro_uses_a_brazilian_portuguese_voice_when_requested() {
        let profile: ProfileConfig = toml::from_str(
            "adapter='openai-speech'\nmodel='kokoro'\nlanguage='pt-BR'\nendpoint='http://127.0.0.1:8880/v1'",
        )
        .unwrap();
        let tts = OpenAiSpeechHttp::new(&profile, None).unwrap();
        assert_eq!(tts.voice, "pf_dora");
    }

    #[tokio::test]
    async fn openai_speech_posts_json_and_parses_raw_pcm() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut header_end = None;
            let mut content_length = 0;
            loop {
                let mut byte = [0_u8; 2048];
                let read = socket.read(&mut byte).await.unwrap();
                request.extend_from_slice(&byte[..read]);
                if header_end.is_none()
                    && let Some(position) =
                        request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    header_end = Some(position + 4);
                    let headers = String::from_utf8_lossy(&request[..position]);
                    content_length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|value| value.parse::<usize>().ok())
                        })
                        .unwrap();
                }
                if header_end.is_some_and(|start| request.len() >= start + content_length) {
                    break;
                }
            }
            assert!(String::from_utf8_lossy(&request).starts_with("POST /v1/audio/speech "));
            let body: serde_json::Value = serde_json::from_slice(
                &request[header_end.unwrap()..header_end.unwrap() + content_length],
            )
            .unwrap();
            assert_eq!(body["model"], "fixture-tts");
            assert_eq!(body["input"], "Olá.");
            assert_eq!(body["voice"], "alloy");
            assert_eq!(body["response_format"], "pcm");
            let pcm = [123_i16, -321]
                .into_iter()
                .flat_map(i16::to_le_bytes)
                .collect::<Vec<_>>();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                pcm.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.write_all(&pcm).await.unwrap();
        });
        let profile = ProfileConfig {
            adapter: "openai-speech".into(),
            model: Some("fixture-tts".into()),
            endpoint: Some(endpoint),
            api_key_env: None,
            language: None,
            stream_sse: None,
            thinking: None,
            reasoning_effort: None,
            cache: None,
            timeout_secs: None,
            vision_max_edge: None,
        };
        let tts = OpenAiSpeechHttp::new(&profile, None).unwrap();
        let ctx = Ctx {
            budget: None,
            memory: Default::default(),
            execution_mode: ExecutionMode::default(),
            command_origin: None,
            session_id: "test".into(),
            generation_id: 1,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            cancellation_token: CancellationToken::new(),
        };
        let frames = tts.synthesize(ctx, "Olá.".into()).await.unwrap();
        assert_eq!(frames.concat(), [123, -321]);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn openai_speech_rejects_an_oversized_response_from_content_length() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let mut chunk = [0_u8; 1024];
                let read = socket.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0, "client closed before sending request headers");
                request.extend_from_slice(&chunk[..read]);
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_RESPONSE_BYTES + 1
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let profile = test_profile(endpoint);
        let tts = OpenAiSpeechHttp::new(&profile, None).unwrap();
        let error = tts
            .synthesize(test_context(), "oversize".into())
            .await
            .unwrap_err();
        assert!(matches!(error, ModelError::Protocol(message) if message.contains("16 MiB")));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn openai_speech_rejects_an_oversized_chunked_response() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let mut chunk = [0_u8; 1024];
                let read = socket.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0, "client closed before sending request headers");
                request.extend_from_slice(&chunk[..read]);
            }
            let response_header =
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            if socket.write_all(response_header).await.is_err() {
                return;
            }
            let payload = vec![0; MAX_RESPONSE_BYTES + 1];
            let chunk_header = format!("{:X}\r\n", payload.len());
            if socket.write_all(chunk_header.as_bytes()).await.is_err() {
                return;
            }
            let _ = socket.write_all(&payload).await;
        });
        let profile = test_profile(endpoint);
        let tts = OpenAiSpeechHttp::new(&profile, None).unwrap();
        let error = tts
            .synthesize(test_context(), "oversize".into())
            .await
            .unwrap_err();
        assert!(matches!(error, ModelError::Protocol(message) if message.contains("16 MiB")));
        server.await.unwrap();
    }
}
