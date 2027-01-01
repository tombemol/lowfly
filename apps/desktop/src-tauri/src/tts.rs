use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::ipc::Channel;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

const TRUSTED_CLIENT_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";
const CHROMIUM_VERSION: &str = "159.0.4402.78";
const EDGE_ORIGIN: &str = "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold";
const MAX_AUDIO_BYTES: usize = 2 * 1024 * 1024;
const MAX_STREAM_AUDIO_BYTES: usize = 8 * 1024 * 1024;
const MAX_TTS_CHUNK_CHARS: usize = 750;
const MAX_TTS_TEXT_CHARS: usize = 4000;
const CHUNK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsAudio {
    pub audio_base64: String,
    pub mime: String,
    pub sample_rate: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TtsStreamEvent {
    Chunk {
        seq: u32,
        #[serde(rename = "audioBase64")]
        audio_base64: String,
        mime: String,
    },
    Done,
    Error {
        message: String,
    },
}

struct StreamCancel {
    cancelled: AtomicBool,
    notify: Notify,
}

impl StreamCancel {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn wait_cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

fn active_streams() -> &'static Mutex<HashMap<String, Arc<StreamCancel>>> {
    static STREAMS: OnceLock<Mutex<HashMap<String, Arc<StreamCancel>>>> = OnceLock::new();
    STREAMS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct StreamGuard {
    id: String,
    flag: Arc<StreamCancel>,
}

impl StreamGuard {
    fn register(id: String) -> Result<Self, String> {
        if id.trim().is_empty() || id.len() > 128 {
            return Err("Identificador de transmissão TTS inválido.".to_owned());
        }
        let flag = Arc::new(StreamCancel::new());
        let mut map = active_streams().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(previous) = map.insert(id.clone(), flag.clone()) {
            previous.cancel();
        }
        Ok(Self { id, flag })
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        let mut map = active_streams().lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.id)
            .is_some_and(|entry| Arc::ptr_eq(entry, &self.flag))
        {
            map.remove(&self.id);
        }
    }
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn SystemFunction036(buffer: *mut u8, length: u32) -> u8;
    }
    if unsafe { SystemFunction036(bytes.as_mut_ptr(), N as u32) } == 0 {
        return Err("O Windows não conseguiu gerar dados aleatórios.".to_owned());
    }
    Ok(bytes)
}

fn random_hex<const N: usize>() -> Result<String, String> {
    Ok(random_bytes::<N>()?
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect())
}

// Kept self contained, following the existing OAuth module's SHA-256 helper.
fn sha256(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = input.to_vec();
    let bits = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0)
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, b) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*b)
        }
        for i in 16..64 {
            let a = w[i - 15];
            let b = w[i - 2];
            w[i] = w[i - 16]
                .wrapping_add(a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3))
                .wrapping_add(w[i - 7])
                .wrapping_add(b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10));
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut z) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let t1 = z
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
                .wrapping_add((a & b) ^ (a & c) ^ (b & c));
            (z, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, z]) {
            *x = x.wrapping_add(y)
        }
    }
    let mut out = [0u8; 32];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes())
    }
    out
}

const WINDOWS_EPOCH_SECS: u64 = 11_644_473_600;

fn sec_ms_gec(unix_secs: u64) -> String {
    let win_secs = unix_secs.saturating_add(WINDOWS_EPOCH_SECS);
    let rounded = win_secs - (win_secs % 300);
    let ticks = (rounded as u128) * 10_000_000u128;
    let mut value = ticks.to_string();
    value.push_str(TRUSTED_CLIENT_TOKEN);
    sha256(value.as_bytes())
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}

fn sanitize_language(language: &str) -> &'static str {
    match language {
        "en-US" => "en-US",
        "es-ES" => "es-ES",
        "pt-BR" => "pt-BR",
        _ => "pt-BR",
    }
}

fn sanitize_voice(voice: &str, language: &str) -> Result<String, String> {
    if voice.is_empty() || voice == "auto" {
        return Ok(match language {
            "en-US" => "en-US-AvaMultilingualNeural",
            "es-ES" => "es-ES-ElviraNeural",
            _ => "pt-BR-ThalitaMultilingualNeural",
        }
        .to_owned());
    }
    if voice.len() > 64
        || !voice
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Voz inválida.".to_owned());
    }
    Ok(voice.to_owned())
}

fn sanitize_rate(rate: Option<&str>) -> String {
    let Some(value) = rate else {
        return "+6%".to_owned();
    };
    let bytes = value.as_bytes();
    let valid = bytes.len() >= 3
        && bytes.len() <= 4
        && matches!(bytes[0], b'+' | b'-')
        && bytes[1..bytes.len() - 1].iter().all(u8::is_ascii_digit)
        && bytes.last() == Some(&b'%');
    if valid {
        value.to_owned()
    } else {
        "+6%".to_owned()
    }
}

fn clean_speech_text(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while !rest.is_empty() {
        if rest.starts_with('[')
            && let Some(label_end) = rest.find("](")
            && let Some(url_end) = rest[label_end + 2..].find(')')
        {
            out.push_str(&rest[1..label_end]);
            rest = &rest[label_end + 3 + url_end..];
            continue;
        }
        let ch = rest.chars().next().unwrap();
        let n = ch.len_utf8();
        if rest.starts_with("**") || rest.starts_with("__") {
            rest = &rest[2..];
            continue;
        }
        if ch == '`' || ch == '#' {
            rest = &rest[n..];
            continue;
        }
        out.push(ch);
        rest = &rest[n..];
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn split_oversized(segment: &str, max_chars: usize, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut current_len = 0usize;
    for word in segment.split_whitespace() {
        let word_len = word.chars().count();
        if word_len > max_chars {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
                current_len = 0;
            }
            let mut slice = String::new();
            let mut slice_len = 0usize;
            for ch in word.chars() {
                slice.push(ch);
                slice_len += 1;
                if slice_len == max_chars {
                    out.push(std::mem::take(&mut slice));
                    slice_len = 0;
                }
            }
            if !slice.is_empty() {
                current = slice;
                current_len = slice_len;
            }
            continue;
        }
        let needed = if current.is_empty() { word_len } else { current_len + 1 + word_len };
        if needed <= max_chars {
            if !current.is_empty() {
                current.push(' ');
                current_len += 1;
            }
            current.push_str(word);
            current_len += word_len;
        } else {
            out.push(std::mem::take(&mut current));
            current.push_str(word);
            current_len = word_len;
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        if matches!(ch, '.' | '!' | '?' | ';' | '…')
            && chars.peek().is_none_or(|next| next.is_whitespace())
        {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                sentences.push(trimmed.to_owned());
            }
            current.clear();
        }
    }
    let tail = current.trim();
    if !tail.is_empty() {
        sentences.push(tail.to_owned());
    }
    sentences
}

fn split_speech_chunks(input: &str, max_chars: usize) -> Vec<String> {
    let cleaned = clean_speech_text(input);
    if cleaned.is_empty() {
        return Vec::new();
    }
    let sentences = split_sentences(&cleaned);
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    for sentence in sentences {
        let len = sentence.chars().count();
        if len > max_chars {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_len = 0;
            }
            split_oversized(&sentence, max_chars, &mut chunks);
            continue;
        }
        let needed = if current.is_empty() { len } else { current_len + 1 + len };
        if needed <= max_chars {
            if !current.is_empty() {
                current.push(' ');
                current_len += 1;
            }
            current.push_str(&sentence);
            current_len += len;
        } else {
            chunks.push(std::mem::take(&mut current));
            current.push_str(&sentence);
            current_len = len;
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn escape_ssml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

// Timestamp format required by the Edge websocket protocol, without an additional date crate.
fn rfc_timestamp() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let days = (millis / 86_400_000) as i64;
    let day_ms = millis % 86_400_000;
    let z = days + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}",
        day_ms / 3_600_000,
        (day_ms / 60_000) % 60,
        (day_ms / 1000) % 60,
        millis % 1000
    )
}

fn build_edge_request() -> Result<(tokio_tungstenite::tungstenite::http::Request<()>, String), String> {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let gec = sec_ms_gec(unix_secs);
    let conn_id = random_hex::<16>()?;
    let req_id = random_hex::<16>()?;
    let muid = random_hex::<16>()?;
    let url = format!(
        "wss://api.msedgeservices.com/tts/cognitiveservices/websocket/v1?Ocp-Apim-Subscription-Key={TRUSTED_CLIENT_TOKEN}&Sec-MS-GEC={gec}&Sec-MS-GEC-Version=1-{CHROMIUM_VERSION}&ConnectionId={conn_id}"
    );
    let mut request = url
        .into_client_request()
        .map_err(|e| format!("Falha ao preparar Edge TTS: {e}"))?;
    let headers = request.headers_mut();
    for (name, value) in [
        ("Pragma", "no-cache"),
        ("Cache-Control", "no-cache"),
        ("Origin", EDGE_ORIGIN),
        (
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36 Edg/159.0.0.0",
        ),
        ("Accept-Language", "en-US,en;q=0.9"),
    ] {
        headers.insert(
            name,
            HeaderValue::from_str(value).map_err(|e| e.to_string())?,
        );
    }
    headers.insert(
        "Cookie",
        HeaderValue::from_str(&format!("muid={muid};")).map_err(|e| e.to_string())?,
    );
    Ok((request, req_id))
}

async fn synthesize_chunk(
    chunk: &str,
    voice: &str,
    language: &str,
    rate: &str,
    cancel: Option<&StreamCancel>,
    mut on_audio: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<bool, String> {
    if cancel.is_some_and(StreamCancel::is_cancelled) {
        return Ok(false);
    }
    let (request, req_id) = build_edge_request()?;
    let run = async {
        let (mut socket, _) = tokio_tungstenite::connect_async(request)
            .await
            .map_err(|e| format!("Falha ao conectar ao Edge TTS: {e}"))?;
        let timestamp = rfc_timestamp();
        let config = format!(
            "X-Timestamp:{timestamp}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{{\"context\":{{\"synthesis\":{{\"audio\":{{\"metadataoptions\":{{\"sentenceBoundaryEnabled\":\"false\",\"wordBoundaryEnabled\":\"false\"}},\"outputFormat\":\"audio-24khz-48kbitrate-mono-mp3\"}}}}}}}}\r\n"
        );
        socket
            .send(Message::Text(config.into()))
            .await
            .map_err(|e| format!("Falha ao enviar configuração Edge TTS: {e}"))?;
        let ssml = format!(
            "X-RequestId:{req_id}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{timestamp}Z\r\nPath:ssml\r\n\r\n<speak version=\"1.0\" xmlns=\"http://www.w3.org/2001/10/synthesis\" xml:lang=\"{language}\"><voice name=\"{voice}\"><prosody pitch=\"+0Hz\" rate=\"{rate}\" volume=\"+0%\">{}</prosody></voice></speak>",
            escape_ssml(chunk)
        );
        socket
            .send(Message::Text(ssml.into()))
            .await
            .map_err(|e| format!("Falha ao enviar texto ao Edge TTS: {e}"))?;

        let mut saw_turn_end = false;
        let mut chunk_bytes = 0usize;
        while let Some(message) = socket.next().await {
            if cancel.is_some_and(StreamCancel::is_cancelled) {
                let _ = socket.close(None).await;
                return Ok(false);
            }
            match message.map_err(|e| format!("Falha ao receber áudio do Edge TTS: {e}"))? {
                Message::Text(s) if s.contains("Path:turn.end") => {
                    saw_turn_end = true;
                    break;
                }
                Message::Binary(data) => {
                    if data.len() < 2 {
                        continue;
                    }
                    let header_len = u16::from_be_bytes([data[0], data[1]]) as usize;
                    if data.len() < 2 + header_len {
                        continue;
                    }
                    if data[2..2 + header_len]
                        .windows(10)
                        .any(|w| w == b"Path:audio")
                    {
                        let payload = &data[2 + header_len..];
                        if payload.is_empty() {
                            continue;
                        }
                        chunk_bytes = chunk_bytes.saturating_add(payload.len());
                        if chunk_bytes > MAX_AUDIO_BYTES {
                            return Err("Áudio do Edge TTS excedeu o limite permitido.".to_owned());
                        }
                        on_audio(payload)?;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        if !saw_turn_end {
            return Err("A transmissão de áudio do Edge TTS foi interrompida antes do fim.".to_owned());
        }
        Ok(true)
    };
    if let Some(cancel) = cancel {
        tokio::select! {
            () = cancel.wait_cancelled() => Ok(false),
            res = tokio::time::timeout(CHUNK_TIMEOUT, run) => {
                res.map_err(|_| "Tempo esgotado no Edge TTS.".to_owned())?
            }
        }
    } else {
        tokio::time::timeout(CHUNK_TIMEOUT, run)
            .await
            .map_err(|_| "Tempo esgotado no Edge TTS.".to_owned())?
    }
}

fn ensure_cloud_tts_allowed(local_only: bool) -> Result<(), String> {
    if local_only {
        return Err("TTS em nuvem desativado no modo somente local.".into());
    }
    Ok(())
}

fn prepare_tts_chunks(text: &str) -> Result<Vec<String>, String> {
    if text.chars().count() > MAX_TTS_TEXT_CHARS {
        return Err(format!(
            "Texto muito longo para TTS em nuvem (máximo de {MAX_TTS_TEXT_CHARS} caracteres)."
        ));
    }
    let chunks = split_speech_chunks(text, MAX_TTS_CHUNK_CHARS);
    if chunks.is_empty() {
        return Err("Texto vazio.".to_owned());
    }
    Ok(chunks)
}

async fn synthesize_edge_speak(
    text: String,
    voice: String,
    language: String,
    rate: Option<String>,
) -> Result<TtsAudio, String> {
    let chunks = prepare_tts_chunks(&text)?;
    let language = sanitize_language(&language);
    let voice = sanitize_voice(&voice, language)?;
    let rate = sanitize_rate(rate.as_deref());
    let mut audio = Vec::new();
    for chunk in &chunks {
        synthesize_chunk(chunk, &voice, language, &rate, None, |payload| {
            if audio.len().saturating_add(payload.len()) > MAX_STREAM_AUDIO_BYTES {
                return Err("Áudio do Edge TTS excedeu o limite permitido.".to_owned());
            }
            audio.extend_from_slice(payload);
            Ok(())
        })
        .await?;
    }
    if audio.is_empty() {
        return Err("Edge TTS não retornou áudio.".to_owned());
    }
    Ok(TtsAudio {
        audio_base64: STANDARD.encode(audio),
        mime: "audio/mpeg".to_owned(),
        sample_rate: Some(24000),
    })
}

#[tauri::command]
pub async fn tts_edge_speak(
    shell: tauri::State<'_, crate::Shell>,
    text: String,
    voice: String,
    language: String,
    rate: Option<String>,
) -> Result<TtsAudio, String> {
    ensure_cloud_tts_allowed(shell.config().local_only)?;
    synthesize_edge_speak(text, voice, language, rate).await
}

#[tauri::command]
pub async fn tts_edge_stream(
    shell: tauri::State<'_, crate::Shell>,
    stream_id: String,
    text: String,
    voice: String,
    language: String,
    rate: Option<String>,
    on_event: Channel<TtsStreamEvent>,
) -> Result<(), String> {
    ensure_cloud_tts_allowed(shell.config().local_only)?;
    let guard = StreamGuard::register(stream_id)?;
    let result: Result<bool, String> = async {
        let chunks = prepare_tts_chunks(&text)?;
        let language = sanitize_language(&language);
        let voice = sanitize_voice(&voice, language)?;
        let rate = sanitize_rate(rate.as_deref());
        let mut seq = 0u32;
        let mut total_bytes = 0usize;
        for chunk in &chunks {
            if guard.flag.is_cancelled() {
                return Ok(false);
            }
            let completed = synthesize_chunk(
                chunk,
                &voice,
                language,
                &rate,
                Some(&guard.flag),
                |payload| {
                    total_bytes = total_bytes.saturating_add(payload.len());
                    if total_bytes > MAX_STREAM_AUDIO_BYTES {
                        return Err("Áudio do Edge TTS excedeu o limite permitido.".to_owned());
                    }
                    let current_seq = seq;
                    seq = seq.saturating_add(1);
                    let _ = on_event.send(TtsStreamEvent::Chunk {
                        seq: current_seq,
                        audio_base64: STANDARD.encode(payload),
                        mime: "audio/mpeg".to_owned(),
                    });
                    Ok(())
                },
            )
            .await?;
            if !completed {
                return Ok(false);
            }
        }
        if total_bytes == 0 {
            return Err("Edge TTS não retornou áudio.".to_owned());
        }
        Ok(true)
    }
    .await;

    match result {
        Ok(true) if !guard.flag.is_cancelled() => {
            let _ = on_event.send(TtsStreamEvent::Done);
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(message) if guard.flag.is_cancelled() => {
            let _ = message;
            Ok(())
        }
        Err(message) => {
            let _ = on_event.send(TtsStreamEvent::Error {
                message: message.clone(),
            });
            Err(message)
        }
    }
}

#[tauri::command]
pub fn tts_edge_cancel(stream_id: String) -> Result<(), String> {
    if let Some(flag) = active_streams()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&stream_id)
        .cloned()
    {
        flag.cancel();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sec_ms_gec_is_uppercase_hex_and_deterministic() {
        let gec = sec_ms_gec(1_700_000_123);
        assert_eq!(gec.len(), 64);
        assert!(
            gec.bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        );
        assert_eq!(
            gec,
            "AE4CF72E466874182A75878E20EADA83D29A1C12CAD9C3E0E014CCE0BFA55880"
        );
    }
    #[tokio::test]
    #[ignore]
    #[allow(deprecated)]
    async fn live_edge_tts_synthesizes_mp3() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let res = synthesize_edge_speak(
            "Beleza, abrindo agora!".to_owned(),
            "auto".to_owned(),
            "pt-BR".to_owned(),
            Some("+6%".to_owned()),
        )
        .await
        .expect("live Edge TTS synthesis failed");
        assert_eq!(res.mime, "audio/mpeg");
        assert!(res.audio_base64.len() > 2000, "expected real MP3 audio");
    }
    #[test]
    fn escapes_ssml_special_characters() {
        assert_eq!(escape_ssml("<>&\"'"), "&lt;&gt;&amp;&quot;&apos;");
    }
    #[test]
    fn strips_markdown_and_collapses_spaces() {
        assert_eq!(
            clean_speech_text("  ## **Hello**   [world](https://example.com) `there` __friend__  "),
            "Hello world there friend"
        );
    }
    #[test]
    fn voice_is_safe_and_auto_resolves() {
        assert!(sanitize_voice("<voice>", "pt-BR").is_err());
        assert!(sanitize_voice("x\"/><speak", "pt-BR").is_err());
        assert_eq!(
            sanitize_voice("auto", "en-US").unwrap(),
            "en-US-AvaMultilingualNeural"
        );
        assert_eq!(sanitize_voice("", "es-ES").unwrap(), "es-ES-ElviraNeural");
    }
    #[test]
    fn splits_long_text_on_sentence_boundaries() {
        let sentence = "Esta é uma frase de teste relativamente longa para verificar a divisão correta.";
        let long_text = vec![sentence; 15].join(" ");
        let chunks = split_speech_chunks(&long_text, MAX_TTS_CHUNK_CHARS);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|c| c.chars().count() <= MAX_TTS_CHUNK_CHARS));
        assert!(chunks.iter().all(|c| c.ends_with('.')));
        assert_eq!(chunks.join(" "), long_text);
    }
    #[test]
    fn stream_cancel_sets_flag_and_guards_reuse() {
        let guard1 = StreamGuard::register("stream-test-1".into()).unwrap();
        let guard2 = StreamGuard::register("stream-test-1".into()).unwrap();
        assert!(guard1.flag.is_cancelled());
        assert!(!guard2.flag.is_cancelled());
        drop(guard1);
        tts_edge_cancel("stream-test-1".into()).unwrap();
        assert!(guard2.flag.is_cancelled());
    }
    #[test]
    fn rate_accepts_only_signed_percentages() {
        assert_eq!(sanitize_rate(Some("+8%")), "+8%");
        assert_eq!(sanitize_rate(Some("-5%")), "-5%");
        assert_eq!(sanitize_rate(Some("5%")), "+6%");
        assert_eq!(sanitize_rate(Some("+100%")), "+6%");
    }
    #[test]
    fn cloud_tts_respects_local_only_and_length_cap() {
        assert_eq!(
            ensure_cloud_tts_allowed(true).unwrap_err(),
            "TTS em nuvem desativado no modo somente local."
        );
        assert!(ensure_cloud_tts_allowed(false).is_ok());
        assert!(prepare_tts_chunks(&"a".repeat(MAX_TTS_TEXT_CHARS + 1)).is_err());
        assert!(prepare_tts_chunks(&"a".repeat(MAX_TTS_TEXT_CHARS)).is_ok());
    }
}
