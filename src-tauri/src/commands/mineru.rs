use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::process::Command;
use uuid::Uuid;
use walkdir::WalkDir;
use zip::ZipArchive;

const DEFAULT_CLOUD_API_BASE: &str = "https://mineru.net/api/v4";
const DEFAULT_LOCAL_ENDPOINT: &str = "http://127.0.0.1:8000";
const DEFAULT_CLI_COMMAND: &str = "mineru-kit parse {input} -o {output} --tier standard";
const MAX_ACCURATE_PARSE_BYTES: u64 = 200 * 1024 * 1024;
const MAX_ZIP_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const CLOUD_POLL_TIMEOUT: Duration = Duration::from_secs(300);
const LOCAL_POLL_TIMEOUT: Duration = Duration::from_secs(3600);
const POLL_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MineruRustConfig {
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub cloud_endpoint: Option<String>,
    #[serde(default)]
    pub model_version: Option<String>,
    #[serde(default)]
    pub custom_model_version: Option<String>,
    #[serde(default)]
    pub local_endpoint: Option<String>,
    #[serde(default)]
    pub local_token: Option<String>,
    #[serde(default)]
    pub local_backend: Option<String>,
    #[serde(default)]
    pub custom_local_backend: Option<String>,
    #[serde(default)]
    pub local_tier: Option<String>,
    #[serde(default)]
    pub local_effort: Option<String>,
    #[serde(default)]
    pub local_parse_method: Option<String>,
    #[serde(default)]
    pub local_language: Option<String>,
    #[serde(default)]
    pub local_formula_enabled: Option<bool>,
    #[serde(default)]
    pub local_table_enabled: Option<bool>,
    #[serde(default)]
    pub local_image_analysis: Option<bool>,
    #[serde(default)]
    pub local_server_url: Option<String>,
    #[serde(default)]
    pub cli_command: Option<String>,
    #[serde(default)]
    pub extra_params: Option<Map<String, Value>>,
    #[serde(default)]
    pub custom_headers: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MineruAssetOptions {
    pub project_path: String,
    pub source_summary_slug: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MineruSavedImage {
    pub index: usize,
    pub mime_type: String,
    pub page: Option<u32>,
    pub width: u32,
    pub height: u32,
    pub rel_path: String,
    pub abs_path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MineruParseResponse {
    pub markdown: String,
    pub saved_images: Vec<MineruSavedImage>,
}

fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| format!("Failed to initialize HTTP client: {e}"))
}

fn apply_custom_headers(headers: &mut HeaderMap, custom: Option<&HashMap<String, String>>) {
    let Some(map) = custom else { return };
    for (k, v) in map {
        let k_trimmed = k.trim();
        let v_trimmed = v.trim();
        if k_trimmed.is_empty() || v_trimmed.is_empty() {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k_trimmed.as_bytes()),
            HeaderValue::from_str(v_trimmed),
        ) {
            headers.insert(name, val);
        }
    }
}

fn build_auth_headers(
    token: Option<&str>,
    custom: Option<&HashMap<String, String>>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(val) = HeaderValue::from_str(&format!("Bearer {tok}")) {
            headers.insert(AUTHORIZATION, val);
        }
    }
    apply_custom_headers(&mut headers, custom);
    headers
}

fn normalize_http_base(raw: Option<&str>, default_base: &str) -> Result<String, String> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(default_base);
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("MinerU endpoint must be a valid HTTP(S) URL".to_string());
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

fn same_origin(base_url: &str, target_url: &str) -> bool {
    let Ok(a) = reqwest::Url::parse(base_url) else {
        return false;
    };
    let Ok(b) = reqwest::Url::parse(target_url) else {
        return false;
    };
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn resolve_url_against(base_url: &str, raw: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    if let Ok(base) = reqwest::Url::parse(&format!("{}/", base_url.trim_end_matches('/'))) {
        if let Ok(joined) = base.join(raw) {
            return joined.to_string();
        }
    }
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        raw.trim_start_matches('/')
    )
}

fn effective_v1_tier(config: &MineruRustConfig) -> Option<String> {
    if let Some(tier) = config
        .local_tier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match tier.to_ascii_lowercase().as_str() {
            "flash" | "basic" | "standard" | "advanced" => return Some(tier.to_ascii_lowercase()),
            "auto" => {}
            _ => return None,
        }
    }
    // Map effort when local_tier is unset or "auto" so selecting High accuracy
    // in Settings actually uses MinerU 4.x "advanced" instead of silently
    // falling back to server default "standard".
    match config.local_effort.as_deref() {
        Some("high") => Some("advanced".to_string()),
        Some("low") => Some("basic".to_string()),
        _ => None, // Omit tier to let 4.4.6 pick standard -> basic -> flash -> advanced
    }
}

fn build_v1_tasks_create_body(
    config: &MineruRustConfig,
    file_name: &str,
    byte_len: usize,
    sha256: &str,
) -> Value {
    let mut body = Map::new();
    body.insert(
        "files".into(),
        serde_json::json!([{
            "file_name": file_name,
            "bytes": byte_len,
            "sha256sum": sha256,
        }]),
    );
    if let Some(tier) = effective_v1_tier(config) {
        body.insert("tier".into(), Value::String(tier));
    }
    let ocr_mode = match config
        .local_parse_method
        .as_deref()
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "txt" => "txt",
        "ocr" => "ocr",
        _ => "auto",
    };
    body.insert("ocr_mode".into(), Value::String(ocr_mode.to_string()));
    body.insert("output_formats".into(), serde_json::json!(["default"]));

    if let Some(extra) = &config.extra_params {
        for (k, v) in extra {
            body.insert(k.clone(), v.clone());
        }
    }
    Value::Object(body)
}

fn extract_v1_error_message(json: &Value, fallback: &str) -> String {
    if let Some(msg) = json.pointer("/error/message").and_then(Value::as_str) {
        let code = json
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !code.is_empty() {
            return format!("{code}: {msg}");
        }
        return msg.to_string();
    }
    if let Some(msg) = json.get("detail").and_then(Value::as_str) {
        return msg.to_string();
    }
    fallback.to_string()
}

fn parse_available_tiers_list(json: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let arr = json
        .get("tiers")
        .and_then(Value::as_array)
        .or_else(|| json.get("data").and_then(Value::as_array))
        .or_else(|| json.as_array());
    if let Some(items) = arr {
        for item in items {
            if let Some(s) = item.as_str() {
                out.push(s.to_string());
            } else if let Some(s) = item
                .get("tier")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
            {
                out.push(s.to_string());
            }
        }
    }
    out
}

fn effective_cloud_model(config: &MineruRustConfig) -> String {
    if let Some(custom) = config
        .custom_model_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return custom.to_string();
    }
    config
        .model_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("vlm")
        .to_string()
}

fn effective_local_backend(config: &MineruRustConfig, server_version: Option<&str>) -> String {
    if let Some(custom) = config
        .custom_local_backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return custom.to_string();
    }
    let configured = config
        .local_backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("hybrid-engine");
    if let Some(ver) = server_version.map(str::trim) {
        if ver.starts_with("3.0") || ver.starts_with("3.1") || ver.starts_with("3.2") {
            return match configured {
                "vlm-engine" => "vlm-auto-engine".to_string(),
                "hybrid-engine" => "hybrid-auto-engine".to_string(),
                other => other.to_string(),
            };
        }
    }
    configured.to_string()
}

fn mineru_error_message(code: &Value, msg: Option<&str>) -> String {
    let code_str = match code {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => "unknown".to_string(),
    };
    match code_str.as_str() {
        "A0202" => "MinerU API token is invalid. Check your token in Settings.".to_string(),
        "A0211" => "MinerU API token has expired. Generate a new token at mineru.net.".to_string(),
        "-60005" => "File exceeds MinerU's 200 MB size limit.".to_string(),
        "-60006" => "PDF exceeds MinerU's 200 page limit.".to_string(),
        "-60018" => "MinerU daily parsing quota exhausted.".to_string(),
        _ => format!(
            "MinerU API error {}: {}",
            code_str,
            msg.unwrap_or("unknown error")
        ),
    }
}

fn assert_cloud_ok(json: &Value) -> Result<(), String> {
    let code = json.get("code").unwrap_or(&Value::Null);
    let is_zero = match code {
        Value::Number(n) => n.as_i64() == Some(0),
        Value::String(s) => s == "0",
        _ => false,
    };
    if !is_zero {
        return Err(mineru_error_message(
            code,
            json.get("msg").and_then(Value::as_str),
        ));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn is_image_ext(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "tif" | "tiff"
    )
}

fn mime_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        _ => "application/octet-stream",
    }
}

fn ext_for_mime(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        "image/svg+xml" => Some("svg"),
        "image/tiff" => Some("tiff"),
        _ => None,
    }
}

fn normalize_zip_rel_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches("./")
        .split('/')
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .collect::<Vec<_>>()
        .join("/")
}

fn safe_asset_segment(seg: &str) -> String {
    let mut cleaned = String::with_capacity(seg.len());
    for ch in seg.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') || (ch as u32) < 0x20 {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "_");
    }
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        return "asset".to_string();
    }
    if cleaned.chars().count() <= 80 {
        return cleaned;
    }
    let mut hasher = Sha256::new();
    hasher.update(cleaned.as_bytes());
    let short_hash = format!("{:x}", hasher.finalize());
    let suffix_hash = &short_hash[..8];

    // Preserve a reasonable file extension (<= 12 chars) and append a short hash
    // so long image names never lose their extension or overwrite each other.
    if let Some((stem, ext)) = cleaned.rsplit_once('.') {
        if !stem.is_empty() && !ext.is_empty() && ext.chars().count() <= 12 {
            let ext_with_dot_len = 1 + ext.chars().count();
            let reserve = 1 + suffix_hash.len() + ext_with_dot_len; // '_' + 8 + '.ext'
            let stem_budget = 80usize.saturating_sub(reserve).max(1);
            let stem_prefix: String = stem.chars().take(stem_budget).collect();
            return format!("{stem_prefix}_{suffix_hash}.{ext}");
        }
    }
    let prefix_budget = 80usize.saturating_sub(1 + suffix_hash.len()).max(1);
    let prefix: String = cleaned.chars().take(prefix_budget).collect();
    format!("{prefix}_{suffix_hash}")
}

fn mineru_asset_rel_path(slug: &str, zip_path: &str) -> String {
    let safe_slug = safe_asset_segment(slug);
    let safe_parts: Vec<String> = normalize_zip_rel_path(zip_path)
        .split('/')
        .map(safe_asset_segment)
        .filter(|s| !s.is_empty())
        .collect();
    let safe_path = if safe_parts.is_empty() {
        "image.png".to_string()
    } else {
        safe_parts.join("/")
    };
    format!("media/{safe_slug}/mineru/{safe_path}")
}

fn encode_md_url(rel_path: &str) -> String {
    rel_path
        .split('/')
        .map(|part| {
            let mut out = String::new();
            for b in part.as_bytes() {
                match *b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        out.push(*b as char);
                    }
                    other => out.push_str(&format!("%{other:02X}")),
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn rewrite_markdown_images(markdown: &str, path_map: &HashMap<String, String>) -> String {
    if path_map.is_empty() {
        return markdown.to_string();
    }
    let mut out = String::with_capacity(markdown.len() + 64);
    let bytes = markdown.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            if let Some(close_bracket) = markdown[i + 2..].find("](") {
                let alt_end = i + 2 + close_bracket;
                let url_start = alt_end + 2;
                if let Some(close_paren) = markdown[url_start..].find(')') {
                    let url_end = url_start + close_paren;
                    let alt = &markdown[i + 2..alt_end];
                    let raw_target = markdown[url_start..url_end].trim();
                    let cleaned = normalize_zip_rel_path(
                        raw_target
                            .trim_start_matches('<')
                            .trim_end_matches('>')
                            .split('#')
                            .next()
                            .unwrap_or(""),
                    );
                    let file_name = Path::new(&cleaned)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    if let Some(rel) = path_map
                        .get(&cleaned)
                        .or_else(|| path_map.get(file_name))
                        .or_else(|| path_map.get(raw_target))
                    {
                        out.push_str("![");
                        out.push_str(alt);
                        out.push_str("](");
                        out.push_str(&encode_md_url(rel));
                        out.push(')');
                        i = url_end + 1;
                        continue;
                    }
                }
            }
        }
        let ch = markdown[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_from_zip_bytes(
    zip_bytes: &[u8],
    asset_options: Option<&MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let cursor = Cursor::new(zip_bytes);
    let mut archive = ZipArchive::new(cursor)
        .map_err(|e| format!("Failed to open MinerU ZIP archive: {e}"))?;

    let mut md_entries: Vec<(String, String)> = Vec::new();
    let mut image_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total_uncompressed: u64 = 0;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| format!("Failed to read ZIP entry #{idx}: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = normalize_zip_rel_path(entry.name());
        if name.is_empty() {
            continue;
        }
        let is_md = name.to_ascii_lowercase().ends_with(".md");
        let is_img = asset_options.is_some() && is_image_ext(&name);
        if !is_md && !is_img {
            continue;
        }
        let remaining_total = MAX_ZIP_TOTAL_BYTES.saturating_sub(total_uncompressed);
        let entry_limit = MAX_ZIP_ENTRY_BYTES.min(remaining_total);
        if entry_limit == 0 {
            return Err(format!(
                "MinerU ZIP uncompressed payload exceeds {} MB safety limit",
                MAX_ZIP_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        let mut buf = Vec::new();
        entry
            .take(entry_limit + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed to read '{name}' from ZIP: {e}"))?;
        if (buf.len() as u64) > entry_limit {
            return Err(format!(
                "MinerU ZIP entry '{name}' exceeds safety size limit ({} MB entry / {} MB total)",
                MAX_ZIP_ENTRY_BYTES / (1024 * 1024),
                MAX_ZIP_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(buf.len() as u64);
        if is_md {
            let text = String::from_utf8(buf)
                .map_err(|e| format!("Invalid UTF-8 in markdown '{name}' from ZIP: {e}"))?;
            md_entries.push((name, text));
        } else {
            image_entries.push((name, buf));
        }
    }

    let (_, raw_markdown) = md_entries
        .iter()
        .find(|(name, _)| {
            Path::new(name)
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| {
                    s.eq_ignore_ascii_case("markdown.md") || s.eq_ignore_ascii_case("full.md")
                })
                .unwrap_or(false)
        })
        .or_else(|| md_entries.first())
        .ok_or_else(|| "No Markdown file found in MinerU result ZIP".to_string())?;

    let mut saved_images = Vec::new();
    let mut path_map = HashMap::new();

    if let Some(opts) = asset_options {
        let project_root = Path::new(&opts.project_path);
        for (zip_path, bytes) in image_entries {
            let rel_path = mineru_asset_rel_path(&opts.source_summary_slug, &zip_path);
            let abs_path = project_root.join("wiki").join(&rel_path);
            if let Some(parent) = abs_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create MinerU image dir: {e}"))?;
            }
            fs::write(&abs_path, &bytes)
                .map_err(|e| format!("Failed to write MinerU image '{}': {e}", abs_path.display()))?;
            let abs_str = abs_path.to_string_lossy().replace('\\', "/");
            let file_name = Path::new(&zip_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            path_map.insert(zip_path.clone(), rel_path.clone());
            if !file_name.is_empty() {
                path_map.entry(file_name).or_insert_with(|| rel_path.clone());
            }
            saved_images.push(MineruSavedImage {
                index: saved_images.len(),
                mime_type: mime_for_path(&zip_path).to_string(),
                page: None,
                width: 0,
                height: 0,
                rel_path,
                abs_path: abs_str,
                sha256: sha256_hex(&bytes),
            });
        }
    }

    let markdown = rewrite_markdown_images(raw_markdown, &path_map);
    Ok(MineruParseResponse {
        markdown,
        saved_images,
    })
}

async fn parse_cloud(
    client: &reqwest::Client,
    config: &MineruRustConfig,
    source_path: &Path,
    source_url: Option<&str>,
    asset_options: Option<&MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let token = config
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "MinerU API token not configured".to_string())?;
    let api_base = normalize_http_base(config.cloud_endpoint.as_deref(), DEFAULT_CLOUD_API_BASE)?;
    let model_version = effective_cloud_model(config);
    let headers = build_auth_headers(Some(token), config.custom_headers.as_ref());

    let zip_url: String = if let Some(url) = source_url.map(str::trim).filter(|s| !s.is_empty()) {
        let mut body = Map::new();
        body.insert("url".into(), Value::String(url.to_string()));
        body.insert("model_version".into(), Value::String(model_version));
        if let Some(extra) = &config.extra_params {
            for (k, v) in extra {
                body.insert(k.clone(), v.clone());
            }
        }
        let res = client
            .post(format!("{api_base}/extract/task"))
            .headers(headers.clone())
            .json(&Value::Object(body))
            .send()
            .await
            .map_err(|e| format!("MinerU submit failed: {e}"))?;
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            return Err(format!("MinerU submit failed: HTTP {status}: {text}"));
        }
        let json: Value = res
            .json()
            .await
            .map_err(|e| format!("Invalid MinerU submit response: {e}"))?;
        assert_cloud_ok(&json)?;
        let task_id = json
            .pointer("/data/task_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "MinerU returned no task_id".to_string())?;

        let started = Instant::now();
        loop {
            if started.elapsed() > CLOUD_POLL_TIMEOUT {
                return Err("MinerU parsing timed out".to_string());
            }
            let poll_res = client
                .get(format!("{api_base}/extract/task/{task_id}"))
                .headers(headers.clone())
                .send()
                .await
                .map_err(|e| format!("MinerU poll failed: {e}"))?;
            if !poll_res.status().is_success() {
                return Err(format!("MinerU poll failed: HTTP {}", poll_res.status()));
            }
            let status_json: Value = poll_res
                .json()
                .await
                .map_err(|e| format!("Invalid MinerU status JSON: {e}"))?;
            assert_cloud_ok(&status_json)?;
            let state = status_json
                .pointer("/data/state")
                .and_then(Value::as_str)
                .unwrap_or("");
            if state == "done" {
                let url = status_json
                    .pointer("/data/full_zip_url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "MinerU task done but no full_zip_url returned".to_string())?;
                break url.to_string();
            }
            if state == "failed" {
                let err_msg = status_json
                    .pointer("/data/err_msg")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("MinerU parsing failed: {err_msg}"));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    } else {
        let meta = fs::metadata(source_path)
            .map_err(|e| format!("Failed to stat source file: {e}"))?;
        if meta.len() > MAX_ACCURATE_PARSE_BYTES {
            return Err("MinerU accurate parsing supports files up to 200 MB".to_string());
        }
        let file_name = source_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("document.pdf")
            .to_string();
        let file_bytes = fs::read(source_path)
            .map_err(|e| format!("Failed to read source file: {e}"))?;

        let mut body = Map::new();
        body.insert("model_version".into(), Value::String(model_version));
        body.insert(
            "files".into(),
            serde_json::json!([{ "name": file_name }]),
        );
        if let Some(extra) = &config.extra_params {
            for (k, v) in extra {
                body.insert(k.clone(), v.clone());
            }
        }
        let url_res = client
            .post(format!("{api_base}/file-urls/batch"))
            .headers(headers.clone())
            .json(&Value::Object(body))
            .send()
            .await
            .map_err(|e| format!("MinerU upload URL request failed: {e}"))?;
        if !url_res.status().is_success() {
            let status = url_res.status();
            let text = url_res.text().await.unwrap_or_default();
            return Err(format!(
                "MinerU upload URL request failed: HTTP {status}: {text}"
            ));
        }
        let url_json: Value = url_res
            .json()
            .await
            .map_err(|e| format!("Invalid MinerU upload URL JSON: {e}"))?;
        assert_cloud_ok(&url_json)?;
        let batch_id = url_json
            .pointer("/data/batch_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "MinerU returned no batch_id".to_string())?
            .to_string();
        let upload_url = url_json
            .pointer("/data/file_urls/0")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "MinerU returned no upload URL".to_string())?;

        // Direct binary PUT — zero Base64 IPC overhead.
        let put_res = client
            .put(upload_url)
            .body(file_bytes)
            .send()
            .await
            .map_err(|e| format!("MinerU file upload failed: {e}"))?;
        if !put_res.status().is_success() {
            return Err(format!("MinerU file upload failed: HTTP {}", put_res.status()));
        }

        let started = Instant::now();
        loop {
            if started.elapsed() > CLOUD_POLL_TIMEOUT {
                return Err("MinerU batch parsing timed out".to_string());
            }
            let poll_res = client
                .get(format!("{api_base}/extract-results/batch/{batch_id}"))
                .headers(headers.clone())
                .send()
                .await
                .map_err(|e| format!("MinerU batch poll failed: {e}"))?;
            if !poll_res.status().is_success() {
                return Err(format!("MinerU batch poll failed: HTTP {}", poll_res.status()));
            }
            let status_json: Value = poll_res
                .json()
                .await
                .map_err(|e| format!("Invalid MinerU batch status JSON: {e}"))?;
            assert_cloud_ok(&status_json)?;
            let first = status_json
                .pointer("/data/extract_result/0")
                .unwrap_or(&Value::Null);
            let state = first.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "done" {
                let url = first
                    .get("full_zip_url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "MinerU batch done but no full_zip_url".to_string())?;
                break url.to_string();
            }
            if state == "failed" {
                let err_msg = first
                    .get("err_msg")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("MinerU parsing failed: {err_msg}"));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    };

    let zip_res = client
        .get(&zip_url)
        .send()
        .await
        .map_err(|e| format!("Failed to download MinerU result ZIP: {e}"))?;
    if !zip_res.status().is_success() {
        return Err(format!(
            "Failed to download MinerU result ZIP: HTTP {}",
            zip_res.status()
        ));
    }
    let zip_bytes = zip_res
        .bytes()
        .await
        .map_err(|e| format!("Failed to read MinerU result ZIP bytes: {e}"))?;
    extract_from_zip_bytes(&zip_bytes, asset_options)
}

fn save_inline_data_uri_images(
    images_obj: &Map<String, Value>,
    asset_options: Option<&MineruAssetOptions>,
) -> Result<(Vec<MineruSavedImage>, HashMap<String, String>), String> {
    let Some(opts) = asset_options else {
        return Ok((Vec::new(), HashMap::new()));
    };
    let safe_slug = safe_asset_segment(&opts.source_summary_slug);
    let media_dir = Path::new(&opts.project_path)
        .join("wiki")
        .join("media")
        .join(&safe_slug)
        .join("mineru")
        .join("images");
    fs::create_dir_all(&media_dir)
        .map_err(|e| format!("Failed to create MinerU local image dir: {e}"))?;

    let mut saved_images = Vec::new();
    let mut path_map = HashMap::new();
    let engine = base64::engine::general_purpose::STANDARD;

    for (raw_name, raw_val) in images_obj {
        let Some(data_uri) = raw_val.as_str() else { continue };
        let Some(rest) = data_uri.strip_prefix("data:") else { continue };
        let Some((mime, b64)) = rest.split_once(";base64,") else { continue };
        let Some(ext) = ext_for_mime(mime) else { continue };
        let Ok(bytes) = engine.decode(b64.trim()) else { continue };

        let safe_name = format!("image-{}.{ext}", saved_images.len() + 1);
        let abs_path = media_dir.join(&safe_name);
        fs::write(&abs_path, &bytes)
            .map_err(|e| format!("Failed to write inline MinerU image: {e}"))?;
        let rel_path = format!(
            "media/{safe_slug}/mineru/images/{safe_name}",
        );
        let abs_str = abs_path.to_string_lossy().replace('\\', "/");
        let source_name = Path::new(&normalize_zip_rel_path(raw_name))
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();

        path_map.insert(raw_name.clone(), rel_path.clone());
        if !source_name.is_empty() {
            path_map.insert(source_name, rel_path.clone());
        }
        saved_images.push(MineruSavedImage {
            index: saved_images.len(),
            mime_type: mime.to_ascii_lowercase(),
            page: None,
            width: 0,
            height: 0,
            rel_path,
            abs_path: abs_str,
            sha256: sha256_hex(&bytes),
        });
    }

    Ok((saved_images, path_map))
}

fn extract_result_json_payload(
    json: &Value,
    asset_options: Option<&MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let first = json
        .get("results")
        .and_then(Value::as_object)
        .and_then(|m| m.values().next())
        .or_else(|| json.get("data"))
        .unwrap_or(json);

    let md = first
        .get("md_content")
        .or_else(|| first.get("markdown"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Local MinerU returned an empty parsing result".to_string())?;

    let (saved_images, path_map) = match first.get("images").and_then(Value::as_object) {
        Some(obj) => save_inline_data_uri_images(obj, asset_options)?,
        None => (Vec::new(), HashMap::new()),
    };
    let markdown = rewrite_markdown_images(md, &path_map);
    Ok(MineruParseResponse {
        markdown,
        saved_images,
    })
}

/// MinerU 4.1 - 4.4.6 unified V1 Tasks protocol:
/// POST /v1/tasks (JSON manifest with sha256sum) -> optional PUT files[0].upload.url
/// -> poll GET /v1/tasks/{task_id} -> download ZIP from files[0].result_url.
async fn parse_local_v1_tasks(
    client: &reqwest::Client,
    v1_base: &str,
    config: &MineruRustConfig,
    file_name: &str,
    bytes: &[u8],
    headers: &HeaderMap,
    asset_options: Option<&MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let sha256 = sha256_hex(bytes);
    let create_body = build_v1_tasks_create_body(config, file_name, bytes.len(), &sha256);

    let create_res = client
        .post(format!("{v1_base}/tasks"))
        .headers(headers.clone())
        .json(&create_body)
        .send()
        .await
        .map_err(|e| format!("MinerU 4.x V1 task creation failed: {e}"))?;

    if !create_res.status().is_success() {
        let status = create_res.status();
        let text = create_res.text().await.unwrap_or_default();
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .map(|v| extract_v1_error_message(&v, &text))
            .unwrap_or(text);
        return Err(format!(
            "MinerU 4.x V1 task creation failed: HTTP {status}: {detail}"
        ));
    }

    let created: Value = create_res
        .json()
        .await
        .map_err(|e| format!("Invalid MinerU 4.x V1 create response: {e}"))?;
    let task_id = created
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "MinerU 4.x V1 returned no task_id".to_string())?
        .to_string();

    // Upload raw bytes only when `files[0].upload` is present (omitted on sha256 cache hit).
    if let Some(upload_obj) = created.pointer("/files/0/upload").and_then(Value::as_object) {
        if let Some(raw_url) = upload_obj.get("url").and_then(Value::as_str) {
            let upload_url = resolve_url_against(v1_base, raw_url);
            let mut up_headers = HeaderMap::new();
            if same_origin(v1_base, &upload_url) {
                for (k, v) in headers {
                    up_headers.insert(k.clone(), v.clone());
                }
            }
            if let Some(hdr_obj) = upload_obj.get("headers").and_then(Value::as_object) {
                for (k, v) in hdr_obj {
                    if let (Ok(hn), Some(vs)) = (HeaderName::from_bytes(k.as_bytes()), v.as_str()) {
                        if let Ok(hv) = HeaderValue::from_str(vs) {
                            up_headers.insert(hn, hv);
                        }
                    }
                }
            }
            let put_res = client
                .put(&upload_url)
                .headers(up_headers)
                .body(bytes.to_vec())
                .send()
                .await
                .map_err(|e| format!("MinerU 4.x V1 byte upload failed: {e}"))?;
            if !put_res.status().is_success() {
                let status = put_res.status();
                let text = put_res.text().await.unwrap_or_default();
                return Err(format!(
                    "MinerU 4.x V1 byte upload failed: HTTP {status}: {text}"
                ));
            }
        }
    }

    let started = Instant::now();
    loop {
        if started.elapsed() > LOCAL_POLL_TIMEOUT {
            return Err("MinerU 4.x V1 parsing timed out".to_string());
        }
        let poll_res = client
            .get(format!("{v1_base}/tasks/{task_id}"))
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| format!("MinerU 4.x V1 status check failed: {e}"))?;
        if !poll_res.status().is_success() {
            let status = poll_res.status();
            let text = poll_res.text().await.unwrap_or_default();
            return Err(format!(
                "MinerU 4.x V1 status check failed: HTTP {status}: {text}"
            ));
        }
        let detail: Value = poll_res
            .json()
            .await
            .map_err(|e| format!("Invalid MinerU 4.x V1 status JSON: {e}"))?;

        let file_entry = detail.pointer("/files/0").unwrap_or(&Value::Null);
        let file_status = file_entry
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("");
        let task_status = detail.get("status").and_then(Value::as_str).unwrap_or("");

        if file_status == "completed" {
            let raw_result_url = file_entry
                .get("result_url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "MinerU 4.x V1 completed without result_url".to_string())?;
            let result_url = resolve_url_against(v1_base, raw_result_url);
            let mut dl_req = client.get(&result_url);
            if same_origin(v1_base, &result_url) {
                dl_req = dl_req.headers(headers.clone());
            }
            let dl_res = dl_req
                .send()
                .await
                .map_err(|e| format!("MinerU 4.x V1 result download failed: {e}"))?;
            if !dl_res.status().is_success() {
                return Err(format!(
                    "MinerU 4.x V1 result download failed: HTTP {}",
                    dl_res.status()
                ));
            }
            let zip_bytes = dl_res
                .bytes()
                .await
                .map_err(|e| format!("Failed to read MinerU 4.x V1 result ZIP: {e}"))?;
            return extract_from_zip_bytes(&zip_bytes, asset_options);
        }

        if file_status == "failed" || file_status == "canceled" {
            let msg = extract_v1_error_message(file_entry, &format!("file {file_status}"));
            return Err(format!("MinerU 4.x V1 parsing failed: {msg}"));
        }
        if task_status == "failed" || task_status == "canceled" {
            let msg = extract_v1_error_message(&detail, &format!("task {task_status}"));
            return Err(format!("MinerU 4.x V1 parsing failed: {msg}"));
        }

        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

fn local_v1_base(api_base: &str) -> String {
    if api_base.to_ascii_lowercase().ends_with("/v1") {
        api_base.to_string()
    } else {
        format!("{api_base}/v1")
    }
}

async fn parse_local_v1(
    client: &reqwest::Client,
    api_base: &str,
    config: &MineruRustConfig,
    file_name: &str,
    bytes: &[u8],
    headers: &HeaderMap,
    asset_options: Option<&MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let create_res = client
        .post(format!("{api_base}/uploads"))
        .headers(headers.clone())
        .json(&serde_json::json!({
            "filename": file_name,
            "bytes": bytes.len(),
            "mime_type": "application/pdf",
            "purpose": "parse",
            "sha256sum": sha256_hex(bytes),
        }))
        .send()
        .await
        .map_err(|e| format!("Local MinerU V1 upload creation failed: {e}"))?;
    if !create_res.status().is_success() {
        return Err(format!(
            "Local MinerU V1 upload creation failed: HTTP {}",
            create_res.status()
        ));
    }
    let mut upload: Value = create_res
        .json()
        .await
        .map_err(|e| format!("Invalid Local MinerU V1 upload response: {e}"))?;
    let mut file_id = upload
        .pointer("/file/id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if upload.get("status").and_then(Value::as_str) == Some("pending") {
        let upload_id = upload
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Local MinerU V1 returned no upload id".to_string())?;
        let raw_upload_url = upload
            .get("upload_url")
            .and_then(Value::as_str)
            .ok_or_else(|| "Local MinerU V1 returned no upload_url".to_string())?;
        let upload_url = if raw_upload_url.starts_with("http://") || raw_upload_url.starts_with("https://") {
            raw_upload_url.to_string()
        } else {
            format!(
                "{}/{}",
                api_base.trim_end_matches('/'),
                raw_upload_url.trim_start_matches('/')
            )
        };
        let method = upload
            .get("upload_method")
            .and_then(Value::as_str)
            .unwrap_or("PUT")
            .to_ascii_uppercase();
        let req_method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::PUT);
        let mut up_headers = HeaderMap::new();
        if let Some(obj) = upload.get("upload_headers").and_then(Value::as_object) {
            for (k, v) in obj {
                if let (Ok(hn), Some(vs)) = (HeaderName::from_bytes(k.as_bytes()), v.as_str()) {
                    if let Ok(hv) = HeaderValue::from_str(vs) {
                        up_headers.insert(hn, hv);
                    }
                }
            }
        }
        let put_res = client
            .request(req_method, &upload_url)
            .headers(up_headers)
            .body(bytes.to_vec())
            .send()
            .await
            .map_err(|e| format!("Local MinerU V1 byte upload failed: {e}"))?;
        if !put_res.status().is_success() {
            return Err(format!(
                "Local MinerU V1 byte upload failed: HTTP {}",
                put_res.status()
            ));
        }

        let complete_res = client
            .post(format!("{api_base}/uploads/{upload_id}/complete"))
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| format!("Local MinerU V1 upload complete failed: {e}"))?;
        if !complete_res.status().is_success() {
            return Err(format!(
                "Local MinerU V1 upload complete failed: HTTP {}",
                complete_res.status()
            ));
        }
        upload = complete_res
            .json()
            .await
            .map_err(|e| format!("Invalid Local MinerU V1 complete JSON: {e}"))?;
        file_id = upload
            .pointer("/file/id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
    }

    if file_id.is_empty() {
        return Err("Local MinerU V1 returned no file ID".to_string());
    }

    let tier = if config.local_effort.as_deref() == Some("high") {
        "advanced"
    } else {
        "standard"
    };
    let mut job_body = Map::new();
    job_body.insert(
        "files".into(),
        serde_json::json!([{ "source": { "type": "file_id", "file_id": file_id } }]),
    );
    job_body.insert("tier".into(), Value::String(tier.to_string()));
    job_body.insert("output_formats".into(), serde_json::json!(["zip"]));
    if let Some(extra) = &config.extra_params {
        for (k, v) in extra {
            job_body.insert(k.clone(), v.clone());
        }
    }

    let job_res = client
        .post(format!("{api_base}/parse/jobs"))
        .headers(headers.clone())
        .json(&Value::Object(job_body))
        .send()
        .await
        .map_err(|e| format!("Local MinerU V1 job creation failed: {e}"))?;
    if !job_res.status().is_success() {
        return Err(format!(
            "Local MinerU V1 job creation failed: HTTP {}",
            job_res.status()
        ));
    }
    let mut job: Value = job_res
        .json()
        .await
        .map_err(|e| format!("Invalid Local MinerU V1 job JSON: {e}"))?;
    let job_id = job
        .get("job_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "Local MinerU V1 returned no job_id".to_string())?
        .to_string();

    let started = Instant::now();
    loop {
        if started.elapsed() > LOCAL_POLL_TIMEOUT {
            return Err("Local MinerU V1 parsing timed out".to_string());
        }
        let status = job.get("status").and_then(Value::as_str).unwrap_or("");
        if status == "completed" || status == "partial" {
            let artifact_id = job
                .get("files")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|f| {
                        f.get("status").and_then(Value::as_str) == Some("completed")
                    })
                })
                .and_then(|f| f.pointer("/output_files/zip/file_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Local MinerU V1 completed without a ZIP artifact".to_string())?;

            let artifact_res = client
                .get(format!("{api_base}/files/{artifact_id}/content"))
                .headers(headers.clone())
                .send()
                .await
                .map_err(|e| format!("Local MinerU V1 artifact download failed: {e}"))?;
            if !artifact_res.status().is_success() {
                return Err(format!(
                    "Local MinerU V1 artifact download failed: HTTP {}",
                    artifact_res.status()
                ));
            }
            let zip_bytes = artifact_res
                .bytes()
                .await
                .map_err(|e| format!("Failed to read Local MinerU V1 artifact bytes: {e}"))?;
            return extract_from_zip_bytes(&zip_bytes, asset_options);
        }
        if status == "failed" || status == "canceled" {
            return Err(format!("Local MinerU V1 parsing {status}"));
        }
        tokio::time::sleep(POLL_INTERVAL).await;
        let poll_res = client
            .get(format!("{api_base}/parse/jobs/{job_id}"))
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| format!("Local MinerU V1 poll failed: {e}"))?;
        if !poll_res.status().is_success() {
            return Err(format!(
                "Local MinerU V1 poll failed: HTTP {}",
                poll_res.status()
            ));
        }
        job = poll_res
            .json()
            .await
            .map_err(|e| format!("Invalid Local MinerU V1 poll JSON: {e}"))?;
    }
}

fn build_local_multipart_form(
    config: &MineruRustConfig,
    file_name: &str,
    bytes: Vec<u8>,
    local_backend: &str,
    include_images: bool,
) -> Result<Form, String> {
    let part = Part::bytes(bytes)
        .file_name(file_name.to_string())
        .mime_str("application/pdf")
        .map_err(|e| format!("Invalid PDF multipart MIME: {e}"))?;

    let mut form = Form::new()
        .part("files", part)
        .text(
            "lang_list",
            config
                .local_language
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "ch".to_string()),
        )
        .text("backend", local_backend.to_string())
        .text(
            "effort",
            config
                .local_effort
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "medium".to_string()),
        )
        .text(
            "parse_method",
            config
                .local_parse_method
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "auto".to_string()),
        )
        .text(
            "formula_enable",
            (config.local_formula_enabled != Some(false)).to_string(),
        )
        .text(
            "table_enable",
            (config.local_table_enabled != Some(false)).to_string(),
        )
        .text(
            "image_analysis",
            (config.local_image_analysis != Some(false)).to_string(),
        )
        .text("return_md", "true")
        .text("return_images", include_images.to_string())
        .text("response_format_zip", "false");

    if let Some(server_url) = config
        .local_server_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        form = form.text("server_url", server_url.to_string());
    }
    if let Some(extra) = &config.extra_params {
        for (k, v) in extra {
            let val_str = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            form = form.text(k.clone(), val_str);
        }
    }
    Ok(form)
}

async fn parse_local_http(
    client: &reqwest::Client,
    config: &MineruRustConfig,
    source_path: &Path,
    asset_options: Option<&MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let api_base = normalize_http_base(config.local_endpoint.as_deref(), DEFAULT_LOCAL_ENDPOINT)?;
    let meta = fs::metadata(source_path)
        .map_err(|e| format!("Failed to stat source file: {e}"))?;
    if meta.len() > MAX_ACCURATE_PARSE_BYTES {
        return Err("MinerU accurate parsing supports files up to 200 MB".to_string());
    }
    let file_name = source_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("document.pdf")
        .to_string();
    let bytes = fs::read(source_path)
        .map_err(|e| format!("Failed to read source file: {e}"))?;
    let headers = build_auth_headers(config.local_token.as_deref(), config.custom_headers.as_ref());

    // Probe protocol generation:
    // 1) MinerU 4.1 - 4.4.6 exposes GET /v1/tiers and unified POST /v1/tasks (JSON).
    // 2) Legacy MinerU 4.0 exposes /v1/health + /v1/uploads + /v1/parse/jobs.
    // 3) Legacy MinerU 3.x exposes /health + multipart /tasks (or /file_parse).
    let v1_base = local_v1_base(&api_base);
    if let Ok(tiers_res) = client
        .get(format!("{v1_base}/tiers"))
        .headers(headers.clone())
        .send()
        .await
    {
        if tiers_res.status().is_success() {
            return parse_local_v1_tasks(
                client,
                &v1_base,
                config,
                &file_name,
                &bytes,
                &headers,
                asset_options,
            )
            .await;
        }
    }

    let mut server_version: Option<String> = None;
    let mut use_v1_legacy = false;
    let configured_backend = config
        .custom_local_backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(config.local_backend.as_deref())
        .unwrap_or("hybrid-engine");

    if configured_backend.ends_with("http-client")
        && config
            .local_server_url
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return Err("MinerU HTTP client backends require a model server URL".to_string());
    }

    if let Ok(res) = client
        .get(format!("{api_base}/health"))
        .headers(headers.clone())
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(health) = res.json::<Value>().await {
                server_version = health
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if configured_backend.ends_with("-engine")
                    && health.get("status").and_then(Value::as_str) == Some("ok")
                {
                    use_v1_legacy = true;
                }
            }
        } else if configured_backend.ends_with("-engine") {
            if let Ok(v1_res) = client
                .get(format!("{v1_base}/health"))
                .headers(headers.clone())
                .send()
                .await
            {
                if v1_res.status().is_success() {
                    if let Ok(health) = v1_res.json::<Value>().await {
                        use_v1_legacy = health.get("status").and_then(Value::as_str) == Some("ok");
                    }
                }
            }
        }
    }

    if use_v1_legacy {
        return parse_local_v1(
            client,
            &v1_base,
            config,
            &file_name,
            &bytes,
            &headers,
            asset_options,
        )
        .await;
    }

    let local_backend = effective_local_backend(config, server_version.as_deref());
    let form = build_local_multipart_form(
        config,
        &file_name,
        bytes.clone(),
        &local_backend,
        asset_options.is_some(),
    )?;

    let submit_res = client
        .post(format!("{api_base}/tasks"))
        .headers(headers.clone())
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("Local MinerU submit failed: {e}"))?;

    // Compatibility fallback for synchronous `/file_parse` deployments of mineru-api.
    if submit_res.status() == reqwest::StatusCode::NOT_FOUND
        || submit_res.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED
    {
        let sync_form = build_local_multipart_form(
            config,
            &file_name,
            bytes,
            &local_backend,
            asset_options.is_some(),
        )?;
        let sync_res = client
            .post(format!("{api_base}/file_parse"))
            .headers(headers.clone())
            .multipart(sync_form)
            .send()
            .await
            .map_err(|e| format!("Local MinerU /file_parse failed: {e}"))?;
        if !sync_res.status().is_success() {
            let status = sync_res.status();
            let text = sync_res.text().await.unwrap_or_default();
            return Err(format!(
                "Local MinerU /file_parse failed: HTTP {status}: {text}"
            ));
        }
        let ct = sync_res
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.contains("zip") || ct.contains("octet-stream") {
            let zip_bytes = sync_res
                .bytes()
                .await
                .map_err(|e| format!("Failed to read /file_parse ZIP bytes: {e}"))?;
            return extract_from_zip_bytes(&zip_bytes, asset_options);
        }
        let json: Value = sync_res
            .json()
            .await
            .map_err(|e| format!("Invalid /file_parse JSON response: {e}"))?;
        return extract_result_json_payload(&json, asset_options);
    }

    if !submit_res.status().is_success() {
        let status = submit_res.status();
        let text = submit_res.text().await.unwrap_or_default();
        return Err(format!("Local MinerU submit failed: HTTP {status}: {text}"));
    }

    let submit_json: Value = submit_res
        .json()
        .await
        .map_err(|e| format!("Invalid Local MinerU submit JSON: {e}"))?;
    let task_id = submit_json
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Local MinerU returned no task ID".to_string())?
        .to_string();

    let started = Instant::now();
    loop {
        if started.elapsed() > LOCAL_POLL_TIMEOUT {
            return Err("Local MinerU parsing timed out".to_string());
        }
        let status_res = client
            .get(format!("{api_base}/tasks/{task_id}"))
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| format!("Local MinerU status check failed: {e}"))?;
        if !status_res.status().is_success() {
            return Err(format!(
                "Local MinerU status check failed: HTTP {}",
                status_res.status()
            ));
        }
        let status_json: Value = status_res
            .json()
            .await
            .map_err(|e| format!("Invalid Local MinerU status JSON: {e}"))?;
        let status = status_json
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("");
        if status == "completed" {
            let result_res = client
                .get(format!("{api_base}/tasks/{task_id}/result"))
                .headers(headers.clone())
                .send()
                .await
                .map_err(|e| format!("Local MinerU download failed: {e}"))?;
            if !result_res.status().is_success() {
                return Err(format!(
                    "Local MinerU download failed: HTTP {}",
                    result_res.status()
                ));
            }
            let result_json: Value = result_res
                .json()
                .await
                .map_err(|e| format!("Invalid Local MinerU result JSON: {e}"))?;
            return extract_result_json_payload(&result_json, asset_options);
        }
        if status == "failed" {
            let err_msg = status_json
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(format!("Local MinerU parsing failed: {err_msg}"));
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

fn split_cli_template(template: &str, input: &str, output: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = template.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if in_double => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if in_single || in_double {
        return Err("Unclosed quote in MinerU CLI command template".to_string());
    }
    if !current.is_empty() {
        args.push(current);
    }
    if args.is_empty() {
        return Err("MinerU CLI command template is empty".to_string());
    }
    let expanded = args
        .into_iter()
        .map(|arg| arg.replace("{input}", input).replace("{output}", output))
        .collect();
    Ok(expanded)
}

async fn parse_local_cli(
    config: &MineruRustConfig,
    source_path: &Path,
    asset_options: Option<&MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let template = config
        .cli_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CLI_COMMAND);

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let out_dir = std::env::temp_dir().join(format!(
        "llm-wiki-mineru-cli-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("Failed to create MinerU CLI temp dir: {e}"))?;
    let _temp_guard = TempDirGuard(out_dir.clone());

    let input_str = source_path.to_string_lossy().to_string();
    let output_str = out_dir.to_string_lossy().to_string();
    let argv = split_cli_template(template, &input_str, &output_str)?;

    let mut cmd = Command::new(&argv[0]);
    cmd.kill_on_drop(true);
    if argv.len() > 1 {
        cmd.args(&argv[1..]);
    }
    let output = tokio::time::timeout(LOCAL_POLL_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            format!(
                "MinerU CLI '{}' timed out after {} seconds",
                argv[0],
                LOCAL_POLL_TIMEOUT.as_secs()
            )
        })?
        .map_err(|e| format!("Failed to launch MinerU CLI '{}': {e}", argv[0]))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "MinerU CLI exited with {}: {}",
            output.status,
            if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            }
        ));
    }

    let mut md_files: Vec<PathBuf> = Vec::new();
    let mut image_files: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(&out_dir).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path().to_path_buf();
        let lower = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if lower == "md" {
            md_files.push(path);
        } else if asset_options.is_some() && is_image_ext(&path.to_string_lossy()) {
            image_files.push(path);
        }
    }

    let md_path = md_files
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|s| {
                    s.eq_ignore_ascii_case("markdown.md") || s.eq_ignore_ascii_case("full.md")
                })
                .unwrap_or(false)
        })
        .or_else(|| md_files.first())
        .cloned();

    let Some(md_path) = md_path else {
        return Err("MinerU CLI succeeded but produced no Markdown file".to_string());
    };

    let raw_md = fs::read_to_string(&md_path)
        .map_err(|e| format!("Failed to read MinerU CLI Markdown: {e}"))?;

    let mut saved_images = Vec::new();
    let mut path_map = HashMap::new();
    if let Some(opts) = asset_options {
        let project_root = Path::new(&opts.project_path);
        let mut sorted_imgs: BTreeMap<String, PathBuf> = BTreeMap::new();
        for img_path in image_files {
            if let Ok(rel) = img_path.strip_prefix(&out_dir) {
                sorted_imgs.insert(normalize_zip_rel_path(&rel.to_string_lossy()), img_path);
            }
        }
        for (rel_in_out, img_path) in sorted_imgs {
            let Ok(bytes) = fs::read(&img_path) else { continue };
            let rel_path = mineru_asset_rel_path(&opts.source_summary_slug, &rel_in_out);
            let abs_path = project_root.join("wiki").join(&rel_path);
            if let Some(parent) = abs_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::write(&abs_path, &bytes).is_ok() {
                let abs_str = abs_path.to_string_lossy().replace('\\', "/");
                let file_name = Path::new(&rel_in_out)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                path_map.insert(rel_in_out.clone(), rel_path.clone());
                if !file_name.is_empty() {
                    path_map.entry(file_name).or_insert_with(|| rel_path.clone());
                }
                saved_images.push(MineruSavedImage {
                    index: saved_images.len(),
                    mime_type: mime_for_path(&rel_in_out).to_string(),
                    page: None,
                    width: 0,
                    height: 0,
                    rel_path,
                    abs_path: abs_str,
                    sha256: sha256_hex(&bytes),
                });
            }
        }
    }

    let markdown = rewrite_markdown_images(&raw_md, &path_map);
    Ok(MineruParseResponse {
        markdown,
        saved_images,
    })
}

fn sha256_file_streaming(src: &Path) -> Option<String> {
    let meta = fs::metadata(src).ok()?;
    if !meta.is_file() || meta.len() > MAX_ACCURATE_PARSE_BYTES {
        return None;
    }
    let mut file = fs::File::open(src).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

fn mineru_cache_path(
    config: &MineruRustConfig,
    src: &Path,
    asset_options: &MineruAssetOptions,
) -> Option<PathBuf> {
    let file_hex = sha256_file_streaming(src)?;
    let file_prefix = &file_hex[..24.min(file_hex.len())];

    let mut cfg_hasher = Sha256::new();
    let extra_str = config
        .extra_params
        .as_ref()
        .and_then(|m| serde_json::to_string(m).ok())
        .unwrap_or_default();
    let safe_slug = safe_asset_segment(&asset_options.source_summary_slug);
    let cfg_sig = format!(
        "v3|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}|{}|{}",
        safe_slug,
        config.backend.as_deref().unwrap_or("cloud"),
        config.cloud_endpoint.as_deref().unwrap_or(DEFAULT_CLOUD_API_BASE),
        config.local_endpoint.as_deref().unwrap_or(DEFAULT_LOCAL_ENDPOINT),
        config.cli_command.as_deref().unwrap_or(DEFAULT_CLI_COMMAND),
        config.model_version.as_deref().unwrap_or(""),
        config.custom_model_version.as_deref().unwrap_or(""),
        config.local_backend.as_deref().unwrap_or(""),
        config.custom_local_backend.as_deref().unwrap_or(""),
        config.local_tier.as_deref().unwrap_or(""),
        config.local_effort.as_deref().unwrap_or(""),
        config.local_parse_method.as_deref().unwrap_or(""),
        config.local_formula_enabled,
        config.local_table_enabled,
        config.local_image_analysis,
        config.local_language.as_deref().unwrap_or(""),
        extra_str,
    );
    cfg_hasher.update(cfg_sig.as_bytes());
    let cfg_hex = format!("{:x}", cfg_hasher.finalize());
    let cfg_prefix = &cfg_hex[..16.min(cfg_hex.len())];

    Some(
        Path::new(&asset_options.project_path)
            .join(".llm-wiki")
            .join("mineru-cache")
            .join(format!("{file_prefix}_{cfg_prefix}.json")),
    )
}

fn try_read_mineru_cache(cache_path: &Path) -> Option<MineruParseResponse> {
    let raw = fs::read_to_string(cache_path).ok()?;
    let cached: MineruParseResponse = serde_json::from_str(&raw).ok()?;
    if cached.markdown.trim().is_empty() {
        return None;
    }
    for img in &cached.saved_images {
        if !img.abs_path.is_empty() && !Path::new(&img.abs_path).is_file() {
            return None;
        }
    }
    Some(cached)
}

fn write_mineru_cache(cache_path: &Path, response: &MineruParseResponse) {
    if response.markdown.trim().is_empty() {
        return;
    }
    if let Some(parent) = cache_path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    if let Ok(serialized) = serde_json::to_string(response) {
        let tmp = cache_path.with_extension(format!("json.tmp.{}", Uuid::new_v4().simple()));
        if fs::write(&tmp, serialized).is_ok() {
            let _ = fs::rename(&tmp, cache_path);
        }
    }
}

#[tauri::command]
pub async fn mineru_parse_document(
    config: MineruRustConfig,
    source_path: String,
    source_url: Option<String>,
    asset_options: Option<MineruAssetOptions>,
) -> Result<MineruParseResponse, String> {
    let backend = config.backend.as_deref().unwrap_or("cloud");
    let src = PathBuf::from(&source_path);
    let cache_lookup = if let Some(opts) = asset_options.clone() {
        let cfg_clone = config.clone();
        let src_clone = src.clone();
        tokio::task::spawn_blocking(move || {
            let cp = mineru_cache_path(&cfg_clone, &src_clone, &opts);
            let hit = cp.as_deref().and_then(try_read_mineru_cache);
            (cp, hit)
        })
        .await
        .ok()
    } else {
        None
    };
    let (cache_path, cache_hit) = cache_lookup.unwrap_or((None, None));
    if let Some(hit) = cache_hit {
        eprintln!("[MinerU] cache hit for '{}'", source_path);
        return Ok(hit);
    }

    let result = match backend {
        "cli" => parse_local_cli(&config, &src, asset_options.as_ref()).await,
        "local" => {
            let client = build_http_client()?;
            parse_local_http(&client, &config, &src, asset_options.as_ref()).await
        }
        _ => {
            let client = build_http_client()?;
            parse_cloud(
                &client,
                &config,
                &src,
                source_url.as_deref(),
                asset_options.as_ref(),
            )
            .await
        }
    }?;

    if let Some(cp) = cache_path {
        let result_clone = result.clone();
        let _ = tokio::task::spawn_blocking(move || {
            write_mineru_cache(&cp, &result_clone);
        })
        .await;
    }
    Ok(result)
}

#[tauri::command]
pub async fn mineru_test_connection(config: MineruRustConfig) -> Result<String, String> {
    let backend = config.backend.as_deref().unwrap_or("cloud");
    match backend {
        "cli" => {
            let template = config
                .cli_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_CLI_COMMAND);
            let argv = split_cli_template(template, "input.pdf", "out")?;
            let bin = &argv[0];
            which::which(bin).map_err(|_| {
                format!("MinerU CLI executable '{bin}' was not found on PATH")
            })?;
            Ok(format!("CLI ready: {bin}"))
        }
        "local" => {
            let client = build_http_client()?;
            let api_base =
                normalize_http_base(config.local_endpoint.as_deref(), DEFAULT_LOCAL_ENDPOINT)?;
            let v1_base = local_v1_base(&api_base);
            let headers =
                build_auth_headers(config.local_token.as_deref(), config.custom_headers.as_ref());

            // Prefer MinerU 4.1 - 4.4.6 capability discovery (/v1/tiers).
            if let Ok(tiers_res) = client
                .get(format!("{v1_base}/tiers"))
                .headers(headers.clone())
                .send()
                .await
            {
                if tiers_res.status().is_success() {
                    let json = tiers_res.json::<Value>().await.unwrap_or(Value::Null);
                    let tiers = parse_available_tiers_list(&json);
                    if !tiers.is_empty() {
                        return Ok(format!(
                            "Connected (MinerU 4.x V1, tiers: {})",
                            tiers.join(", ")
                        ));
                    }
                    return Ok("Connected (MinerU 4.x V1)".to_string());
                }
            }

            let res = client
                .get(format!("{api_base}/health"))
                .headers(headers.clone())
                .send()
                .await
                .map_err(|e| format!("Local MinerU unreachable: {e}"))?;
            if res.status().is_success() {
                let json = res.json::<Value>().await.unwrap_or(Value::Null);
                let status = json.get("status").and_then(Value::as_str).unwrap_or("");
                if status == "healthy" || status == "ok" {
                    let ver = json
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or("local");
                    return Ok(format!("Connected ({ver})"));
                }
            }
            let v1_res = client
                .get(format!("{v1_base}/health"))
                .headers(headers)
                .send()
                .await
                .map_err(|e| format!("Local MinerU V1 unreachable: {e}"))?;
            if v1_res.status().is_success() {
                return Ok("Connected (MinerU V1)".to_string());
            }
            // Fallback: check OpenAPI docs for synchronous /file_parse services
            let docs_res = client.get(format!("{api_base}/openapi.json")).send().await;
            if let Ok(r) = docs_res {
                if r.status().is_success() {
                    return Ok("Connected (MinerU OpenAPI)".to_string());
                }
            }
            Err(format!("Local MinerU health check failed at {api_base}"))
        }
        _ => {
            let token = config
                .token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "MinerU API token not configured".to_string())?;
            let api_base =
                normalize_http_base(config.cloud_endpoint.as_deref(), DEFAULT_CLOUD_API_BASE)?;
            let client = build_http_client()?;
            let headers = build_auth_headers(Some(token), config.custom_headers.as_ref());
            let res = client
                .post(format!("{api_base}/extract/task"))
                .headers(headers)
                .json(&serde_json::json!({
                    "url": "https://cdn-mineru.openxlab.org.cn/demo/example.pdf",
                    "model_version": effective_cloud_model(&config),
                }))
                .send()
                .await
                .map_err(|e| format!("MinerU cloud connection failed: {e}"))?;
            if !res.status().is_success() {
                let status = res.status();
                let text = res.text().await.unwrap_or_default();
                return Err(format!("HTTP {status}: {text}"));
            }
            let json: Value = res
                .json()
                .await
                .map_err(|e| format!("Invalid MinerU cloud response: {e}"))?;
            assert_cloud_ok(&json)?;
            Ok("Connected (MinerU Cloud)".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};
    use zip::write::SimpleFileOptions;

    #[test]
    fn extracts_zip_markdown_and_rewrites_images_to_disk() {
        let dir = std::env::temp_dir().join(format!(
            "llm-wiki-mineru-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            zw.start_file("result/full.md", opts).unwrap();
            zw.write_all(b"# Datasheet\n\n![pinout](images/fig1.png)\n")
                .unwrap();
            zw.start_file("result/images/fig1.png", opts).unwrap();
            zw.write_all(b"\x89PNG\r\n\x1a\nfake").unwrap();
            zw.finish().unwrap();
        }

        let res = extract_from_zip_bytes(
            buf.get_ref(),
            Some(&MineruAssetOptions {
                project_path: dir.to_string_lossy().to_string(),
                source_summary_slug: "chip-spec".to_string(),
            }),
        )
        .unwrap();

        assert_eq!(res.saved_images.len(), 1);
        assert!(res.markdown.contains("media/chip-spec/mineru/result/images/fig1.png"));
        assert!(Path::new(&res.saved_images[0].abs_path).is_file());
        assert!(!res.saved_images[0].sha256.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn splits_cli_template_and_substitutes_placeholders_safely() {
        let argv = split_cli_template(
            r#"mineru -p "{input}" -o "{output}" -b hybrid-auto-engine --lang ch"#,
            "/Users/Ken/My Docs/chip 01.pdf",
            "/tmp/out dir",
        )
        .unwrap();
        assert_eq!(
            argv,
            vec![
                "mineru",
                "-p",
                "/Users/Ken/My Docs/chip 01.pdf",
                "-o",
                "/tmp/out dir",
                "-b",
                "hybrid-auto-engine",
                "--lang",
                "ch",
            ]
        );
    }

    #[test]
    fn respects_custom_model_and_backend_overrides() {
        let cfg = MineruRustConfig {
            backend: Some("local".into()),
            token: None,
            cloud_endpoint: None,
            model_version: Some("vlm".into()),
            custom_model_version: Some("MinerU2.5-2509-1.2B".into()),
            local_endpoint: None,
            local_token: None,
            local_backend: Some("hybrid-engine".into()),
            custom_local_backend: Some("vlm-mlx-engine".into()),
            local_tier: Some("advanced".into()),
            local_effort: None,
            local_parse_method: Some("ocr".into()),
            local_language: None,
            local_formula_enabled: None,
            local_table_enabled: None,
            local_image_analysis: None,
            local_server_url: None,
            cli_command: None,
            extra_params: None,
            custom_headers: None,
        };
        assert_eq!(effective_cloud_model(&cfg), "MinerU2.5-2509-1.2B");
        assert_eq!(effective_local_backend(&cfg, Some("3.1.0")), "vlm-mlx-engine");
        assert_eq!(effective_v1_tier(&cfg).as_deref(), Some("advanced"));

        let body = build_v1_tasks_create_body(&cfg, "datasheet.pdf", 4096, "deadbeef");
        assert_eq!(body["tier"], "advanced");
        assert_eq!(body["ocr_mode"], "ocr");
        assert_eq!(body["output_formats"], serde_json::json!(["default"]));
        assert_eq!(body["files"][0]["file_name"], "datasheet.pdf");
        assert_eq!(body["files"][0]["bytes"], 4096);
        assert_eq!(body["files"][0]["sha256sum"], "deadbeef");

        let auto_cfg = MineruRustConfig {
            local_tier: Some("auto".into()),
            ..cfg.clone()
        };
        let auto_body = build_v1_tasks_create_body(&auto_cfg, "datasheet.pdf", 4096, "deadbeef");
        assert!(auto_body.get("tier").is_none());

        let auto_high_cfg = MineruRustConfig {
            local_tier: Some("auto".into()),
            local_effort: Some("high".into()),
            ..cfg.clone()
        };
        let auto_high_body =
            build_v1_tasks_create_body(&auto_high_cfg, "datasheet.pdf", 4096, "deadbeef");
        assert_eq!(auto_high_body["tier"], "advanced");

        let auto_low_cfg = MineruRustConfig {
            local_tier: Some("auto".into()),
            local_effort: Some("low".into()),
            ..cfg
        };
        let auto_low_body =
            build_v1_tasks_create_body(&auto_low_cfg, "datasheet.pdf", 4096, "deadbeef");
        assert_eq!(auto_low_body["tier"], "basic");
    }

    #[test]
    fn prefers_mineru_4_markdown_md_inside_zip() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            zw.start_file("other.md", opts).unwrap();
            zw.write_all(b"other").unwrap();
            zw.start_file("markdown.md", opts).unwrap();
            zw.write_all(b"# MinerU 4.4.6 output").unwrap();
            zw.finish().unwrap();
        }
        let res = extract_from_zip_bytes(buf.get_ref(), None).unwrap();
        assert_eq!(res.markdown, "# MinerU 4.4.6 output");
    }

    #[test]
    fn cache_path_isolates_slug_and_cli_command_and_sanitizes_traversal() {
        let dir = std::env::temp_dir().join(format!(
            "llm-wiki-mineru-cache-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("sample.pdf");
        fs::write(&pdf, b"%PDF-1.4 dummy content").unwrap();

        let base_cfg = MineruRustConfig {
            backend: Some("cli".into()),
            token: None,
            cloud_endpoint: None,
            model_version: None,
            custom_model_version: None,
            local_endpoint: None,
            local_token: None,
            local_backend: None,
            custom_local_backend: None,
            local_tier: Some("standard".into()),
            local_effort: None,
            local_parse_method: None,
            local_language: None,
            local_formula_enabled: None,
            local_table_enabled: None,
            local_image_analysis: None,
            local_server_url: None,
            cli_command: Some("mineru-kit parse {input} -o {output} --tier standard".into()),
            extra_params: None,
            custom_headers: None,
        };
        let opts_a = MineruAssetOptions {
            project_path: dir.to_string_lossy().to_string(),
            source_summary_slug: "doc-a".into(),
        };
        let opts_b = MineruAssetOptions {
            project_path: dir.to_string_lossy().to_string(),
            source_summary_slug: "doc-b".into(),
        };
        let p_a = mineru_cache_path(&base_cfg, &pdf, &opts_a).unwrap();
        let p_b = mineru_cache_path(&base_cfg, &pdf, &opts_b).unwrap();
        assert_ne!(p_a, p_b, "different slugs must not collide in mineru-cache");

        let cli_cfg2 = MineruRustConfig {
            cli_command: Some("mineru-kit parse {input} -o {output} --tier advanced".into()),
            ..base_cfg
        };
        let p_a2 = mineru_cache_path(&cli_cfg2, &pdf, &opts_a).unwrap();
        assert_ne!(p_a, p_a2, "changing cli_command must bust mineru-cache");

        let safe = mineru_asset_rel_path("../../escape", "images/a.png");
        assert!(!safe.contains(".."));
        assert!(safe.starts_with("media/"));

        // Long filenames (>80 chars) keep their extension and remain collision-free.
        let long_a = format!("{}_fig_001.webp", "a".repeat(90));
        let long_b = format!("{}_fig_002.webp", "a".repeat(90));
        let seg_a = safe_asset_segment(&long_a);
        let seg_b = safe_asset_segment(&long_b);
        assert!(seg_a.chars().count() <= 80);
        assert!(seg_b.chars().count() <= 80);
        assert!(seg_a.ends_with(".webp"));
        assert!(seg_b.ends_with(".webp"));
        assert_ne!(seg_a, seg_b);

        let _ = fs::remove_dir_all(&dir);
    }
}
