//! Sign in with ChatGPT. The OAuth record is encrypted with Windows DPAPI.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;
use windows::Win32::{
    Foundation::{HLOCAL, LocalFree},
    Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData},
};

use crate::{Shell, config, paths};

const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const REVOKE: &str = "https://auth.openai.com/api/accounts/oauth/revoke";
static CHATGPT_SIGN_IN_ACTIVE: AtomicBool = AtomicBool::new(false);
const LOGIN_ERROR: &str = "Entre com sua conta ChatGPT em Configurações > Modelo e chave.";
const CALLBACK_MAX_BYTES: usize = 16 * 1024;
const CALLBACK_IO_TIMEOUT: Duration = Duration::from_secs(5);
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthRecord {
    pub client_id: String,
    pub host_id: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<u64>,
    pub email: Option<String>,
    pub name: Option<String>,
}

#[derive(Default)]
struct OAuthState {
    record: Option<OAuthRecord>,
    generation: u64,
}

#[derive(Default)]
pub struct ChatGptOAuth {
    inner: tokio::sync::Mutex<OAuthState>,
    refresh_lock: tokio::sync::Mutex<()>,
    host_id: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatGptAuthStatus {
    signed_in: bool,
    state: ChatGptAuthState,
    message: Option<String>,
    email: Option<String>,
    name: Option<String>,
    expires_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatGptAuthState {
    Disconnected,
    #[allow(dead_code)]
    Checking,
    Connected,
    Expired,
    ReconnectRequired,
    #[allow(dead_code)]
    TemporaryFailure,
}

fn status_for(record: Option<&OAuthRecord>, now_ms: u64) -> ChatGptAuthStatus {
    let Some(r) = record else {
        return ChatGptAuthStatus {
            signed_in: false,
            state: ChatGptAuthState::Disconnected,
            message: None,
            email: None,
            name: None,
            expires_at: None,
        };
    };

    let (signed_in, state, message) = if r.expires_at.is_some_and(|t| t <= now_ms.saturating_add(60_000)) {
        if r.refresh_token.is_none() {
            (
                false,
                ChatGptAuthState::ReconnectRequired,
                Some("Sua sessão ChatGPT expirou. Clique em Reconectar ChatGPT.".into()),
            )
        } else {
            (
                false,
                ChatGptAuthState::Expired,
                Some("Sua sessão ChatGPT expirou e será renovada ao conectar.".into()),
            )
        }
    } else {
        (true, ChatGptAuthState::Connected, None)
    };

    ChatGptAuthStatus {
        signed_in,
        state,
        message,
        email: r.email.clone(),
        name: r.name.clone(),
        expires_at: r.expires_at,
    }
}

fn path() -> PathBuf { paths::data_dir().join("oauth_chatgpt.json") }
fn host_id_path() -> PathBuf { paths::data_dir().join("oauth_host_id.txt") }
fn is_valid_host_id(s: &str) -> bool { s.starts_with("urn:uuid:") && s.len() == 45 }

fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if protect { CryptProtectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output).ok()?; }
        else { CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output).ok()?; }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Some(bytes)
    }
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    #[link(name = "advapi32")]
    unsafe extern "system" { fn SystemFunction036(buffer: *mut u8, length: u32) -> u8; }
    let ok = unsafe { SystemFunction036(bytes.as_mut_ptr(), N as u32) };
    if ok == 0 { Err("O Windows não conseguiu gerar dados aleatórios.".into()) } else { Ok(bytes) }
}

fn new_host_id() -> Result<String, String> {
    let mut bytes = random_bytes::<16>()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("urn:uuid:{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]))
}

fn persist_host_id(host_id: &str) { let _ = paths::write_atomic(&host_id_path(), host_id); }

struct SignInGuard;
impl SignInGuard {
    fn acquire() -> Result<Self, String> {
        CHATGPT_SIGN_IN_ACTIVE.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Self)
            .map_err(|_| "O login com ChatGPT já está em andamento. Aguarde e tente novamente.".into())
    }
}
impl Drop for SignInGuard {
    fn drop(&mut self) { CHATGPT_SIGN_IN_ACTIVE.store(false, Ordering::Release); }
}

// Small self-contained SHA-256 keeps this module buildable with the crate's declared dependencies.
fn sha256(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2];
    let mut h = [0x6a09e667u32,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    let mut msg = input.to_vec(); let bits = (msg.len() as u64).wrapping_mul(8); msg.push(0x80);
    while msg.len() % 64 != 56 { msg.push(0); } msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, b) in chunk.as_chunks::<4>().0.iter().enumerate() { w[i] = u32::from_be_bytes(*b); }
        for i in 16..64 { let a=w[i-15]; let b=w[i-2]; w[i]=w[i-16].wrapping_add(a.rotate_right(7)^a.rotate_right(18)^(a>>3)).wrapping_add(w[i-7]).wrapping_add(b.rotate_right(17)^b.rotate_right(19)^(b>>10)); }
        let (mut a,mut b,mut c,mut d,mut e,mut f,mut g,mut z)=(h[0],h[1],h[2],h[3],h[4],h[5],h[6],h[7]);
        for i in 0..64 { let t1=z.wrapping_add(e.rotate_right(6)^e.rotate_right(11)^e.rotate_right(25)).wrapping_add((e&f)^(!e&g)).wrapping_add(K[i]).wrapping_add(w[i]); let t2=(a.rotate_right(2)^a.rotate_right(13)^a.rotate_right(22)).wrapping_add((a&b)^(a&c)^(b&c)); (z,g,f,e,d,c,b,a)=(g,f,e,d.wrapping_add(t1),c,b,a,t1.wrapping_add(t2)); }
        for (x,y) in h.iter_mut().zip([a,b,c,d,e,f,g,z]) { *x=x.wrapping_add(y); }
    }
    let mut out=[0u8;32]; for (i,x) in h.iter().enumerate() { out[i*4..i*4+4].copy_from_slice(&x.to_be_bytes()); } out
}

fn pkce() -> Result<(String, String), String> { let verifier=URL_SAFE_NO_PAD.encode(random_bytes::<32>()?); let challenge=URL_SAFE_NO_PAD.encode(sha256(verifier.as_bytes())); Ok((verifier,challenge)) }
fn form_body<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String { url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish() }

fn save(record: &OAuthRecord) -> Result<(), String> {
    let plain=serde_json::to_vec(record).map_err(|e| e.to_string())?;
    let encrypted=dpapi(&plain,true).ok_or("O Windows não conseguiu proteger a sessão ChatGPT.")?;
    paths::write_atomic(&path(), &URL_SAFE_NO_PAD.encode(encrypted)).map_err(|e| format!("Não consegui salvar a sessão ChatGPT: {e}"))
}

fn oauth_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(OAUTH_HTTP_TIMEOUT)
        .build()
        .map_err(|e| format!("Falha ao inicializar cliente OAuth: {e}"))
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Result<String, String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if buf.len().saturating_add(n) > CALLBACK_MAX_BYTES {
            return Err("Requisição de retorno muito grande.".into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n") {
            break;
        }
    }
    if buf.is_empty() {
        return Err("Retorno de login vazio.".into());
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn send_html(stream: &mut tokio::net::TcpStream, status: &str, page: &str) {
    let body = format!("<!doctype html><meta charset=utf-8><title>LowFly</title><p>{page}</p>");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = tokio::time::timeout(CALLBACK_IO_TIMEOUT, stream.write_all(response.as_bytes())).await;
    let _ = tokio::time::timeout(CALLBACK_IO_TIMEOUT, stream.flush()).await;
}

impl ChatGptOAuth {
    pub fn load() -> Self {
        let mut record=fs::read_to_string(path()).ok().and_then(|s| URL_SAFE_NO_PAD.decode(s.trim()).ok()).and_then(|b| dpapi(&b,false)).and_then(|b| serde_json::from_slice::<OAuthRecord>(&b).ok());
        let record_host_id=record.as_ref().map(|r| r.host_id.as_str()).filter(|id| is_valid_host_id(id));
        let file_host_id=fs::read_to_string(host_id_path()).ok().map(|s| s.trim().to_owned()).filter(|id| is_valid_host_id(id));
        let host_id=record_host_id.or(file_host_id.as_deref()).map(str::to_owned).unwrap_or_else(|| new_host_id().unwrap_or_else(|_| "urn:uuid:00000000-0000-4000-8000-000000000000".into()));
        persist_host_id(&host_id);
        if let Some(r) = record.as_mut()
            && r.host_id != host_id
        {
            r.host_id = host_id.clone();
            let _ = save(r);
        }
        Self {
            inner: tokio::sync::Mutex::new(OAuthState { record, generation: 0 }),
            refresh_lock: tokio::sync::Mutex::new(()),
            host_id,
        }
    }
    pub async fn status(&self) -> ChatGptAuthStatus {
        let guard = self.inner.lock().await;
        status_for(guard.record.as_ref(), now_ms())
    }
    pub async fn valid_access_token(&self) -> Result<String, String> {
        let _refresh_guard = self.refresh_lock.lock().await;
        let (client_id, refresh, gen_snapshot) = {
            let mut guard = self.inner.lock().await;
            let now = now_ms();
            let Some(record) = guard.record.as_ref() else {
                return Err(LOGIN_ERROR.into());
            };
            let expired = record.expires_at.is_some_and(|t| t <= now.saturating_add(60_000));
            if !expired {
                return Ok(record.access_token.clone());
            }
            let Some(refresh) = record.refresh_token.clone() else {
                guard.record = None;
                guard.generation = guard.generation.wrapping_add(1);
                let _ = fs::remove_file(path());
                return Err("Sua sessão ChatGPT expirou. Clique em Reconectar ChatGPT em Configurações > Modelo e chave.".into());
            };
            (record.client_id.clone(), refresh, guard.generation)
        };
        let body = form_body([
            ("grant_type", "refresh_token"),
            ("client_id", client_id.as_str()),
            ("refresh_token", refresh.as_str()),
            ("resource", "https://api.openai.com/v1"),
        ]);
        let response = oauth_http_client()?
            .post(TOKEN)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| format!("Falha ao renovar a sessão ChatGPT: {e}"))?;
        let status = response.status();
        let raw = response
            .bytes()
            .await
            .map_err(|e| format!("Falha ao ler resposta ChatGPT: {e}"))?;
        let body = serde_json::from_slice::<TokenResponse>(&raw)
            .map_err(|e| format!("Resposta inválida do ChatGPT: {e}"))?;

        let mut guard = self.inner.lock().await;
        if guard.generation != gen_snapshot {
            return Err(LOGIN_ERROR.into());
        }
        if !status.is_success() {
            if body.error.as_deref() == Some("invalid_grant") {
                guard.record = None;
                guard.generation = guard.generation.wrapping_add(1);
                let _ = fs::remove_file(path());
                return Err(LOGIN_ERROR.into());
            }
            return Err(body
                .error_description
                .unwrap_or_else(|| "Não consegui renovar a sessão ChatGPT.".into()));
        }
        let Some(record) = guard.record.as_mut() else {
            return Err(LOGIN_ERROR.into());
        };
        let mut updated = record.clone();
        updated.access_token = body.access_token;
        if body.refresh_token.is_some() {
            updated.refresh_token = body.refresh_token;
        }
        let refreshed_at = now_ms();
        updated.expires_at = body
            .expires_in
            .map(|s| refreshed_at.saturating_add(s.saturating_mul(1000)));
        save(&updated)?;
        let access_token = updated.access_token.clone();
        *record = updated;
        guard.generation = guard.generation.wrapping_add(1);
        Ok(access_token)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct TokenResponse { access_token:String, refresh_token:Option<String>, expires_in:Option<u64>, id_token:Option<String>, scope:Option<String>, error:Option<String>, error_description:Option<String> }
fn now_ms()->u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64 }
fn claims(token:&str)->(Option<String>,Option<String>,Option<String>) {
    token
        .split('.')
        .nth(1)
        .and_then(|p| URL_SAFE_NO_PAD.decode(p).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .map(|v| (
            v.get("email").and_then(Value::as_str).map(str::to_owned),
            v.get("name").and_then(Value::as_str).map(str::to_owned),
            v.get("nonce").and_then(Value::as_str).map(str::to_owned),
        ))
        .unwrap_or_default()
}

#[tauri::command]
pub async fn chatgpt_auth_status(shell: tauri::State<'_, Shell>) -> Result<ChatGptAuthStatus,String> { Ok(shell.oauth.status().await) }

#[tauri::command]
pub async fn chatgpt_sign_in(app: AppHandle) -> Result<ChatGptAuthStatus, String> {
    let shell = app.state::<Shell>();
    if shell.config().local_only {
        return Err("Modo Somente local ativo. Desative-o para entrar com ChatGPT.".into());
    }
    let _sign_in_guard = SignInGuard::acquire()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Não consegui iniciar o retorno local do login: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}/auth/callback");
    let (verifier, challenge) = pkce()?;
    let state = URL_SAFE_NO_PAD.encode(random_bytes::<24>()?);
    let nonce = URL_SAFE_NO_PAD.encode(random_bytes::<24>()?);
    let existing = shell
        .oauth
        .inner
        .lock()
        .await
        .record
        .as_ref()
        .map(|r| r.client_id.clone())
        .filter(|id| id.starts_with("oaiapp_"))
        .unwrap_or_else(|| "dynamic_agent_client".into());
    let mut url = Url::parse(AUTHORIZE).map_err(|e| e.to_string())?;
    for (k, v) in [
        ("response_type", "code"),
        ("client_id", &existing),
        ("agent_name_hint", "LowFly"),
        ("ext_agent_host_id", &shell.oauth.host_id),
        ("redirect_uri", &redirect),
        (
            "scope",
            "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
        ),
        ("resource", "https://api.openai.com/v1"),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("nonce", &nonce),
    ] {
        url.query_pairs_mut().append_pair(k, v);
    }
    crate::win32::shell_open(url.as_str())?;
    let (mut stream, code, client_id) = tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            let (mut stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
            let req = match tokio::time::timeout(CALLBACK_IO_TIMEOUT, read_http_request(&mut stream)).await {
                Ok(Ok(req)) => req,
                Ok(Err(_)) | Err(_) => continue,
            };
            let Some(target) = req.lines().next().and_then(|l| l.split_whitespace().nth(1)) else {
                send_html(&mut stream, "400 Bad Request", "Retorno de login inválido.").await;
                continue;
            };
            let Ok(parsed) = Url::parse(&format!("http://localhost{target}")) else {
                send_html(&mut stream, "400 Bad Request", "Retorno de login inválido.").await;
                continue;
            };
            if parsed.path() != "/auth/callback" {
                let _ = tokio::time::timeout(
                    CALLBACK_IO_TIMEOUT,
                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                )
                .await;
                continue;
            }
            let q: Map<String, Value> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
                .collect();
            let get = |k: &str| q.get(k).and_then(Value::as_str);
            let err = get("error").unwrap_or("Login cancelado ou inválido.");
            let valid = get("state") == Some(state.as_str());
            let code = get("code").map(str::to_owned);
            if !valid {
                send_html(
                    &mut stream,
                    "400 Bad Request",
                    "Não foi possível concluir o login. Volte ao LowFly e tente novamente.",
                )
                .await;
                return Err("A validação de segurança do login falhou.".into());
            }
            if let Some(c) = code {
                return Ok((
                    stream,
                    c,
                    get("client_id")
                        .or_else(|| get("issued_client_id"))
                        .map(str::to_owned),
                ));
            }
            send_html(
                &mut stream,
                "400 Bad Request",
                "Não foi possível concluir o login. Volte ao LowFly e tente novamente.",
            )
            .await;
            return Err(format!("Login ChatGPT não concluído: {err}"));
        }
    })
    .await
    .map_err(|_| "O login expirou. Tente novamente.".to_string())??;

    let result: Result<(u64, ChatGptAuthStatus), String> = async {
        let client_id = client_id
            .filter(|id| id.starts_with("oaiapp_"))
            .unwrap_or(existing);
        let body = form_body([
            ("grant_type", "authorization_code"),
            ("client_id", client_id.as_str()),
            ("code", code.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("code_verifier", verifier.as_str()),
            ("resource", "https://api.openai.com/v1"),
        ]);
        let resp = oauth_http_client()?
            .post(TOKEN)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| format!("Falha ao concluir login ChatGPT: {e}"))?;
        let status = resp.status();
        let raw = resp
            .bytes()
            .await
            .map_err(|e| format!("Falha ao ler resposta do login ChatGPT: {e}"))?;
        let token = serde_json::from_slice::<TokenResponse>(&raw)
            .map_err(|e| format!("Resposta inválida do login ChatGPT: {e}"))?;
        if !status.is_success() {
            return Err(token
                .error_description
                .or(token.error)
                .unwrap_or_else(|| "Falha ao concluir login ChatGPT.".into()));
        }
        if let Some(scope) = token.scope.as_deref()
            && !scope
                .split_whitespace()
                .any(|s| s == "chatgpt.tokens.use.direct")
        {
            return Err("A permissão de uso do plano ChatGPT não foi concedida. Tente entrar de novo e marque o uso do plano.".into());
        }
        let (email, name, returned_nonce) = token.id_token.as_deref().map(claims).unwrap_or_default();
        if let Some(rn) = returned_nonce.as_deref()
            && rn != nonce
        {
            return Err("A validação de segurança do token (nonce) falhou.".into());
        }
        let issued_at = now_ms();
        let rec = OAuthRecord {
            client_id,
            host_id: shell.oauth.host_id.clone(),
            access_token: token.access_token,
            refresh_token: token.refresh_token,
            expires_at: token
                .expires_in
                .map(|s| issued_at.saturating_add(s.saturating_mul(1000))),
            email,
            name,
        };
        let mut guard = shell.oauth.inner.lock().await;
        save(&rec)?;
        guard.generation = guard.generation.wrapping_add(1);
        let committed_gen = guard.generation;
        let auth_status = status_for(Some(&rec), now_ms());
        guard.record = Some(rec);
        Ok((committed_gen, auth_status))
    }
    .await;

    let (committed_gen, auth_status) = match result {
        Ok(ok) => {
            send_html(&mut stream, "200 OK", "Conectado ao LowFly! Pode fechar esta aba.").await;
            ok
        }
        Err(err) => {
            send_html(
                &mut stream,
                "500 Internal Server Error",
                "Não foi possível concluir o login. Volte ao LowFly e tente novamente.",
            )
            .await;
            return Err(err);
        }
    };

    if shell.oauth.inner.lock().await.generation == committed_gen {
        let patch = serde_json::json!({"openaiAuth":"chatgpt","provider":"openai"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        config::update(&app, &patch)?;
        let _ = app.emit("chatgpt-auth-changed", &auth_status);
    }
    Ok(auth_status)
}

#[tauri::command]
pub async fn chatgpt_sign_out(app: AppHandle) -> Result<(), String> {
    let shell = app.state::<Shell>();
    let (rec, signout_gen) = {
        let mut guard = shell.oauth.inner.lock().await;
        let rec = guard.record.take();
        guard.generation = guard.generation.wrapping_add(1);
        let _ = fs::remove_file(path());
        (rec, guard.generation)
    };
    if let Some(r) = rec
        && !shell.config().local_only
    {
        let body = form_body([
            ("client_id", r.client_id.as_str()),
            ("token", r.refresh_token.as_deref().unwrap_or(&r.access_token)),
        ]);
        if let Ok(client) = oauth_http_client() {
            let _ = client
                .post(REVOKE)
                .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(body)
                .send()
                .await;
        }
    }
    if shell.oauth.inner.lock().await.generation == signout_gen {
        let patch = serde_json::json!({"openaiAuth":"key"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        config::update(&app, &patch)?;
        let _ = app.emit(
            "chatgpt-auth-changed",
            ChatGptAuthStatus {
                signed_in: false,
                state: ChatGptAuthState::Disconnected,
                message: None,
                email: None,
                name: None,
                expires_at: None,
            },
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(expires_at: Option<u64>, refresh_token: Option<&str>) -> OAuthRecord {
        OAuthRecord {
            client_id: "client".into(),
            host_id: "host".into(),
            access_token: "access".into(),
            refresh_token: refresh_token.map(str::to_owned),
            expires_at,
            email: Some("ada@example.com".into()),
            name: Some("Ada".into()),
        }
    }
    #[test]
    fn status_without_record_is_disconnected() {
        let status = status_for(None, 1_000_000);
        assert_eq!(status.state, ChatGptAuthState::Disconnected);
        assert!(!status.signed_in);
    }
    #[test]
    fn status_with_future_expiry_is_connected() {
        let record = record(Some(2_000_000), Some("refresh"));
        let status = status_for(Some(&record), 1_000_000);
        assert_eq!(status.state, ChatGptAuthState::Connected);
        assert!(status.signed_in);
    }
    #[test]
    fn status_expired_without_refresh_requires_reconnect() {
        let record = record(Some(1_000_000), None);
        let status = status_for(Some(&record), 1_000_000);
        assert_eq!(status.state, ChatGptAuthState::ReconnectRequired);
        assert!(!status.signed_in);
    }
    #[test]
    fn status_expired_with_refresh_is_expired() {
        let record = record(Some(1_000_000), Some("refresh"));
        let status = status_for(Some(&record), 1_000_000);
        assert_eq!(status.state, ChatGptAuthState::Expired);
        assert!(!status.signed_in);
    }
    #[test] fn new_host_id_is_rfc4122_uuid_v4(){ let id=new_host_id().unwrap(); assert!(is_valid_host_id(&id)); assert_eq!(id.len(),45); let uuid=&id[9..]; assert_eq!(uuid.as_bytes()[14],b'4'); assert!(matches!(uuid.as_bytes()[19],b'8'|b'9'|b'a'|b'b')); }
    #[test] fn pkce_s256_matches_known_sha256(){ assert_eq!(URL_SAFE_NO_PAD.encode(sha256(b"abc")),"ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"); }
    #[test] fn authorize_url_has_required_params(){ let mut u=Url::parse(AUTHORIZE).unwrap(); u.query_pairs_mut().append_pair("response_type","code").append_pair("code_challenge_method","S256"); assert_eq!(u.query_pairs().find(|(k,_)|k=="response_type").unwrap().1,"code"); assert_eq!(u.query_pairs().find(|(k,_)|k=="code_challenge_method").unwrap().1,"S256"); }
    #[test] fn jwt_claims_are_read(){ let payload=URL_SAFE_NO_PAD.encode(br#"{"email":"a@b.com","name":"Ada","nonce":"n1"}"#); let (e,n,nc)=claims(&format!("x.{payload}.z")); assert_eq!(e.as_deref(),Some("a@b.com")); assert_eq!(n.as_deref(),Some("Ada")); assert_eq!(nc.as_deref(),Some("n1")); }
    #[test] fn dpapi_round_trip(){ let enc=dpapi(b"oauth record",true).unwrap(); assert_ne!(enc,b"oauth record"); assert_eq!(dpapi(&enc,false).unwrap(),b"oauth record"); }
}
