use std::{fs, path::PathBuf, process::Command, time::Duration};

use futures_util::StreamExt;
use reqwest::{Client, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

use crate::{Shell, log, paths, windows};

const RELEASE_API: &str = "https://api.github.com/repos/tombemol/lowfly/releases/latest";
const MAX_INSTALLER_BYTES: usize = 100 * 1024 * 1024;
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub notes: String,
    pub release_url: String,
    pub installer_name: String,
    pub installer_size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    pub current_version: String,
    pub update: Option<UpdateInfo>,
}

#[derive(Debug)]
struct AvailableUpdate {
    info: UpdateInfo,
    download_url: String,
    sha256: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

fn client() -> Result<Client, String> {
    Client::builder()
        .user_agent("LowFly update checker")
        .https_only(true)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Não consegui preparar a consulta de atualizações: {e}"))
}

fn valid_github_url(raw: &str, expected_path: &str) -> Result<(), String> {
    let url = Url::parse(raw).map_err(|_| "A release retornou um endereço inválido.".to_owned())?;
    if url.scheme() != "https"
        || url.host_str() != Some("github.com")
        || url.path() != expected_path
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("A release retornou um endereço fora do repositório oficial.".into());
    }
    Ok(())
}

async fn latest_update(current_version: &str) -> Result<Option<AvailableUpdate>, String> {
    let current = Version::parse(current_version)
        .map_err(|_| "A versão instalada não tem um formato válido.".to_owned())?;
    let response = client()?
        .get(RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Não consegui consultar o GitHub: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "O GitHub respondeu com {} ao procurar atualizações.",
            response.status()
        ));
    }
    let payload = response
        .bytes()
        .await
        .map_err(|e| format!("Não consegui ler a resposta do GitHub: {e}"))?;
    let release: GithubRelease = serde_json::from_slice(&payload)
        .map_err(|e| format!("A resposta de atualização do GitHub veio inválida: {e}"))?;
    if release.draft || release.prerelease {
        return Ok(None);
    }

    let raw_version = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name);
    let version = Version::parse(raw_version)
        .map_err(|_| "A release mais recente tem uma versão inválida.".to_owned())?;
    if version <= current {
        return Ok(None);
    }

    let version_text = version.to_string();
    let installer_name = format!("LowFly_{version_text}_x64-setup.exe");
    let expected_release_path = format!("/tombemol/lowfly/releases/tag/{}", release.tag_name);
    valid_github_url(&release.html_url, &expected_release_path)?;
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == installer_name)
        .ok_or_else(|| format!("A release {version_text} não contém o instalador esperado."))?;
    if asset.size == 0 || asset.size > MAX_INSTALLER_BYTES as u64 {
        return Err("O tamanho do instalador da release não é válido.".into());
    }
    let expected_asset_path = format!(
        "/tombemol/lowfly/releases/download/{}/{}",
        release.tag_name, installer_name
    );
    valid_github_url(&asset.browser_download_url, &expected_asset_path)?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|digest| digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| "O GitHub não forneceu um SHA-256 válido para o instalador.".to_owned())?
        .to_ascii_lowercase();

    let notes: String = release
        .body
        .unwrap_or_default()
        .chars()
        .take(20_000)
        .collect();
    Ok(Some(AvailableUpdate {
        info: UpdateInfo {
            version: version_text,
            notes,
            release_url: release.html_url,
            installer_name,
            installer_size: asset.size,
        },
        download_url: asset.browser_download_url.clone(),
        sha256,
    }))
}

fn dismissed_version_path() -> PathBuf {
    paths::data_dir().join("update-dismissed.json")
}

fn dismissed_version() -> Option<String> {
    fs::read_to_string(dismissed_version_path())
        .ok()
        .and_then(|text| serde_json::from_str::<String>(&text).ok())
}

#[tauri::command]
pub async fn check_for_update(app: AppHandle, manual: bool) -> Result<UpdateCheck, String> {
    let current_version = app.package_info().version.to_string();
    if app.state::<Shell>().config().local_only {
        return Err(
            "A checagem de atualização está desligada enquanto Somente local estiver ativo.".into(),
        );
    }
    let update = latest_update(&current_version)
        .await?
        .filter(|update| {
            manual || dismissed_version().as_deref() != Some(update.info.version.as_str())
        })
        .map(|update| update.info);
    Ok(UpdateCheck {
        current_version,
        update,
    })
}

#[tauri::command]
pub fn dismiss_update(version: String) -> Result<(), String> {
    Version::parse(&version).map_err(|_| "A versão a ignorar é inválida.".to_owned())?;
    let text = serde_json::to_string(&version).map_err(|e| e.to_string())?;
    paths::write_atomic(&dismissed_version_path(), &text)
        .map_err(|e| format!("Não consegui salvar essa escolha: {e}"))
}

#[tauri::command]
pub async fn install_update(app: AppHandle, version: String) -> Result<(), String> {
    if app.state::<Shell>().config().local_only {
        return Err(
            "A instalação pela internet está desligada enquanto Somente local estiver ativo."
                .into(),
        );
    }
    let current_version = app.package_info().version.to_string();
    let update = latest_update(&current_version)
        .await?
        .filter(|update| update.info.version == version)
        .ok_or_else(|| "A versão disponível mudou. Verifique atualizações novamente.".to_owned())?;

    let response = client()?
        .get(&update.download_url)
        .send()
        .await
        .map_err(|e| format!("Não consegui baixar o instalador: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "O GitHub respondeu com {} ao baixar o instalador.",
            response.status()
        ));
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_INSTALLER_BYTES as u64)
    {
        return Err("O instalador baixado é maior que o limite permitido.".into());
    }

    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("O download foi interrompido: {e}"))?;
        if bytes.len().saturating_add(chunk.len()) > MAX_INSTALLER_BYTES {
            return Err("O instalador baixado é maior que o limite permitido.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let actual_sha256 = format!("{:x}", Sha256::digest(&bytes));
    if actual_sha256 != update.sha256 {
        return Err("A conferência SHA-256 do instalador falhou; nada foi executado.".into());
    }

    let installer_path = std::env::temp_dir().join(&update.info.installer_name);
    fs::write(&installer_path, bytes)
        .map_err(|e| format!("Não consegui salvar o instalador: {e}"))?;
    Command::new(&installer_path)
        .spawn()
        .map_err(|e| format!("Não consegui abrir o instalador: {e}"))?;
    log::info(format!(
        "verified update installer launched for {}",
        update.info.version
    ));

    let exit_app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(900));
        exit_app.exit(0);
    });
    Ok(())
}

pub fn start_monitor(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let mut prompted_version: Option<String> = None;
        loop {
            let current_version = app.package_info().version.to_string();
            if !app.state::<Shell>().config().local_only {
                match latest_update(&current_version).await {
                    Ok(Some(update)) => {
                        let version = update.info.version;
                        if dismissed_version().as_deref() != Some(version.as_str())
                            && prompted_version.as_deref() != Some(version.as_str())
                        {
                            prompted_version = Some(version);
                            windows::open_settings_soon(&app, Some("sobre".into()));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => log::warn(format!("update check: {error}")),
                }
            }
            tokio::time::sleep(UPDATE_CHECK_INTERVAL).await;
        }
    });
}
