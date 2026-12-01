//! Persistent desktop browser settings (`<profile>/settings.json`).
//!
//! Stores user preferences for Start Page, HTTP cache enablement & disk limit,
//! and default media mute state. In Incognito mode, settings are read-only from
//! the normal profile (so the user's configured start page still opens) and
//! changes apply in memory for the Incognito session without writing to disk.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const DEFAULT_START_PAGE: &str = "zipp:newtab";
pub const DEFAULT_CACHE_MAX_DISK_MB: u64 = 128;
pub const DEFAULT_UA_PRESET: &str = "default";

/// Built-in browser User-Agent presets: `(id, display_label, user_agent_string)`.
pub const UA_PRESETS: &[(&str, &str, &str)] = &[
    (
        "default",
        "ZIPP Default",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0",
    ),
    (
        "firefox",
        "Mozilla Firefox",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:136.0) Gecko/20100101 Firefox/136.0",
    ),
    (
        "chrome",
        "Google Chrome",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36",
    ),
    (
        "safari",
        "Apple Safari",
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.3 Safari/605.1.15",
    ),
    (
        "edge",
        "Microsoft Edge",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36 Edg/134.0.0.0",
    ),
    (
        "mobile",
        "Android Mobile",
        "Mozilla/5.0 (Linux; Android 16; Pixel 9a) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Mobile Safari/537.36",
    ),
];

/// Strip control/CRLF bytes and clamp length so any custom User-Agent is always a
/// valid HTTP header value and safe to embed in `navigator.userAgent`.
pub fn sanitize_user_agent(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c >= ' ' && c != '\x7f')
        .take(512)
        .collect();
    cleaned.trim().to_string()
}

/// Look up a built-in User-Agent preset by ID (`"default"`, `"firefox"`, `"chrome"`, ...).
pub fn preset_user_agent(preset: &str) -> Option<&'static str> {
    UA_PRESETS
        .iter()
        .find(|(id, _, _)| id.eq_ignore_ascii_case(preset.trim()))
        .map(|(_, _, ua)| *ua)
}

/// Human-friendly label for a User-Agent preset ID.
pub fn preset_label(preset: &str) -> &'static str {
    UA_PRESETS
        .iter()
        .find(|(id, _, _)| id.eq_ignore_ascii_case(preset.trim()))
        .map(|(_, label, _)| *label)
        .unwrap_or("Custom")
}

/// Infer matching `(navigator.platform, navigator.vendor)` for a User-Agent string
/// so JS feature checks agree with the HTTP `User-Agent` header.
pub fn navigator_metadata(ua: &str) -> (&'static str, &'static str) {
    let lower = ua.to_ascii_lowercase();
    if lower.contains("android") {
        ("Linux armv8l", "Google Inc.")
    } else if lower.contains("iphone") || lower.contains("ipad") {
        ("iPhone", "Apple Computer, Inc.")
    } else if lower.contains("macintosh") || lower.contains("mac os x") {
        if lower.contains("firefox/") {
            ("MacIntel", "")
        } else if lower.contains("chrome/") || lower.contains("edg/") {
            ("MacIntel", "Google Inc.")
        } else {
            ("MacIntel", "Apple Computer, Inc.")
        }
    } else if lower.contains("firefox/") {
        if lower.contains("linux") {
            ("Linux x86_64", "")
        } else {
            ("Win32", "")
        }
    } else if lower.contains("linux") {
        ("Linux x86_64", "Google Inc.")
    } else if lower.contains("chrome/") || lower.contains("edg/") {
        ("Win32", "Google Inc.")
    } else {
        ("Win32", "")
    }
}

static CLI_USER_AGENT: OnceLock<Mutex<Option<String>>> = OnceLock::new();

/// Set a per-process `--user-agent` CLI override (takes precedence over settings.json).
pub fn set_cli_user_agent(ua: Option<String>) {
    let cleaned = ua.map(|s| sanitize_user_agent(&s)).filter(|s| !s.is_empty());
    let lock = CLI_USER_AGENT.get_or_init(|| Mutex::new(None));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = cleaned;
    sync_user_agent_runtime();
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserSettings {
    pub start_page: String,
    pub cache_enabled: bool,
    pub cache_max_disk_mb: u64,
    pub mute_media: bool,
    pub user_agent_preset: String,
    pub custom_user_agent: String,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            start_page: DEFAULT_START_PAGE.to_string(),
            cache_enabled: true,
            cache_max_disk_mb: DEFAULT_CACHE_MAX_DISK_MB,
            mute_media: false,
            user_agent_preset: DEFAULT_UA_PRESET.to_string(),
            custom_user_agent: String::new(),
        }
    }
}

static STATE: OnceLock<Mutex<BrowserSettings>> = OnceLock::new();

fn read_path() -> Option<PathBuf> {
    zipp_shell::profile::persistent_dir().map(|d| d.join("settings.json"))
}

fn write_path() -> Option<PathBuf> {
    if zipp_shell::profile::is_incognito() {
        return None;
    }
    zipp_shell::profile::dir().map(|d| d.join("settings.json"))
}

fn is_allowed_start_page(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || matches!(
            lower.as_str(),
            "zipp:newtab" | "zipp:settings" | "zipp:properties" | "zipp:history"
        )
}

fn parse_settings(raw: &str) -> BrowserSettings {
    let mut s = BrowserSettings::default();
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return s;
    };
    if let Some(sp) = map.get("start_page").and_then(|v| v.as_str()) {
        let trimmed = sp.trim();
        if is_allowed_start_page(trimmed) {
            s.start_page = trimmed.to_string();
        }
    }
    if let Some(ce) = map.get("cache_enabled").and_then(|v| v.as_bool()) {
        s.cache_enabled = ce;
    }
    if let Some(mb) = map.get("cache_max_disk_mb").and_then(|v| v.as_u64()) {
        s.cache_max_disk_mb = mb.clamp(16, 2048);
    }
    if let Some(mm) = map.get("mute_media").and_then(|v| v.as_bool()) {
        s.mute_media = mm;
    }
    if let Some(preset) = map.get("user_agent_preset").and_then(|v| v.as_str()) {
        let p = preset.trim().to_ascii_lowercase();
        if p == "custom" || preset_user_agent(&p).is_some() {
            s.user_agent_preset = p;
        }
    }
    if let Some(custom) = map.get("custom_user_agent").and_then(|v| v.as_str()) {
        s.custom_user_agent = sanitize_user_agent(custom);
    }
    if s.user_agent_preset == "custom" && s.custom_user_agent.is_empty() {
        s.user_agent_preset = DEFAULT_UA_PRESET.to_string();
    }
    s
}

fn serialize_settings(s: &BrowserSettings) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "start_page": s.start_page,
        "cache_enabled": s.cache_enabled,
        "cache_max_disk_mb": s.cache_max_disk_mb,
        "mute_media": s.mute_media,
        "user_agent_preset": s.user_agent_preset,
        "custom_user_agent": s.custom_user_agent,
    }))
    .unwrap_or_else(|_| "{}".to_string())
}

fn state() -> &'static Mutex<BrowserSettings> {
    STATE.get_or_init(|| {
        let loaded = read_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|raw| parse_settings(&raw))
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

/// Current snapshot of browser settings.
pub fn get() -> BrowserSettings {
    state().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Configured start page URL.
pub fn start_page() -> String {
    get().start_page
}

/// Whether media/audio is muted in settings (or via `ZIPP_MUTE_MEDIA`).
#[allow(dead_code)]
pub fn is_media_muted() -> bool {
    std::env::var_os("ZIPP_MUTE_MEDIA").is_some() || get().mute_media
}

/// Resolve the currently active User-Agent string (CLI override -> configured preset/custom
/// -> mobile view fallback when preset is `"default"`).
pub fn effective_user_agent(mobile_view: bool) -> String {
    if let Some(lock) = CLI_USER_AGENT.get()
        && let Some(cli) = lock.lock().unwrap_or_else(|e| e.into_inner()).clone()
    {
        return cli;
    }
    let s = get();
    if s.user_agent_preset == "custom" {
        let custom = sanitize_user_agent(&s.custom_user_agent);
        if !custom.is_empty() {
            return custom;
        }
    } else if s.user_agent_preset != DEFAULT_UA_PRESET
        && let Some(ua) = preset_user_agent(&s.user_agent_preset)
    {
        return ua.to_string();
    }
    if mobile_view {
        crate::MOBILE_USER_AGENT.to_string()
    } else {
        crate::USER_AGENT.to_string()
    }
}

/// Sync the active User-Agent into `zipp-shell`'s shared HTTP/2 provider and cache bucket.
pub fn sync_user_agent_runtime() {
    let ua = effective_user_agent(crate::is_mobile_view());
    zipp_shell::net::set_user_agent(ua.clone());
    zipp_shell::cache::set_user_agent(&ua);
}

/// Apply current settings to runtime subsystems (HTTP cache, User-Agent, & audio mute).
pub fn apply_runtime(force_no_cache: bool) {
    let s = get();
    zipp_shell::cache::set_disabled(force_no_cache || !s.cache_enabled);
    zipp_shell::cache::set_max_disk_bytes(s.cache_max_disk_mb * 1024 * 1024);
    crate::audio::set_muted(s.mute_media);
    sync_user_agent_runtime();
}

/// Mutate settings in place, persist to disk (unless Incognito), and apply at runtime.
pub fn update(f: impl FnOnce(&mut BrowserSettings)) -> BrowserSettings {
    let updated = {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
        guard.cache_max_disk_mb = guard.cache_max_disk_mb.clamp(16, 2048);
        let trimmed = guard.start_page.trim().to_string();
        if !is_allowed_start_page(&trimmed) {
            guard.start_page = DEFAULT_START_PAGE.to_string();
        } else {
            guard.start_page = trimmed;
        }
        guard.custom_user_agent = sanitize_user_agent(&guard.custom_user_agent);
        let preset = guard.user_agent_preset.trim().to_ascii_lowercase();
        if preset == "custom" && !guard.custom_user_agent.is_empty() {
            guard.user_agent_preset = "custom".to_string();
        } else if preset_user_agent(&preset).is_some() {
            guard.user_agent_preset = preset;
        } else {
            guard.user_agent_preset = DEFAULT_UA_PRESET.to_string();
        }
        guard.clone()
    };
    save_to_disk(&updated);
    zipp_shell::cache::set_disabled(!updated.cache_enabled);
    zipp_shell::cache::set_max_disk_bytes(updated.cache_max_disk_mb * 1024 * 1024);
    crate::audio::set_muted(updated.mute_media);
    sync_user_agent_runtime();
    updated
}

/// Persist current settings if running in normal (non-Incognito) mode.
pub fn save() {
    let snapshot = get();
    save_to_disk(&snapshot);
}

fn save_to_disk(s: &BrowserSettings) {
    let Some(path) = write_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    let raw = serialize_settings(s);
    if std::fs::write(&tmp, raw).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::rename(&tmp, &path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_settings_json() {
        let orig = BrowserSettings {
            start_page: "https://softn.com".to_string(),
            cache_enabled: false,
            cache_max_disk_mb: 256,
            mute_media: true,
            user_agent_preset: "firefox".to_string(),
            custom_user_agent: "CustomBrowser/2.0".to_string(),
        };
        let encoded = serialize_settings(&orig);
        let decoded = parse_settings(&encoded);
        assert_eq!(decoded, orig);
    }

    #[test]
    fn clamps_invalid_values_and_sanitizes_user_agent() {
        let parsed = parse_settings(
            r#"{"start_page":"   ","cache_max_disk_mb":999999,"user_agent_preset":"custom","custom_user_agent":"MyUA/1.0\r\nX-Inject: evil"}"#,
        );
        assert_eq!(parsed.start_page, DEFAULT_START_PAGE);
        assert_eq!(parsed.cache_max_disk_mb, 2048);
        assert_eq!(parsed.user_agent_preset, "custom");
        assert_eq!(parsed.custom_user_agent, "MyUA/1.0X-Inject: evil");
        assert_eq!(navigator_metadata(preset_user_agent("firefox").unwrap()), ("Win32", ""));
        assert_eq!(navigator_metadata(preset_user_agent("safari").unwrap()), ("MacIntel", "Apple Computer, Inc."));
    }
}
