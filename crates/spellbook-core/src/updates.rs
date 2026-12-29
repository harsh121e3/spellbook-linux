//! Linux ASUS BIOS/Firmware feed checker & Spellbook GitHub release checker using `curl` + `xdg-open`.

use std::cmp::Ordering;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::linux_sysfs;

pub const SPELLBOOK_REPO_SLUG: &str = "harsh121e3/spellbook-linux";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    Outdated,
    UpToDate,
    NotInstalled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsusUpdateItem {
    pub id: String,
    pub category: String,
    pub title: String,
    pub latest_version: String,
    pub installed_version: Option<String>,
    pub status: UpdateStatus,
    pub is_bios: bool,
    pub release_date: String,
    pub file_size: String,
    pub download_url: String,
    pub sha256: String,
    pub downloaded_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsusUpdatesReport {
    pub model_short: String,
    pub current_bios: String,
    pub latest_bios: Option<String>,
    pub bios_update_available: bool,
    pub outdated_count: usize,
    pub up_to_date_count: usize,
    pub download_folder: String,
    pub items: Vec<AsusUpdateItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub asset_size_bytes: Option<u64>,
    pub published_at: String,
}

pub fn extract_model_short(full_model: &str) -> String {
    full_model
        .split_whitespace()
        .rev()
        .find(|tok| {
            tok.len() >= 5
                && tok.chars().any(|c| c.is_ascii_alphabetic())
                && tok.chars().any(|c| c.is_ascii_digit())
        })
        .unwrap_or(full_model.trim())
        .trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_ascii_uppercase()
}

pub fn extract_bios_number(bios_str: &str) -> String {
    let trimmed = bios_str.trim();
    if let Some((_, right)) = trimmed.rsplit_once('.') {
        let digits: String = right.chars().filter(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return digits;
        }
    }
    trimmed
        .split_whitespace()
        .rev()
        .find(|t| t.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(trimmed)
        .to_string()
}

pub fn parse_version_parts(v: &str) -> Option<Vec<u64>> {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let parts: Vec<u64> = clean
        .split('.')
        .filter_map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u64>().ok()
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let pa = parse_version_parts(a).unwrap_or_default();
    let pb = parse_version_parts(b).unwrap_or_default();
    let max_len = pa.len().max(pb.len());
    for i in 0..max_len {
        let va = pa.get(i).copied().unwrap_or(0);
        let vb = pb.get(i).copied().unwrap_or(0);
        match va.cmp(&vb) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

pub fn drivers_download_dir() -> PathBuf {
    linux_sysfs::home_dir().join("Downloads").join("Spellbook Drivers")
}

pub fn is_trusted_asus_url(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    low.starts_with("https://dlcdnets.asus.com/")
        || low.starts_with("https://rog.asus.com/")
        || low.starts_with("https://www.asus.com/")
}

pub fn is_trusted_spellbook_release_url(url: &str) -> bool {
    let trimmed = url.trim().to_ascii_lowercase();
    let prefix = format!("https://github.com/{SPELLBOOK_REPO_SLUG}/releases/download/")
        .to_ascii_lowercase();
    trimmed.starts_with(&prefix)
}

fn curl_text(url: &str) -> Result<String, String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "12",
            "-A",
            "Spellbook-Linux/1.10",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("curl failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("HTTP fetch failed for {url}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn check_asus_updates(device_model: &str, bios_version: &str) -> Result<AsusUpdatesReport, String> {
    let model_short = extract_model_short(device_model);
    let current_bios = extract_bios_number(bios_version);
    let dl_dir = drivers_download_dir();
    let mut items = Vec::new();
    let mut latest_bios: Option<String> = None;

    let url = format!(
        "https://rog.asus.com/support/webapi/product/GetPDBIOS?website=global&model={model_short}&cpu=&pdid=0&pdhashedid=n%2Fa"
    );
    if let Ok(raw) = curl_text(&url) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if let Some(groups) = val
                .pointer("/Result/Obj")
                .and_then(|v| v.as_array())
            {
                for group in groups {
                    if let Some(files) = group.get("Files").and_then(|f| f.as_array()) {
                        for f in files {
                            let ver = f.get("Version").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let title = f.get("Title").and_then(|v| v.as_str()).unwrap_or("ASUS BIOS").to_string();
                            let dl = f
                                .pointer("/DownloadUrl/Global")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let date = f.get("ReleaseDate").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let size = f.get("FileSize").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            if ver.is_empty() || dl.is_empty() {
                                continue;
                            }
                            if latest_bios.is_none() {
                                latest_bios = Some(ver.clone());
                            }
                            let status = match compare_versions(&ver, &current_bios) {
                                Ordering::Greater => UpdateStatus::Outdated,
                                _ => UpdateStatus::UpToDate,
                            };
                            items.push(AsusUpdateItem {
                                id: format!("bios-{ver}"),
                                category: "BIOS".to_string(),
                                title,
                                latest_version: ver,
                                installed_version: Some(current_bios.clone()),
                                status,
                                is_bios: true,
                                release_date: date,
                                file_size: size,
                                download_url: dl,
                                sha256: String::new(),
                                downloaded_path: None,
                            });
                        }
                    }
                }
            }
        }
    }

    let bios_update_available = latest_bios
        .as_deref()
        .map(|l| compare_versions(l, &current_bios) == Ordering::Greater)
        .unwrap_or(false);
    let outdated_count = items.iter().filter(|i| i.status == UpdateStatus::Outdated).count();
    let up_to_date_count = items.iter().filter(|i| i.status == UpdateStatus::UpToDate).count();

    Ok(AsusUpdatesReport {
        model_short,
        current_bios,
        latest_bios,
        bios_update_available,
        outdated_count,
        up_to_date_count,
        download_folder: dl_dir.to_string_lossy().to_string(),
        items,
    })
}

pub fn download_asus_update(url: &str) -> Result<String, String> {
    if !is_trusted_asus_url(url) {
        return Err("Refused untrusted ASUS download URL".to_string());
    }
    let dir = drivers_download_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let fname = url
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("asus_update.zip");
    let dest = dir.join(fname);
    let status = Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&dest)
        .arg(url)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("Download failed: {e}"))?;
    if !status.success() {
        return Err("Failed to download ASUS update".to_string());
    }
    Ok(dest.to_string_lossy().to_string())
}

pub fn open_downloaded_update(path: &str) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(path)
        .env_remove("__NV_PRIME_RENDER_OFFLOAD")
        .env_remove("__GLX_VENDOR_LIBRARY_NAME")
        .env_remove("DRI_PRIME")
        .env_remove("WEBKIT_DISABLE_DMABUF_RENDERER")
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("xdg-open failed: {e}"))?;
    Ok(())
}

pub fn open_drivers_folder() -> Result<(), String> {
    let dir = drivers_download_dir();
    let _ = fs::create_dir_all(&dir);
    Command::new("xdg-open")
        .arg(&dir)
        .env_remove("__NV_PRIME_RENDER_OFFLOAD")
        .env_remove("__GLX_VENDOR_LIBRARY_NAME")
        .env_remove("DRI_PRIME")
        .env_remove("WEBKIT_DISABLE_DMABUF_RENDERER")
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("xdg-open failed: {e}"))?;
    Ok(())
}

pub fn check_spellbook_app_update(current_version: &str) -> Result<AppUpdateInfo, String> {
    let api_url = format!("https://api.github.com/repos/{SPELLBOOK_REPO_SLUG}/releases/latest");
    let raw = curl_text(&api_url)?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or(current_version)
        .trim_start_matches(['v', 'V'])
        .to_string();
    let release_name = val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Spellbook")
        .to_string();
    let release_notes = val
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let release_url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/harsh121e3/spellbook-linux/releases")
        .to_string();
    let published_at = val
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(10)
        .collect();

    let (asset_name, download_url, asset_size_bytes) = val
        .get("assets")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|a| {
                    let name = a
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    name.ends_with(".tar.gz") || name.ends_with(".deb") || name.ends_with(".appimage")
                })
                .or_else(|| arr.first())
        })
        .map(|a| {
            (
                a.get("name").and_then(|v| v.as_str()).map(String::from),
                a.get("browser_download_url")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                a.get("size").and_then(|v| v.as_u64()),
            )
        })
        .unwrap_or((None, None, None));

    let update_available = compare_versions(&tag, current_version) == Ordering::Greater;
    Ok(AppUpdateInfo {
        current_version: current_version.to_string(),
        latest_version: tag,
        update_available,
        release_name,
        release_notes,
        release_url,
        asset_name,
        download_url,
        asset_size_bytes,
        published_at,
    })
}

pub fn download_and_stage_app_update(download_url: &str, _asset_name: &str) -> Result<String, String> {
    if !is_trusted_spellbook_release_url(download_url) {
        return Err("Refused untrusted release URL".to_string());
    }
    Command::new("xdg-open")
        .arg(download_url)
        .env_remove("__NV_PRIME_RENDER_OFFLOAD")
        .env_remove("__GLX_VENDOR_LIBRARY_NAME")
        .env_remove("DRI_PRIME")
        .env_remove("WEBKIT_DISABLE_DMABUF_RENDERER")
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to open release download: {e}"))?;
    Ok("Opened Linux release download in browser.".to_string())
}
