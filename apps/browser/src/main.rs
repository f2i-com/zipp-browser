#![cfg_attr(windows, windows_subsystem = "windows")]
//! Zipp Browser -- Stylo CSS + Taffy Layout + tiny-skia rendering + Zipp JS
//!
//! Pipeline: Fetch -> Zipp JS (React/SPA) -> inline images -> Stylo cascade
//!           -> Taffy layout -> tiny-skia paint -> winit window
//!
//! CSS is handled by the real engine, not rewritten on the way in. There used to
//! be a `responsive` module that unwrapped `@media` blocks, converted Tailwind
//! `md:`/`lg:` classes to inline styles and rewrote CSS Grid containers into
//! flexbox with hardcoded child widths — all on the premise that Stylo could not
//! do media queries and Taffy could not do grid. Both premises were wrong:
//! Stylo is Firefox's style engine and evaluates `@media` against the device
//! built in `zipp_dom::document::make_device`, and Taffy's `grid` feature is on
//! by default with `compute_grid_layout` wired up. Those rewrites only made the
//! output diverge from a real browser, so they are gone.
//!
//! `--screenshot` renders a page headlessly to a PNG, which is how the output
//! gets compared against Chrome.

// -- std --
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

// -- external --
use linebender_resource_handle::Blob;

// -- internal (workspace) --
use zipp_vm::embed::{compile_script, HostCtx, JsValue, ScriptState};

// The JS compiler front end allocates heavily -- a HashSet<String> per scope on
// every capture walk, Vec<(String, Reg)> scope chains -- so the allocator is on
// the hot path for page load, not just for running code. ZIPP adopted
// mimalloc for the same workload.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
use zipp_dom::html_parser::{HtmlDocument, HtmlProvider};
use zipp_dom::traits_src::navigation::{NavigationOptions, NavigationProvider};
use zipp_dom::{BaseDocument, DocumentConfig, FontContext};
use zipp_renderer::tinyskia::TinySkiaWindowRenderer;
use zipp_shell::{create_default_event_loop, ZippApp, ShellProxy, WindowConfig};

mod async_fetch;
mod browser_log;
mod crypto;

macro_rules! blog {
    ($($arg:tt)*) => {
        $crate::browser_log::push(format!($($arg)*))
    };
}
pub(crate) use blog;
mod esm;
mod event_bridge;
mod frame_bus;
mod js_opt;
mod js_sandbox;
mod seed;
mod site_storage;
#[cfg(windows)]
mod media;
mod audio;
mod canvas;
#[cfg(target_os = "linux")]
mod pty;
#[cfg(target_os = "linux")]
mod wayland;
mod system;
#[cfg(target_os = "linux")]
mod usb;
mod canvas2d;
mod console;
mod devtools;
mod history;
mod properties_page;
mod settings;
mod tabs;
mod worker;
#[cfg(any(windows, target_os = "linux"))]
mod webgl;
#[cfg(any(windows, target_os = "linux"))]
mod webgpu;
mod viewers;

// ---------------------------------------------------------------------------
// Global caches
// ---------------------------------------------------------------------------

fn accept_invalid_certs() -> bool {
    std::env::var("ZIPP_ACCEPT_INVALID_CERTS")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

const MAX_HTTP_RESPONSE_BYTES: usize = 128 * 1024 * 1024;

fn read_response_capped(
    resp: reqwest::blocking::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    // 204 No Content and 304 Not Modified must not carry a message body (RFC 9110);
    // reading them through reqwest's auto-decompression can otherwise error out when
    // CDNs like Azure Front Door attach Content-Encoding headers to empty 204 replies.
    if resp.status() == reqwest::StatusCode::NO_CONTENT
        || resp.status() == reqwest::StatusCode::NOT_MODIFIED
    {
        return Ok(Vec::new());
    }
    let cl = resp.content_length();
    if cl == Some(0) {
        return Ok(Vec::new());
    }
    if cl.is_some_and(|len| len > max_bytes as u64) {
        return Err(format!("Error: {label}: response exceeds {} MiB limit", max_bytes / (1024 * 1024)));
    }
    let cap = cl
        .unwrap_or(0)
        .min(max_bytes as u64)
        .min(16 * 1024 * 1024) as usize;
    let mut bytes = Vec::with_capacity(cap);
    resp.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Error: reading {label}: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!("Error: {label}: response exceeds {} MiB limit", max_bytes / (1024 * 1024)));
    }
    Ok(bytes)
}

type PageCacheEntry = (u64, u64, std::time::Instant, String, String);
type FetchBodyEntry = (u64, u64, String, Arc<Vec<u8>>);

lazy_static::lazy_static! {
    /// The URL of the page currently loaded, so a relative `window.open` or
    /// `location.assign` from the page can be resolved against it.
    static ref CURRENT_URL: Mutex<String> = Mutex::new(String::new());
    /// Pages as fetched, before their JS runs, tagged with the cookie jar
    /// generation, active User-Agent tag, timestamp (60s TTL), and post-redirect
    /// final URL so login/logout, UA switches, and stale snapshots never collide.
    static ref PAGE_CACHE: Mutex<HashMap<String, PageCacheEntry>> =
        Mutex::new(HashMap::new());
    /// Shared blocking HTTP client -- unified across desktop, mobile, and
    /// custom User-Agent modes so warm HTTP/2 connections are never split across
    /// per-UA pools. The active `User-Agent` header is attached dynamically per
    /// request via [`active_user_agent()`].
    static ref HTTP_CLIENT: reqwest::blocking::Client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(20))
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(60))
        .tcp_nodelay(true)
        .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
        .http2_adaptive_window(true)
        .tcp_keepalive_interval(Some(std::time::Duration::from_secs(30)))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .danger_accept_invalid_certs(accept_invalid_certs())
        .cookie_provider(zipp_shell::cookies::jar())
        .build()
        .expect("failed to build HTTP client");
    /// Manual-redirect, cookie-free, referer-free blocking HTTP/2 client used by
    /// the unified Fetch/navigation/iframe redirect loops so every hop enforces
    /// RFC 6265bis `SameSite`, `credentials: "same-origin"` tainting, `Origin: null`,
    /// `Referer` downgrade protection, and per-hop CORS preflight checks.
    static ref RAW_HTTP_CLIENT: reqwest::blocking::Client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(60))
        .tcp_nodelay(true)
        .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
        .http2_adaptive_window(true)
        .tcp_keepalive_interval(Some(std::time::Duration::from_secs(30)))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .danger_accept_invalid_certs(accept_invalid_certs())
        .build()
        .expect("failed to build raw HTTP client");
    /// HTTP/1.1-only sibling of `RAW_HTTP_CLIENT` used automatically when a host
    /// rejects HTTP/2 with `RST_STREAM(PROTOCOL_ERROR)` or `GOAWAY` (e.g. YouTube).
    static ref RAW_HTTP1_CLIENT: reqwest::blocking::Client = reqwest::blocking::Client::builder()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(60))
        .tcp_nodelay(true)
        .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .danger_accept_invalid_certs(accept_invalid_certs())
        .build()
        .expect("failed to build raw HTTP/1.1 client");
    /// Bounded store of raw response bytes from `fetch()`, keyed by monotonic ID
    /// and tagged with `(scope, origin)` so `Response.arrayBuffer()` / `blob()` /
    /// `bytes()` consume the exact fetched bytes without cross-origin or cross-tab
    /// body leakage.
    static ref FETCH_BODIES: Mutex<std::collections::VecDeque<FetchBodyEntry>> =
        Mutex::new(std::collections::VecDeque::new());
}

static NEXT_FETCH_BODY_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn current_fetch_body_origin() -> String {
    web_origin(&page_url())
        .map(|o| o.ascii_serialization())
        .unwrap_or_else(|| "null".to_string())
}

fn store_fetch_body_arc_for(scope: u64, origin: &str, bytes: Arc<Vec<u8>>) -> u64 {
    const MAX_ENTRIES: usize = 256;
    const MAX_TOTAL_BYTES: usize = 128 * 1024 * 1024;
    if bytes.len() > MAX_TOTAL_BYTES / 2 {
        return 0;
    }
    let id = NEXT_FETCH_BODY_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut store = FETCH_BODIES.lock().unwrap_or_else(|e| e.into_inner());
    store.push_back((id, scope, origin.to_string(), bytes));
    let mut total: usize = store.iter().map(|(_, _, _, b)| b.len()).sum();
    while store.len() > MAX_ENTRIES || total > MAX_TOTAL_BYTES {
        if let Some((_, _, _, dropped)) = store.pop_front() {
            total = total.saturating_sub(dropped.len());
        } else {
            break;
        }
    }
    id
}

fn store_fetch_body_arc(bytes: Arc<Vec<u8>>) -> u64 {
    let origin = current_fetch_body_origin();
    store_fetch_body_arc_for(async_fetch::current_scope(), &origin, bytes)
}

fn store_fetch_body(bytes: Vec<u8>) -> u64 {
    store_fetch_body_arc(Arc::new(bytes))
}

fn read_fetch_body(id: u64) -> Option<Arc<Vec<u8>>> {
    if id == 0 {
        return None;
    }
    let scope = async_fetch::current_scope();
    let origin = current_fetch_body_origin();
    let store = FETCH_BODIES.lock().unwrap_or_else(|e| e.into_inner());
    store
        .iter()
        .find(|(k, s, o, _)| *k == id && *s == scope && *o == origin)
        .map(|(_, _, _, b)| Arc::clone(b))
}

pub(crate) fn clear_fetch_bodies_for_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    FETCH_BODIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(_, s, _, _)| *s != scope);
}

/// Shared manual-redirect HTTP/2 client (no automatic cookies/redirects/Referer).
pub(crate) fn raw_http_client() -> &'static reqwest::blocking::Client {
    &RAW_HTTP_CLIENT
}

pub(crate) fn raw_http1_client() -> &'static reqwest::blocking::Client {
    &RAW_HTTP1_CLIENT
}

pub(crate) fn raw_http_client_for(url: &url::Url) -> &'static reqwest::blocking::Client {
    if zipp_shell::net::prefer_http1(url) {
        &RAW_HTTP1_CLIENT
    } else {
        &RAW_HTTP_CLIENT
    }
}

/// Compute a `Referer` header honoring `strict-origin-when-cross-origin`
/// (and `no-referrer`), stripping fragments/credentials and preventing HTTPS->HTTP leaks.
pub(crate) fn compute_referer(from: &url::Url, to: &url::Url, no_referrer: bool) -> Option<String> {
    if no_referrer || !matches!(from.scheme(), "http" | "https") {
        return None;
    }
    if from.scheme().eq_ignore_ascii_case("https") && to.scheme().eq_ignore_ascii_case("http") {
        return None;
    }
    if from.origin() == to.origin() {
        let mut clean = from.clone();
        clean.set_fragment(None);
        let _ = clean.set_username("");
        let _ = clean.set_password(None);
        Some(clean.to_string())
    } else {
        Some(format!("{}/", from.origin().ascii_serialization()))
    }
}

/// Shared cookie-aware HTTP/2 client (attach [`active_user_agent()`] per request).
pub(crate) fn http_client() -> &'static reqwest::blocking::Client {
    &HTTP_CLIENT
}

/// Currently active User-Agent string (configured preset/custom, `--user-agent`, or mobile/desktop default).
pub(crate) fn active_user_agent() -> String {
    settings::effective_user_agent(is_mobile_view())
}

/// Default desktop viewport (logical CSS pixels).
const INITIAL_WINDOW_SIZE: (u32, u32) = (1280, 800);

/// Default mobile viewport (logical CSS pixels), matching Android Pixel 9a
/// (`1080×2424` @ `2.625×` DPR) used by the SoftN Mobile runtime.
const MOBILE_WINDOW_SIZE: (u32, u32) = (412, 915);

/// Mobile User-Agent string matching the SoftN Mobile Android viewport.
const MOBILE_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 16; Pixel 9a) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 Zipp/1.0";

static MOBILE_VIEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SHELL_PROXY: std::sync::OnceLock<ShellProxy> = std::sync::OnceLock::new();

pub(crate) fn is_mobile_view() -> bool {
    MOBILE_VIEW.load(std::sync::atomic::Ordering::Relaxed)
}

/// Toggle between Desktop (`1280×800`) and Mobile (`412×915`) viewports at runtime.
pub(crate) fn toggle_mobile_view() -> (bool, (u32, u32)) {
    let now_mobile = !MOBILE_VIEW.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
    settings::sync_user_agent_runtime();
    let target = if now_mobile { MOBILE_WINDOW_SIZE } else { INITIAL_WINDOW_SIZE };
    if let Some(proxy) = SHELL_PROXY.get() {
        proxy.send_event(zipp_shell::ShellEvent::ResizeWindow {
            width: target.0,
            height: target.1,
        });
    }
    crate::blog!(
        "[BROWSER] View mode -> {} ({}x{})",
        if now_mobile { "mobile" } else { "desktop" },
        target.0,
        target.1,
    );
    (now_mobile, target)
}

/// Parse a `WxH` viewport specifier (e.g. `412x915` or `1440x900`).
fn parse_viewport(spec: &str) -> Option<(u32, u32)> {
    let (w, h) = spec.split_once('x').or_else(|| spec.split_once('X'))?;
    let w: u32 = w.trim().parse().ok()?;
    let h: u32 = h.trim().parse().ok()?;
    if w >= 240 && h >= 240 && w <= 7680 && h <= 4320 {
        Some((w, h))
    } else {
        None
    }
}

const MAX_PAGE_CACHE_ENTRIES: usize = 24;
const PAGE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

fn page_cache_get(url: &str) -> Option<(String, String)> {
    let global_cache = zipp_shell::cache::global();
    if global_cache.is_disabled() {
        return None;
    }
    let cookie_gen = zipp_shell::cookies::generation();
    let ua_tag = global_cache.ua_tag();
    let mut cache = PAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match cache.get(url) {
        Some((entry_gen, entry_ua, stored_at, final_url, html))
            if *entry_gen == cookie_gen
                && *entry_ua == ua_tag
                && stored_at.elapsed() <= PAGE_CACHE_TTL =>
        {
            Some((final_url.clone(), html.clone()))
        }
        Some(_) => {
            cache.remove(url);
            None
        }
        None => None,
    }
}

fn page_cache_put(url: String, final_url: String, html: String, cacheable: bool) {
    let global_cache = zipp_shell::cache::global();
    if !cacheable || global_cache.is_disabled() || final_url != url {
        return;
    }
    let cookie_gen = zipp_shell::cookies::generation();
    let ua_tag = global_cache.ua_tag();
    let now = std::time::Instant::now();
    let mut cache = PAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= MAX_PAGE_CACHE_ENTRIES
        && !cache.contains_key(&url)
        && let Some(first) = cache.keys().next().cloned()
    {
        cache.remove(&first);
    }
    cache.insert(url, (cookie_gen, ua_tag, now, final_url, html));
}

fn page_cache_clear() {
    PAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Clear all HTTP/asset/page/decoded-image caches (memory + persistent disk).
pub(crate) fn clear_browser_cache() -> (usize, u64) {
    page_cache_clear();
    esm::clear_cache();
    clear_failed_iframes();
    tabs::clear_cached_html();
    canvas2d::clear_image_cache();
    let (entries, bytes) = zipp_shell::cache::clear();
    let mb = bytes as f64 / (1024.0 * 1024.0);
    let msg = format!("Cleared cache ({entries} entries, {mb:.2} MB)");
    crate::blog!("[CACHE] {msg}");
    console::push(console::Level::Log, msg);
    (entries, bytes)
}

/// Clear caches, cookies, and site storage (`localStorage`, `sessionStorage`, IndexedDB).
pub(crate) fn clear_all_site_data() -> (usize, u64, usize) {
    let (entries, bytes) = clear_browser_cache();
    let cookies = zipp_shell::cookies::clear_all();
    site_storage::clear_all();
    BLOB_STORE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    FETCH_BODIES.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let msg = format!("Cleared site data ({cookies} cookies + localStorage/sessionStorage/IndexedDB)");
    crate::blog!("[DATA] {msg}");
    console::push(console::Level::Log, msg);
    (entries, bytes, cookies)
}

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Help,
    Version,
    ClearCacheOnly,
    ClearDataOnly,
    TestJs,
    TestVm,
    TestCompat,
    Screenshot {
        out: String,
        url: String,
        width: u32,
        height: u32,
        mobile: bool,
        incognito: bool,
        no_chrome: bool,
        clear_cache: bool,
        clear_data: bool,
        no_cache: bool,
        user_agent: Option<String>,
    },
    Reftest { pairs: String, results: String },
    Run {
        url: String,
        mobile: bool,
        incognito: bool,
        viewport: Option<(u32, u32)>,
        kiosk: bool,
        app: bool,
        app_files: Vec<String>,
        clear_cache: bool,
        clear_data: bool,
        no_cache: bool,
        user_agent: Option<String>,
    },
}

fn parse_cli_args(args: &[String]) -> Result<CliAction, String> {
    let mut mobile = false;
    let mut incognito = false;
    let mut custom_viewport: Option<(u32, u32)> = None;
    let mut kiosk = false;
    let mut app = false;
    let mut clear_cache = false;
    let mut clear_data = false;
    let mut no_cache = false;
    let mut user_agent: Option<String> = None;
    let mut screenshot_mode = false;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    let mut end_of_opts = false;

    while i < args.len() {
        let a = args[i].as_str();
        if end_of_opts || (!positional.is_empty() && (app || screenshot_mode)) {
            positional.push(args[i].clone());
            i += 1;
            continue;
        }
        if a == "--" {
            end_of_opts = true;
            i += 1;
            continue;
        }
        match a {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--test-js" => return Ok(CliAction::TestJs),
            "--test-vm" => return Ok(CliAction::TestVm),
            "--test-compat" => return Ok(CliAction::TestCompat),
            "--reftest" => {
                let pairs = args.get(i + 1).cloned().ok_or("usage: zipp-browser --reftest pairs.tsv results.tsv")?;
                let results = args.get(i + 2).cloned().ok_or("usage: zipp-browser --reftest pairs.tsv results.tsv")?;
                return Ok(CliAction::Reftest { pairs, results });
            }
            "--mobile" => {
                mobile = true;
                i += 1;
            }
            "--incognito" | "--private" => {
                incognito = true;
                i += 1;
            }
            "--portable" => {
                zipp_shell::profile::set_portable(true);
                i += 1;
            }
            "--viewport" => {
                let spec = args.get(i + 1).ok_or("--viewport requires WxH (e.g. --viewport 412x915)")?;
                custom_viewport = Some(parse_viewport(spec).ok_or_else(|| format!("invalid --viewport {spec:?}, expected WxH"))?);
                i += 2;
            }
            "--kiosk" => {
                kiosk = true;
                i += 1;
            }
            "--app" => {
                app = true;
                i += 1;
            }
            "--clear-cache" => {
                clear_cache = true;
                i += 1;
            }
            "--clear-data" => {
                clear_data = true;
                i += 1;
            }
            "--no-cache" => {
                no_cache = true;
                i += 1;
            }
            "--user-agent" => {
                let raw = args.get(i + 1).ok_or("--user-agent requires a value (preset name like firefox/chrome/safari/edge or custom string)")?;
                let resolved = settings::preset_user_agent(raw)
                    .map(str::to_string)
                    .unwrap_or_else(|| settings::sanitize_user_agent(raw));
                if resolved.is_empty() {
                    return Err("--user-agent value cannot be empty".to_string());
                }
                user_agent = Some(resolved);
                i += 2;
            }
            "--screenshot" => {
                screenshot_mode = true;
                i += 1;
            }
            _ => {
                positional.push(args[i].clone());
                i += 1;
            }
        }
    }

    if screenshot_mode {
        let out = positional.first().cloned().unwrap_or_else(|| "screenshot.png".to_string());
        let url = positional.get(1).cloned().unwrap_or_else(|| settings::DEFAULT_START_PAGE.to_string());
        let (def_w, def_h) = custom_viewport.unwrap_or(if mobile { MOBILE_WINDOW_SIZE } else { (1280, 2000) });
        let width = positional.get(2).and_then(|s| s.parse().ok()).unwrap_or(def_w);
        let height = positional.get(3).and_then(|s| s.parse().ok()).unwrap_or(def_h);
        return Ok(CliAction::Screenshot {
            out,
            url,
            width,
            height,
            mobile,
            incognito,
            no_chrome: app || kiosk,
            clear_cache,
            clear_data,
            no_cache,
            user_agent,
        });
    }

    if positional.is_empty() && !mobile && !incognito && !kiosk && !app && custom_viewport.is_none() && user_agent.is_none() {
        if clear_data {
            return Ok(CliAction::ClearDataOnly);
        }
        if clear_cache {
            return Ok(CliAction::ClearCacheOnly);
        }
    }

    let url = positional.first().cloned().unwrap_or_default();
    let app_files = if app && positional.len() > 1 {
        positional[1..].to_vec()
    } else {
        Vec::new()
    };
    Ok(CliAction::Run {
        url,
        mobile,
        incognito,
        viewport: custom_viewport,
        kiosk,
        app,
        app_files,
        clear_cache,
        clear_data,
        no_cache,
        user_agent,
    })
}

fn print_usage() {
    println!(
        "ZIPP Browser v{} (Part of the ZIPP Project · zipp-vm {} + Stylo + Taffy + TinySkia)\n\
         \n\
         USAGE:\n\
         \x20 zipp-browser [OPTIONS] [URL]\n\
         \x20 zipp-browser [--mobile] [--viewport WxH] --app <URL> [FILE ...]\n\
         \x20 zipp-browser [--mobile] [--viewport WxH] --screenshot <OUT.png> [URL] [W] [H]\n\
         \n\
         OPTIONS:\n\
         \x20 --incognito           Private window: in-memory cookies/cache/storage only, zero history saved\n\
         \x20 --portable            Store settings, cookies, history, and cache in ./data next to the executable\n\
         \x20 --mobile              Open in Mobile View (412x915 Pixel 9a logical viewport + mobile UA/touch)\n\
         \x20 --viewport <WxH>      Set initial logical viewport size (e.g. 390x844, 1440x900)\n\
         \x20 --user-agent <UA>     Override User-Agent (preset: firefox, chrome, safari, edge, mobile, or custom string)\n\
         \x20 --app                 Chromeless application window (restricted local file access)\n\
         \x20 --kiosk               Full-screen DRM/KMS mode (Linux only)\n\
         \x20 --clear-cache         Clear persistent HTTP/asset disk cache (exits if no URL given)\n\
         \x20 --clear-data          Clear cache, cookies, and site storage (exits if no URL given)\n\
         \x20 --no-cache            Bypass the HTTP cache for this run\n\
         \x20 --screenshot          Headless render to PNG and exit\n\
         \x20 --test-js             Run built-in DOM/browser JS test suite\n\
         \x20 --test-compat         Run JS compatibility test suite\n\
         \x20 --test-vm             Run quick zipp-vm sanity check\n\
         \x20 -h, --help            Show this help message\n\
         \x20 -V, --version         Print version information\n\
         \n\
         SHORTCUTS:\n\
         \x20 Ctrl+Shift+N          Open a new Incognito window\n\
         \x20 Ctrl+,                Open Properties panel (Start Page, Cache, History)\n\
         \x20 Ctrl+H                Open Browsing History\n\
         \x20 Ctrl+Shift+M          Toggle Desktop <-> Mobile View live in the browser window\n\
         \x20 Ctrl+Shift+Delete     Clear browser cache and reload\n\
         \x20 Ctrl+Shift+R          Hard reload (bypass cache)\n\
         \x20 F12                   Toggle developer console\n\
         \x20 Ctrl+L / F6           Focus address bar\n\
         \x20 Alt+Home              Go to configured Start Page\n\
         \x20 Alt+Left / Alt+Right  History Back / Forward\n\
         \x20 F5 / Ctrl+R           Reload page",
        env!("CARGO_PKG_VERSION"),
        env!("ZIPP_VM_VERSION"),
    );
}

/// Seconds to advance the animation clock before a headless screenshot, so CSS
/// entrance animations land on their final keyframe rather than frame zero.
const ANIMATION_SETTLE_SECS: f64 = 5.0;

/// Customisable User-Agent string. Change this to mimic different browsers.
/// It names the platform the browser runs on, as Chrome's does.
#[cfg(not(target_os = "linux"))]
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0";
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0";

/// Desktop platform substitution independent of runtime Mobile View toggles.
fn platform_shim_desktop(js: &str) -> String {
    #[cfg(target_os = "linux")]
    {
        let platform = if cfg!(target_arch = "aarch64") { "Linux aarch64" } else { "Linux x86_64" };
        js.replace("Windows NT 10.0; Win64; x64", &format!("X11; {platform}"))
            .replace("platform:\"Win32\"", &format!("platform:\"{platform}\""))
            .replace("platform: \"Win32\"", &format!("platform: \"{platform}\""))
    }
    #[cfg(not(target_os = "linux"))]
    js.to_string()
}

/// A shim with the platform it is told about made this one's: the shims say
/// Windows (`navigator.userAgent`, `navigator.platform`), as `USER_AGENT` does
/// there.
pub(crate) fn platform_shim(js: &str) -> String {
    if is_mobile_view() {
        return js
            .replace(USER_AGENT, MOBILE_USER_AGENT)
            .replace("Windows NT 10.0; Win64; x64", "Linux; Android 16; Pixel 9a")
            .replace("platform:\"Win32\"", "platform:\"Linux armv8l\"")
            .replace("platform: \"Win32\"", "platform: \"Linux armv8l\"")
            .replace("maxTouchPoints:0", "maxTouchPoints:5")
            .replace("orientation:{type:\"landscape-primary\",angle:0}", "orientation:{type:\"portrait-primary\",angle:0}");
    }
    platform_shim_desktop(js)
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// On Windows, the browser runs with `windows_subsystem = "windows"` so double-clicking
/// `zipp-browser.exe` never opens a background Command Prompt window. When invoked from a
/// terminal or pipe for CLI/test/screenshot commands (or with `ZIPP_ATTACH_CONSOLE=1`),
/// attach to the parent console if stdio is not already redirected so CLI output still works.
fn init_process_console(is_cli_action: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
        use windows_sys::Win32::System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        };

        let has_valid_handle = |kind: u32| -> bool {
            // SAFETY: Win32 standard handle query with no pointer dereference.
            unsafe {
                let h = GetStdHandle(kind);
                !h.is_null() && h != (-1isize as *mut core::ffi::c_void) && GetFileType(h) != FILE_TYPE_UNKNOWN
            }
        };
        let redirected = has_valid_handle(STD_OUTPUT_HANDLE) || has_valid_handle(STD_ERROR_HANDLE);
        let want_console = is_cli_action
            || std::env::var_os("ZIPP_ATTACH_CONSOLE").is_some_and(|v| v != "0");
        let attached = if want_console && !redirected {
            // SAFETY: attaches to parent process console if one exists; harmless if none.
            unsafe { AttachConsole(ATTACH_PARENT_PROCESS) != 0 }
        } else {
            false
        };
        browser_log::set_stderr_enabled(redirected || attached);
    }
    #[cfg(not(windows))]
    {
        let _ = is_cli_action;
        browser_log::set_stderr_enabled(true);
    }
    zipp_shell::set_log_sink(browser_log::sink);
}

fn main() {
    // Signals blocked by what started this one (zipp-init blocks its own, and
    // Rust's Command passes a mask on) would be blocked in every thread here
    // and every program started from here: a Ctrl+C in a terminal that never
    // reaches its program, a SIGTERM at shutdown that never arrives.
    #[cfg(target_os = "linux")]
    // SAFETY: an empty set, made and given here.
    unsafe {
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::pthread_sigmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = parse_cli_args(&raw_args);
    let is_cli_action = !matches!(parsed, Ok(CliAction::Run { .. }));
    init_process_console(is_cli_action);
    let action = match parsed {
        Ok(action) => action,
        Err(msg) => {
            crate::blog!("error: {msg}");
            std::process::exit(2);
        }
    };

    zipp_shell::net::set_file_gate(page_may_read);
    zipp_shell::net::set_blob_resolver(lookup_blob_bytes);
    let (raw_url, mobile, custom_viewport, kiosk, app, app_files) = match action {
        CliAction::Help => {
            print_usage();
            return;
        }
        CliAction::Version => {
            println!("zipp-browser {} (ZIPP v{} · Apache-2.0)", env!("CARGO_PKG_VERSION"), env!("ZIPP_VM_VERSION"));
            return;
        }
        CliAction::ClearCacheOnly => {
            let (entries, bytes) = clear_browser_cache();
            println!("Cleared browser cache: {entries} entries ({:.2} MB freed).", bytes as f64 / (1024.0 * 1024.0));
            return;
        }
        CliAction::ClearDataOnly => {
            let (entries, bytes, cookies) = clear_all_site_data();
            println!(
                "Cleared browser site data: {entries} cache entries ({:.2} MB), {cookies} cookies, and site storage.",
                bytes as f64 / (1024.0 * 1024.0)
            );
            return;
        }
        CliAction::TestJs => {
            js_sandbox::set_headless_mode(true);
            let ok = run_js_suite("TEST", include_str!("js_tests.js"), 10);
            std::process::exit(if ok { 0 } else { 1 });
        }
        CliAction::TestVm => {
            js_sandbox::set_headless_mode(true);
            run_vm_test();
            return;
        }
        CliAction::TestCompat => {
            js_sandbox::set_headless_mode(true);
            let ok = run_js_suite("COMPAT", include_str!("js_compat_tests.js"), 20);
            std::process::exit(if ok { 0 } else { 1 });
        }
        CliAction::Screenshot { out, url, width, height, mobile, incognito, no_chrome, clear_cache, clear_data, no_cache, user_agent } => {
            js_sandbox::set_headless_mode(true);
            if incognito {
                zipp_shell::profile::set_incognito(true);
            }
            if clear_data {
                clear_all_site_data();
            } else if clear_cache {
                clear_browser_cache();
            }
            if mobile {
                MOBILE_VIEW.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            settings::apply_runtime(no_cache);
            if user_agent.is_some() {
                settings::set_cli_user_agent(user_agent);
            }
            if no_chrome {
                NO_CHROME.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            let ok = screenshot(&normalize_url(&url), &out, width, height);
            save_profile();
            std::process::exit(if ok { 0 } else { 1 });
        }
        CliAction::Reftest { pairs, results } => {
            js_sandbox::set_headless_mode(true);
            let ok = reftest_batch(&pairs, &results);
            save_profile();
            std::process::exit(if ok { 0 } else { 1 });
        }
        CliAction::Run { url, mobile, incognito, viewport, kiosk, app, app_files, clear_cache, clear_data, no_cache, user_agent } => {
            if incognito {
                zipp_shell::profile::set_incognito(true);
            }
            if clear_data {
                clear_all_site_data();
            } else if clear_cache {
                clear_browser_cache();
            }
            // Pre-warm the invariant DOM shim ZBC bytecode Program on a background
            // thread while the window and first HTTP request start up.
            warm_shim_cache_in_background();
            if mobile {
                MOBILE_VIEW.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            settings::apply_runtime(no_cache);
            if user_agent.is_some() {
                settings::set_cli_user_agent(user_agent);
            }
            (url, mobile, viewport, kiosk, app, app_files)
        }
    };

    if mobile {
        MOBILE_VIEW.store(true, std::sync::atomic::Ordering::Relaxed);
        settings::sync_user_agent_runtime();
    }

    #[cfg(not(target_os = "linux"))]
    if kiosk {
        crate::blog!("[BROWSER] --kiosk runs on Linux's DRM/KMS only");
        std::process::exit(2);
    }
    #[cfg(target_os = "linux")]
    let kms = kiosk.then(open_kms);
    let default_viewport = custom_viewport.unwrap_or(if mobile { MOBILE_WINDOW_SIZE } else { INITIAL_WINDOW_SIZE });
    #[cfg(target_os = "linux")]
    let viewport = kms.as_ref().map_or(default_viewport, |kms| {
        let (w, h) = kms.size();
        ((w as f64 / kms.scale_factor()) as u32, (h as f64 / kms.scale_factor()) as u32)
    });
    #[cfg(not(target_os = "linux"))]
    let viewport = default_viewport;
    if kiosk {
        NO_CHROME.store(true, std::sync::atomic::Ordering::Relaxed);
        // `--kiosk --app` runs a single isolated app full-screen on DRM/KMS
        // without granting machine APIs (`navigator.zipp`).
        system::KIOSK.store(!app, std::sync::atomic::Ordering::Relaxed);
        zipp_shell::give_keys_to_page();
    }

    let mut url = if raw_url.is_empty() {
        normalize_url(&settings::start_page())
    } else if raw_url.starts_with("http://")
        || raw_url.starts_with("https://")
        || raw_url.starts_with("file://")
        || raw_url.starts_with("zipp:")
        || raw_url.starts_with("about:")
    {
        normalize_url(&raw_url)
    } else if let Ok(canon) = std::fs::canonicalize(&raw_url) {
        let s = canon.to_string_lossy().replace('\\', "/");
        let s = s.strip_prefix("//?/").unwrap_or(&s);
        format!("file:///{}", s.trim_start_matches('/'))
    } else {
        normalize_url(&raw_url)
    };
    if app {
        NO_CHROME.store(true, std::sync::atomic::Ordering::Relaxed);
        zipp_shell::give_keys_to_page();
        allow_app_files(&url, app_files.into_iter());
    }
    crate::blog!(
        "[BROWSER] Loading {url} ({}{} {}x{})",
        if zipp_shell::profile::is_incognito() { "incognito " } else { "" },
        if mobile { "mobile" } else { "desktop" },
        viewport.0,
        viewport.1,
    );
    // Overlap embedded font registration and tokio runtime startup with initial
    // document fetch + JS execution to reduce cold startup latency.
    let font_init = std::thread::Builder::new()
        .name("zipp-fonts".into())
        .spawn(load_fonts)
        .ok();
    let rt_init = std::thread::Builder::new()
        .name("zipp-rt-init".into())
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
        })
        .ok();
    // The window's page runs on this thread: its console & DevTools are shown,
    // and it may start workers.
    console::record_this_thread();
    devtools::record_this_thread();
    async_fetch::allow_on_this_thread();
    worker::allow_on_this_thread();

    // 1-3. Initialize the first tab. For interactive web URLs, open the window
    //      immediately (~100ms) with a live loading wheel and stream the page
    //      progressively on a background thread; internal/local/kiosk/app pages
    //      still load synchronously upfront.
    set_last_viewport(viewport);
    let initial_tab_id = tabs::init(&url);
    let progressive_startup = !kiosk
        && !app
        && (url.starts_with("http://") || url.starts_with("https://"));
    let (final_html, event_map_json, js_state) = if progressive_startup {
        tabs::set_active_loading(true);
        let placeholder = loading_placeholder_html(&url);
        let wrapped = render_initial_html(&url, &placeholder, true);
        (wrapped, None, None)
    } else {
        let t_fetch = std::time::Instant::now();
        let html = if let Some(internal) = internal_page_html(&url, None, None, None) {
            internal
        } else {
            let mut fetched = viewers::fetch_document(&url, true);
            // A kiosk starts with its network: a page on the web may not be
            // reachable yet (no address, or no clock for TLS until NTP), so it is
            // asked again for two minutes before the error is what shows.
            while kiosk && url.starts_with("http") && t_fetch.elapsed() < std::time::Duration::from_secs(120) {
                let Err(e) = &fetched else { break };
                crate::blog!("[BROWSER] {url}: {e}; trying again");
                std::thread::sleep(std::time::Duration::from_secs(3));
                fetched = viewers::fetch_document(&url, true);
            }
            match fetched {
                Ok(doc) => {
                    if doc.final_url != url {
                        tabs::update_tab_url_if_matches(initial_tab_id, &url, &doc.final_url);
                    }
                    page_cache_put(url.clone(), doc.final_url.clone(), doc.html.clone(), doc.cacheable);
                    url = doc.final_url;
                    doc.html
                }
                Err(e) => error_page(&url, &e),
            }
        };
        let fetch_ms = t_fetch.elapsed().as_millis();
        tabs::store_tab_html(initial_tab_id, &url, html.clone(), history::extract_html_title(&html).as_deref());
        render_page(&url, &html, viewport, Some(fetch_ms))
    };
    crate::blog!("[BROWSER] Ready ({} bytes)", final_html.len());

    // 4. Join fonts loaded in parallel
    let font_ctx = font_init
        .and_then(|h| h.join().ok())
        .unwrap_or_else(load_fonts);

    // 5. Join async runtime built in parallel
    let rt = rt_init
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
        });
    let _guard = rt.enter();

    // 6. Create window and net provider
    #[cfg(target_os = "linux")]
    let screen = match kms {
        Some(kms) => Screen::Kiosk(kms),
        None => Screen::Window(create_default_event_loop()),
    };
    #[cfg(not(target_os = "linux"))]
    let screen = Screen::Window(create_default_event_loop());
    let (proxy, receiver) = ShellProxy::new(screen.create_proxy());
    let _ = SHELL_PROXY.set(proxy.clone());
    // A worker that has sent its page something wakes the window, whose event
    // bridge hands it over (`JsEventBridge::run_tasks`).
    let wake_proxy = std::sync::Mutex::new(proxy.clone());
    worker::set_waker(Box::new(move || {
        if let Ok(proxy) = wake_proxy.lock() {
            proxy.send_event(zipp_shell::ShellEvent::Embedder(Arc::new(())));
        }
    }));
    let net_provider = Arc::new(zipp_shell::net::Provider::new(Some(Arc::new(
        proxy.clone(),
    ))));

    // 7. Create Zipp document with fonts + networking + navigation
    let nav_provider = Arc::new(BrowserNavProvider {
        proxy: proxy.clone(),
    });
    // Published so `browser_host_call` can drive a navigation the PAGE asked
    // for (`window.open`, `location.assign`) -- it is a free function with no
    // other route to the shell.
    let _ = NAV_PROVIDER.set(nav_provider.clone() as Arc<dyn NavigationProvider>);
    if progressive_startup {
        let (tab_id, nav_gen) = tabs::active_id_and_gen();
        nav_provider.load_target(tabs::TabTarget {
            id: tab_id,
            url: url.clone(),
            cached_html: None,
            nav_gen,
        });
    }
    // Where the first page asked to go as it loaded (its last request).
    if let Some(to) = EARLY_NAV.lock().unwrap_or_else(|e| e.into_inner()).take() {
        nav_provider.navigate_to(NavigationOptions::new(to, String::from("text/html"), 0));
    }
    let config = DocumentConfig {
        font_ctx: Some(font_ctx),
        base_url: Some(url.clone()),
        net_provider: Some(net_provider as _),
        navigation_provider: Some(nav_provider as _),
        html_parser_provider: Some(Arc::new(HtmlProvider) as _),
        // Videos play in the window only; screenshots and tests show posters.
        // Pages reached by navigation inherit it with the rest of the config.
        #[cfg(windows)]
        media_provider: Some(Arc::new(media::MediaFoundationProvider::new()) as _),
        ..Default::default()
    };
    let mut doc = build_document(&final_html, config);
    let top_scope = attach_event_bridge(&mut doc, event_map_json, js_state, &url);
    sync_iframes(doc.as_mut(), &url, top_scope, 0);
    focus_newtab_address_bar(&mut doc, &url);

    // Pre-render linked pages in background for instant navigation (skip for local kiosk/app shells).
    // Delay briefly so background link prefetching never competes with the active page's
    // critical stylesheets, fonts, images, and API fetches during initial load.
    if !progressive_startup && !kiosk && !app && (url.starts_with("http://") || url.starts_with("https://")) {
        let prerender_url = url.clone();
        let prerender_html = final_html.clone();
        std::thread::Builder::new()
            .name("zipp-prerender".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                prerender_linked_pages(&prerender_html, &prerender_url);
            })
            .ok();
    }

    // 8. Open window with tiny-skia renderer
    let mut app = ZippApp::new(proxy, receiver);
    // Navigations come back here, on the main thread, to be built: progressive
    // loads paint initial HTML immediately (~5ms) while scripts fetch/prepare
    // off the UI thread and execute incrementally in `JsEventBridge::run_tasks`.
    app.set_document_builder(Box::new(|url, html, config, viewport| {
        set_last_viewport(viewport);
        worker::new_page();
        worker::terminate_stale_pages();
        console::clear();
        system::new_page();
        #[cfg(target_os = "linux")]
        usb::new_page();
        if let Some(prog) = take_next_progressive_nav(&url) {
            let final_html = render_initial_html(&url, &html, true);
            let mut doc = build_document(&final_html, config);
            let flid_map = event_bridge::build_flid_map(doc.as_ref());
            let bridge = event_bridge::JsEventBridge::new_progressive(
                flid_map,
                &url,
                prog.tab_id,
                prog.nav_gen,
                prog.fetch_scope,
                prog.has_scripts,
            );
            doc.set_event_handler(Box::new(bridge));
            sync_iframes(doc.as_mut(), &url, prog.fetch_scope, 0);
            focus_newtab_address_bar(&mut doc, &url);
            return Box::new(doc);
        }
        let (final_html, event_map_json, js_state) = render_page(&url, &html, viewport, None);
        let mut doc = build_document(&final_html, config);
        let top_scope = attach_event_bridge(&mut doc, event_map_json, js_state, &url);
        sync_iframes(doc.as_mut(), &url, top_scope, 0);
        focus_newtab_address_bar(&mut doc, &url);
        Box::new(doc)
    }));
    let renderer = TinySkiaWindowRenderer::new();
    let attributes = winit::window::WindowAttributes::default()
        .with_surface_size(winit::dpi::LogicalSize::new(viewport.0, viewport.1))
        .with_window_icon(if kiosk { None } else { app_icon(false) });
    #[cfg(windows)]
    let attributes = attributes.with_platform_attributes(Box::new(
        winit::platform::windows::WindowAttributesWindows::default().with_taskbar_icon(app_icon(true)),
    ));
    let window = WindowConfig::with_attributes(Box::new(doc) as _, renderer, attributes);
    app.add_window(window);

    crate::blog!("[BROWSER] Window opened");
    // Run the whole event loop on a grown stack. Layout, hit-testing and paint
    // all recurse over the DOM on the native stack, and a real page's tree is
    // deep enough to overflow the default main-thread stack — a server-rendered
    // React app nests far further than the hand-written test pages did. Growing
    // here covers every callback the loop dispatches, including the re-render
    // that follows a JS event handler.
    stacker::maybe_grow(64 * 1024 * 1024, 256 * 1024 * 1024, || {
        screen.run_app(app);
    });
    save_profile();
}

/// What the browser's window runs on: the desktop's windowing system, or
/// (`--kiosk`, Linux) the screen itself.
#[allow(clippy::large_enum_variant)]
enum Screen {
    Window(zipp_shell::EventLoop),
    #[cfg(target_os = "linux")]
    Kiosk(zipp_kms::EventLoop),
}

impl Screen {
    fn create_proxy(&self) -> zipp_shell::EventLoopProxy {
        match self {
            Screen::Window(event_loop) => event_loop.create_proxy(),
            #[cfg(target_os = "linux")]
            Screen::Kiosk(event_loop) => event_loop.create_proxy(),
        }
    }

    fn run_app(self, app: ZippApp<TinySkiaWindowRenderer>) {
        match self {
            Screen::Window(event_loop) => event_loop.run_app(app).unwrap(),
            #[cfg(target_os = "linux")]
            Screen::Kiosk(event_loop) => event_loop.run_app(app).unwrap(),
        }
    }
}

/// The screen for `--kiosk`: the first DRM device with a connected output.
#[cfg(target_os = "linux")]
fn open_kms() -> zipp_kms::EventLoop {
    let event_loop = zipp_kms::EventLoop::new().unwrap_or_else(|e| {
        crate::blog!("[BROWSER] cannot take the screen: {e}");
        std::process::exit(1);
    });
    // A panel mounted on its side (or one turned by hand): the page is laid
    // out at the picture's size and the renderer turns it onto the panel.
    let (rotation, (width, height)) = event_loop.screen_transform();
    zipp_renderer::tinyskia::set_screen_transform(rotation, width, height);
    zipp_kms::on_rotation(|rotation, (width, height)| zipp_renderer::tinyskia::set_screen_transform(rotation, width, height));
    event_loop
}

/// Before the browser exits: write out what is waiting to be saved to the
/// profile -- cookies, and what sites keep.
fn save_profile() {
    if zipp_shell::profile::is_incognito() {
        return;
    }
    zipp_shell::cookies::flush();
    site_storage::flush();
    settings::save();
    history::save();
}

// ---------------------------------------------------------------------------
// Pre-rendering
// ---------------------------------------------------------------------------

/// Run one of the bundled JS suites against the DOM shim and report results.
///
/// Both suites follow the same protocol: run to completion, then read the
/// pass/fail counters `_p`/`_f` and the failure descriptions in `_e`.
/// `--test-js` exercises the DOM surface, `--test-compat` the language surface;
/// only the source file and how many failures to print differ.
fn run_js_suite(tag: &str, tests: &str, max_failures: usize) -> bool {
    let prev_incognito = zipp_shell::profile::is_incognito();
    zipp_shell::profile::set_incognito(true);
    let _page_guard = ThreadPageGuard::enter("http://localhost/test");

    let dom_shim = &platform_shim(&format!("{}\n{}", include_str!("console_shim.js"), include_str!("dom_shim.js")));
    let shim = dom_shim
        .replace("__PAGE_URL__", "http://localhost/test")
        .replace("__PAGE_TITLE__", "")
        .replace("__VIEWPORT_W__", "1280")
        .replace("__VIEWPORT_H__", "800")
        .replace("__BODY_HTML__", "<div id=\\'root\\'></div>");

    let full = format!(
        "{HOST_PRELUDE_JS}\n{shim}\n{}\n{}\n{tests}",
        include_str!("clone.js"),
        include_str!("indexeddb_shim.js")
    );
    crate::blog!("[{tag}] Compiling {} bytes...", full.len());
    let mut state = match compile_script(&full) {
        Ok(s) => s,
        Err(e) => {
            crate::blog!("[{tag}] Compile error: {e}");
            zipp_shell::profile::set_incognito(prev_incognito);
            return false;
        }
    };
    state.set_host_call_ctx(Box::new(browser_host_call_ctx));
    crate::blog!("[{tag}] Executing...");
    if let Err(e) = state.run_init() {
        crate::blog!("[{tag}] Uncaught: {e}");
    }
    let _ = state.call_global("__zippFinishDocumentLoad", &[]);
    // Asynchronous tests (`A`) finish in the page's event loop.
    event_bridge::run_page_tasks(&mut state, 100, 0, std::time::Duration::from_secs(10));

    let passed = state.eval_in_context("_p").ok();
    let failed = state.eval_in_context("_f").ok();
    zipp_shell::profile::set_incognito(prev_incognito);
    let (Some(JsValue::Number(passed)), Some(JsValue::Number(failed))) = (passed, failed) else {
        crate::blog!("[{tag}] suite did not report counters (_p/_f)");
        return false;
    };
    crate::blog!("[{tag}] {passed}/{} passed", passed + failed);
    let mut printed = 0usize;
    let total_e = match state.eval_in_context("_e.length") {
        Ok(JsValue::Number(n)) if n.is_finite() && n > 0.0 => n as usize,
        _ => max_failures,
    };
    for i in 0..total_e {
        if printed >= max_failures {
            break;
        }
        if let Ok(JsValue::String(s)) = state.eval_in_context(&format!("_e[{i}] || ''"))
            && !s.is_empty()
        {
            crate::blog!("[{tag}]   {s}");
            printed += 1;
        }
    }
    failed == 0.0
}

fn run_vm_test() {
    let js = r#"
class Box {
    constructor() { this.items = []; }
    add(x) { this.items.push(x); }
    has(x) { return this.items.indexOf(x); }
    count() { return this.items.length; }
}
// Test 1: Class method - works because indexOf runs inside method scope
var b1 = new Box();
var i1 = {v:1};
b1.add(i1);
var t1 = "method: count=" + b1.count() + " has=" + b1.has(i1);

// Test 2: Class with MANY constructor properties (like DOM Element)
class BigClass {
    constructor() {
        this.items = [];
        this.a = 0; this.b = 0; this.c = ""; this.d = ""; this.e = null;
        this.f = null; this.g = {}; this.h = false; this.i = ""; this.j = "";
        this.k = 0; this.l = 0; this.m = 0; this.n = 0; this.o = 0;
        this.p = 0; this.q = 0; this.r = 0; this.s = 0; this.t = 0;
    }
}
var b2 = new BigClass();
var i2 = {v:2};
b2.items.push(i2);
var t2 = "big20: len=" + b2.items.length + " indexOf=" + b2.items.indexOf(i2);

// Test 3: Even more properties (40+)
class HugeClass extends BigClass {
    constructor() {
        super();
        this.u = ""; this.v1 = ""; this.w = ""; this.x = ""; this.y = "";
        this.z = ""; this.aa = 0; this.bb = 0; this.cc = ""; this.dd = "";
        this.ee = null; this.ff = null; this.gg = {}; this.hh = false;
        this.ii = ""; this.jj = ""; this.kk = 0; this.ll = 0; this.mm = 0;
        this.nn = 0; this.extra_items = [];
    }
}
var b3 = new HugeClass();
var i3 = {v:3};
b3.items.push(i3);
var t3 = "huge40: len=" + b3.items.length + " indexOf=" + b3.items.indexOf(i3);

// Test 4: Push to extra_items on huge class
var b4 = new HugeClass();
var i4 = {v:4};
b4.extra_items.push(i4);
var t4 = "huge_extra: len=" + b4.extra_items.length + " indexOf=" + b4.extra_items.indexOf(i4);

var result = t1 + " | " + t2 + " | " + t3 + " | " + t4;
"#;
    // Load with DOM shim to test in the same environment as real pages
    let dom_shim = &platform_shim(&format!("{}\n{}", include_str!("console_shim.js"), include_str!("dom_shim.js")));
    let shim = dom_shim
        .replace("__PAGE_URL__", "http://localhost/test")
        .replace("__PAGE_TITLE__", "")
        .replace("__VIEWPORT_W__", "1280")
        .replace("__VIEWPORT_H__", "800")
        .replace("__BODY_HTML__", "<div id=\\'root\\'></div>");
    let full = format!("{HOST_PRELUDE_JS}\n{shim}\n{js}");
    crate::blog!("[VM-TEST] Running with DOM shim ({} bytes)...", full.len());
    let mut state = match compile_script(&full) {
        Ok(s) => s,
        Err(e) => {
            crate::blog!("[VM-TEST] Compile error: {e}");
            return;
        }
    };
    state.set_host_call_ctx(Box::new(browser_host_call_ctx));
    if let Err(e) = state.run_init() {
        crate::blog!("[VM-TEST] Uncaught: {e}");
    }
    match state.eval_in_context("result") {
        Ok(JsValue::String(s)) => crate::blog!("[VM-TEST] {s}"),
        Ok(other) => crate::blog!("[VM-TEST] Unexpected result type: {other:?}"),
        Err(e) => crate::blog!("[VM-TEST] Could not read result: {e}"),
    }
}

/// Whether a link plausibly leads to another page rather than a resource.
///
/// Every `href` used to qualify, so prerendering fetched the page's own
/// stylesheet, its favicon and a linked PDF as if each were a document — and
/// ran the "page's" JS over them. A path whose last segment carries a file
/// extension other than a page-like one is a resource.
fn looks_like_page(href: &str) -> bool {
    let Ok(url) = url::Url::parse(href) else {
        return false;
    };
    let last = url.path().rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        None => true,
        Some((_, ext)) => matches!(
            ext.to_ascii_lowercase().as_str(),
            "html" | "htm" | "xhtml" | "shtml" | "php" | "asp" | "aspx" | "jsp"
        ),
    }
}

/// How many of a page's links are fetched ahead of being followed.
const MAX_PRERENDERED: usize = 8;

/// Prefetch the same-origin pages `html` links to into `PAGE_CACHE`, so that
/// following one starts without a network round trip.
///
/// Only the fetch: the page's JS runs when it is navigated to, on the main
/// thread, so it arrives live. This used to run every linked page's script in
/// the background to cache a rendered snapshot -- a frozen one, which is what a
/// cached page then showed.
fn prerender_linked_pages(html: &str, base_url: &str) {
    // Never speculatively fetch links on authenticated origins: scraping `<a href>`
    // with cookies would hit `/logout`, `/signout`, or state-changing GET links!
    if let Ok(parsed) = url::Url::parse(base_url)
        && zipp_shell::cookies::jar()
            .cookies_for_context(
                &parsed,
                zipp_shell::cookies::CookieRequestContext::TopLevelNavigation {
                    is_safe_method: true,
                    is_same_site: true,
                },
            )
            .is_some()
    {
        return;
    }
    let mut links = Vec::new();
    let mut pos = 0;
    while pos < html.len()
        && let Some(idx) = html[pos..].find("href=\"")
    {
        let start = pos + idx + 6;
        if start >= html.len() {
            break;
        }
        let Some(end) = html[start..].find('"') else {
            break;
        };
        let href = &html[start..start + end];
        let lower = href.to_ascii_lowercase();
        let destructive = lower.contains("logout")
            || lower.contains("signout")
            || lower.contains("sign-out")
            || lower.contains("log-out")
            || lower.contains("delete")
            || lower.contains("remove");
        if !destructive
            && (lower.starts_with("http://") || lower.starts_with("https://"))
            && looks_like_page(href)
            && !links.contains(&href.to_string())
        {
            links.push(href.to_string());
        }
        pos = start + end + 1;
    }

    let origin = url::Url::parse(base_url).ok().map(|u| u.origin());
    let same_origin = |link: &str| url::Url::parse(link).is_ok_and(|u| Some(u.origin()) == origin);

    // A few, as a request for each link is a request the person did not make
    // (a text match on the address also took example.com.evil.org for
    // example.com).
    for link in links.iter().filter(|l| same_origin(l)).take(MAX_PRERENDERED) {
        if page_cache_get(link).is_some() {
            continue;
        }
        crate::blog!("[PRERENDER] {link}");
        // Downloads off: a background prefetch must never write a file.
        if let Ok(doc) = viewers::fetch_document(link, false) {
            page_cache_put(link.clone(), doc.final_url, doc.html, doc.cacheable);
        }
    }
    crate::blog!("[PRERENDER] Done -- {} pages cached", PAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).len());
}

// ---------------------------------------------------------------------------
// Font loading
// ---------------------------------------------------------------------------

/// The paper airplane (`assets/zipp.ico`, drawn by `assets/make_icon.py`).
///
/// On Windows it comes from the .exe's own resources, where `build.rs` puts
/// it, at the size Windows asks for: small for the title bar, big for the
/// taskbar and Alt+Tab. Elsewhere, from the PNG.
fn app_icon(big: bool) -> Option<winit::icon::Icon> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXICON, SM_CXSMICON};
        // SAFETY: reads a system metric; no pointers involved.
        let px = unsafe { GetSystemMetrics(if big { SM_CXICON } else { SM_CXSMICON }) }.max(16) as u32;
        winit::platform::windows::WinIcon::from_resource(1, Some(winit::dpi::PhysicalSize::new(px, px)))
            .ok()
            .map(Into::into)
    }
    #[cfg(not(windows))]
    {
        let _ = big;
        let rgba = image::load_from_memory(include_bytes!("../assets/zipp.png")).ok()?.into_rgba8();
        let (width, height) = rgba.dimensions();
        winit::icon::RgbaIcon::new(rgba.into_raw(), width, height).ok().map(Into::into)
    }
}

fn load_fonts() -> FontContext {
    // Keep the template Collection unshared so each document clones a clean
    // baseline (without cross-navigation `@font-face` leakage) and calls
    // `make_shared()` for its own Rayon worker pool inside `BaseDocument::new`.
    let mut font_ctx = FontContext::default();
    font_ctx.source_cache.make_shared();

    // Fonts are compiled in, not read from disk. This used to be a hardcoded
    // list of `C:\Windows\Fonts\*.ttf` paths, which tied text rendering to
    // whichever fonts a given Windows install happened to ship and rendered
    // nothing at all on any other platform. See `zipp_dom::fonts`.
    zipp_dom::register_embedded_fonts(&mut font_ctx.collection);

    font_ctx
        .collection
        .register_fonts(Blob::new(Arc::new(zipp_dom::BULLET_FONT) as _), None);

    // Pre-warm common system font family lookups off the main thread so initial
    // parallel Parley shaping does not contend on cold OS font-enumeration locks.
    for family in ["Segoe UI", "Arial", "Consolas", "Times New Roman", "Liberation Sans"] {
        let _ = font_ctx.collection.family_id(family);
    }

    font_ctx
}

// ---------------------------------------------------------------------------
// Networking
// ---------------------------------------------------------------------------

pub(crate) fn parse_local_file_url(url: &str) -> Option<std::path::PathBuf> {
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    if let Some(host) = parsed.host_str()
        && !host.is_empty()
        && !host.eq_ignore_ascii_case("localhost")
    {
        return None;
    }
    parsed.to_file_path().ok()
}

/// Manual-redirect GET fetcher enforcing per-hop schemeful `SameSite`, monotonic
/// redirect-chain tainting, `Origin` / `Origin: null`, `Referer` policy, optional
/// CORS checks, and same-origin-only `"sub"` cache reuse.
fn fetch_subresource_get_bytes(
    url: &str,
    creds: CredentialsMode,
    enforce_cors: bool,
    sec_dest: &str,
) -> Result<(u16, String, String, Vec<u8>), String> {
    if url.starts_with("blob:") {
        return match lookup_blob_for_caller(url) {
            Some((mime, bytes)) => Ok((200, url.to_string(), mime, bytes)),
            None => Err(format!("TypeError: Failed to fetch: blob URL not found: {url}")),
        };
    }
    if url.starts_with("data:") {
        return match decode_data_url(url) {
            Some((mime, bytes)) => Ok((200, url.to_string(), mime, bytes)),
            None => Err(format!("TypeError: Failed to fetch: invalid data URL: {url}")),
        };
    }
    if url.starts_with("file:") {
        let path = parse_local_file_url(url)
            .ok_or_else(|| format!("Error: GET {url}: invalid or remote file path"))?;
        if !page_may_read(&path) {
            return Err(format!("{} is not this page's to read", path.display()));
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        return Ok((200, url.to_string(), guess_mime_from_url(url).to_string(), bytes));
    }

    let mut cur_url = url::Url::parse(url)
        .map_err(|e| format!("TypeError: Failed to fetch: invalid URL {url}: {e}"))?;
    cur_url.set_fragment(None);
    if !matches!(cur_url.scheme(), "http" | "https") {
        return Err(format!("TypeError: Failed to fetch: unsupported scheme {url}"));
    }

    let page_href = page_url();
    let page_parsed = url::Url::parse(&page_href).ok();
    let (page_origin, page_origin_opaque) = match web_origin(&page_href) {
        Some(o) => (o.ascii_serialization(), false),
        None => ("null".to_string(), true),
    };
    let initial_same_origin = !page_origin_opaque
        && cur_url.origin().ascii_serialization() == page_origin;

    // Partition cross-origin CORS subresource cache entries by `(page_origin, creds)`
    // and strictly validate persisted `Access-Control-Allow-Origin` /
    // `Access-Control-Allow-Credentials` headers on every hit so cross-origin ES
    // modules (e.g. esm.sh, unpkg, CDNs) hit the HTTP cache safely without ever
    // bypassing CORS checks or cross-contaminating origins.
    let cache = zipp_shell::cache::global();
    let is_cross_origin_cors = enforce_cors && !initial_same_origin;
    let creds_tag = match creds {
        CredentialsMode::Include => "inc",
        CredentialsMode::SameOrigin => "same",
        CredentialsMode::Omit => "omit",
    };
    let cache_kind_owned: String = if is_cross_origin_cors {
        format!("sub-cors|{page_origin}|{creds_tag}")
    } else {
        "sub".to_string()
    };
    let cache_kind = cache_kind_owned.as_str();
    let can_use_cache = is_cross_origin_cors || creds != CredentialsMode::Omit;
    let revalidate = if can_use_cache {
        match cache.lookup(cache_kind, url) {
            zipp_shell::cache::Lookup::Fresh(entry) => {
                if !is_cross_origin_cors
                    || cors_allows_cached_headers(&entry.headers, &page_origin, creds)
                {
                    return Ok((
                        entry.status,
                        entry.url,
                        entry.content_type,
                        entry.body.as_ref().clone(),
                    ));
                }
                None
            }
            zipp_shell::cache::Lookup::Revalidate(entry) => Some(entry),
            zipp_shell::cache::Lookup::Miss => None,
        }
    } else {
        None
    };

    let ua = active_user_agent();
    let jar = zipp_shell::cookies::jar();
    let mut origin_to_send = page_origin.clone();
    let mut tainted_cross_origin = !initial_same_origin;
    let mut chain_same_site = !page_origin_opaque
        && page_parsed
            .as_ref()
            .is_some_and(|p| zipp_shell::cookies::is_same_site(p, &cur_url));
    let mut chain_same_origin = initial_same_origin;

    const MAX_REDIRECTS: usize = 20;
    let mut hops = 0usize;
    let final_resp = loop {
        let hop_same_origin = !page_origin_opaque
            && cur_url.origin().ascii_serialization() == page_origin;
        if !hop_same_origin {
            tainted_cross_origin = true;
            chain_same_origin = false;
        }
        if page_origin_opaque
            || !page_parsed
                .as_ref()
                .is_some_and(|p| zipp_shell::cookies::is_same_site(p, &cur_url))
        {
            chain_same_site = false;
            chain_same_origin = false;
        }

        let send_creds = match creds {
            CredentialsMode::Include => true,
            CredentialsMode::Omit => false,
            CredentialsMode::SameOrigin => !tainted_cross_origin && hop_same_origin,
        };
        let sec_site = if page_origin_opaque || !chain_same_site {
            "cross-site"
        } else if chain_same_origin {
            "same-origin"
        } else {
            "same-site"
        };

        let build_req = |client: &reqwest::blocking::Client| {
            let mut req = client
                .get(cur_url.clone())
                .header(reqwest::header::USER_AGENT, ua.as_str())
                .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
                .header("Sec-Fetch-Dest", sec_dest)
                .header("Sec-Fetch-Mode", if enforce_cors { "cors" } else { "no-cors" })
                .header("Sec-Fetch-Site", sec_site);
            if enforce_cors && tainted_cross_origin {
                req = req.header("Origin", origin_to_send.as_str());
            }
            if let Some(ref p) = page_parsed
                && let Some(ref_val) = compute_referer(p, &cur_url, false)
            {
                req = req.header("Referer", ref_val);
            }
            if send_creds
                && let Some(cookie_hdr) = jar.cookies_for_context(
                    &cur_url,
                    zipp_shell::cookies::CookieRequestContext::Subresource {
                        is_same_site: chain_same_site,
                    },
                )
            {
                req = req.header(reqwest::header::COOKIE, cookie_hdr);
            }
            if hops == 0
                && let Some(ref prev) = revalidate
            {
                if let Some(ref etag) = prev.etag {
                    req = req.header(reqwest::header::IF_NONE_MATCH, etag.as_str());
                }
                if let Some(ref lm) = prev.last_modified {
                    req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
                }
            }
            req
        };

        let first_client = raw_http_client_for(&cur_url);
        let resp = match build_req(first_client).send() {
            Ok(r) => r,
            Err(e) if zipp_shell::net::is_http2_error(&e) => {
                zipp_shell::net::mark_http1_fallback(&cur_url);
                build_req(raw_http1_client())
                    .send()
                    .map_err(|e2| format!("TypeError: Failed to fetch: GET {cur_url}: {e2}"))?
            }
            Err(e) if e.is_connect() || e.is_request() => {
                build_req(raw_http_client_for(&cur_url))
                    .send()
                    .map_err(|e2| format!("TypeError: Failed to fetch: GET {cur_url}: {e2}"))?
            }
            Err(e) => return Err(format!("TypeError: Failed to fetch: GET {cur_url}: {e}")),
        };
        if send_creds {
            jar.set_cookies_from_headers(resp.headers(), &cur_url);
        }

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
        {
            if enforce_cors && tainted_cross_origin && !cors_allows(&resp, &origin_to_send, creds) {
                return Err(format!(
                    "TypeError: Failed to fetch: redirect at {cur_url} does not allow {origin_to_send}"
                ));
            }
            if hops >= MAX_REDIRECTS {
                return Err(format!("TypeError: Failed to fetch: too many redirects (> {MAX_REDIRECTS})"));
            }
            let mut next_url = cur_url
                .join(loc.trim())
                .map_err(|e| format!("TypeError: Failed to fetch: invalid redirect {loc:?}: {e}"))?;
            next_url.set_fragment(None);
            if !matches!(next_url.scheme(), "http" | "https") {
                return Err(format!("TypeError: Failed to fetch: unsupported redirect scheme {next_url}"));
            }
            if cur_url.origin() != next_url.origin() {
                if tainted_cross_origin {
                    origin_to_send = "null".to_string();
                }
                tainted_cross_origin = true;
                chain_same_origin = false;
            }
            if !zipp_shell::cookies::is_same_site(&cur_url, &next_url) {
                chain_same_site = false;
                chain_same_origin = false;
            }
            cur_url = next_url;
            hops += 1;
            continue;
        }

        break resp;
    };

    let final_url = cur_url.as_str().to_string();
    if enforce_cors && tainted_cross_origin && !cors_allows(&final_resp, &origin_to_send, creds) {
        return Err(format!(
            "TypeError: Failed to fetch: {final_url} does not allow {origin_to_send} to read it"
        ));
    }
    let status = final_resp.status().as_u16();
    if status == 304
        && hops == 0
        && let Some(prev) = revalidate
    {
        let refreshed = cache.revalidate_304(cache_kind, url, prev, final_resp.headers());
        if !is_cross_origin_cors
            || cors_allows_cached_headers(&refreshed.headers, &page_origin, creds)
        {
            return Ok((
                refreshed.status,
                refreshed.url,
                refreshed.content_type,
                refreshed.body.as_ref().clone(),
            ));
        }
        return Err(format!(
            "TypeError: Failed to fetch: {final_url} does not allow {origin_to_send} to read it"
        ));
    }
    let resp_headers = final_resp.headers().clone();
    let raw_ct = resp_headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = read_response_capped(final_resp, MAX_HTTP_RESPONSE_BYTES, &final_url)?;
    if can_use_cache
        && hops == 0
        && final_url == url
        && (!enforce_cors || !tainted_cross_origin || is_cross_origin_cors)
    {
        cache.store(cache_kind, url, status, &resp_headers, bytes.clone());
    }
    Ok((status, final_url, raw_ct, bytes))
}

fn fetch_with_final_url(url: &str) -> Result<(String, String), String> {
    let (status, final_url, raw_ct, bytes) =
        fetch_subresource_get_bytes(url, CredentialsMode::Include, false, "script")?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} fetching {url}"));
    }
    let ct = (!raw_ct.is_empty()).then_some(raw_ct.as_str());
    let (text, _) = viewers::decode_text_bytes(&bytes, ct, false);
    Ok((text, final_url))
}

/// CORS-enforcing ES module fetcher (`mode: "cors"`, `credentials: "same-origin"`
/// per HTML spec) so cross-origin authenticated endpoints cannot be exfiltrated via `import()`.
pub(crate) fn fetch_module_with_final_url(url: &str) -> Result<(String, String), String> {
    let (status, final_url, raw_ct, bytes) =
        fetch_subresource_get_bytes(url, CredentialsMode::SameOrigin, true, "script")?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} fetching module {url}"));
    }
    let ct = (!raw_ct.is_empty()).then_some(raw_ct.as_str());
    let (text, _) = viewers::decode_text_bytes(&bytes, ct, false);
    Ok((text, final_url))
}

fn fetch(url: &str) -> Result<String, String> {
    fetch_with_final_url(url).map(|(text, _)| text)
}

// ---------------------------------------------------------------------------
// HTTP bridge for Zipp JS
// ---------------------------------------------------------------------------

/// The JS prelude prepended to every page's script bundle.
///
/// Two jobs. First, it turns the raw `__zippHostCall` trampoline into the
/// `http` object the DOM shim's `fetch` is written against — the old engine
/// exposed `http` as a native global, whereas zipp-vm deliberately has no host
/// surface of its own, so the browser supplies one.
///
/// Second, it defines the entry points the Rust side calls back into
/// (`__zippDispatchEvent`, `__zippDrainQueues`). Declaring them ONCE here,
/// rather than assembling an equivalent source string per event, matters:
/// `eval_in_context` compiles fresh each call and the compiled functions are
/// interned for the VM's lifetime, so a per-click eval would grow memory for
/// as long as the page is open. `call_global` compiles nothing.
///
/// These reference `__eventHandlers`, `__timerQueue` and `__mcQueue`, which
/// `dom_shim.js` defines. That is fine even though the prelude comes first —
/// the names are resolved when the functions run, not when they are declared.
const HOST_PRELUDE_JS: &str = r#"
// `env.log(level, message)` — the shim builds its `console` on top of this.
// The old engine provided it as a native global; here it goes out through the
// host channel to the browser's own stderr log, so page `console.log` shows up
// next to [BROWSER]/[JS] diagnostics.
//
// It cannot be written in terms of `console`: dom_shim.js declares
// `var console = {...}`, and because the shim and this prelude are concatenated
// into ONE script that `var` hoists to the top of the whole program — so
// `console` refers to the shim's object from the first line onward, and routing
// env.log through it would be infinite recursion.
var env = {
    log: function (level, message) {
        __zippHostCall("log", String(level), String(message));
    }
};

// `credentials` ("omit" | "same-origin" | "include") and extra request headers
// JSON for the next request (`fetch` / `XMLHttpRequest`).
var __zippCredentials = "";
var __zippRequestHeaders = "";
var http = (function () {
    function request(method, url, body, contentType) {
        var credentials = __zippCredentials;
        var extraHeaders = __zippRequestHeaders;
        __zippCredentials = "";
        __zippRequestHeaders = "";
        // Host contract: strings in, JSON string out. A transport failure is a
        // JS throw (the host returns Err), which fetch()'s try/catch turns into
        // a rejected promise — same shape as a real browser network error.
        var raw = __zippHostCall(
            "http", method, String(url),
            body == null ? "" : String(body),
            contentType == null ? "" : String(contentType),
            credentials,
            extraHeaders
        );
        var r = JSON.parse(raw);
        return {
            status: r.status,
            ok: r.ok,
            body: r.body,
            contentType: r.contentType || "",
            headers: r.headers || {}
        };
    }
    return {
        request: request,
        get: function (url) { return request("GET", url, "", ""); },
        head: function (url) { return request("HEAD", url, "", ""); },
        post: function (url, body, ct) { return request("POST", url, body, ct); },
        put: function (url, body, ct) { return request("PUT", url, body, ct); },
        patch: function (url, body, ct) { return request("PATCH", url, body, ct); },
        "delete": function (url) { return request("DELETE", url, "", ""); }
    };
})();

// Bytes from the host. A binary host call (`browser_host_call_ctx`) copies
// into this array, found by name, so it must be a top-level binding; it grows
// by doubling, as the engine keeps every array it has copied into pinned.
var __zippHostBytes = new Uint8Array(0);
function __zippFetchBytes(url, credentials) {
    var info = JSON.parse(__zippHostCall("http_bytes", url, credentials || ""));
    if (__zippHostBytes.length < info.len) {
        __zippHostBytes = new Uint8Array(Math.max(info.len, __zippHostBytes.length * 2));
    }
    __zippHostCall("take_bytes");
    return __zippHostBytes.slice(0, info.len).buffer;
}

// Run the shim's timer and microtask queues to quiescence, or until `rounds`
// passes have gone by. React's setState is asynchronous, so a click handler
// has typically only QUEUED the re-render when it returns; without this the
// page would be read back before the update landed. Bounded because a page
// can legitimately reschedule forever (a spinner, a poll loop).
var __zippDrainStats = { rounds: 0, timers: 0, micro: 0 };
function __zippDrainQueues(rounds, frames) {
    // Returns how many callbacks ran, so the host can stop settling once the
    // page is genuinely quiet instead of always burning a fixed number of
    // rounds. Hard-capped in both callback count and wall-clock time so
    // recursive MessageChannel/timer chains can never freeze a frame.
    var did = 0;
    var maxItems = 64;
    var deadline = Date.now() + 16;
    frames = frames || 0;
    for (var i = 0; i < rounds && did < maxItems; i++) {
        if (i > 0 && Date.now() >= deadline) break;
        __zippDueTimers();
        if (__timerQueue.length === 0 && __mcQueue.length === 0) {
            if (__rafQueue.length === 0 || frames <= 0) break;
            frames--;
            __zippRunAnimationFrame(performance.now());
            continue;
        }
        __zippDrainStats.rounds++;
        while (__timerQueue.length > 0 && did < maxItems) {
            __zippDrainStats.timers++;
            did++;
            try { __timerQueue.shift()(); }
            catch (e) { if (typeof __isHostLimitErr === "function" && __isHostLimitErr(e)) throw e; env.log('error', 'timer callback threw: ' + ((e && (e.stack || e.message)) || e)); }
            if ((did & 7) === 0 && Date.now() >= deadline) break;
        }
        while (__mcQueue.length > 0 && did < maxItems) {
            __zippDrainStats.micro++;
            did++;
            try { __mcQueue.shift()(); }
            catch (e) { if (typeof __isHostLimitErr === "function" && __isHostLimitErr(e)) throw e; env.log('error', 'microtask threw: ' + ((e && (e.stack || e.message)) || e)); }
            if ((did & 7) === 0 && Date.now() >= deadline) break;
        }
    }
    return did;
}

// One task of the page's event loop: a due timer or a posted message
// (MessageChannel, an IntersectionObserver report) -- the two taking turns --
// else, when `allowFrame`, an animation frame. The host (`run_page_tasks`) runs
// the VM's microtasks after each one, as a browser does after every task, so an
// `await` continuation or a `.then` reaction runs before the next timer rather
// than after the whole batch. Returns 0 when nothing was due, 1 after a task, 2
// after a frame.
//
// Turns, because timers always went first: an app animating on a timer chain
// whose every step outlasts its delay always has one due, and React, which
// renders from a posted message, never rendered (softn.com's apps stayed
// hidden behind their "loading" state).
var __zippTimerTurn = true;
function __zippRunTask(allowFrame) {
    __zippDueTimers();
    var q = __timerQueue.length > 0 && (__zippTimerTurn || __mcQueue.length === 0) ? __timerQueue
        : __mcQueue.length > 0 ? __mcQueue : null;
    if (q) __zippTimerTurn = q !== __timerQueue;
    if (q) {
        __zippDrainStats.rounds++;
        try { q.shift()(); }
        catch (e) { if (typeof __isHostLimitErr === "function" && __isHostLimitErr(e)) throw e; env.log('error', (q === __timerQueue ? 'timer callback' : 'microtask') + ' threw: ' + ((e && (e.stack || e.message)) || e)); }
        return 1;
    }
    if (allowFrame && __rafQueue.length > 0) {
        __zippRunAnimationFrame(performance.now());
        return 2;
    }
    return 0;
}

// Invoke the handlers registered on `handlerNid` for `type`, with the event
// targeted at `targetNid`.
//
// The two ids are usually DIFFERENT, and that is the whole point. React 18 does
// not put listeners on the elements you click — it attaches ONE delegated
// listener per event type to the root container and works out which component
// was hit by reading `event.target`. So `handlerNid` is nearly always the root,
// and `targetNid` is the element actually under the pointer.
//
// Passing `target: null` (as this once did) meant React received every click as
// "something in the root was clicked, but nothing in particular" and routed it
// nowhere: buttons appeared dead. The hamburger menu was the visible symptom.
//
// `target` must be the live node object, not an id — React finds its fiber via
// an expando it set on that very object.
// The class list the page put on <html>.
//
// Tailwind's dark mode is a `.dark` class on the document element, and the app
// toggles it from an effect. Our re-render replaces only the BODY, so that
// change never reached the real DOM and the theme toggle did nothing.
// Every attribute on <html>, for applying to the real document element:
// `name U+001F value` records joined by U+001E. `class` always comes first,
// even when empty, because clearing it is how a page leaves dark mode. `style`
// stays out, as in __getHtmlClass.
function __getHtmlAttrList() {
    try {
        var el = doc.documentElement;
        if (!el) return '';
        var out = ['class\u001f' + String(el.className || '')];
        var raw = el._attributes;
        if (raw) {
            var keys = Object.keys(raw).sort();
            for (var i = 0; i < keys.length; i++) {
                var k = keys[i];
                if (k === 'class' || k === 'style') continue;
                out.push(k + '\u001f' + String(raw[k]));
            }
        }
        return out.join('\u001e');
    } catch (e) { return ''; }
}

function __getHtmlClass() {
    try {
        var el = doc.documentElement;
        if (!el) return '';
        var out = [];
        if (el.className) out.push('class="' + String(el.className).replace(/"/g, '&quot;') + '"');
        // Themes are marked with a class OR an attribute (`data-theme`,
        // `data-mode`, `color-scheme`); carry whatever is actually there rather
        // than guessing which convention this page uses.
        var raw = el._attributes;
        if (raw) {
            var keys = Object.keys(raw).sort();
            for (var i = 0; i < keys.length; i++) {
                var k = keys[i];
                if (k === 'class' || k === 'style') continue;
                out.push(k + '="' + String(raw[k]).replace(/"/g, '&quot;') + '"');
            }
        }
        return out.join(' ');
    } catch (e) { return ''; }
}

function __zippDispatchEvent(handlerNid, targetNid, type, details) {
    var host = __nodesById[handlerNid] || null;
    var target = __nodesById[targetNid] || host || null;
    var result = 0;
    // Listeners attached directly on a host's ShadowRoot fire before the host itself.
    if (host && host._shadowRoot) {
        var srByType = __eventHandlers[host._shadowRoot.__zid];
        var srHandlers = srByType && srByType[type];
        if (srHandlers && srHandlers.length > 0) {
            result = __zippRunListeners(srHandlers, type, target, host._shadowRoot, 3, details);
            if (result & 2) return result;
        }
    }
    var byType = __eventHandlers[handlerNid];
    if (!byType) return result;
    var handlers = byType[type];
    if (!handlers || handlers.length === 0) return result;
    return result | __zippRunListeners(handlers, type, target, host, 2, details);
}

// The document's listeners (and the window's, which the shim keeps there),
// after the nodes'. 1: a listener ran; 2: it called preventDefault().
function __zippDispatchToDocument(targetNid, type, details) {
    var byType = __eventHandlers[document.__zid];
    var handlers = byType && byType[type];
    if (!handlers || handlers.length === 0) return 0;
    var target = __nodesById[targetNid] || document.body || document;
    return (__zippRunListeners(handlers, type, target, document, 3, details) & 1) ? 3 : 1;
}

// Call `handlers` with one event, and say what they asked for: 1 when one
// called preventDefault(), 2 when one stopped propagation (both: 3).
// `details` is the JSON the bridge sends (`event_details`): coordinates,
// buttons, modifier keys, wheel deltas, the key.
function __zippRunListeners(handlers, type, target, currentTarget, phase, details) {
    var defaultPrevented = false;
    var propagationStopped = false;
    var immediateStopped = false;
    var ev = {
        type: type,
        target: target,
        // Legacy alias some libraries still read.
        srcElement: target,
        currentTarget: currentTarget,
        eventPhase: phase,
        bubbles: true,
        cancelable: true,
        isTrusted: true,
        timeStamp: 0,
        detail: 1,
        button: 0,
        buttons: 1,
        clientX: 0, clientY: 0, pageX: 0, pageY: 0, screenX: 0, screenY: 0,
        offsetX: 0, offsetY: 0, movementX: 0, movementY: 0,
        altKey: false, ctrlKey: false, metaKey: false, shiftKey: false,
        get defaultPrevented() { return defaultPrevented; },
        preventDefault: function () { defaultPrevented = true; },
        stopPropagation: function () { propagationStopped = true; },
        stopImmediatePropagation: function () {
            propagationStopped = true;
            immediateStopped = true;
        },
        composedPath: function () {
            var path = [], n = target;
            while (n) { path.push(n); n = n.parentNode || n.host || null; }
            if (path.length && path[path.length - 1] === document && typeof window !== "undefined") path.push(window);
            return path;
        }
    };
    // React reads `nativeEvent` off its synthetic wrapper; point it at itself so
    // either access works.
    ev.nativeEvent = ev;
    ev.view = typeof window !== "undefined" ? window : null;
    // What kind of event it is, for `instanceof MouseEvent` and the like
    // (monaco asks), with the methods that kind has (`getModifierState`).
    if (typeof __nativeEventClass === "function") Object.setPrototypeOf(ev, __nativeEventClass(type).prototype);
    if (details) {
        var more = JSON.parse(details);
        for (var key in more) ev[key] = more[key];
        if (more.offsetX === undefined) ev.offsetX = ev.clientX;
        if (more.offsetY === undefined) ev.offsetY = ev.clientY;
    }
    // The list as it was when the event arrived: a listener that adds or
    // removes others (a drag starting or ending) changes the next event's.
    handlers = handlers.slice();

    for (var i = 0; i < handlers.length; i++) {
        // Never swallow this silently. A listener that throws is the difference
        // between "the click did nothing" and "the click did nothing BECAUSE
        // React tore its own state down", and those need very different fixes.
        // Swallowing it cost real debugging time on the hamburger menu.
        try {
            var h = handlers[i];
            var fn = (h && typeof h === "object" && h.fn) ? h.fn : h;
            if (h && typeof h === "object" && h.once && currentTarget && typeof currentTarget.removeEventListener === "function") {
                currentTarget.removeEventListener(type, h.orig || h.fn, !!h.cap);
            }
            if (typeof fn === "function") fn.call(currentTarget, ev);
            else if (fn && typeof fn.handleEvent === "function") fn.handleEvent(ev);
        } catch (e) {
            if (typeof __isHostLimitErr === "function" && __isHostLimitErr(e)) throw e;
            env.log('error', 'listener for "' + type + '" threw: ' +
                ((e && (e.stack || e.message)) || e));
        }
        // Only stopImmediatePropagation may cut short the OTHER listeners on
        // this same node. stopPropagation stops the event travelling to other
        // nodes, which is a different thing entirely.
        //
        // React registers TWO listeners per event type on the root — one for
        // the capture phase, one for bubble — and `onClick` lives on the bubble
        // one. Treating stopPropagation as "stop calling listeners" meant that
        // as soon as anything stopped propagation during capture (a
        // click-outside overlay, for instance), onClick was never reached and
        // the control became inert after its first use.
        if (immediateStopped) break;
    }
    // Report whether a listener called preventDefault(). The caller turns this
    // into blitz's own event state, which is what suppresses the element's
    // default action — for an <a>, a real navigation. React Router cancels the
    // click and routes in-page; without this the navigation ALSO ran, throwing
    // away the live JS state and leaving every control on the next page dead.
    //
    // And whether one stopped propagation, so that the event goes no further:
    // a menu button that stops its click, so the document's "click anywhere
    // closes the menu" listener never hears it, opened its menu and had it
    // shut again in the same click.
    return (defaultPrevented ? 1 : 0) | (propagationStopped ? 2 : 0);
}

// Full W3C 3-phase DOM event dispatch (Capture -> Target -> Bubble) in a single
// Rust->JS call. Runs capture-phase listeners top-down even for non-bubbling
// events (`focus`, `blur`), shares one `Event` instance across all phases,
// supports `SubmitEvent.submitter`, and returns:
//   bit 1 (1): at least one listener ran
//   bit 2 (2): preventDefault() was called
//   bit 4 (4): stopPropagation() was called
function __zippDispatchFullEvent(targetNid, type, details, bubbles, cancelable) {
    var target = __nodesById[targetNid] || document.body || document;
    var defaultPrevented = false;
    var propagationStopped = false;
    var immediateStopped = false;
    var ranAny = false;
    var path = [];
    for (var n = target; n; n = n.parentNode || n.host || null) {
        path.push(n);
    }
    if (!path.length || path[path.length - 1] !== document) path.push(document);
    var ev = {
        type: type,
        target: target,
        srcElement: target,
        currentTarget: null,
        eventPhase: 0,
        bubbles: bubbles !== false,
        cancelable: cancelable !== false,
        composed: true,
        isTrusted: true,
        timeStamp: Date.now ? Date.now() : 0,
        detail: 1,
        button: 0,
        buttons: 1,
        clientX: 0, clientY: 0, pageX: 0, pageY: 0, screenX: 0, screenY: 0,
        offsetX: 0, offsetY: 0, movementX: 0, movementY: 0,
        altKey: false, ctrlKey: false, metaKey: false, shiftKey: false,
        submitter: null,
        get defaultPrevented() { return defaultPrevented; },
        preventDefault: function () { if (this.cancelable !== false) defaultPrevented = true; },
        stopPropagation: function () { propagationStopped = true; },
        stopImmediatePropagation: function () {
            propagationStopped = true;
            immediateStopped = true;
        },
        composedPath: function () {
            var p = path.slice();
            if (typeof window !== "undefined") p.push(window);
            return p;
        }
    };
    ev.nativeEvent = ev;
    ev.view = typeof window !== "undefined" ? window : null;
    if (typeof __nativeEventClass === "function") {
        Object.setPrototypeOf(ev, __nativeEventClass(type).prototype);
    }
    if (details) {
        var more = JSON.parse(details);
        for (var key in more) {
            if (key === "submitterFlid") {
                ev.submitter = __nodesById[more[key]] || null;
            } else {
                ev[key] = more[key];
            }
        }
        if (more.offsetX === undefined) ev.offsetX = ev.clientX;
        if (more.offsetY === undefined) ev.offsetY = ev.clientY;
    }
    if (type === "focus" && target && target.nodeType === 1) {
        document._activeElement = target;
    } else if (type === "blur" && document._activeElement === target) {
        document._activeElement = null;
    }

    function invokeOn(node, phase) {
        if (!node) return;
        var byType = __eventHandlers[node.__zid];
        var list = byType && byType[type];
        // DOMNode.prototype `on<type>` setters register directly into `__eventHandlers`
        // (marked via `node._onHandlers[type]`), so only fall back to `node["on" + type]`
        // when it is NOT already registered via `_onHandlers` (prevents double-firing!).
        var hasManagedOn = !!(node._onHandlers && node._onHandlers[type]);
        var propFn = (phase !== 1 && !hasManagedOn && typeof node["on" + type] === "function") ? node["on" + type] : null;
        if ((!list || list.length === 0) && !propFn) return;
        ev.currentTarget = node;
        ev.eventPhase = phase;
        immediateStopped = false;
        if (list && list.length > 0) {
            var snap = list.slice();
            for (var i = 0; i < snap.length; i++) {
                var h = snap[i];
                var isCap = !!(h && (h.__cap || h.cap));
                if (phase === 1 && !isCap) continue;
                if (phase === 3 && isCap) continue;
                var fn = (h && typeof h === "object" && h.fn) ? h.fn : h;
                if (h && typeof h === "object" && h.once) {
                    if (typeof node.removeEventListener === "function") {
                        node.removeEventListener(type, h.orig || h.fn, !!h.cap);
                    } else {
                        var idx = list.indexOf(h);
                        if (idx !== -1) list.splice(idx, 1);
                    }
                }
                ranAny = true;
                try {
                    if (typeof fn === "function") fn.call(node, ev);
                    else if (fn && typeof fn.handleEvent === "function") fn.handleEvent(ev);
                } catch (e) {
                    env.log('error', 'listener for "' + type + '" threw: ' +
                        ((e && (e.stack || e.message)) || e));
                }
                if (immediateStopped) break;
            }
        }
        if (propFn && !immediateStopped) {
            ranAny = true;
            try {
                var ret = propFn.call(node, ev);
                if (ret === false) ev.preventDefault();
            } catch (e) {
                if (typeof __isHostLimitErr === "function" && __isHostLimitErr(e)) throw e;
                env.log('error', 'on' + type + ' handler threw: ' +
                    ((e && (e.stack || e.message)) || e));
            }
        }
    }

    // Phase 1: CAPTURING_PHASE (top-down: document -> ... -> parent of target)
    for (var ci = path.length - 1; ci >= 1; ci--) {
        invokeOn(path[ci], 1);
        if (propagationStopped) break;
    }
    // Phase 2: AT_TARGET
    if (!propagationStopped) {
        invokeOn(path[0], 2);
    }
    // Phase 3: BUBBLING_PHASE (bottom-up: parent -> ... -> document)
    if (!propagationStopped && ev.bubbles) {
        for (var bi = 1; bi < path.length; bi++) {
            invokeOn(path[bi], 3);
            if (propagationStopped) break;
        }
    }
    ev.currentTarget = null;
    ev.eventPhase = 0;
    return (ranAny ? 1 : 0) | (defaultPrevented ? 2 : 0) | (propagationStopped ? 4 : 0);
}

// What the user typed into a text field, written directly to the backing field
// (bypassing React's own-property `_valueTracker` setter so React detects the
// user edit and fires `onChange`!).
function __zippSetValue(nid, value) {
    var el = __nodesById[nid];
    if (!el) return;
    el._value = value;
    __markMut(el);
}

// Sync native checkbox/radio toggle from the host into JS without tripping
// React's own-property `checked` tracker, and uncheck sibling radios.
function __zippSetChecked(nid, checked) {
    var el = __nodesById[nid];
    if (!el) return;
    checked = !!checked;
    var t = (el.getAttribute && el.getAttribute("type") || "").toLowerCase();
    if (t === "radio" && checked) {
        var name = el.getAttribute("name");
        if (name) {
            var scope = el.form || document;
            var radios = scope.querySelectorAll ? scope.querySelectorAll('input[type="radio"]') : [];
            for (var i = 0; i < radios.length; i++) {
                var r = radios[i];
                if (r !== el && r.getAttribute("name") === name && (r.form || document) === scope) {
                    r._checked = false;
                }
            }
        }
    }
    el._checked = checked;
    __markMut(el);
}

// Where script scrolled elements since the host last asked: JSON
// `{"nid": [top or null, left or null]}`, or "" for nowhere.
function __zippTakeScrolls() {
    var asked = __zippScrollRequests;
    for (var nid in asked) {
        __zippScrollRequests = {};
        return JSON.stringify(asked);
    }
    return "";
}

// Where scroll containers are scrolled to and how big, from the layout: JSON
// `{"nid": [scrollTop, scrollLeft, scrollWidth, scrollHeight, clientWidth,
// clientHeight]}`.
function __zippScrollMetrics(json) {
    var metrics = JSON.parse(json);
    for (var nid in metrics) {
        var el = __nodesById[nid], m = metrics[nid];
        if (!el) continue;
        el._scrollTop = m[0]; el._scrollLeft = m[1];
        el._scrollWidth = m[2]; el._scrollHeight = m[3];
        el._clientWidth = m[4]; el._clientHeight = m[5];
    }
    if (typeof __zippOnLayoutUpdated === "function") __zippOnLayoutUpdated();
}

// The element `focus()` was last called on, since the host last asked, by its
// number; -1 when nothing asked for focus.
function __zippTakeFocus() {
    if (typeof __zippFocusDirty !== "undefined") __zippFocusDirty = false;
    var node = document._focusRequest;
    document._focusRequest = null;
    return node && typeof node.__zid === "number" ? node.__zid : -1;
}

// An event on `target` and up through its ancestors to the document (which
// holds the window's listeners too), as the page's own code would see it.
function __zippFire(target, type) {
    for (var n = target; n; n = n.parentNode) {
        var byType = __eventHandlers[n.__zid];
        var handlers = byType && byType[type];
        if (handlers && handlers.length &&
            (__zippRunListeners(handlers, type, target, n, n === target ? 2 : 3, null) & 2)) break;
    }
}

// Mirror native DOM focus/blur into `document._activeElement` even when no JS
// `focus`/`blur` listener is registered on the target or ancestors.
function __zippSyncActiveElement(targetNid, isFocus) {
    var target = __nodesById[targetNid] || null;
    if (isFocus && target && target.nodeType === 1) {
        document._activeElement = target;
    } else if (!isFocus && (!target || document._activeElement === target)) {
        document._activeElement = null;
    }
}

// What was picked in an <input type=file>'s dialog, as JSON
// `[[path, relativePath, size, modifiedMs], ...]`: the input's `files` now,
// and its `input` and `change` events, as a browser fires them.
function __zippFilesChosen(nid, json) {
    var input = __nodesById[nid];
    if (!input) return 0;
    var files = JSON.parse(json).map(function (f) { return __zippChosenFile(f[0], f[1], f[2], f[3]); });
    files.item = function (i) { return this[i] || null; };
    input._files = files;
    if (typeof __zippDispatchFullEvent === "function") {
        __zippDispatchFullEvent(nid, "input", "{}", true, false);
        __zippDispatchFullEvent(nid, "change", "{}", true, false);
    } else {
        __zippFire(input, "input");
        __zippFire(input, "change");
    }
    return files.length;
}

// A `File` picked in a dialog: its bytes are read from disk when asked for.
function __zippChosenFile(path, relative, size, modified) {
    var file = Object.create(File.prototype);
    file._path = path;
    file._parts = [];
    file.name = path.split(/[\\/]/).pop();
    file.size = size;
    file.lastModified = modified;
    file.webkitRelativePath = relative || "";
    var ext = (file.name.match(/\.([^.]+)$/) || ["", ""])[1].toLowerCase();
    file.type = ({
        py: "text/x-python", js: "text/javascript", mjs: "text/javascript", json: "application/json",
        txt: "text/plain", md: "text/markdown", csv: "text/csv", html: "text/html", htm: "text/html",
        css: "text/css", svg: "image/svg+xml", png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg",
        gif: "image/gif", webp: "image/webp", wasm: "application/wasm", pdf: "application/pdf"
    })[ext] || "";
    return file;
}

// A picked file's bytes. The host reads only what the user picked.
function __zippChosenBytes(path) {
    var len = Number(__zippHostCall("chosen_bytes", path));
    if (__zippHostBytes.length < len) {
        __zippHostBytes = new Uint8Array(Math.max(len, __zippHostBytes.length * 2));
    }
    __zippHostCall("take_bytes");
    return __zippHostBytes.slice(0, len).buffer;
}
"#;

/// The Rust half of the host channel: blocking HTTP on behalf of page JS.
///
/// Blocking is deliberate and matches the previous engine — the DOM shim's
/// `fetch` resolves its promise synchronously from this result, and the whole
/// SSR pass runs to completion before anything is rendered, so there is no
/// event loop to yield to yet.
/// A navigation the first page asked for before NAV_PROVIDER was set.
static EARLY_NAV: std::sync::Mutex<Option<url::Url>> = std::sync::Mutex::new(None);
/// Set once the window's navigation provider exists; see `browser_host_call`.
static NAV_PROVIDER: std::sync::OnceLock<Arc<dyn NavigationProvider>> =
    std::sync::OnceLock::new();

/// Navigate directly from the browser's omnibox (`#__zipp_url_input`) without
/// depending on HTML `<form>` ownership (immune to malformed page HTML with
/// unclosed `<form>` elements before `</body>`).
pub(crate) fn navigate_from_address_bar(typed: &str) -> bool {
    let trimmed = typed.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(nav) = NAV_PROVIDER.get() else {
        return false;
    };
    let mut query = String::new();
    url::form_urlencoded::Serializer::new(&mut query)
        .append_pair("__zipp_chrome", chrome_token())
        .append_pair("__nav_url", trimmed);
    let url_str = format!("zipp:newtab?{query}");
    let Ok(parsed) = url::Url::parse(&url_str) else {
        return false;
    };
    nav.navigate_to(NavigationOptions::new(
        parsed,
        String::from("application/x-www-form-urlencoded"),
        0,
    ));
    true
}

thread_local! {
    /// A binary body fetched by `http_bytes`, waiting for `take_bytes`.
    static PENDING_BYTES: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The page's body for the shim to start from (`seed.rs`), until it asks.
    static SEED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// The document whose script runs on this thread. It decides whose cookies
    /// a host call reaches, never an argument from the page: a page could
    /// otherwise read and set another site's.
    static DOC_URL: std::cell::RefCell<Option<url::Url>> = const { std::cell::RefCell::new(None) };
    /// The page's import map, for modules it links as it runs (`esm_link`).
    static IMPORT_MAP: std::cell::RefCell<esm::ImportMap> = std::cell::RefCell::new(esm::ImportMap::default());
}

/// The document a host call comes from: the URL its script started on, or the
/// page's own `location.href` (which `pushState` moves) when it is on that
/// same origin. `None` off a page's thread -- a worker has no cookies to read.
fn host_doc_url(claimed: Option<&str>) -> Option<url::Url> {
    let doc = DOC_URL.with(|d| d.borrow().clone())?;
    match claimed.and_then(|c| url::Url::parse(c).ok()) {
        Some(c) if c.origin() == doc.origin() => Some(c),
        _ => Some(doc),
    }
}

/// A URL from page script, resolved against the page as the browser would.
fn resolve_page_url(raw: &str) -> String {
    let base = page_url();
    url::Url::parse(&base)
        .and_then(|b| b.join(raw))
        .map(|u| u.to_string())
        .unwrap_or_else(|_| raw.to_string())
}

/// What an `--app` page may read on disk: its own folder and the files it
/// was given, as they are on disk (links followed). Empty when not in `--app`.
static APP_FILES: Mutex<Vec<std::path::PathBuf>> = Mutex::new(Vec::new());

/// Under what name an `--app` page keeps what it stores, from its file: its
/// own, as what it runs from is its own.
static APP_STORAGE: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn app_storage_name() -> Option<String> {
    APP_STORAGE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Set for a run that loads a trusted tree of test pages (`--reftest`), whose
/// tests share support files in other folders.
static ANY_FILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--app <url> [file ...]`: the page's folder, when it is on disk, and the files.
fn allow_app_files(url: &str, files: impl Iterator<Item = String>) {
    let mut allowed = APP_FILES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = url::Url::parse(url).ok().and_then(|u| u.to_file_path().ok()).and_then(|p| p.parent().map(Into::into)) {
        allowed.extend(std::fs::canonicalize::<std::path::PathBuf>(dir));
    }
    let files: Vec<std::path::PathBuf> = files
        .filter_map(|f| std::fs::canonicalize(f).ok())
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file()))
        .collect();
    // FNV-1a of what it runs: the same file, the same name, in every version.
    let named = files.first().map(|f| {
        let hash = f.to_string_lossy().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        format!("app_{hash:016x}")
    });
    *APP_STORAGE.lock().unwrap_or_else(|e| e.into_inner()) = named;
    allowed.extend(files);
    // Nothing that exists: then nothing at all, rather than everything.
    if allowed.is_empty() {
        allowed.push(std::path::PathBuf::from("/nonexistent/zipp-app"));
    }
}

/// Whether `path` is within what `--app` allowed (anything, outside `--app`).
pub(crate) fn is_app() -> bool {
    !APP_FILES.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

pub(crate) fn within_app_files(path: &std::path::Path) -> bool {
    let allowed = APP_FILES.lock().unwrap_or_else(|e| e.into_inner());
    allowed.is_empty() || std::fs::canonicalize(path).is_ok_and(|real| allowed.iter().any(|a| real.starts_with(a)))
}

thread_local! {
    /// The page a worker's thread belongs to: the one that started it.
    static THREAD_PAGE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// Whether the current JS execution slice belongs to an embedded `<iframe>` sub-document.
    static IS_SUBDOCUMENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// RAII guard tracking whether host calls are executing inside an embedded `<iframe>`.
pub(crate) struct SubdocumentGuard {
    prev: bool,
}

impl SubdocumentGuard {
    pub(crate) fn enter(is_subdocument: bool) -> Self {
        let prev = IS_SUBDOCUMENT.with(|c| c.replace(is_subdocument));
        Self { prev }
    }
}

impl Drop for SubdocumentGuard {
    fn drop(&mut self) {
        IS_SUBDOCUMENT.with(|c| c.set(self.prev));
    }
}

pub(crate) fn is_subdocument() -> bool {
    IS_SUBDOCUMENT.with(|c| c.get())
}

/// HTML `<iframe>` sandbox capability flags, intersected across nested frames
/// so a descendant iframe can never weaken an ancestor's sandbox restrictions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SandboxFlags {
    pub(crate) scripts: bool,
    pub(crate) same_origin: bool,
    pub(crate) forms: bool,
    pub(crate) top_navigation: bool,
    pub(crate) top_navigation_by_user_activation: bool,
    pub(crate) popups: bool,
    pub(crate) pointer_lock: bool,
    pub(crate) allow_fullscreen: bool,
}

impl SandboxFlags {
    pub(crate) const fn unrestricted() -> Self {
        Self {
            scripts: true,
            same_origin: true,
            forms: true,
            top_navigation: true,
            top_navigation_by_user_activation: true,
            popups: true,
            pointer_lock: true,
            allow_fullscreen: true,
        }
    }

    pub(crate) fn from_attr(sandbox_attr: Option<&str>, allow_fullscreen_attr: bool) -> Self {
        let Some(tokens) = sandbox_attr else {
            return Self::unrestricted();
        };
        let mut flags = Self {
            scripts: false,
            same_origin: false,
            forms: false,
            top_navigation: false,
            top_navigation_by_user_activation: false,
            popups: false,
            pointer_lock: false,
            allow_fullscreen: allow_fullscreen_attr,
        };
        for tok in tokens.split_ascii_whitespace() {
            if tok.eq_ignore_ascii_case("allow-scripts") {
                flags.scripts = true;
            } else if tok.eq_ignore_ascii_case("allow-same-origin") {
                flags.same_origin = true;
            } else if tok.eq_ignore_ascii_case("allow-forms") {
                flags.forms = true;
            } else if tok.eq_ignore_ascii_case("allow-top-navigation") {
                flags.top_navigation = true;
            } else if tok.eq_ignore_ascii_case("allow-top-navigation-by-user-activation") {
                flags.top_navigation_by_user_activation = true;
            } else if tok.eq_ignore_ascii_case("allow-popups") {
                flags.popups = true;
            } else if tok.eq_ignore_ascii_case("allow-pointer-lock") {
                flags.pointer_lock = true;
            }
        }
        flags
    }

    pub(crate) const fn intersect(self, other: Self) -> Self {
        Self {
            scripts: self.scripts && other.scripts,
            same_origin: self.same_origin && other.same_origin,
            forms: self.forms && other.forms,
            top_navigation: self.top_navigation && other.top_navigation,
            top_navigation_by_user_activation: self.top_navigation_by_user_activation
                && other.top_navigation_by_user_activation,
            popups: self.popups && other.popups,
            pointer_lock: self.pointer_lock && other.pointer_lock,
            allow_fullscreen: self.allow_fullscreen && other.allow_fullscreen,
        }
    }
}

thread_local! {
    static CURRENT_SANDBOX_FLAGS: std::cell::Cell<SandboxFlags> =
        const { std::cell::Cell::new(SandboxFlags::unrestricted()) };
}

pub(crate) struct SandboxGuard {
    prev: SandboxFlags,
}

impl SandboxGuard {
    pub(crate) fn enter(flags: SandboxFlags) -> Self {
        let prev = CURRENT_SANDBOX_FLAGS.with(|c| c.replace(flags));
        Self { prev }
    }
}

impl Drop for SandboxGuard {
    fn drop(&mut self) {
        CURRENT_SANDBOX_FLAGS.with(|c| c.set(self.prev));
    }
}

pub(crate) fn current_sandbox_flags() -> SandboxFlags {
    CURRENT_SANDBOX_FLAGS.with(|c| c.get())
}

/// This thread works for `page`, whatever the window goes on to show.
pub(crate) fn set_thread_page(page: String) {
    THREAD_PAGE.with(|p| *p.borrow_mut() = Some(page));
}

/// RAII guard that temporarily binds `THREAD_PAGE` and `DOC_URL` to a specific
/// document URL (e.g. an embedded `<iframe>` sub-document) and restores both on
/// drop so iframe `fetch()`/origin/cookie checks resolve against the iframe's
/// own URL without clobbering the parent page.
pub(crate) struct ThreadPageGuard {
    prev_page: Option<String>,
    prev_doc: Option<url::Url>,
}

impl ThreadPageGuard {
    pub(crate) fn enter(page_url: &str) -> Self {
        let prev_page = THREAD_PAGE.with(|p| p.borrow_mut().replace(page_url.to_string()));
        let parsed = url::Url::parse(page_url).ok();
        let prev_doc = DOC_URL.with(|d| std::mem::replace(&mut *d.borrow_mut(), parsed));
        Self { prev_page, prev_doc }
    }
}

impl Drop for ThreadPageGuard {
    fn drop(&mut self) {
        THREAD_PAGE.with(|p| *p.borrow_mut() = self.prev_page.take());
        DOC_URL.with(|d| *d.borrow_mut() = self.prev_doc.take());
    }
}

/// The page asking: a worker's own, or the one showing. Rights go by this, not
/// by what is showing now: a worker in a loop outlives its page, and when the
/// window went on to a page on disk it would have had that page's rights.
pub(crate) fn page_url() -> String {
    THREAD_PAGE
        .with(|p| p.borrow().clone())
        .unwrap_or_else(|| CURRENT_URL.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

/// Folders any page on disk may read, besides its own: `ZIPP_FILE_ROOTS`,
/// separated by the platform path list separator (`:` on Unix, `;` on Windows).
fn file_roots() -> Vec<std::path::PathBuf> {
    std::env::var_os("ZIPP_FILE_ROOTS")
        .map(|roots| {
            std::env::split_paths(&roots)
                .filter(|r| !r.as_os_str().is_empty())
                .filter_map(|r| std::fs::canonicalize(r).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the page showing may load the file at `path`, by any means: script,
/// a stylesheet, an image, a module, a worker. This is the one rule, and every
/// way of reading a page's files asks it:
///
/// - A page from the web loads nothing from disk, as in any browser. Only
///   `fetch` used to ask, so `<script src="file:///...">`, a stylesheet, an
///   image or a worker read what the browser could, root's files under
///   zipp-linux.
/// - An `--app` page: what it was given.
/// - Any other page on disk: its own folder and what is below it, and
///   `ZIPP_FILE_ROOTS`. A page saved from the web and opened here does not get
///   the rest of the machine.
/// - The desktop (a kiosk's page on disk) has `navigator.zipp`, so the machine
///   already.
pub(crate) fn page_may_read(path: &std::path::Path) -> bool {
    if ANY_FILE.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    let page = page_url();
    let Some(page) = url::Url::parse(&page).ok().filter(|u| u.scheme() == "file").and_then(|u| u.to_file_path().ok()) else {
        return false;
    };
    // Files, not what only looks like one: `file:///dev/zero` never ends.
    if !within_app_files(path) || !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    if system::KIOSK.load(std::sync::atomic::Ordering::Relaxed) || is_app() {
        return true;
    }
    let Ok(real) = std::fs::canonicalize(path) else {
        return false;
    };
    let own = page.parent().and_then(|p| std::fs::canonicalize(p).ok());
    own.is_some_and(|dir| real.starts_with(dir)) || file_roots().iter().any(|root| real.starts_with(root))
}

/// The proof a form is the browser's own: page script cannot read the
/// toolbar or the console's line, so it cannot put this in a URL. Their forms
/// used to be told apart by a field's name alone, which a link could carry
/// too: `?__nav_url=file:///...` went where the address bar goes, and
/// `?__js=...`, on any link on a page, ran as what was typed into the console.
pub(crate) fn chrome_token() -> &'static str {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| {
        let mut bytes = [0u8; 16];
        // Without randomness (it cannot fail on a running system) no form
        // passes: the empty value is refused.
        if getrandom::fill(&mut bytes).is_err() {
            return String::new();
        }
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    })
}

/// Whether `url` was submitted by the browser's own toolbar or console.
fn from_chrome(url: &str) -> bool {
    let token = chrome_token();
    !token.is_empty()
        && url::Url::parse(url).is_ok_and(|u| u.query_pairs().any(|(k, v)| k == "__zipp_chrome" && v == token))
}

/// In-memory `blob:` URL store shared across the main page thread, Web Workers,
/// WebGL texture decoding, and `zipp-shell`'s `NetProvider`.
struct BlobEntry {
    mime: String,
    bytes: Vec<u8>,
    origin: String,
    scope: u64,
}
type BlobMap = HashMap<String, BlobEntry>;
static BLOB_STORE: std::sync::LazyLock<std::sync::Mutex<BlobMap>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));
static NEXT_BLOB_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn caller_blob_origin() -> String {
    web_origin(&page_url())
        .map(|o| o.ascii_serialization())
        .unwrap_or_else(|| "null".to_string())
}

const MAX_BLOB_ENTRIES: usize = 4096;
const MAX_BLOB_TOTAL_BYTES: usize = 256 * 1024 * 1024;
const MAX_SINGLE_BLOB_BYTES: usize = 128 * 1024 * 1024;

pub(crate) fn store_blob(_origin_hint: &str, mime: &str, bytes: Vec<u8>) -> String {
    let origin = caller_blob_origin();
    let scope = async_fetch::current_scope();
    let mut rand = [0u8; 16];
    let token = if getrandom::fill(&mut rand).is_ok() {
        let mut s = String::with_capacity(32);
        for b in rand {
            let _ = std::fmt::Write::write_fmt(&mut s, format_args!("{b:02x}"));
        }
        s
    } else {
        let id = NEXT_BLOB_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("{id:016x}")
    };
    let base = if origin.is_empty() || origin == "null" { "null" } else { origin.trim_end_matches('/') };
    let url = format!("blob:{base}/zipp-{token}");
    let mut store = BLOB_STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut total_bytes: usize = store.values().map(|e| e.bytes.len()).sum();
    while !store.is_empty()
        && (store.len() >= MAX_BLOB_ENTRIES
            || total_bytes.saturating_add(bytes.len()) > MAX_BLOB_TOTAL_BYTES)
    {
        let victim = store
            .iter()
            .find(|(_, e)| e.scope != scope)
            .or_else(|| store.iter().next())
            .map(|(k, _)| k.clone());
        if let Some(k) = victim {
            if let Some(removed) = store.remove(&k) {
                total_bytes = total_bytes.saturating_sub(removed.bytes.len());
            }
        } else {
            break;
        }
    }
    store.insert(url.clone(), BlobEntry { mime: mime.to_string(), bytes, origin, scope });
    url
}

fn blob_allowed_for_caller(entry: &BlobEntry) -> bool {
    let caller_origin = caller_blob_origin();
    let caller_scope = async_fetch::current_scope();
    if entry.origin != "null" {
        caller_origin == entry.origin
    } else {
        caller_scope != 0 && entry.scope == caller_scope
    }
}

pub(crate) fn lookup_blob_for_caller(url: &str) -> Option<(String, Vec<u8>)> {
    BLOB_STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(url)
        .filter(|e| blob_allowed_for_caller(e))
        .map(|e| (e.mime.clone(), e.bytes.clone()))
}

pub(crate) fn lookup_blob_for_navigation(
    url: &str,
    initiator_url: Option<&str>,
) -> Option<(String, Vec<u8>)> {
    let store = BLOB_STORE.lock().unwrap_or_else(|e| e.into_inner());
    let entry = store.get(url)?;
    let Some(init) = initiator_url else {
        return Some((entry.mime.clone(), entry.bytes.clone()));
    };
    let init_origin = web_origin(init)
        .map(|o| o.ascii_serialization())
        .unwrap_or_else(|| "null".to_string());
    let allowed = if entry.origin != "null" {
        entry.origin == init_origin
    } else {
        let scope = async_fetch::current_scope();
        (scope != 0 && entry.scope == scope) || init_origin == "null"
    };
    allowed.then(|| (entry.mime.clone(), entry.bytes.clone()))
}

pub(crate) fn lookup_blob_bytes(
    url: &str,
    initiator: Option<&url::Url>,
    allow_same_origin: bool,
) -> Option<Vec<u8>> {
    let store = BLOB_STORE.lock().unwrap_or_else(|e| e.into_inner());
    let entry = store.get(url)?;
    if entry.origin != "null" {
        if !allow_same_origin {
            return None;
        }
        let init_origin = initiator
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_else(|| "null".to_string());
        if init_origin != entry.origin {
            return None;
        }
    } else if let Some(init) = initiator
        && matches!(init.scheme(), "http" | "https")
        && allow_same_origin
    {
        return None;
    }
    Some(entry.bytes.clone())
}

pub(crate) fn revoke_blob_for_caller(url: &str) {
    let mut store = BLOB_STORE.lock().unwrap_or_else(|e| e.into_inner());
    if store.get(url).is_some_and(blob_allowed_for_caller) {
        store.remove(url);
    }
}

pub(crate) fn drop_blobs_for_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    BLOB_STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, e| e.scope != scope);
}

/// Decode a `data:[<mediatype>][;base64],<data>` URI into `(mime_type, bytes)`.
pub(crate) fn decode_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let rest = url
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("data:"))
        .map(|_| &url[5..])?;
    let (meta, payload) = rest.split_once(',')?;
    let mut is_base64 = false;
    let mut mime = String::new();
    for part in meta.split(';') {
        let p = part.trim();
        if p.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        } else if mime.is_empty() && !p.is_empty() && !p.contains('=') {
            mime = p.to_string();
        }
    }
    if mime.is_empty() {
        mime = "text/plain;charset=US-ASCII".to_string();
    }
    let bytes = if is_base64 {
        if payload.len() > MAX_HTTP_RESPONSE_BYTES {
            return None;
        }
        let decoded = urlencoding::decode(payload).unwrap_or(std::borrow::Cow::Borrowed(payload));
        let cleaned: String = decoded.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        base64::engine::general_purpose::STANDARD
            .decode(cleaned.as_bytes())
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(cleaned.as_bytes()))
            .ok()?
    } else {
        if payload.len() > MAX_HTTP_RESPONSE_BYTES {
            return None;
        }
        urlencoding::decode_binary(payload.as_bytes()).into_owned()
    };
    Some((mime, bytes))
}

/// Guess a basic Content-Type for local `file:` fetches (Wasm, JS, JSON, images, glTF).
fn guess_mime_from_url(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    if path.ends_with(".wasm") { "application/wasm" }
    else if path.ends_with(".js") || path.ends_with(".mjs") { "text/javascript" }
    else if path.ends_with(".json") { "application/json" }
    else if path.ends_with(".css") { "text/css" }
    else if path.ends_with(".html") || path.ends_with(".htm") { "text/html" }
    else if path.ends_with(".svg") { "image/svg+xml" }
    else if path.ends_with(".png") { "image/png" }
    else if path.ends_with(".jpg") || path.ends_with(".jpeg") { "image/jpeg" }
    else if path.ends_with(".webp") { "image/webp" }
    else if path.ends_with(".glb") { "model/gltf-binary" }
    else if path.ends_with(".gltf") { "model/gltf+json" }
    else if path.ends_with(".hdr") { "image/vnd.radiance" }
    else { "application/octet-stream" }
}

/// GET a URL for page script, as bytes: `blob:`, `data:`, `file:`, or http(s).
/// Fetch an `http://` or `https://` `<video>` resource through the browser's
/// own HTTP client (cookies, HTTP cache, Incognito-isolated with zero WinINet
/// disk leaks) up to 64 MiB. Larger/streaming resources return `None` so Media
/// Foundation can stream them directly.
#[cfg(windows)]
pub(crate) fn fetch_media_bytes(url: &str) -> Option<(String, Vec<u8>)> {
    use std::io::Read as _;
    const MAX_INMEM_VIDEO_BYTES: u64 = 64 * 1024 * 1024;
    if !url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        && !url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return None;
    }
    let cache = zipp_shell::cache::global();
    let revalidate = match cache.lookup("sub", url) {
        zipp_shell::cache::Lookup::Fresh(entry) if (200..300).contains(&entry.status) => {
            return Some((entry.content_type, entry.body.as_ref().clone()));
        }
        zipp_shell::cache::Lookup::Revalidate(entry) => Some(entry),
        _ => None,
    };
    let ua = active_user_agent();
    let mut req = http_client()
        .get(url)
        .header(reqwest::header::USER_AGENT, ua.as_str());
    if let Some(ref prev) = revalidate {
        if let Some(ref etag) = prev.etag {
            req = req.header(reqwest::header::IF_NONE_MATCH, etag.as_str());
        }
        if let Some(ref lm) = prev.last_modified {
            req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
        }
    }
    let resp = req.send().ok()?;
    let status = resp.status().as_u16();
    if status == 304
        && let Some(prev) = revalidate
    {
        let refreshed = cache.revalidate_304("sub", url, prev, resp.headers());
        return Some((refreshed.content_type, refreshed.body.as_ref().clone()));
    }
    if !(200..300).contains(&status) {
        return None;
    }
    if resp.content_length().is_some_and(|len| len > MAX_INMEM_VIDEO_BYTES) {
        return None;
    }
    let redirected = resp.url().as_str() != url;
    let resp_headers = resp.headers().clone();
    let mime = resp_headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut bytes = Vec::new();
    let mut limited = resp.take(MAX_INMEM_VIDEO_BYTES + 1);
    limited.read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_INMEM_VIDEO_BYTES || bytes.is_empty() {
        return None;
    }
    if !redirected {
        cache.store("sub", url, status, &resp_headers, bytes.clone());
    }
    Some((mime, bytes))
}

fn fetch_bytes_for_page(url: &str) -> Result<(u16, Vec<u8>), String> {
    let (status, _, bytes) = fetch_bytes_with_mime(url, CredentialsMode::SameOrigin)?;
    Ok((status, bytes))
}

fn fetch_bytes_with_mime(url: &str, creds: CredentialsMode) -> Result<(u16, String, Vec<u8>), String> {
    if url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:")) {
        let path = parse_local_file_url(url)
            .ok_or_else(|| format!("Error: GET {url}: invalid or remote file path"))?;
        if !page_may_read(&path) {
            return Ok((403, String::new(), Vec::new()));
        }
        return match std::fs::read(&path) {
            Ok(bytes) => Ok((200, guess_mime_from_url(url).to_string(), bytes)),
            Err(_) => Ok((404, String::new(), Vec::new())),
        };
    }
    let (status, _final_url, mime, bytes) =
        fetch_subresource_get_bytes(url, creds, true, "empty")?;
    Ok((status, mime, bytes))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CredentialsMode {
    Omit,
    SameOrigin,
    Include,
}

impl CredentialsMode {
    fn from_arg(arg: &str) -> Self {
        match arg {
            "omit" => Self::Omit,
            "include" => Self::Include,
            _ => Self::SameOrigin,
        }
    }

    fn is_include(self) -> bool {
        matches!(self, Self::Include)
    }
}

/// The origin of the page asking, when it is on the web: what the same-origin
/// rule compares. None for a page on disk, which is this machine's own.
fn web_origin(page: &str) -> Option<url::Origin> {
    url::Url::parse(page).ok().filter(|u| matches!(u.scheme(), "http" | "https")).map(|u| u.origin())
}

/// Whether `url` is the page's own site.
fn same_origin(url: &str) -> bool {
    let Some(mine) = web_origin(&page_url()) else {
        return false;
    };
    url::Url::parse(url).is_ok_and(|u| u.origin() == mine)
}

/// The same-origin rule, for a page on the web reading another site: the
/// response is the page's to see only if that site says so. Inspects all
/// `Access-Control-Allow-Origin` headers (rejecting duplicates per Fetch spec).
fn cors_allows_headers(headers: &reqwest::header::HeaderMap, origin: &str, creds: CredentialsMode) -> bool {
    let mut acao_vals = headers
        .get_all("access-control-allow-origin")
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::trim));
    let Some(allowed) = acao_vals.next() else {
        return false;
    };
    // Duplicate ACAO headers MUST fail CORS per Fetch spec §4.9.
    if acao_vals.next().is_some() {
        return false;
    }
    if creds.is_include() {
        let acac = headers
            .get("access-control-allow-credentials")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .unwrap_or("");
        allowed == origin && acac == "true"
    } else {
        allowed == "*" || allowed == origin
    }
}

fn cors_allows(resp: &reqwest::blocking::Response, origin: &str, creds: CredentialsMode) -> bool {
    cors_allows_headers(resp.headers(), origin, creds)
}

/// Same Fetch §4.9 CORS check against lowercase header pairs stored in `HttpCache`.
fn cors_allows_cached_headers(
    headers: &[(String, String)],
    origin: &str,
    creds: CredentialsMode,
) -> bool {
    let mut acao_vals = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("access-control-allow-origin"))
        .map(|(_, v)| v.trim());
    let Some(allowed) = acao_vals.next() else {
        return false;
    };
    if acao_vals.next().is_some() {
        return false;
    }
    if creds.is_include() {
        let acac = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("access-control-allow-credentials"))
            .map(|(_, v)| v.trim())
            .unwrap_or("");
        allowed == origin && acac == "true"
    } else {
        allowed == "*" || allowed == origin
    }
}

/// A request a form could not make (a PUT, a JSON POST, custom headers) asks first.
/// Per Fetch spec §4.9: preflight OPTIONS requests never carry credentials/cookies
/// and MUST NOT follow redirects (`RAW_HTTP_CLIENT` has `Policy::none()`).
fn cors_preflight(
    method: &str,
    url: &str,
    origin: &str,
    content_type: &str,
    extra_header_names: &[String],
    creds: CredentialsMode,
) -> Result<(), String> {
    let ct_essence = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let mut req_headers: Vec<String> = Vec::new();
    if !ct_essence.is_empty()
        && !matches!(
            ct_essence.as_str(),
            "text/plain" | "application/x-www-form-urlencoded" | "multipart/form-data"
        )
    {
        req_headers.push("content-type".to_string());
    }
    for h in extra_header_names {
        let low = h.to_ascii_lowercase();
        if !matches!(
            low.as_str(),
            "accept" | "accept-language" | "content-language" | "content-type"
        ) && !req_headers.contains(&low)
        {
            req_headers.push(low);
        }
    }
    let ua = active_user_agent();
    let mut preflight = raw_http_client()
        .request(reqwest::Method::OPTIONS, url)
        .header(reqwest::header::USER_AGENT, ua.as_str())
        .header("Origin", origin)
        .header("Access-Control-Request-Method", method)
        .header("Sec-Fetch-Mode", "cors")
        .header("Sec-Fetch-Dest", "empty");
    if !req_headers.is_empty() {
        preflight = preflight.header("Access-Control-Request-Headers", req_headers.join(", "));
    }
    let resp = preflight
        .send()
        .map_err(|e| format!("TypeError: Failed to fetch: {method} {url}: {e}"))?;
    let mut allow_methods: Vec<String> = Vec::new();
    for v in resp.headers().get_all("access-control-allow-methods") {
        if let Ok(s) = v.to_str() {
            for m in s.split(',') {
                let t = m.trim();
                if !t.is_empty() {
                    allow_methods.push(t.to_string());
                }
            }
        }
    }
    let mut allow_headers: Vec<String> = Vec::new();
    for v in resp.headers().get_all("access-control-allow-headers") {
        if let Ok(s) = v.to_str() {
            for h in s.split(',') {
                let t = h.trim();
                if !t.is_empty() {
                    allow_headers.push(t.to_string());
                }
            }
        }
    }
    let wildcard_headers = !creds.is_include() && allow_headers.iter().any(|h| h == "*");
    let headers_ok = req_headers.iter().all(|h| {
        (wildcard_headers && !h.eq_ignore_ascii_case("authorization"))
            || allow_headers.iter().any(|ah| ah.eq_ignore_ascii_case(h))
    });
    let method_ok = matches!(method, "GET" | "HEAD" | "POST")
        || allow_methods.iter().any(|m| {
            (!creds.is_include() && m == "*") || m.eq_ignore_ascii_case(method)
        });
    let allowed = resp.status().is_success() && cors_allows(&resp, origin, creds) && method_ok && headers_ok;
    if allowed {
        Ok(())
    } else {
        Err(format!("TypeError: Failed to fetch: {url} does not allow {method} from {origin} (content type {content_type})"))
    }
}

/// Whether page script is forbidden from setting a request header per Fetch spec.
fn is_forbidden_request_header(name: &str, value: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "x-http-method" | "x-http-method-override" | "x-method-override"
    ) && value.split(',').any(|m| {
        let t = m.trim();
        t.eq_ignore_ascii_case("connect")
            || t.eq_ignore_ascii_case("trace")
            || t.eq_ignore_ascii_case("track")
    }) {
        return true;
    }
    low.starts_with("proxy-")
        || low.starts_with("sec-")
        || matches!(
            low.as_str(),
            "accept-charset"
                | "accept-encoding"
                | "access-control-request-headers"
                | "access-control-request-method"
                | "connection"
                | "content-length"
                | "cookie"
                | "cookie2"
                | "date"
                | "dnt"
                | "expect"
                | "host"
                | "keep-alive"
                | "origin"
                | "referer"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "via"
        )
}

fn is_cors_safelisted_response_header(key: &str) -> bool {
    matches!(
        key,
        "cache-control"
            | "content-language"
            | "content-length"
            | "content-type"
            | "expires"
            | "last-modified"
            | "pragma"
    )
}

/// Serialize non-forbidden response headers (filtering out `set-cookie`/`set-cookie2`,
/// and enforcing `Access-Control-Expose-Headers` for cross-origin responses) to JSON.
fn safe_response_headers_json(
    headers: &reqwest::header::HeaderMap,
    is_cross_origin: bool,
    creds: CredentialsMode,
) -> serde_json::Value {
    let mut expose_wildcard = false;
    let mut exposed: Vec<String> = Vec::new();
    if is_cross_origin {
        for v in headers.get_all("access-control-expose-headers") {
            if let Ok(s) = v.to_str() {
                for part in s.split(',') {
                    let t = part.trim().to_ascii_lowercase();
                    if t == "*" && !creds.is_include() {
                        expose_wildcard = true;
                    } else if !t.is_empty() {
                        exposed.push(t);
                    }
                }
            }
        }
    }
    let mut map = serde_json::Map::new();
    for (name, val) in headers {
        let key = name.as_str().to_ascii_lowercase();
        if key == "set-cookie" || key == "set-cookie2" {
            continue;
        }
        if is_cross_origin
            && !is_cors_safelisted_response_header(&key)
            && !expose_wildcard
            && !exposed.iter().any(|e| e == &key)
        {
            continue;
        }
        let Ok(v) = val.to_str() else { continue };
        match map.get_mut(&key) {
            Some(serde_json::Value::String(existing)) => {
                existing.push_str(", ");
                existing.push_str(v);
            }
            _ => {
                map.insert(key, serde_json::Value::String(v.to_string()));
            }
        }
    }
    serde_json::Value::Object(map)
}

fn safe_cached_headers_json(headers: &[(String, String)], content_type: &str) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (k, v) in headers {
        let key = k.to_ascii_lowercase();
        if key == "set-cookie" || key == "set-cookie2" {
            continue;
        }
        match map.get_mut(&key) {
            Some(serde_json::Value::String(existing)) => {
                existing.push_str(", ");
                existing.push_str(v);
            }
            _ => {
                map.insert(key, serde_json::Value::String(v.clone()));
            }
        }
    }
    if !content_type.is_empty() && !map.contains_key("content-type") {
        map.insert("content-type".to_string(), serde_json::Value::String(content_type.to_string()));
    }
    serde_json::Value::Object(map)
}

thread_local! {
    /// The files picked in file dialogs, scoped per document so other origins
    /// and subsequent navigations cannot read previously picked files.
    static CHOSEN_FILES: std::cell::RefCell<std::collections::HashSet<(u64, std::path::PathBuf)>> = std::cell::RefCell::default();
}

/// Let the active document scope read these files: the user picked them in a file dialog.
pub(crate) fn allow_chosen_files<'a>(paths: impl IntoIterator<Item = &'a std::path::Path>) {
    let scope = async_fetch::current_scope();
    CHOSEN_FILES.with(|c| {
        c.borrow_mut()
            .extend(paths.into_iter().map(|p| (scope, p.to_path_buf())));
    });
}

/// Drop chosen-file permissions when a document navigates away or unmounts.
pub(crate) fn drop_chosen_files_for_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    CHOSEN_FILES.with(|c| c.borrow_mut().retain(|(s, _)| *s != scope));
}

/// The host channel with the VM at hand, for the calls that move bytes: a
/// binary body goes into the shim's `__zippHostBytes` scratch array through
/// the engine's typed-array region, not through a string. Every other call is
/// `browser_host_call`'s.
fn browser_host_call_ctx(ctx: &mut dyn HostCtx, kind: &str, args: &[String]) -> Result<String, String> {
    match kind {
        // The page's body, once, as the shim's document starts.
        "seed" => Ok(SEED.with(|s| std::mem::take(&mut *s.borrow_mut()))),
        // `crypto.getRandomValues` (a page's or a worker's): this many bytes of
        // the machine's randomness, as hex; WebCrypto's limit, 65536, at most.
        "random" => {
            let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(0).min(65536);
            let mut bytes = vec![0u8; n];
            getrandom::fill(&mut bytes).map_err(|e| format!("OperationError: no randomness: {e}"))?;
            const HEX: &[u8; 16] = b"0123456789abcdef";
            Ok(bytes.iter().flat_map(|b| [HEX[(b >> 4) as usize] as char, HEX[(b & 15) as usize] as char]).collect())
        }
        // `crypto.subtle.digest(algorithm, data)` (SHA-1, SHA-256, SHA-384, SHA-512).
        "crypto_digest" => {
            let alg = args.first().map(String::as_str).unwrap_or_default();
            let len: usize = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(0);
            if len == 0 {
                crypto::digest_hex(alg, &[])
            } else {
                let (addr, count, kind) = ctx.typed_array_region("__zippHostBytes")?;
                if kind != 1 || len > count || addr == 0 {
                    return Err("RangeError: crypto_digest buffer mismatch".into());
                }
                // SAFETY: engine pinned `__zippHostBytes` (`count` u8s at `addr`).
                let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, len) };
                crypto::digest_hex(alg, slice)
            }
        }
        // `crypto.subtle` HMAC sign/verify (`hash_alg`, `key_hex`, `data_hex`).
        "crypto_hmac" => {
            let alg = args.first().map(String::as_str).unwrap_or_default();
            let key = crypto::hex_to_bytes(args.get(1).map(String::as_str).unwrap_or_default())?;
            let data = crypto::hex_to_bytes(args.get(2).map(String::as_str).unwrap_or_default())?;
            crypto::hmac_bytes(alg, &key, &data).map(|b| crypto::bytes_to_hex(&b))
        }
        // `crypto.subtle` HKDF (`hash_alg`, `ikm_hex`, `salt_hex`, `info_hex`, `out_bytes`).
        "crypto_hkdf" => {
            let alg = args.first().map(String::as_str).unwrap_or_default();
            let ikm = crypto::hex_to_bytes(args.get(1).map(String::as_str).unwrap_or_default())?;
            let salt = crypto::hex_to_bytes(args.get(2).map(String::as_str).unwrap_or_default())?;
            let info = crypto::hex_to_bytes(args.get(3).map(String::as_str).unwrap_or_default())?;
            let out_len: usize = args.get(4).and_then(|a| a.parse().ok()).unwrap_or(32);
            crypto::hkdf_bytes(alg, &ikm, &salt, &info, out_len).map(|b| crypto::bytes_to_hex(&b))
        }
        // `crypto.subtle` PBKDF2 (`hash_alg`, `pass_hex`, `salt_hex`, `iterations`, `out_bytes`).
        "crypto_pbkdf2" => {
            let alg = args.first().map(String::as_str).unwrap_or_default();
            let pass = crypto::hex_to_bytes(args.get(1).map(String::as_str).unwrap_or_default())?;
            let salt = crypto::hex_to_bytes(args.get(2).map(String::as_str).unwrap_or_default())?;
            let iterations: u32 = args.get(3).and_then(|a| a.parse().ok()).unwrap_or(1);
            let out_len: usize = args.get(4).and_then(|a| a.parse().ok()).unwrap_or(32);
            crypto::pbkdf2_bytes(alg, &pass, &salt, iterations, out_len)
                .map(|b| crypto::bytes_to_hex(&b))
        }
        // `crypto.subtle` AES-GCM (`encrypt|decrypt`, `key_hex`, `iv_hex`, `aad_hex`, `data_hex`, `tag_bits`).
        "crypto_aes_gcm" => {
            let mode = args.first().map(String::as_str).unwrap_or_default();
            let key = crypto::hex_to_bytes(args.get(1).map(String::as_str).unwrap_or_default())?;
            let iv = crypto::hex_to_bytes(args.get(2).map(String::as_str).unwrap_or_default())?;
            let aad = crypto::hex_to_bytes(args.get(3).map(String::as_str).unwrap_or_default())?;
            let data = crypto::hex_to_bytes(args.get(4).map(String::as_str).unwrap_or_default())?;
            let tag_bits: u32 = args.get(5).and_then(|a| a.parse().ok()).unwrap_or(128);
            match mode {
                "encrypt" => crypto::aes_gcm_encrypt(&key, &iv, &aad, &data, tag_bits)
                    .map(|b| crypto::bytes_to_hex(&b)),
                "decrypt" => crypto::aes_gcm_decrypt(&key, &iv, &aad, &data, tag_bits)
                    .map(|b| crypto::bytes_to_hex(&b)),
                other => Err(format!("OperationError: unknown AES-GCM mode {other}")),
            }
        }
        // Web Workers (worker.rs): start one, post to one, stop one.
        "worker_start" => {
            let url = args.first().map(String::as_str).unwrap_or_default();
            let module = args.get(1).is_some_and(|t| t == "module");
            worker::start(url, module).map(|id| id.to_string())
        }
        "worker_post" => {
            let id = args.first().and_then(|a| a.parse().ok()).unwrap_or(0);
            worker::post(id, args.get(1).cloned().unwrap_or_default());
            Ok(String::new())
        }
        "worker_terminate" => {
            worker::terminate(args.first().and_then(|a| a.parse().ok()).unwrap_or(0));
            Ok(String::new())
        }
        // Per-page boot parameters for the precompiled invariant DOM shim (`dom_shim.js`).
        "page_init" => Ok(PAGE_INIT_JSON.with(|p| p.borrow().clone())),
        // `url.<part> = value` (`URL`'s setters).
        "url_set" => worker::url_set(
            args.first().map(String::as_str).unwrap_or_default(),
            args.get(1).map(String::as_str).unwrap_or_default(),
            args.get(2).map(String::as_str).unwrap_or_default(),
        ),
        // Pre-process dynamically loaded `<script>` code through `js_opt::prepare_script`
        // (same compatibility & register-limit rewrites as static page scripts).
        "prepare_script" => {
            let _wd_pause = js_sandbox::pause_watchdog();
            let src = args.first().map(String::as_str).unwrap_or_default();
            Ok(js_opt::prepare_script(src))
        }
        // A module the page imports as it runs that was not linked up front:
        // it, and what it imports that the page lacks, as script to evaluate.
        "esm_link" => {
            let _wd_pause = js_sandbox::pause_watchdog();
            let url = args.first().cloned().unwrap_or_default();
            let linked: std::collections::HashSet<String> =
                serde_json::from_str(args.get(1).map(String::as_str).unwrap_or("[]")).unwrap_or_default();
            let known_async: std::collections::HashSet<String> =
                serde_json::from_str(args.get(2).map(String::as_str).unwrap_or("[]")).unwrap_or_default();
            let map = IMPORT_MAP.with(|m| m.borrow().clone());
            let resolve_module = |base: &str, spec: &str| map.resolve_specifier(base, spec, &resolve);
            let out = esm::link_more_lazy_with_redirects(
                &[url],
                &linked,
                &known_async,
                false,
                map.fingerprint(),
                &fetch_module_with_final_url,
                &resolve_module,
            );
            for (mod_url, mod_src) in &out.loaded_modules {
                devtools::record_script(devtools::ScriptKind::Module, mod_url, mod_src.clone(), None);
            }
            for (failed_url, err) in &out.failures {
                console::push(console::Level::Error, format!("module {failed_url} failed to load: {err}"));
                devtools::record_script(
                    devtools::ScriptKind::Module,
                    failed_url,
                    String::new(),
                    Some(err.clone()),
                );
            }
            Ok(js_opt::prepare_script(&out.source))
        }
        // `new URL(input, base)`, for a page or a worker.
        "url" => worker::url_parts(
            args.first().map(String::as_str).unwrap_or_default(),
            args.get(1).map(String::as_str).unwrap_or_default(),
        ),
        // A file picked in a file dialog, as bytes for `take_bytes`; its length.
        // Only those: a page reads no other file of yours this way.
        "chosen_bytes" => {
            let scope = async_fetch::current_scope();
            let path = std::path::PathBuf::from(args.first().map(String::as_str).unwrap_or_default());
            if !CHOSEN_FILES.with(|c| c.borrow().contains(&(scope, path.clone()))) {
                return Err("NotAllowedError: only a file picked in a file dialog can be read".into());
            }
            let bytes = std::fs::read(&path).map_err(|e| format!("NotReadableError: {}: {e}", path.display()))?;
            let len = bytes.len();
            PENDING_BYTES.with(|p| *p.borrow_mut() = bytes);
            Ok(len.to_string())
        }
        // Store a Blob's raw bytes from `__zippHostBytes` (or inline text) into
        // `BLOB_STORE` and return its `blob:` URL.
        "blob_create" => {
            let mode = args.first().map(String::as_str).unwrap_or("bytes");
            let mime = args.get(1).map(String::as_str).unwrap_or("");
            let origin = args.get(2).map(String::as_str).unwrap_or("null");
            let bytes = if mode == "text" {
                args.get(3).cloned().unwrap_or_default().into_bytes()
            } else {
                let len: usize = mode.parse().unwrap_or(0);
                if len == 0 {
                    Vec::new()
                } else {
                    if len > MAX_SINGLE_BLOB_BYTES {
                        return Err("QuotaExceededError: blob exceeds 128 MiB limit".into());
                    }
                    let (addr, count, kind) = ctx.typed_array_region("__zippHostBytes")?;
                    if kind != 1 || len > count || addr == 0 {
                        return Err("RangeError: blob_create buffer mismatch".into());
                    }
                    // SAFETY: engine pinned `__zippHostBytes` (`count` u8s at `addr`).
                    unsafe { std::slice::from_raw_parts(addr as *const u8, len).to_vec() }
                }
            };
            if bytes.len() > MAX_SINGLE_BLOB_BYTES {
                return Err("QuotaExceededError: blob exceeds 128 MiB limit".into());
            }
            Ok(store_blob(origin, mime, bytes))
        }
        "blob_revoke" => {
            revoke_blob_for_caller(args.first().map(String::as_str).unwrap_or_default());
            Ok(String::new())
        }
        "blob_read" => {
            let url = args.first().map(String::as_str).unwrap_or_default();
            let Some((mime, bytes)) = lookup_blob_for_caller(url) else {
                return Err(format!("TypeError: blob URL not found: {url}"));
            };
            let len = bytes.len();
            PENDING_BYTES.with(|p| *p.borrow_mut() = bytes);
            Ok(format!("{{\"len\":{len},\"type\":{}}}", json_quote(&mime)))
        }
        // `new DOMParser().parseFromString(html, "text/html")`: real html5ever parse.
        "parse_html" => {
            let html = args.first().map(String::as_str).unwrap_or_default();
            Ok(seed::parse_html_json(html).unwrap_or_else(|| "[[],[],[],[]]".to_string()))
        }
        // Load stored bytes from a previously completed `fetch()` response into `PENDING_BYTES`
        // so `Response.arrayBuffer()` / `blob()` / `bytes()` never re-issue a `GET` request.
        "take_fetch_body" => {
            let body_id = args
                .first()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let Some(bytes) = read_fetch_body(body_id) else {
                return Ok("-1".to_string());
            };
            let len = bytes.len();
            PENDING_BYTES.with(|p| *p.borrow_mut() = bytes.as_ref().clone());
            Ok(len.to_string())
        }
        // `fetch(url).arrayBuffer()`: fetch the body as bytes and keep it for
        // `take_bytes`; report its status, contentType and length, so the shim
        // can make the scratch array big enough first.
        "http_bytes" => {
            let _wd_pause = js_sandbox::pause_watchdog();
            let url = resolve_page_url(args.first().map(String::as_str).unwrap_or_default());
            let creds = CredentialsMode::from_arg(args.get(1).map(String::as_str).unwrap_or_default());
            let (status, mime, bytes) = fetch_bytes_with_mime(&url, creds)?;
            let len = bytes.len();
            PENDING_BYTES.with(|p| *p.borrow_mut() = bytes);
            Ok(format!(
                "{{\"status\":{status},\"ok\":{},\"len\":{len},\"contentType\":{}}}",
                (200..300).contains(&status),
                json_quote(&mime)
            ))
        }
        // Copy the pending bytes into `__zippHostBytes`.
        // navigator.clipboard: as the person just did something, as a browser
        // has it, so a page cannot read what was copied elsewhere by itself.
        "clipboard_read" => {
            if !user_just_acted() {
                return Err("NotAllowedError: reading the clipboard needs a click or a key press".into());
            }
            Ok(zipp_shell::clipboard_text())
        }
        "clipboard_write" => {
            if !user_just_acted() {
                return Err("NotAllowedError: writing the clipboard needs a click or a key press".into());
            }
            zipp_shell::set_clipboard_text(args.first().cloned().unwrap_or_default());
            Ok(String::new())
        }
        // `document.title = ...`: update both the active tab label and OS window title
        // (top-level documents only — embedded iframes must not hijack the tab title).
        "window_title" => {
            if is_subdocument() {
                return Ok(String::new());
            }
            let title = args.first().cloned().unwrap_or_default();
            tabs::update_active_title(&title);
            push_window_request(WindowRequest::Title(title));
            Ok(String::new())
        }
        // `requestFullscreen()` ("1") and `exitFullscreen()` ("0").
        "fullscreen" => {
            let on = args.first().is_some_and(|a| a == "1");
            if on && !current_sandbox_flags().allow_fullscreen {
                return Ok("0".into());
            }
            // Going full screen takes the person's doing (leaving does not for
            // the top-level document; embedded iframes always need a gesture).
            if (on || is_subdocument()) && !user_just_acted() {
                return Ok("0".into());
            }
            push_window_request(WindowRequest::Fullscreen(on));
            Ok("1".into())
        }
        // `el.requestPointerLock()` (flid string) and `document.exitPointerLock()` ("0").
        "pointer_lock" => {
            let arg = args.first().map(String::as_str).unwrap_or("0");
            let scope = async_fetch::current_scope();
            if arg == "0" || arg.is_empty() {
                push_window_request(WindowRequest::PointerLock { scope, flid: None });
                return Ok("1".into());
            }
            if !current_sandbox_flags().pointer_lock || !user_just_acted() {
                return Ok("0".into());
            }
            let Some(flid) = arg.parse::<u32>().ok().filter(|&n| n > 0) else {
                return Ok("0".into());
            };
            push_window_request(WindowRequest::PointerLock { scope, flid: Some(flid) });
            Ok("1".into())
        }
        // An element's box in the viewport (`getBoundingClientRect`).
        "rect" => Ok(event_bridge::layout_rect(args.first().map(String::as_str).unwrap_or_default())),
        // `document.elementFromPoint(x, y)`: the script's node there.
        "hit" => Ok(event_bridge::layout_hit(
            args.first().map(String::as_str).unwrap_or_default(),
            args.get(1).map(String::as_str).unwrap_or_default(),
        )),
        // `offsetWidth`, `clientWidth`, a ResizeObserver's boxes.
        "box" => Ok(event_bridge::layout_box(args.first().map(String::as_str).unwrap_or_default())),
        // `getComputedStyle(el)[name]`, from the last layout.
        "computed_style" => Ok(event_bridge::layout_style(
            args.first().map(String::as_str).unwrap_or_default(),
            args.get(1).map(String::as_str).unwrap_or_default(),
        )),
        "take_bytes" => {
            let (addr, count, kind) = ctx.typed_array_region("__zippHostBytes")?;
            if kind != 1 {
                return Err("TypeError: __zippHostBytes must be a Uint8Array".into());
            }
            PENDING_BYTES.with(|p| {
                let bytes = std::mem::take(&mut *p.borrow_mut());
                if bytes.len() > count {
                    return Err("RangeError: __zippHostBytes is too small".to_string());
                }
                if !bytes.is_empty() {
                    if addr == 0 {
                        return Err("RangeError: __zippHostBytes pointer is null".to_string());
                    }
                    // SAFETY: the engine pinned the array: `count` bytes at `addr`,
                    // alive and in place for the rest of this call.
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len()) };
                }
                Ok(bytes.len().to_string())
            })
        }
        // A WebGL context's batch of calls (webgl.rs).
        #[cfg(any(windows, target_os = "linux"))]
        "gl" => webgl::host_call(ctx, args),
        #[cfg(not(any(windows, target_os = "linux")))]
        "gl" => Err("Error: WebGL is not available on this platform".into()),
        // A Canvas 2D batch (canvas2d.rs).
        "c2d" => canvas2d::host_call(ctx, args),
        // A WebGPU batch (webgpu.rs).
        #[cfg(any(windows, target_os = "linux"))]
        "gpu" => webgpu::host_call(ctx, args),
        // Web Audio's output, and decoding (audio.rs).
        "audio" => audio::host_call(ctx, args),
        // HTML5 `<video>` playback control & live status (`event_bridge.rs` + `media.rs`).
        "video" => event_bridge::video_host_call(args),
        // navigator.zipp: files, programs, the machine (system.rs).
        "zipp" => system::host_call(ctx, args),
        // WebUSB (usb.rs).
        #[cfg(target_os = "linux")]
        "usb" => usb::host_call(args),
        #[cfg(not(target_os = "linux"))]
        "usb" => Err("NotSupportedError: WebUSB is not available on this platform".into()),
        #[cfg(not(any(windows, target_os = "linux")))]
        "gpu" => Err("Error: WebGPU is not available on this platform".into()),
        // An image's size, for `naturalWidth` and `load`.
        "image_info" => {
            let _wd_pause = js_sandbox::pause_watchdog();
            viewers::image_info(&resolve_page_url(args.first().map(String::as_str).unwrap_or_default()))
        }
        _ => browser_host_call(kind, args),
    }
}

fn browser_host_call(kind: &str, args: &[String]) -> Result<String, String> {
    match kind {
        // On-demand lazy JS shims so pages that never touch WebGL, Canvas2D,
        // WebAudio, IndexedDB, WebGPU, WebUSB, Workers, structuredClone, or
        // navigator.zipp skip compiling ~230 KB of JS on every navigation.
        "shim" => {
            static IDB_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static WEBGPU_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static WEBUSB_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static WEBGL_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static CANVAS2D_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static WEBAUDIO_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static CLONE_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static WORKER_PAGE_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static ZIPP_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            let name = args.first().map(String::as_str).unwrap_or("");
            let src = match name {
                "indexeddb" => IDB_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("indexeddb_shim.js")))
                    .clone(),
                "webgpu" => WEBGPU_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("webgpu_shim.js")))
                    .clone(),
                "webusb" => WEBUSB_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("webusb_shim.js")))
                    .clone(),
                "webgl" => WEBGL_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("webgl_shim.js")))
                    .clone(),
                "canvas2d" => CANVAS2D_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("canvas2d_shim.js")))
                    .clone(),
                "webaudio" => WEBAUDIO_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("webaudio_shim.js")))
                    .clone(),
                "clone" => CLONE_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("clone.js")))
                    .clone(),
                "worker" => WORKER_PAGE_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("worker_page.js")))
                    .clone(),
                "zipp" if system::allowed() => ZIPP_SHIM
                    .get_or_init(|| strip_js_shim(include_str!("zipp_shim.js")))
                    .clone(),
                _ => String::new(),
            };
            Ok(src)
        }
        // What the site keeps -- IndexedDB, `localStorage` -- in its own
        // folder: which site's is decided here, from the document.
        "site_read" | "site_write" | "site_delete" | "site_names" => {
            let doc = host_doc_url(None).ok_or("SecurityError: no document")?;
            let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
            match kind {
                "site_read" => site_storage::read(&doc, arg(0), arg(1)).map(Option::unwrap_or_default),
                "site_write" => site_storage::write(&doc, arg(0), arg(1), Some(arg(2).to_string())).map(|_| String::new()),
                "site_delete" => site_storage::write(&doc, arg(0), arg(1), None).map(|_| String::new()),
                _ => site_storage::names(&doc, arg(0)),
            }
        }
        // `document.cookie`, read and written: the browser's jar, for this
        // document only.
        "cookie_get" => Ok(host_doc_url(args.first().map(String::as_str))
            .map(|u| zipp_shell::cookies::jar().document_cookie(&u))
            .unwrap_or_default()),
        "cookie_set" => {
            if let (Some(url), Some(value)) = (host_doc_url(args.first().map(String::as_str)), args.get(1)) {
                zipp_shell::cookies::jar().set_document_cookie(&url, value);
            }
            Ok(String::new())
        }
        // Page `console.*`, via the shim's `env.log`.
        "log" => {
            let level = args.first().map(String::as_str).unwrap_or("info");
            let message = args.get(1).map(String::as_str).unwrap_or("");
            crate::blog!("[JS:{level}] {message}");
            console::push(console::Level::from_name(level), message);
            Ok(String::new())
        }
        "http" => {
            let _wd_pause = js_sandbox::pause_watchdog();
            match prepare_http_request(args)? {
                PreparedHttp::Immediate(json) => Ok(json),
                PreparedHttp::Network(req) => execute_network_http(*req),
            }
        }
        "http_async" => match prepare_http_request(args)? {
            PreparedHttp::Immediate(json) => Ok(format!("SYNC:{json}")),
            PreparedHttp::Network(req) => {
                if async_fetch::is_enabled() {
                    let req_id = async_fetch::enqueue(move || execute_network_http(*req))
                        .ok_or_else(|| "Error: async fetch queue unavailable".to_string())?;
                    Ok(format!("ASYNC:{req_id}"))
                } else {
                    let _wd_pause = js_sandbox::pause_watchdog();
                    let json = execute_network_http(*req)?;
                    Ok(format!("SYNC:{json}"))
                }
            }
        },
        // `window.open` and `location.assign`/`replace`. Both were inert: `open`
        // returned null and did nothing, and `assign` only wrote to a plain
        // `href` property that nothing observed. A page whose call to action is
        // "opens in a new tab" therefore had a button that did nothing at all.
        //
        // There are no tabs yet, so this navigates the CURRENT window. That is
        // the honest single-window behaviour and beats silently dropping it.
        "navigate" => {
            if is_subdocument() {
                crate::blog!("[NAV] blocked top-level navigation from subdocument");
                return Ok(String::new());
            }
            let raw = args.first().cloned().unwrap_or_default();
            let mode = args.get(1).map(String::as_str).unwrap_or("assign");
            if mode == "reload" {
                if let Some(provider) = NAV_PROVIDER.get() {
                    let cur = tabs::active_url();
                    if let Ok(parsed) = cur.parse::<url::Url>() {
                        provider.navigate_to(NavigationOptions::new(
                            parsed,
                            String::from("application/x-zipp-reload"),
                            0,
                        ));
                    }
                }
                return Ok(String::new());
            }
            if raw.is_empty() {
                return Ok(String::new());
            }
            let base = page_url();
            let full = resolve(&base, &raw);
            match full.parse::<url::Url>() {
                Ok(parsed) => {
                    let scheme_ok = match parsed.scheme() {
                        "http" | "https" | "about" => true,
                        "file" => base.starts_with("file:"),
                        _ => false,
                    };
                    if !scheme_ok {
                        crate::blog!("[NAV] refused script navigation to disallowed scheme: {full}");
                        return Ok(String::new());
                    }
                    let ct = if mode == "replace" {
                        "application/x-zipp-replace"
                    } else {
                        "text/html"
                    };
                    crate::blog!("[NAV] page requested ({mode}) {full}");
                    match NAV_PROVIDER.get() {
                        Some(provider) => provider.navigate_to(NavigationOptions::new(
                            parsed,
                            String::from(ct),
                            0,
                        )),
                        None => *EARLY_NAV.lock().unwrap_or_else(|e| e.into_inner()) = Some(parsed),
                    }
                    Ok(String::new())
                }
                Err(e) => Err(format!("Error: bad navigate url {full:?}: {e}")),
            }
        }
        // `history.back()`, `history.forward()`, `history.go(delta)`
        "history_go" => {
            if is_subdocument() {
                return Ok(String::new());
            }
            let delta = args
                .first()
                .and_then(|s| s.parse::<isize>().ok())
                .unwrap_or(0);
            if delta == 0 {
                if let Some(provider) = NAV_PROVIDER.get()
                    && let Ok(parsed) = tabs::active_url().parse::<url::Url>()
                {
                    provider.navigate_to(NavigationOptions::new(
                        parsed,
                        String::from("application/x-zipp-reload"),
                        0,
                    ));
                }
            } else if let Some(provider) = NAV_PROVIDER.get()
                && let Ok(parsed) = format!("about:zipp-go?delta={delta}").parse::<url::Url>()
            {
                provider.navigate_to(NavigationOptions::new(
                    parsed,
                    String::from("application/x-zipp-go"),
                    0,
                ));
            }
            Ok(String::new())
        }
        // JS `form.submit()` / `form.requestSubmit()` for HTTP POST forms.
        "submit_form" => {
            if is_subdocument() {
                return Ok(String::new());
            }
            let raw_url = args.first().map(String::as_str).unwrap_or_default();
            let method = args
                .get(1)
                .map(String::as_str)
                .unwrap_or("POST")
                .to_ascii_uppercase();
            let enctype = args
                .get(2)
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("application/x-www-form-urlencoded");
            let entries_json = args.get(3).map(String::as_str).unwrap_or("[]");
            let base = page_url();
            let full = resolve(&base, raw_url);
            let parsed = full
                .parse::<url::Url>()
                .map_err(|e| format!("Error: bad form url {full:?}: {e}"))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Ok(String::new());
            }
            let mut form_data = zipp_dom::traits_src::net::FormData::new();
            if let Ok(arr) = serde_json::from_str::<Vec<Vec<String>>>(entries_json) {
                for pair in arr {
                    if pair.len() >= 2 {
                        form_data.0.push(zipp_dom::traits_src::net::Entry {
                            name: pair[0].clone(),
                            value: zipp_dom::traits_src::net::EntryValue::String(pair[1].clone()),
                        });
                    }
                }
            }
            if let Some(provider) = NAV_PROVIDER.get() {
                let mut opts = NavigationOptions::new(parsed, enctype.to_string(), 0);
                if method == "POST" {
                    opts = opts
                        .set_method(zipp_dom::traits_src::net::Method::POST)
                        .set_document_resource(zipp_dom::traits_src::net::Body::Form(form_data));
                }
                provider.navigate_to(opts);
            }
            Ok(String::new())
        }
        // Cross-document `postMessage` between parent documents and mounted `<iframe>` sub-documents.
        "frame_post_message" => {
            let target = args.first().map(String::as_str).unwrap_or_default();
            let target_origin = args.get(1).map(String::as_str).unwrap_or("*");
            let payload = args.get(2).cloned().unwrap_or_default();
            let expect_subdoc = args.get(3).map(String::as_str) == Some("1");
            let handled = frame_bus::post_message(
                async_fetch::current_scope(),
                target,
                target_origin,
                payload,
                expect_subdoc,
            );
            Ok(if handled { "1".into() } else { "0".into() })
        }
        // `window.open(url, target)` when opening a new tab (requires a recent user gesture).
        "open_tab" => {
            let raw = args.first().cloned().unwrap_or_default();
            if raw.is_empty() {
                return Ok(String::new());
            }
            if !current_sandbox_flags().popups || !user_just_acted() {
                crate::blog!("[NAV] blocked unprompted or sandboxed window.open popup: {raw}");
                return Ok(String::new());
            }
            let base = page_url();
            let full = resolve(&base, &raw);
            match full.parse::<url::Url>() {
                Ok(parsed) => {
                    let scheme_ok = match parsed.scheme() {
                        "http" | "https" | "about" => true,
                        "file" => base.starts_with("file:"),
                        _ => false,
                    };
                    if !scheme_ok {
                        crate::blog!("[NAV] refused script window.open to disallowed scheme: {full}");
                        return Ok(String::new());
                    }
                    crate::blog!("[NAV] page opened new tab {full}");
                    if let Some(provider) = NAV_PROVIDER.get() {
                        provider.navigate_to(
                            NavigationOptions::new(parsed, String::from("text/html"), 0)
                                .set_new_tab(true)
                                .set_background(false),
                        );
                    }
                    Ok(String::new())
                }
                Err(e) => Err(format!("Error: bad window.open url {full:?}: {e}")),
            }
        }
        other => Err(format!("Error: unknown host call {other:?}")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RedirectMode {
    Follow,
    Manual,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchMode {
    Cors,
    NoCors,
    SameOrigin,
}

struct PreparedHttpRequest {
    method: reqwest::Method,
    url: String,
    body: Vec<u8>,
    content_type: String,
    creds: CredentialsMode,
    redirect_mode: RedirectMode,
    fetch_mode: FetchMode,
    extra_headers: Vec<(String, String)>,
    page_href: String,
    page_origin: String,
    page_origin_opaque: bool,
    cacheable_get: bool,
    revalidate: Option<zipp_shell::cache::CachedEntry>,
}

enum PreparedHttp {
    Immediate(String),
    Network(Box<PreparedHttpRequest>),
}

fn decode_request_body(raw: &str) -> Vec<u8> {
    if let Some(b64) = raw.strip_prefix("B64:") {
        use base64::Engine as _;
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
            return bytes;
        }
    }
    raw.as_bytes().to_vec()
}

fn prepare_http_request(args: &[String]) -> Result<PreparedHttp, String> {
    let method_raw = args
        .first()
        .map(String::as_str)
        .unwrap_or("GET")
        .trim();
    let method_upper = method_raw.to_ascii_uppercase();
    if matches!(method_upper.as_str(), "CONNECT" | "TRACE" | "TRACK") {
        return Err(format!("TypeError: Failed to fetch: forbidden method {method_upper}"));
    }
    // Normalize standard methods to uppercase per Fetch spec; allow arbitrary valid HTTP tokens.
    let normalized_method = match method_upper.as_str() {
        "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT" | "PATCH" => method_upper.as_str(),
        _ => method_raw,
    };
    let method = reqwest::Method::from_bytes(normalized_method.as_bytes())
        .map_err(|_| format!("TypeError: Failed to fetch: invalid method {method_raw}"))?;

    let url = args.get(1).map(String::as_str).unwrap_or_default();
    let body_raw = args.get(2).map(String::as_str).unwrap_or_default();
    let body = decode_request_body(body_raw);
    let mut content_type = args.get(3).map(String::as_str).unwrap_or("").trim().to_string();

    let resolved = resolve_page_url(url);
    let creds = CredentialsMode::from_arg(args.get(4).map(String::as_str).unwrap_or_default());

    let mut redirect_mode = RedirectMode::Follow;
    let mut fetch_mode = FetchMode::Cors;
    let mut cache_mode = String::from("default");
    if let Some(opts_raw) = args.get(6).filter(|s| !s.is_empty())
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(opts_raw)
    {
        if let Some(r) = map.get("redirect").and_then(|v| v.as_str()) {
            redirect_mode = match r {
                "manual" => RedirectMode::Manual,
                "error" => RedirectMode::Error,
                _ => RedirectMode::Follow,
            };
        }
        if let Some(m) = map.get("mode").and_then(|v| v.as_str()) {
            fetch_mode = match m {
                "no-cors" => FetchMode::NoCors,
                "same-origin" => FetchMode::SameOrigin,
                _ => FetchMode::Cors,
            };
        }
        if let Some(c) = map.get("cache").and_then(|v| v.as_str()) {
            cache_mode = c.to_ascii_lowercase();
        }
    }

    if method == reqwest::Method::GET
        && (resolved.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:"))
            || resolved.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("blob:"))
            || resolved.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")))
    {
        let (status, mime, bytes) = fetch_bytes_with_mime(&resolved, creds)?;
        let body_id = store_fetch_body(bytes.clone());
        return Ok(PreparedHttp::Immediate(format!(
            "{{\"status\":{status},\"statusText\":\"OK\",\"ok\":{},\"url\":{},\"redirected\":false,\"type\":\"basic\",\"contentType\":{},\"headers\":{{\"content-type\":{}}},\"body\":{},\"bodyId\":{body_id}}}",
            (200..300).contains(&status),
            json_quote(&resolved),
            json_quote(&mime),
            json_quote(&mime),
            json_quote(&String::from_utf8_lossy(&bytes))
        )));
    }

    let mut extra_headers: Vec<(String, String)> = Vec::new();
    if let Some(hdrs_raw) = args.get(5).filter(|s| !s.is_empty())
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(hdrs_raw)
    {
        match val {
            serde_json::Value::Object(m) => {
                for (k, v) in m {
                    if let Some(vs) = v.as_str()
                        && !is_forbidden_request_header(&k, vs)
                    {
                        if k.eq_ignore_ascii_case("content-type") {
                            if content_type.is_empty() {
                                content_type = vs.to_string();
                            }
                        } else {
                            extra_headers.push((k, vs.to_string()));
                        }
                    }
                }
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    if let Some(pair) = item.as_array()
                        && pair.len() >= 2
                        && let (Some(k), Some(v)) = (pair[0].as_str(), pair[1].as_str())
                        && !is_forbidden_request_header(k, v)
                    {
                        if k.eq_ignore_ascii_case("content-type") {
                            if content_type.is_empty() {
                                content_type = v.to_string();
                            }
                        } else {
                            extra_headers.push((k.to_string(), v.to_string()));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if fetch_mode == FetchMode::NoCors {
        if !matches!(
            method,
            reqwest::Method::GET | reqwest::Method::HEAD | reqwest::Method::POST
        ) {
            return Err(format!(
                "TypeError: Failed to fetch: method {} is not allowed in no-cors mode",
                method.as_str()
            ));
        }
        extra_headers.retain(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "accept" | "accept-language" | "content-language"
            )
        });
        let ct_essence = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !ct_essence.is_empty()
            && !matches!(
                ct_essence.as_str(),
                "text/plain" | "application/x-www-form-urlencoded" | "multipart/form-data"
            )
        {
            content_type.clear();
        }
    }
    let has_auth_header = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("authorization"));

    let page_href = page_url();
    let (page_origin, page_origin_opaque) = match web_origin(&page_href) {
        Some(o) => (o.ascii_serialization(), false),
        None => ("null".to_string(), true),
    };
    let initial_same_origin = !page_origin_opaque && same_origin(&resolved);
    if fetch_mode == FetchMode::SameOrigin && !initial_same_origin {
        return Err(format!(
            "TypeError: Failed to fetch: {resolved} is cross-origin with mode same-origin"
        ));
    }

    let bypass_cache = matches!(cache_mode.as_str(), "no-store" | "reload" | "no-cache");
    let cache = zipp_shell::cache::global();
    let cacheable_get = method == reqwest::Method::GET
        && initial_same_origin
        && !has_auth_header
        && creds != CredentialsMode::Omit
        && redirect_mode == RedirectMode::Follow
        && !bypass_cache;
    let revalidate = if cacheable_get {
        match cache.lookup("sub", &resolved) {
            zipp_shell::cache::Lookup::Fresh(entry) => {
                let body_id = store_fetch_body_arc(Arc::clone(&entry.body));
                let body = String::from_utf8_lossy(&entry.body);
                let headers_json = safe_cached_headers_json(&entry.headers, &entry.content_type);
                return Ok(PreparedHttp::Immediate(format!(
                    "{{\"status\":{},\"statusText\":\"OK\",\"ok\":{},\"url\":{},\"redirected\":false,\"type\":\"basic\",\"contentType\":{},\"headers\":{},\"body\":{},\"bodyId\":{body_id}}}",
                    entry.status,
                    (200..300).contains(&entry.status),
                    json_quote(&resolved),
                    json_quote(&entry.content_type),
                    headers_json,
                    json_quote(&body)
                )));
            }
            zipp_shell::cache::Lookup::Revalidate(entry) => Some(entry),
            zipp_shell::cache::Lookup::Miss => None,
        }
    } else {
        None
    };

    Ok(PreparedHttp::Network(Box::new(PreparedHttpRequest {
        method,
        url: resolved,
        body,
        content_type,
        creds,
        redirect_mode,
        fetch_mode,
        extra_headers,
        page_href,
        page_origin,
        page_origin_opaque,
        cacheable_get,
        revalidate,
    })))
}

fn is_cors_simple_request(
    method: &reqwest::Method,
    content_type: &str,
    extra_headers: &[(String, String)],
) -> bool {
    let has_non_simple_header = extra_headers.iter().any(|(k, _)| {
        !matches!(
            k.to_ascii_lowercase().as_str(),
            "accept" | "accept-language" | "content-language" | "content-type"
        )
    });
    if has_non_simple_header {
        return false;
    }
    let ct_essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !ct_essence.is_empty()
        && !matches!(
            ct_essence.as_str(),
            "text/plain" | "application/x-www-form-urlencoded" | "multipart/form-data"
        )
    {
        return false;
    }
    matches!(
        *method,
        reqwest::Method::GET | reqwest::Method::HEAD | reqwest::Method::POST
    )
}

fn execute_network_http(p: PreparedHttpRequest) -> Result<String, String> {
    let PreparedHttpRequest {
        method: initial_method,
        url: initial_url,
        body: initial_body,
        content_type: initial_ct,
        creds,
        redirect_mode,
        fetch_mode,
        extra_headers: initial_headers,
        page_href,
        page_origin,
        page_origin_opaque,
        cacheable_get,
        revalidate,
    } = p;

    let ua = active_user_agent();
    let jar = zipp_shell::cookies::jar();
    let page_parsed = url::Url::parse(&page_href).ok();

    let mut cur_url = url::Url::parse(&initial_url)
        .map_err(|e| format!("TypeError: Failed to fetch: invalid URL {initial_url}: {e}"))?;
    cur_url.set_fragment(None);
    let mut cur_method = initial_method.clone();
    let mut cur_body = initial_body;
    let mut cur_ct = initial_ct;
    let mut cur_headers = initial_headers;
    let mut origin_to_send = page_origin.clone();
    let mut tainted_cross_origin = page_origin_opaque
        || cur_url.origin().ascii_serialization() != page_origin;
    let mut chain_same_site = !page_origin_opaque
        && page_parsed
            .as_ref()
            .is_some_and(|p_url| zipp_shell::cookies::is_same_site(p_url, &cur_url));
    let mut chain_same_origin = !tainted_cross_origin;

    const MAX_REDIRECTS: usize = 20;
    let mut hops = 0usize;

    let final_resp = loop {
        let hop_same_origin = !page_origin_opaque
            && cur_url.origin().ascii_serialization() == page_origin;
        if !hop_same_origin {
            tainted_cross_origin = true;
            chain_same_origin = false;
        }
        let cur_same_site = !page_origin_opaque
            && page_parsed
                .as_ref()
                .is_some_and(|p_url| zipp_shell::cookies::is_same_site(p_url, &cur_url));
        if !cur_same_site {
            chain_same_site = false;
            chain_same_origin = false;
        }

        if fetch_mode == FetchMode::SameOrigin && tainted_cross_origin {
            return Err(format!(
                "TypeError: Failed to fetch: {cur_url} violates same-origin mode"
            ));
        }

        // Run CORS preflight whenever crossing origins with non-simple method/headers/Content-Type.
        if tainted_cross_origin
            && fetch_mode != FetchMode::NoCors
            && !is_cors_simple_request(&cur_method, &cur_ct, &cur_headers)
        {
            let names: Vec<String> = cur_headers.iter().map(|(k, _)| k.clone()).collect();
            cors_preflight(
                cur_method.as_str(),
                cur_url.as_str(),
                &origin_to_send,
                &cur_ct,
                &names,
                creds,
            )?;
        }

        // Per Fetch spec: `same-origin` sends credentials ONLY while every hop stays same-origin.
        let send_creds = match creds {
            CredentialsMode::Include => true,
            CredentialsMode::Omit => false,
            CredentialsMode::SameOrigin => !tainted_cross_origin && hop_same_origin,
        };

        let build_req = |client: &reqwest::blocking::Client| {
            let mut req = client
                .request(cur_method.clone(), cur_url.clone())
                .header(reqwest::header::USER_AGENT, ua.as_str());

            if !cur_ct.is_empty() {
                req = req.header(reqwest::header::CONTENT_TYPE, cur_ct.as_str());
            }
            if !cur_body.is_empty() && !matches!(cur_method, reqwest::Method::GET | reqwest::Method::HEAD) {
                req = req.body(cur_body.clone());
            }
            for (k, v) in &cur_headers {
                req = req.header(k.as_str(), v.as_str());
            }
            if send_creds
                && let Some(cookie_hdr) = jar.cookies_for_context(
                    &cur_url,
                    zipp_shell::cookies::CookieRequestContext::Subresource {
                        is_same_site: chain_same_site,
                    },
                )
            {
                req = req.header(reqwest::header::COOKIE, cookie_hdr);
            }

            let needs_origin = tainted_cross_origin
                || !matches!(cur_method, reqwest::Method::GET | reqwest::Method::HEAD);
            if needs_origin {
                req = req.header("Origin", origin_to_send.as_str());
            }
            if let Some(ref from_url) = page_parsed
                && let Some(ref_hdr) = compute_referer(from_url, &cur_url, false)
            {
                req = req.header("Referer", ref_hdr);
            }
            let sec_site = if page_origin_opaque || !chain_same_site {
                "cross-site"
            } else if chain_same_origin {
                "same-origin"
            } else {
                "same-site"
            };
            let sec_mode = match fetch_mode {
                FetchMode::NoCors => "no-cors",
                FetchMode::SameOrigin => "same-origin",
                FetchMode::Cors => "cors",
            };
            req = req
                .header("Sec-Fetch-Mode", sec_mode)
                .header("Sec-Fetch-Dest", "empty")
                .header("Sec-Fetch-Site", sec_site);

            if hops == 0
                && let Some(ref prev) = revalidate
            {
                if let Some(ref etag) = prev.etag {
                    req = req.header(reqwest::header::IF_NONE_MATCH, etag.as_str());
                }
                if let Some(ref lm) = prev.last_modified {
                    req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
                }
            }
            req
        };

        let first_client = raw_http_client_for(&cur_url);
        let resp = match build_req(first_client).send() {
            Ok(r) => r,
            Err(e) if zipp_shell::net::is_http2_error(&e) => {
                zipp_shell::net::mark_http1_fallback(&cur_url);
                build_req(raw_http1_client())
                    .send()
                    .map_err(|e2| format!("TypeError: Failed to fetch: {} {}: {e2}", cur_method, cur_url))?
            }
            Err(e) => {
                return Err(format!("TypeError: Failed to fetch: {} {}: {e}", cur_method, cur_url));
            }
        };

        // Only persist Set-Cookie when credentials were enabled for this hop!
        if send_creds {
            jar.set_cookies_from_headers(resp.headers(), &cur_url);
        }

        let status = resp.status().as_u16();
        let is_redirect = matches!(status, 301 | 302 | 303 | 307 | 308)
            && resp.headers().contains_key(reqwest::header::LOCATION);

        if is_redirect {
            match redirect_mode {
                RedirectMode::Error => {
                    return Err(format!(
                        "TypeError: Failed to fetch: unexpected redirect ({status}) from {cur_url}"
                    ));
                }
                RedirectMode::Manual => {
                    return Ok(format!(
                        "{{\"status\":0,\"statusText\":\"\",\"ok\":false,\"url\":{},\"redirected\":false,\"type\":\"opaqueredirect\",\"contentType\":\"\",\"headers\":{{}},\"body\":\"\",\"bodyId\":0}}",
                        json_quote(&initial_url)
                    ));
                }
                RedirectMode::Follow => {
                    if tainted_cross_origin
                        && fetch_mode != FetchMode::NoCors
                        && !cors_allows(&resp, &origin_to_send, creds)
                    {
                        return Err(format!(
                            "TypeError: Failed to fetch: redirect at {cur_url} does not allow {origin_to_send}"
                        ));
                    }
                    if hops >= MAX_REDIRECTS {
                        return Err(format!(
                            "TypeError: Failed to fetch: too many redirects (> {MAX_REDIRECTS})"
                        ));
                    }
                    let loc = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .trim();
                    let mut next_url = cur_url
                        .join(loc)
                        .map_err(|e| format!("TypeError: Failed to fetch: invalid redirect {loc:?}: {e}"))?;
                    next_url.set_fragment(None);
                    if !matches!(next_url.scheme(), "http" | "https") {
                        return Err(format!(
                            "TypeError: Failed to fetch: redirect to unsupported scheme {next_url}"
                        ));
                    }
                    let cross_origin_hop = cur_url.origin() != next_url.origin();
                    if cross_origin_hop {
                        if tainted_cross_origin {
                            // Fetch §4.4: cross-origin redirect chain sets Origin to "null".
                            origin_to_send = "null".to_string();
                        }
                        tainted_cross_origin = true;
                        chain_same_origin = false;
                        // Strip Authorization and sensitive headers across origins.
                        cur_headers.retain(|(k, _)| {
                            !k.eq_ignore_ascii_case("authorization")
                                && !k.eq_ignore_ascii_case("cookie")
                        });
                    }
                    if !zipp_shell::cookies::is_same_site(&cur_url, &next_url) {
                        chain_same_site = false;
                        chain_same_origin = false;
                    }
                    if status == 303
                        || ((status == 301 || status == 302) && cur_method == reqwest::Method::POST)
                    {
                        if cur_method != reqwest::Method::HEAD {
                            cur_method = reqwest::Method::GET;
                        }
                        cur_body.clear();
                        cur_ct.clear();
                    }
                    cur_url = next_url;
                    hops += 1;
                    continue;
                }
            }
        }

        break resp;
    };

    let final_url = cur_url.as_str().to_string();
    let redirected = hops > 0;
    if tainted_cross_origin {
        if fetch_mode == FetchMode::NoCors {
            return Ok(
                "{\"status\":0,\"statusText\":\"\",\"ok\":false,\"url\":\"\",\"redirected\":false,\"type\":\"opaque\",\"contentType\":\"\",\"headers\":{},\"body\":\"\",\"bodyId\":0}".to_string(),
            );
        }
        if !cors_allows(&final_resp, &origin_to_send, creds) {
            return Err(format!(
                "TypeError: Failed to fetch: {final_url} does not allow {origin_to_send} to read it"
            ));
        }
    }

    let response_type = if tainted_cross_origin { "cors" } else { "basic" };
    let cache = zipp_shell::cache::global();
    let status = final_resp.status().as_u16();
    let status_text = final_resp.status().canonical_reason().unwrap_or("");
    if status == 304
        && hops == 0
        && let Some(prev) = revalidate
    {
        let refreshed = cache.revalidate_304("sub", &initial_url, prev, final_resp.headers());
        let body_id = store_fetch_body_arc_for(
            async_fetch::current_scope(),
            &page_origin,
            Arc::clone(&refreshed.body),
        );
        let body = String::from_utf8_lossy(&refreshed.body);
        let headers_json = safe_cached_headers_json(&refreshed.headers, &refreshed.content_type);
        return Ok(format!(
            "{{\"status\":{},\"statusText\":\"OK\",\"ok\":{},\"url\":{},\"redirected\":false,\"type\":{},\"contentType\":{},\"headers\":{},\"body\":{},\"bodyId\":{body_id}}}",
            refreshed.status,
            (200..300).contains(&refreshed.status),
            json_quote(&final_url),
            json_quote(response_type),
            json_quote(&refreshed.content_type),
            headers_json,
            json_quote(&body)
        ));
    }
    let ok = final_resp.status().is_success();
    let resp_headers = final_resp.headers().clone();
    let mime = resp_headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let headers_json = safe_response_headers_json(&resp_headers, tainted_cross_origin, creds);
    let raw_bytes = Arc::new(read_response_capped(final_resp, MAX_HTTP_RESPONSE_BYTES, &final_url)?);
    if cacheable_get && !redirected && !tainted_cross_origin {
        cache.store_arc("sub", &initial_url, status, &resp_headers, Arc::clone(&raw_bytes));
    } else if !matches!(initial_method, reqwest::Method::GET | reqwest::Method::HEAD | reqwest::Method::OPTIONS) {
        cache.invalidate_url(&initial_url);
        cache.invalidate_url(&final_url);
        page_cache_clear();
    }
    let body_id = store_fetch_body_arc_for(
        async_fetch::current_scope(),
        &page_origin,
        Arc::clone(&raw_bytes),
    );
    let raw_ct = resp_headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let (body, _) = viewers::decode_text_bytes(&raw_bytes, raw_ct, false);
    Ok(format!(
        "{{\"status\":{status},\"statusText\":{},\"ok\":{ok},\"url\":{},\"redirected\":{redirected},\"type\":{},\"contentType\":{},\"headers\":{},\"body\":{},\"bodyId\":{body_id}}}",
        json_quote(status_text),
        json_quote(&final_url),
        json_quote(response_type),
        json_quote(&mime),
        headers_json,
        json_quote(&body)
    ))
}

/// Minimal JSON string literal encoder — enough to carry an arbitrary response
/// body through `JSON.parse` on the JS side. Hand-rolled for the same reason
/// `event_bridge` hand-rolls its parser: one string field does not justify a
/// serde dependency.
fn json_quote(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut last = 0usize;
    for (idx, c) in s.char_indices() {
        let code = c as u32;
        if c == '"' || c == '\\' || code < 0x20 || c == '\u{2028}' || c == '\u{2029}' {
            if idx > last {
                out.push_str(&s[last..idx]);
            }
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                _ => {
                    let _ = write!(out, "\\u{code:04x}");
                }
            }
            last = idx + c.len_utf8();
        }
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Page pipeline
// ---------------------------------------------------------------------------

/// Fetch `url`, run its JS, and post-process into the HTML the renderer sees.
///
/// Shared by the window path and `--screenshot` so the two cannot drift — a
/// screenshot that went through a different pipeline would be worthless for
/// comparing against a real browser.
///
/// Returns the final HTML, the JS event map (when the page ran script), and the
/// live `ScriptState` that keeps event handlers callable.
/// Built-in internal browser pages (`zipp:settings`, `zipp:properties`, `zipp:history`).
fn internal_page_html(
    url: &str,
    notice: Option<&str>,
    history_filter: Option<&str>,
    last_web_url: Option<&str>,
) -> Option<String> {
    let base = url.split(['?', '#']).next().unwrap_or(url).trim().to_ascii_lowercase();
    match base.as_str() {
        "about:blank" => Some("<!DOCTYPE html><html><head></head><body></body></html>".to_string()),
        "zipp:newtab" | "about:newtab" => Some(
            properties_page::render_newtab(chrome_token()),
        ),
        "zipp:settings" | "zipp:properties" | "about:settings" | "about:properties" => Some(
            properties_page::render(chrome_token(), notice, history_filter, last_web_url, false),
        ),
        "zipp:history" | "about:history" => Some(properties_page::render(
            chrome_token(),
            notice,
            history_filter,
            last_web_url,
            true,
        )),
        _ => None,
    }
}

/// Spawn a brand-new isolated Incognito browser window (`--incognito`).
fn launch_incognito_window() {
    let Ok(exe) = std::env::current_exe() else {
        crate::blog!("[BROWSER] could not resolve current executable for Incognito window");
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--incognito");
    if is_mobile_view() {
        cmd.arg("--mobile");
    }
    match cmd.spawn() {
        Ok(_) => crate::blog!("[BROWSER] Launched new Incognito window"),
        Err(e) => crate::blog!("[BROWSER] Failed to launch Incognito window: {e}"),
    }
}

fn prepare_page(url: &str, viewport: (u32, u32)) -> (String, String, Option<String>, Option<ScriptState>) {
    let t_fetch = std::time::Instant::now();
    let (final_url, html) = if let Some(internal) = internal_page_html(url, None, None, None) {
        (url.to_string(), internal)
    } else {
        // A PDF, image, text file or download comes back as a viewer page.
        match viewers::fetch_document(url, true) {
            Ok(doc) => (doc.final_url, doc.html),
            Err(e) => (url.to_string(), error_page(url, &e)),
        }
    };
    let fetch_ms = t_fetch.elapsed().as_millis();
    let (out, event_map, js_state) = render_page(&final_url, &html, viewport, Some(fetch_ms));
    (final_url, out, event_map, js_state)
}

/// Run a fetched page's JS and post-process it into the HTML the renderer sees:
/// the second half of [`prepare_page`], and all of a navigation's work on the
/// main thread. `fetch_ms` is `None` when the fetch happened elsewhere.
fn has_script_tag(html: &str) -> bool {
    html.as_bytes()
        .windows(7)
        .any(|w| w.eq_ignore_ascii_case(b"<script"))
}

/// Extract leading `@import` stylesheet URLs from the head of a CSS file so the
/// preload scanner can fetch chained stylesheets (e.g. Google Fonts imported from
/// a bundled Vite/Tailwind CSS file) concurrently while page JS executes.
fn extract_css_import_urls(css_bytes: &[u8], base_url: &str) -> Vec<String> {
    let slice = &css_bytes[..css_bytes.len().min(4096)];
    let (decoded, _) = viewers::decode_text_bytes(slice, None, false);
    let mut out = Vec::new();
    let s = decoded.trim_start_matches('\u{feff}');
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && out.len() < 4 {
        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
            } else if bytes[i..].starts_with(b"/*") {
                if let Some(end) = s[i + 2..].find("*/") {
                    i += 2 + end + 2;
                } else {
                    return out;
                }
            } else {
                break;
            }
        }
        if i >= bytes.len() || bytes[i] != b'@' {
            break;
        }
        let rest = &s[i..];
        let lower_prefix: String = rest.chars().take(9).map(|c| c.to_ascii_lowercase()).collect();
        if lower_prefix.starts_with("@charset") || lower_prefix.starts_with("@layer") {
            if let Some(semi) = rest.find(';') {
                i += semi + 1;
                continue;
            }
            break;
        }
        if !lower_prefix.starts_with("@import") {
            break;
        }
        let after_kw = rest[7..].trim_start();
        let target = if after_kw
            .as_bytes()
            .get(..4)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"url("))
        {
            let inner = after_kw[4..].trim_start();
            if let Some(q) = inner.bytes().next().filter(|&b| b == b'"' || b == b'\'') {
                inner[1..].find(q as char).map(|end| &inner[1..1 + end])
            } else {
                inner.find(')').map(|end| inner[..end].trim())
            }
        } else if let Some(q) = after_kw.bytes().next().filter(|&b| b == b'"' || b == b'\'') {
            after_kw[1..].find(q as char).map(|end| &after_kw[1..1 + end])
        } else {
            None
        };
        if let Some(raw_url) = target {
            let trimmed = raw_url.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("data:") && !trimmed.starts_with("blob:") {
                let abs = resolve(base_url, trimmed);
                if (abs.starts_with("http://") || abs.starts_with("https://")) && !out.contains(&abs) {
                    out.push(abs);
                }
            }
        }
        if let Some(semi) = rest.find(';') {
            i += semi + 1;
        } else {
            break;
        }
    }
    out
}

fn looks_like_css_url(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase()
        .ends_with(".css")
}

/// Zero-allocation ASCII case-insensitive substring search (needle must be lowercase ASCII).
fn find_ascii_ci(haystack: &str, needle_lower: &[u8]) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nlen = needle_lower.len();
    if nlen == 0 {
        return Some(0);
    }
    if nlen > hb.len() {
        return None;
    }
    let first = needle_lower[0];
    let first_upper = first.to_ascii_uppercase();
    let mut i = 0;
    let limit = hb.len() - nlen;
    while i <= limit {
        let b = hb[i];
        if (b == first || b == first_upper) && hb[i..i + nlen].eq_ignore_ascii_case(needle_lower) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn spawn_single_preload_task(
    rt: tokio::runtime::Handle,
    url: String,
    handle: zipp_shell::net::PreloadHandle,
    follow_css: bool,
    ua: String,
) {
    let rt_child = rt.clone();
    rt.spawn(async move {
        let cache = zipp_shell::cache::global();
        let revalidate = match cache.lookup_mem_or_disk_hint("sub", &url) {
            Ok(zipp_shell::cache::Lookup::Fresh(entry)) => {
                let is_css = follow_css
                    || entry.content_type.to_ascii_lowercase().starts_with("text/css");
                if is_css {
                    for imp in extract_css_import_urls(&entry.body, &url) {
                        if let Some(imp_handle) = zipp_shell::net::register_preload(&imp) {
                            spawn_single_preload_task(
                                rt_child.clone(),
                                imp,
                                imp_handle,
                                false,
                                ua.clone(),
                            );
                        }
                    }
                }
                handle.finish_arc(url, entry.body);
                return;
            }
            Ok(zipp_shell::cache::Lookup::Revalidate(prev)) => Some(prev),
            Ok(zipp_shell::cache::Lookup::Miss) => None,
            Err((eff_bucket, disk_key)) => {
                let url_disk = url.clone();
                let disk_res = tokio::task::spawn_blocking(move || {
                    zipp_shell::cache::global().lookup_disk_resolved(
                        &disk_key,
                        &eff_bucket,
                        &url_disk,
                    )
                })
                .await
                .unwrap_or(zipp_shell::cache::Lookup::Miss);
                match disk_res {
                    zipp_shell::cache::Lookup::Fresh(entry) => {
                        let is_css = follow_css
                            || entry.content_type.to_ascii_lowercase().starts_with("text/css");
                        if is_css {
                            for imp in extract_css_import_urls(&entry.body, &url) {
                                if let Some(imp_handle) = zipp_shell::net::register_preload(&imp) {
                                    spawn_single_preload_task(
                                        rt_child.clone(),
                                        imp,
                                        imp_handle,
                                        false,
                                        ua.clone(),
                                    );
                                }
                            }
                        }
                        handle.finish_arc(url, entry.body);
                        return;
                    }
                    zipp_shell::cache::Lookup::Revalidate(prev) => Some(prev),
                    zipp_shell::cache::Lookup::Miss => None,
                }
            }
        };

        let Ok(mut cur_url) = url::Url::parse(&url) else {
            return;
        };
        cur_url.set_fragment(None);
        let jar = zipp_shell::cookies::jar();
        let initiator = zipp_shell::cookies::active_document_url();
        let mut chain_same_site = initiator
            .as_ref()
            .is_none_or(|doc| zipp_shell::cookies::is_same_site(doc, &cur_url));
        let mut chain_same_origin = initiator
            .as_ref()
            .is_none_or(|doc| doc.origin() == cur_url.origin());
        let mut hops = 0u8;
        let mut resp = loop {
            if let Some(ref doc) = initiator {
                if !zipp_shell::cookies::is_same_site(doc, &cur_url) {
                    chain_same_site = false;
                    chain_same_origin = false;
                } else if doc.origin() != cur_url.origin() {
                    chain_same_origin = false;
                }
            }
            let sec_site = if initiator.is_none() {
                "none"
            } else if chain_same_origin {
                "same-origin"
            } else if chain_same_site {
                "same-site"
            } else {
                "cross-site"
            };
            let build_pre_req = |client: reqwest::Client| {
                let mut req = client
                    .get(cur_url.clone())
                    .header(reqwest::header::USER_AGENT, ua.as_str())
                    .header(reqwest::header::ACCEPT, "*/*")
                    .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
                    .header("Sec-Fetch-Site", sec_site);
                if let Some(cookie_hdr) = jar.cookies_for_context(
                    &cur_url,
                    zipp_shell::cookies::CookieRequestContext::Subresource {
                        is_same_site: chain_same_site,
                    },
                ) {
                    req = req.header(reqwest::header::COOKIE, cookie_hdr);
                }
                if hops == 0
                    && let Some(ref prev) = revalidate
                {
                    if let Some(ref etag) = prev.etag {
                        req = req.header(reqwest::header::IF_NONE_MATCH, etag.as_str());
                    }
                    if let Some(ref lm) = prev.last_modified {
                        req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
                    }
                }
                req
            };
            let r = match build_pre_req(zipp_shell::net::raw_async_client_for(&cur_url)).send().await {
                Ok(r) => r,
                Err(e) if zipp_shell::net::is_http2_error(&e) => {
                    zipp_shell::net::mark_http1_fallback(&cur_url);
                    let Ok(r2) = build_pre_req(zipp_shell::net::raw_async_http1_client()).send().await else {
                        return;
                    };
                    r2
                }
                Err(_) => return,
            };
            jar.set_cookies_from_headers(r.headers(), &cur_url);
            let st = r.status().as_u16();
            if matches!(st, 301 | 302 | 303 | 307 | 308)
                && hops < 20
                && let Some(loc) = r
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
            {
                let Ok(mut next_url) = cur_url.join(loc.trim()) else {
                    return;
                };
                next_url.set_fragment(None);
                if !matches!(next_url.scheme(), "http" | "https") {
                    return;
                }
                if !zipp_shell::cookies::is_same_site(&cur_url, &next_url) {
                    chain_same_site = false;
                    chain_same_origin = false;
                } else if cur_url.origin() != next_url.origin() {
                    chain_same_origin = false;
                }
                cur_url = next_url;
                hops += 1;
                continue;
            }
            break r;
        };
        let status = resp.status().as_u16();
        if status == 304
            && hops == 0
            && let Some(prev) = revalidate
        {
            if !zipp_shell::cache::is_preload_safe_response(resp.headers()) {
                return;
            }
            let refreshed = cache.revalidate_304("sub", &url, prev, resp.headers());
            let is_css = follow_css
                || refreshed.content_type.to_ascii_lowercase().starts_with("text/css");
            if is_css {
                for imp in extract_css_import_urls(&refreshed.body, &url) {
                    if let Some(imp_handle) = zipp_shell::net::register_preload(&imp) {
                        spawn_single_preload_task(
                            rt_child.clone(),
                            imp,
                            imp_handle,
                            false,
                            ua.clone(),
                        );
                    }
                }
            }
            handle.finish_arc(url, refreshed.body);
            return;
        }
        if !(200..300).contains(&status) {
            return;
        }
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_HTTP_RESPONSE_BYTES as u64)
        {
            return;
        }
        let final_url = cur_url.as_str().to_string();
        let headers = resp.headers().clone();
        if !zipp_shell::cache::is_preload_safe_response(&headers) {
            return;
        }
        let is_css = follow_css
            || headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/css"));
        let cap = resp
            .content_length()
            .map(|n| (n as usize).min(4 * 1024 * 1024))
            .unwrap_or(0);
        let mut raw = Vec::with_capacity(cap);
        while let Ok(Some(chunk)) = resp.chunk().await {
            if raw.len().saturating_add(chunk.len()) > MAX_HTTP_RESPONSE_BYTES {
                return;
            }
            raw.extend_from_slice(&chunk);
        }
        let bytes = Arc::new(raw);
        if is_css {
            for imp in extract_css_import_urls(&bytes, &final_url) {
                if let Some(imp_handle) = zipp_shell::net::register_preload(&imp) {
                    spawn_single_preload_task(
                        rt_child.clone(),
                        imp,
                        imp_handle,
                        false,
                        ua.clone(),
                    );
                }
            }
        }
        if final_url == url {
            cache.store_arc("sub", &url, status, &headers, Arc::clone(&bytes));
        }
        handle.finish_arc(final_url, bytes);
    });
}

/// Speculative HTML preload scanner: discovers `<link rel="stylesheet">`,
/// `<link rel="preload" as="style|image|font">`, and initial `<img src>` URLs
/// before JS runs, downloading them concurrently on the shared async HTTP/2
/// pool with zero OS thread spawns so `HtmlDocument` consumes them immediately.
fn spawn_html_preloads(html: &str, page_url: &str) {
    zipp_shell::net::begin_page_preload();
    if !(page_url.starts_with("http://") || page_url.starts_with("https://")) {
        return;
    }
    let base_url = extract_base_url(html, page_url);
    let mut urls: Vec<String> = Vec::new();
    let push_url = |urls: &mut Vec<String>, raw: &str| {
        if urls.len() >= 16 {
            return;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("data:") || trimmed.starts_with("blob:") {
            return;
        }
        let abs = resolve(&base_url, trimmed);
        if (abs.starts_with("http://") || abs.starts_with("https://")) && !urls.contains(&abs) {
            urls.push(abs);
        }
    };

    // Zero-allocation scan for `<link>` and initial `<img>` tags, skipping HTML
    // comments and inert/raw-text blocks (`<script>`, `<style>`, `<template>`, `<noscript>`).
    let mut pos = 0;
    let hbytes = html.as_bytes();
    while pos < html.len() && urls.len() < 16 {
        let Some(lt_rel) = html[pos..].find('<') else {
            break;
        };
        let abs = pos + lt_rel;
        if hbytes[abs..].starts_with(b"<!--") {
            pos = match html[abs + 4..].find("-->") {
                Some(end_rel) => abs + 4 + end_rel + 3,
                None => break,
            };
            continue;
        }
        let skip_block = |open: &[u8], close: &[u8]| -> Option<usize> {
            let n = open.len();
            if hbytes.get(abs..abs + n).is_some_and(|s| s.eq_ignore_ascii_case(open))
                && matches!(hbytes.get(abs + n).copied(), Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'))
            {
                let after_open = html[abs + n..].find('>').map(|r| abs + n + r + 1)?;
                return Some(match find_ascii_ci(&html[after_open..], close) {
                    Some(c_rel) => after_open + c_rel + close.len(),
                    None => html.len(),
                });
            }
            None
        };
        if let Some(next_pos) = skip_block(b"<script", b"</script>")
            .or_else(|| skip_block(b"<style", b"</style>"))
            .or_else(|| skip_block(b"<template", b"</template>"))
            .or_else(|| skip_block(b"<noscript", b"</noscript>"))
        {
            pos = next_pos;
            continue;
        }
        let is_link = hbytes
            .get(abs..abs + 5)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"<link"))
            && matches!(hbytes.get(abs + 5).copied(), Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'));
        let is_img = !is_link
            && hbytes
                .get(abs..abs + 4)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"<img"))
            && matches!(hbytes.get(abs + 4).copied(), Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'));
        if !is_link && !is_img {
            pos = abs + 1;
            continue;
        }
        let Some(end_rel) = html[abs..].find('>') else {
            break;
        };
        let tag = &html[abs..abs + end_rel + 1];
        // Skip CORS-credentialed/anonymous subresources from credentialed preloads.
        let has_crossorigin = find_ascii_ci(tag, b"crossorigin").is_some();
        if !has_crossorigin {
            if is_link {
                if let Some(rel) = attr(tag, "rel") {
                    let is_style = rel
                        .split_ascii_whitespace()
                        .any(|t| t.eq_ignore_ascii_case("stylesheet"));
                    let is_preload = !is_style
                        && rel
                            .split_ascii_whitespace()
                            .any(|t| t.eq_ignore_ascii_case("preload"));
                    let preload_ok = is_preload
                        && attr(tag, "as").is_some_and(|a| {
                            let a = a.trim();
                            a.eq_ignore_ascii_case("style")
                                || a.eq_ignore_ascii_case("image")
                                || a.eq_ignore_ascii_case("font")
                        });
                    if (is_style || preload_ok)
                        && let Some(href) = attr(tag, "href")
                    {
                        push_url(&mut urls, &href);
                    }
                }
            } else if let Some(src) = attr(tag, "src") {
                let loading_lazy = attr(tag, "loading")
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("lazy"));
                if !loading_lazy {
                    push_url(&mut urls, &src);
                }
            }
        }
        pos = abs + end_rel + 1;
    }

    if urls.is_empty() {
        return;
    }

    let cache = zipp_shell::cache::global();
    let rt = zipp_shell::net::preload_runtime_handle();
    let ua = active_user_agent();
    let mut extra_imports: Vec<String> = Vec::new();
    for url in urls {
        // Memory-fresh cache hit needs zero network; still inspect cached CSS for `@import`.
        if let Ok(zipp_shell::cache::Lookup::Fresh(entry)) = cache.lookup_mem_or_disk_hint("sub", &url) {
            if looks_like_css_url(&url)
                || entry.content_type.to_ascii_lowercase().starts_with("text/css")
            {
                for imp in extract_css_import_urls(&entry.body, &url) {
                    if !extra_imports.contains(&imp) {
                        extra_imports.push(imp);
                    }
                }
            }
            continue;
        }
        if let Some(handle) = zipp_shell::net::register_preload(&url) {
            let follow_css = looks_like_css_url(&url);
            spawn_single_preload_task(rt.clone(), url, handle, follow_css, ua.clone());
        }
    }
    for imp in extra_imports {
        if matches!(
            cache.lookup_mem_or_disk_hint("sub", &imp),
            Ok(zipp_shell::cache::Lookup::Fresh(_))
        ) {
            continue;
        }
        if let Some(handle) = zipp_shell::net::register_preload(&imp) {
            spawn_single_preload_task(rt.clone(), imp, handle, false, ua.clone());
        }
    }
}

fn render_page(
    url: &str,
    html: &str,
    viewport: (u32, u32),
    fetch_ms: Option<u128>,
) -> (String, Option<String>, Option<ScriptState>) {
    *CURRENT_URL.lock().unwrap_or_else(|e| e.into_inner()) = url.to_string();
    zipp_shell::cookies::set_active_document_url(Some(url));
    clear_failed_iframes();
    devtools::new_page(url, html);
    let base_url = extract_base_url(html, url);
    spawn_html_preloads(html, &base_url);
    let html = html.to_string();
    let title_count_before = pending_window_title_count();
    let t_js = std::time::Instant::now();
    let (rendered, event_map_json, js_state) = if has_script_tag(&html) {
        match run_zipp_js(&html, url, viewport) {
            Some((r, emap, state)) => (r, Some(emap), Some(state)),
            None => (html.clone(), None, None),
        }
    } else {
        (html, None, None)
    };
    devtools::set_rendered_html(&rendered);
    let js_ms = t_js.elapsed().as_millis();

    let t_post = std::time::Instant::now();
    // Strip <noscript> blocks (our browser has JS support)
    let out = strip_noscript(&rendered);
    // Toggle JS detection classes: no-js → js, client-nojs → client-js
    let out = out
        .replace("class=\"no-js", "class=\"js")
        .replace("class=\"client-nojs", "class=\"client-js");
    let out_base = extract_base_url(&out, url);
    let out = inline_images(&out, &out_base);
    let js_title = last_window_title_since(title_count_before);
    let page_title = js_title.clone().or_else(|| history::extract_html_title(&out));
    history::record(url, page_title.as_deref());
    tabs::ensure_initialized(url);
    if let Some(ref title) = page_title {
        tabs::update_active_title(title);
    } else {
        tabs::update_active_title(&tabs::default_title_for_url(url));
    }
    // Preserve `document.title = ...` set during initial script execution rather
    // than clobbering it with the static `<title>` element.
    if js_title.is_none() {
        let active_title = tabs::active_title();
        let window_title = if zipp_shell::profile::is_incognito() {
            format!("{active_title} — Zipp Browser (Incognito)")
        } else {
            format!("{active_title} — Zipp Browser")
        };
        push_window_request(WindowRequest::Title(window_title));
    }
    let out = ensure_standards_doctype(&out);
    let post_ms = t_post.elapsed().as_millis();

    let fetch = fetch_ms.map(|ms| format!("{ms}ms")).unwrap_or_else(|| "-".to_string());
    crate::blog!(
        "[PERF] Page: fetch={fetch} js={js_ms}ms post={post_ms}ms ({} bytes)",
        out.len()
    );
    tabs::set_active_loading(false);
    (out, event_map_json, js_state)
}

/// Fast (~2ms) initial paint of raw HTML before JavaScript downloads/runs so the
/// browser displays content progressively as stylesheets, images, and scripts load.
fn render_initial_html(url: &str, html: &str, keep_loading: bool) -> String {
    *CURRENT_URL.lock().unwrap_or_else(|e| e.into_inner()) = url.to_string();
    zipp_shell::cookies::set_active_document_url(Some(url));
    clear_failed_iframes();
    devtools::new_page(url, html);
    let base_url = extract_base_url(html, url);
    spawn_html_preloads(html, &base_url);
    let out = strip_noscript(html);
    let out = out
        .replace("class=\"no-js", "class=\"js")
        .replace("class=\"client-nojs", "class=\"client-js");
    let out_base = extract_base_url(&out, url);
    let out = inline_images(&out, &out_base);
    let page_title = history::extract_html_title(&out);
    history::record(url, page_title.as_deref());
    tabs::ensure_initialized(url);
    if let Some(ref title) = page_title {
        tabs::update_active_title(title);
    } else {
        tabs::update_active_title(&tabs::default_title_for_url(url));
    }
    if !keep_loading {
        tabs::set_active_loading(false);
    }
    let active_title = tabs::active_title();
    let window_title = if zipp_shell::profile::is_incognito() {
        format!("{active_title} — Zipp Browser (Incognito)")
    } else {
        format!("{active_title} — Zipp Browser")
    };
    push_window_request(WindowRequest::Title(window_title));
    ensure_standards_doctype(&out)
}

/// Minimal lightweight shell shown immediately when launching the browser onto
/// a remote web URL so the window opens in ~100ms with an active loading wheel
/// while the page fetches and renders progressively.
fn loading_placeholder_html(url: &str) -> String {
    let title = tabs::default_title_for_url(url);
    let esc_title = escape_html_attr(&title);
    let (bg, fg) = if system_prefers_dark() {
        ("#0f172a", "#94a3b8")
    } else {
        ("#ffffff", "#64748b")
    };
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{esc_title}</title>\
         <style>body{{margin:0;min-height:100vh;background:{bg};color:{fg};font-family:'Segoe UI',Arial,sans-serif;}}</style>\
         </head><body></body></html>"
    )
}

pub(crate) struct PreparedPageScripts {
    pub(crate) tab_id: u64,
    pub(crate) nav_gen: u64,
    pub(crate) seed_json: String,
    pub(crate) import_map: esm::ImportMap,
    pub(crate) page_init_json: String,
    pub(crate) classic_records: Vec<(devtools::ScriptKind, String, String, Option<String>)>,
    pub(crate) prepared_scripts: Vec<(String, String, bool, usize)>,
    pub(crate) esm_loaded_modules: Vec<(String, String)>,
    pub(crate) esm_failures: Vec<(String, String)>,
    pub(crate) esm_runtime_preamble: Option<String>,
    pub(crate) esm_module_defs: Vec<(String, String)>,
    pub(crate) esm_entry_runs: Vec<String>,
    pub(crate) esm_module_count: usize,
    pub(crate) esm_entry_count: usize,
    pub(crate) esm_link_ms: u128,
}

#[derive(Clone, Debug)]
struct ProgressiveNavStart {
    url: String,
    tab_id: u64,
    nav_gen: u64,
    fetch_scope: u64,
    has_scripts: bool,
}

pub(crate) enum ProgressivePayload {
    Ready(Box<PreparedPageScripts>),
    NoScripts { tab_id: u64, nav_gen: u64 },
}

static LAST_VIEWPORT: Mutex<(u32, u32)> = Mutex::new(INITIAL_WINDOW_SIZE);
static NEXT_NAV_PROGRESSIVE: std::sync::LazyLock<Mutex<std::collections::VecDeque<ProgressiveNavStart>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::VecDeque::new()));
static PROGRESSIVE_READY: std::sync::LazyLock<Mutex<std::collections::HashMap<(u64, u64), ProgressivePayload>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

fn last_viewport() -> (u32, u32) {
    *LAST_VIEWPORT.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_last_viewport(vp: (u32, u32)) {
    if vp.0 > 0 && vp.1 > 0 {
        *LAST_VIEWPORT.lock().unwrap_or_else(|e| e.into_inner()) = vp;
    }
}

fn set_next_progressive_nav(info: Option<ProgressiveNavStart>) {
    let mut q = NEXT_NAV_PROGRESSIVE.lock().unwrap_or_else(|e| e.into_inner());
    match info {
        Some(entry) => {
            q.retain(|e| tabs::is_active_nav_gen(e.tab_id, e.nav_gen));
            while q.len() >= 8 {
                q.pop_front();
            }
            q.push_back(entry);
        }
        None => q.clear(),
    }
}

fn take_next_progressive_nav(url: &str) -> Option<ProgressiveNavStart> {
    let mut q = NEXT_NAV_PROGRESSIVE.lock().unwrap_or_else(|e| e.into_inner());
    let pos = q
        .iter()
        .rposition(|e| e.url == url && tabs::is_active_nav_gen(e.tab_id, e.nav_gen))?;
    let hit = q.remove(pos);
    q.retain(|e| tabs::is_active_nav_gen(e.tab_id, e.nav_gen));
    hit
}

fn set_progressive_payload(payload: ProgressivePayload) {
    let key = match &payload {
        ProgressivePayload::Ready(p) => (p.tab_id, p.nav_gen),
        ProgressivePayload::NoScripts { tab_id, nav_gen } => (*tab_id, *nav_gen),
    };
    let mut map = PROGRESSIVE_READY.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|&(t, g), _| tabs::is_active_nav_gen(t, g));
    if map.len() >= 8 {
        map.clear();
    }
    map.insert(key, payload);
}

pub(crate) fn take_progressive_payload(tab_id: u64, nav_gen: u64) -> Option<ProgressivePayload> {
    let mut map = PROGRESSIVE_READY.lock().unwrap_or_else(|e| e.into_inner());
    let hit = map.remove(&(tab_id, nav_gen));
    map.retain(|&(t, g), _| tabs::is_active_nav_gen(t, g));
    hit
}

pub(crate) fn clear_pending_progressive() {
    NEXT_NAV_PROGRESSIVE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    PROGRESSIVE_READY.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// The page shown when a load fails.
fn error_page(url: &str, error: &str) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let token = chrome_token();
    format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>Can't load page — Zipp Browser</title><style>
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;background:#0a0e17;color:#e2e8f0;font-family:'Segoe UI',-apple-system,Arial,sans-serif;display:flex;align-items:center;justify-content:center;padding:24px}}
.card{{width:100%;max-width:560px;background:#131b2c;border:1px solid #1f2a40;border-radius:16px;padding:28px 30px;box-shadow:0 8px 30px rgba(0,0,0,0.35)}}
.ico{{width:44px;height:44px;border-radius:12px;background:rgba(239,68,68,0.14);border:1px solid rgba(239,68,68,0.3);color:#f87171;display:flex;align-items:center;justify-content:center;margin-bottom:16px}}
h1{{margin:0 0 8px;font-size:21px;font-weight:700;color:#f8fafc;letter-spacing:-0.01em}}
.url{{margin:0 0 14px;padding:8px 12px;background:#0c111d;border:1px solid #1f2a40;border-radius:8px;font-family:Consolas,'Liberation Mono',monospace;font-size:12px;color:#93c5fd;overflow-wrap:anywhere}}
.detail{{margin:0 0 22px;font-size:13px;line-height:1.55;color:#94a3b8;overflow-wrap:anywhere}}
.row{{display:flex;flex-wrap:wrap;gap:9px}}
.btn{{display:inline-flex;align-items:center;height:36px;padding:0 15px;border-radius:9px;font-size:13px;font-weight:600;text-decoration:none;border:1px solid transparent}}
.primary{{background:linear-gradient(180deg,#3b82f6 0%,#2563eb 100%);color:#ffffff}}
.ghost{{background:#0c111d;border-color:#2d3d5c;color:#e2e8f0}}
</style></head><body><div class="card">
<div class="ico"><svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><line x1="12" y1="8" x2="12" y2="12"/><line x1="12" y1="16" x2="12.01" y2="16"/></svg></div>
<h1>This page can't be loaded</h1>
<div class="url">{url}</div>
<p class="detail">{err}</p>
<div class="row">
  <a class="btn primary" href="zipp-nav:reload?__zipp_chrome={token}">Try Again</a>
  <a class="btn ghost" href="zipp-nav:home?__zipp_chrome={token}">Open Home</a>
  <a class="btn ghost" href="zipp-nav:settings?__zipp_chrome={token}">Properties</a>
</div>
</div></body></html>"#,
        url = esc(url),
        err = esc(error),
    )
}

/// Map the page's JS nodes onto the document (by `data-flid`) and install the
/// event bridge, so DOM events reach the page's handlers through its live
/// script. A page that ran no script, or registered no handlers, gets none.
fn attach_event_bridge(
    doc: &mut HtmlDocument,
    event_map_json: Option<String>,
    js_state: Option<ScriptState>,
    url: &str,
) -> u64 {
    // A page without script gets a bridge too: it is what runs the console.
    let emap_json = event_map_json.unwrap_or_else(|| "{}".to_string());
    let flid_map = event_bridge::build_flid_map(doc.as_ref());
    if !flid_map.is_empty() {
        crate::blog!("[EVENT-BRIDGE] Mapped {} nodes with data-flid attributes", flid_map.len());
    }
    let bridge = event_bridge::JsEventBridge::new(flid_map, &emap_json, js_state, url);
    let scope = bridge.fetch_scope();
    crate::blog!(
        "[EVENT-BRIDGE] Bridge created with {} handler entries (live JS: {})",
        bridge.handler_count(),
        bridge.has_js_state(),
    );
    // Every page has one: it runs the page's animation frames and timers, and
    // the console's controls, whether or not the page listens for anything.
    doc.set_event_handler(Box::new(bridge));
    crate::blog!("[EVENT-BRIDGE] Event handler installed on document");
    scope
}

// ---------------------------------------------------------------------------
// Headless rendering
// ---------------------------------------------------------------------------

/// Load `url`, lay it out at `width`x`height` and paint it to a PNG.
///
/// No window, no event loop — just the same document pipeline the window uses,
/// pointed at a software framebuffer. Returns whether it succeeded.
/// The viewport WPT reftests are written for.
const REFTEST_SIZE: (u32, u32) = (800, 600);

/// Pages are rendered without the browser's toolbar (`--reftest`, `--kiosk`,
/// `--app`).
static NO_CHROME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether pages are shown with the browser's toolbar (and its console).
pub(crate) fn chrome_shown() -> bool {
    !NO_CHROME.load(std::sync::atomic::Ordering::Relaxed)
}

/// When the person last pressed a key or a button `(scope, ms since start)`.
static LAST_GESTURE: Mutex<(u64, u64)> = Mutex::new((0, u64::MAX));

fn since_start() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// The person pressed something in `scope` (the event bridge says; a page cannot).
pub(crate) fn note_user_gesture(scope: u64) {
    *LAST_GESTURE.lock().unwrap_or_else(|e| e.into_inner()) = (scope, since_start());
}

pub(crate) fn user_just_acted() -> bool {
    let (g_scope, last) = *LAST_GESTURE.lock().unwrap_or_else(|e| e.into_inner());
    if last == u64::MAX || since_start().saturating_sub(last) >= 5000 {
        return false;
    }
    let cur = async_fetch::current_scope();
    g_scope == 0 || g_scope == cur
}

/// What page script asks of its window, for the event bridge to carry out
/// where it has the document (and its shell).
pub(crate) enum WindowRequest {
    Title(String),
    Fullscreen(bool),
    PointerLock { scope: u64, flid: Option<u32> },
}

static WINDOW_REQUESTS: Mutex<Vec<WindowRequest>> = Mutex::new(Vec::new());

fn push_window_request(request: WindowRequest) {
    WINDOW_REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).push(request);
}

/// Drain pending pointer lock requests belonging to `scope` (top-level or iframe).
pub(crate) fn take_pointer_lock_requests(scope: u64) -> Vec<Option<u32>> {
    let mut guard = WINDOW_REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    let mut remaining = Vec::with_capacity(guard.len());
    for req in guard.drain(..) {
        match req {
            WindowRequest::PointerLock { scope: req_scope, flid }
                if req_scope == scope || req_scope == 0 || scope == 0 =>
            {
                out.push(flid);
            }
            other => remaining.push(other),
        }
    }
    *guard = remaining;
    out
}

fn pending_window_title_count() -> usize {
    WINDOW_REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|r| matches!(r, WindowRequest::Title(_)))
        .count()
}

fn last_window_title_since(before: usize) -> Option<String> {
    let reqs = WINDOW_REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen = 0usize;
    let mut last = None;
    for r in reqs.iter() {
        if let WindowRequest::Title(t) = r {
            seen += 1;
            if seen > before {
                last = Some(t.clone());
            }
        }
    }
    last
}

/// Carry out what the page asked of its window since last time.
pub(crate) fn apply_window_requests(doc: &zipp_dom::BaseDocument) {
    let mut guard = WINDOW_REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut remaining = Vec::new();
    let mut to_run = Vec::new();
    for request in guard.drain(..) {
        match request {
            WindowRequest::PointerLock { .. } => remaining.push(request),
            other => to_run.push(other),
        }
    }
    *guard = remaining;
    drop(guard);
    for request in to_run {
        match request {
            WindowRequest::Title(title) => doc.shell_provider.set_window_title(title),
            WindowRequest::Fullscreen(on) => doc.shell_provider.set_fullscreen(on),
            WindowRequest::PointerLock { .. } => {}
        }
    }
}

/// `--reftest pairs.tsv results.tsv`: run Web Platform Tests reftests. Each
/// line of `pairs` is `test URL \t reference URL \t largest channel difference
/// allowed \t differing pixels allowed \t match|mismatch` (WPT's `fuzzy`
/// annotation gives the allowances); both pages are rendered at 800x600, and
/// one line is appended to `results` per test:
/// `test URL \t pass|fail|error|crash \t differing pixels \t largest difference`.
///
/// Tests already in `results` are skipped, so the driver can restart a run that
/// a crash ended where it stopped. A panic is caught and reported as `crash`;
/// an abort (a stack overflow) ends the process, and the driver records it.
fn reftest_batch(pairs: &str, results: &str) -> bool {
    use std::io::Write;
    let done: std::collections::HashSet<String> = std::fs::read_to_string(results)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split('\t').next().map(str::to_string))
        .collect();
    let Ok(list) = std::fs::read_to_string(pairs) else {
        crate::blog!("[REFTEST] cannot read {pairs}");
        return false;
    };
    let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(results) else {
        crate::blog!("[REFTEST] cannot write {results}");
        return false;
    };
    NO_CHROME.store(true, std::sync::atomic::Ordering::Relaxed);
    ANY_FILE.store(true, std::sync::atomic::Ordering::Relaxed);
    // Stylesheets, fonts and images land asynchronously: a runtime for the run.
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    // One network client for the run, as a window has one for its pages: a
    // client per page opened thousands of connections a minute, and the ones
    // closing still held their ports, so new ones failed now and then.
    let net = Arc::new(zipp_shell::net::Provider::new(None));
    for line in list.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 2 || done.contains(f[0]) {
            continue;
        }
        let max_diff: u8 = f.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
        let max_pixels: usize = f.get(3).and_then(|v| v.parse().ok()).unwrap_or(0);
        let mismatch = f.get(4) == Some(&"mismatch");
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (render_rgba(f[0], &rt, &net), render_rgba(f[1], &rt, &net))
        }));
        let (status, differing, largest) = match rendered {
            Err(_) => ("crash", 0, 0),
            Ok((Some(test), Some(reference))) => {
                let (mut differing, mut largest) = (0usize, 0u8);
                for (a, b) in test.data().chunks_exact(4).zip(reference.data().chunks_exact(4)) {
                    let d = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
                    if d > max_diff {
                        differing += 1;
                    }
                    largest = largest.max(d);
                }
                let same = differing <= max_pixels;
                let status = if same != mismatch { "pass" } else { "fail" };
                // `ZIPP_REFTEST_DUMP=<dir>`: both renders of each failure, to look at.
                if status == "fail"
                    && let Some(dir) = std::env::var_os("ZIPP_REFTEST_DUMP")
                {
                    let name: String = f[0].rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("_");
                    let base = std::path::Path::new(&dir).join(name);
                    let _ = test.save_png(base.with_extension("test.png"));
                    let _ = reference.save_png(base.with_extension("ref.png"));
                }
                (status, differing, largest)
            }
            Ok(_) => ("error", 0, 0),
        };
        let _ = writeln!(out, "{}\t{status}\t{differing}\t{largest}", f[0]);
        let _ = out.flush();
        crate::blog!("[REFTEST] {status} {}", f[0]);
    }
    true
}

/// A page rendered at the reftest size, with fonts of its own: a clone of a
/// font context shares its collection, so the web fonts one test registered
/// were there for every test after it in the process, and results depended
/// on the order tests ran in.
fn render_rgba(url: &str, rt: &tokio::runtime::Runtime, net_provider: &Arc<zipp_shell::net::Provider>) -> Option<tiny_skia::Pixmap> {
    use zipp_dom::traits_src::shell::{ColorScheme, Viewport};
    let (width, height) = REFTEST_SIZE;
    // The page itself comes through the blocking client, which must not run
    // inside the runtime: in it, fetches failed now and then ("error sending
    // request"), and a page that did not load failed its test.
    let (final_url, final_html, _, _js_state) = prepare_page(url, (width, height));
    let _guard = rt.enter();
    let config = DocumentConfig {
        font_ctx: Some(load_fonts()),
        base_url: Some(final_url),
        net_provider: Some(net_provider.clone() as _),
        html_parser_provider: Some(Arc::new(HtmlProvider) as _),
        navigation_provider: Some(Arc::new(RecordingNavProvider) as _),
        // Light, whatever the machine prefers: the same pixels every run.
        viewport: Some(Viewport::new(width, height, 1.0, ColorScheme::Light)),
        ..Default::default()
    };
    let mut doc = build_document(&final_html, config);
    // Stylesheets, webfonts (Ahem, mostly) and images first, as `screenshot`.
    let t = std::time::Instant::now();
    loop {
        while (!net_provider.is_empty() || doc.as_ref().has_pending_critical_resources()) && t.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            doc.as_mut().resolve(0.0);
        }
        doc.as_mut().handle_messages();
        doc.as_mut().resolve(0.0);
        if t.elapsed().as_secs() >= 10 || (net_provider.is_empty() && !doc.as_ref().has_pending_critical_resources()) {
            break;
        }
    }
    doc.as_mut().resolve(0.0);
    doc.as_mut().resolve(ANIMATION_SETTLE_SECS);
    let mut painter = zipp_renderer::tinyskia::TinySkiaPainter::new(width, height);
    // The canvas a browser shows under a page with no background of its own.
    painter.pixmap.fill(tiny_skia::Color::WHITE);
    zipp_renderer::paint_scene(&mut painter, doc.as_ref(), 1.0, width, height, 0, 0);
    Some(painter.pixmap)
}

fn screenshot(url: &str, out_path: &str, width: u32, height: u32) -> bool {
    use zipp_dom::traits_src::shell::{ColorScheme, Viewport};

    console::record_this_thread();
    devtools::record_this_thread();
    async_fetch::allow_on_this_thread();
    worker::allow_on_this_thread();
    worker::new_page();
    let shot_page = worker::current_page();
    let shot_tab_id = tabs::init(url);
    if let Ok(extra) = std::env::var("ZIPP_EXTRA_TABS") {
        for raw in extra.split('|').filter(|s| !s.trim().is_empty()) {
            let extra_url = normalize_url(raw.trim());
            tabs::open_new_tab(Some(extra_url), false, false);
        }
    }
    crate::blog!("[SHOT] {url} -> {out_path} ({width}x{height})");
    let (final_url, mut final_html, event_map, mut js_state) = prepare_page(url, (width, height));
    if final_url != url {
        tabs::update_tab_url_if_matches(shot_tab_id, url, &final_url);
    }
    let url = final_url.as_str();

    // `ZIPP_CLICK=<data-flid>` dispatches a click at that element after the page
    // has settled, then re-serialises. Interaction otherwise needs a window and a
    // human, which makes it untestable here; this exercises the same JS path the
    // event bridge uses (`__zippDispatchEvent` -> drain -> `__getRenderedHTML`).
    if let Some(flid) = std::env::var("ZIPP_CLICK").ok().and_then(|v| v.parse::<u32>().ok()) {
        if let Some(state) = js_state.as_mut() {
            // React delegates to the root, so the handler node and the clicked
            // node differ: find the root's flid the same way the bridge does.
            let root_flid = match state.eval_in_context(
                "(function(){for(var k in __eventHandlers){if(__eventHandlers[k]['click'])return k}return ''})()",
            ) {
                Ok(JsValue::String(s)) => s.parse::<u32>().unwrap_or(flid),
                _ => flid,
            };
            let repeats: u32 = std::env::var("ZIPP_CLICK_N")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            for n in 0..repeats {
            crate::blog!("[CLICK] dispatch {} handler=#{root_flid} target=#{flid}", n + 1);
            match state.call_global(
                "__zippDispatchEvent",
                &[
                    JsValue::Number(f64::from(root_flid)),
                    JsValue::Number(f64::from(flid)),
                    JsValue::String("click".to_string()),
                ],
            ) {
                Ok(v) => crate::blog!("[CLICK] dispatched -> {v:?}"),
                Err(e) => crate::blog!("[CLICK] dispatch failed: {e}"),
            }
            event_bridge::run_page_tasks(state, 400, 2, std::time::Duration::from_secs(1));
            if let Ok(JsValue::String(updated)) = state.call_global("__getRenderedHTML", &[])
                && !updated.is_empty() {
                    crate::blog!(
                        "[CLICK] after dispatch {}: {} bytes, menu_open={}",
                        n + 1,
                        updated.len(),
                        updated.contains("Close menu")
                    );
                    // Same rebuild the event bridge performs, so this harness
                    // exercises the real path rather than an approximation.
                    let body = rerender_body(&updated, url);
                    final_html = final_html
                        .split_once("<body")
                        .and_then(|(head, rest)| {
                            rest.find('>').map(|e| {
                                let close = rest.rfind("</body>").unwrap_or(rest.len());
                                format!("{head}<body{}>{body}</body></html>", &rest[..e])
                                    .replace("</body></html></html>", "</body></html>")
                                    + &rest[close..close]
                            })
                        })
                        .unwrap_or(final_html);
                }
        }
    }
    // Write the HTML the renderer sees alongside the image. When a screenshot
    // looks wrong the first question is always "is this a CSS/layout problem or
    // did the page's JS produce the wrong DOM?", and this answers it directly.
    let html_path = format!("{out_path}.html");
    if let Err(e) = std::fs::write(&html_path, &final_html) {
        crate::blog!("[SHOT] could not write {html_path}: {e}");
    } else {
        crate::blog!("[SHOT] wrote {html_path}");
    }

            }

    let font_ctx = load_fonts();
    // The net provider fetches stylesheets and images. Those land asynchronously,
    // so a tokio runtime has to be alive while the document resolves.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = rt.enter();

    let net_provider = Arc::new(zipp_shell::net::Provider::new(None));
    let config = DocumentConfig {
        font_ctx: Some(font_ctx),
        base_url: Some(url.to_string()),
        net_provider: Some(net_provider.clone() as _),
        html_parser_provider: Some(Arc::new(HtmlProvider) as _),
        // Present so link clicks take the SAME path they take in the window:
        // it records rather than navigates, so `[NAV-WOULD]` in the log means
        // the page did NOT cancel the click and the real browser would have
        // reloaded and dropped its JS state.
        navigation_provider: Some(Arc::new(RecordingNavProvider) as _),
        #[cfg(windows)]
        media_provider: Some(Arc::new(media::MediaFoundationProvider::muted()) as _),
        viewport: Some(Viewport::new(
            width,
            height,
            1.0,
            if system_prefers_dark() { ColorScheme::Dark } else { ColorScheme::Light },
        )),
        ..Default::default()
    };

    let t_parse = std::time::Instant::now();
    let mut doc = build_document(&final_html, config);

    // Install the JS event bridge here too, not just on the windowed path.
    // Without it `--screenshot` has no event handler at all, so a simulated
    // click silently does nothing — which is exactly how a broken click path
    // could look "verified" while the real window stayed dead.
    let mut top_scope = 0u64;
    if let Some(ref emap) = event_map {
        let flid_map = event_bridge::build_flid_map(doc.as_ref());
        let bridge =
            event_bridge::JsEventBridge::new(flid_map, emap, js_state.take(), url);
        top_scope = bridge.fetch_scope();
        if bridge.handler_count() > 0 || bridge.has_js_state() {
            doc.set_event_handler(Box::new(bridge));
        }
    }
    sync_iframes(doc.as_mut(), url, top_scope, 0);
    let parse_ms = t_parse.elapsed().as_millis();

    // Let linked stylesheets, webfonts and images arrive before layout.
    //
    // Each pass must `resolve`, not just `resolve_deferred_tasks`: only
    // `resolve` calls `handle_messages`, and a fetched stylesheet is not read
    // until its message is handled. Fonts are a SECOND round-trip — the
    // `@font-face` rules only exist once the CSS message is processed, and each
    // one then queues its own woff2 fetch. Draining `resolve_deferred_tasks`
    // alone left the CSS messages unread until after this loop, so the font
    // fetches were still in flight at paint time and every page was screenshotted
    // in fallback fonts. That silently invalidates any comparison against a real
    // browser, since substituted fonts change every metric and line break.
    //
    // Hence: keep going while the network is busy OR the document still knows it
    // is waiting on something.
    //
    // The whole thing runs in an OUTER loop because layout is what discovers
    // background images: a `background-image` URL is only requested once styles
    // resolve (`zipp-dom/src/layout/damage.rs`), which happens during the
    // resolve below, not during parsing. A page whose only images are
    // backgrounds therefore had an empty network queue here, exited the wait
    // immediately, and was painted before a single tile arrived — every
    // background image came out blank. Keep going until a full resolve leaves
    // the queue still empty.
    let t_net = std::time::Instant::now();
    loop {
        while (!net_provider.is_empty() || doc.as_ref().has_pending_critical_resources())
            && t_net.elapsed().as_secs() < 20
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
            doc.as_mut().resolve(0.0);
        }
        // One more drain so a font blob that landed after the last poll is
        // registered (which invalidates inline layout) before the final resolve.
        doc.as_mut().handle_messages();
        doc.as_mut().resolve(0.0);
        if t_net.elapsed().as_secs() >= 20
            || (net_provider.is_empty() && !doc.as_ref().has_pending_critical_resources())
        {
            break;
        }
    }
    let net_ms = t_net.elapsed().as_millis();

    let t_layout = std::time::Instant::now();
    // Resolve twice. The first pass builds the CSS animation sets (they are
    // created pending, stamped with this `now`); the second advances the clock
    // well past any plausible entrance animation so they land on their final
    // keyframe.
    //
    // Without it a screenshot captures frame zero, and the very common
    // `animation: fade-in .6s both` pattern renders as a blank page — with
    // `fill-mode: both` an element takes the 0% keyframe (`opacity: 0`) until
    // the animation actually runs. A real browser is a second past that by the
    // time anyone looks at it, so settling is the honest comparison point.
    doc.as_mut().resolve(0.0);
    doc.as_mut().resolve(ANIMATION_SETTLE_SECS);
    let layout_ms = t_layout.elapsed().as_millis();
    let t_settle = std::time::Instant::now();
    // Pump the live document loop so async mount effects, dynamic imports,
    // Web Workers (e.g. SoftN container/archive workers), JS-driven `<video>`,
    // and initial WebGL frames all settle before clicks or capture.
    {
        use zipp_dom::Document;
        let wait_secs: u64 = std::env::var("ZIPP_SHOT_WAIT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10);
        let t_w = std::time::Instant::now();
        let max_wait = std::time::Duration::from_secs(wait_secs);
        let mut quiet = 0u32;
        let mut anim_ticks = 0u32;
        while t_w.elapsed() < max_wait {
            let next_timer = doc.run_tasks();
            let anim = doc.animation_frame();
            let net_busy = doc.poll(None) || !net_provider.is_empty();
            if doc.as_ref().is_layout_stale() || doc.as_ref().needs_style_resolve() {
                doc.as_mut()
                    .resolve(ANIMATION_SETTLE_SECS + t_w.elapsed().as_secs_f64());
            }
            if worker::has_active() || net_busy || frame_bus::has_any_pending() {
                quiet = 0;
            } else if anim {
                // Allow finite rAF animations (e.g. 1.1s count-ups) to settle,
                // while capping continuous loops (WebGL) at ~1.5s.
                anim_ticks += 1;
                if anim_ticks >= 30 {
                    break;
                }
            } else if next_timer.is_some() {
                quiet += 1;
                if quiet >= 8 {
                    break;
                }
            } else {
                quiet += 1;
                if quiet >= 3 {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let final_t = ANIMATION_SETTLE_SECS + t_w.elapsed().as_secs_f64();
        for step in 0..3 {
            let _ = doc.run_tasks();
            let _ = doc.animation_frame();
            let _ = doc.poll(None);
            if doc.as_ref().is_layout_stale() || doc.as_ref().needs_style_resolve() {
                doc.as_mut().resolve(final_t + (step as f64 + 1.0) * 1.5);
            }
        }
    }
    // Wait briefly for any active `<video>` players (both static markup and
    // JS-created `blob:`/`data:` videos) to decode Frame 0 before painting.
    #[cfg(windows)]
    {
        let video_ids: Vec<usize> = doc
            .as_ref()
            .query_selector_all("video")
            .map(|s| s.into_iter().collect())
            .unwrap_or_default();
        if !video_ids.is_empty() {
            let vt = std::time::Instant::now();
            while vt.elapsed() < std::time::Duration::from_millis(2500) {
                let mut any_player = false;
                let mut all_have_frame_or_err = true;
                for &id in &video_ids {
                    if let Some(player) = doc.as_ref().media_player(id) {
                        any_player = true;
                        let st = player.status();
                        if player.frame().is_none() && !st.error {
                            all_have_frame_or_err = false;
                        }
                    }
                }
                if !any_player || all_have_frame_or_err {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            let _ = zipp_dom::Document::run_tasks(&mut doc);
            if doc.as_ref().is_layout_stale() || doc.as_ref().needs_style_resolve() {
                doc.as_mut().resolve(ANIMATION_SETTLE_SECS * 2.0);
            }
        }
    }
    let settle_ms = t_settle.elapsed().as_millis();

    // `ZIPP_RESIZE=w,h[;w,h...]` lays the page out at the requested size first,
    // then resizes the viewport through each size in turn, the way dragging the
    // window does, and screenshots at the last. A fresh load at a width and a
    // resize TO that width take different paths (the second restyles and
    // relayouts a live tree), and only the second is what a user resizing the
    // window sees.
    let (width, height) = {
        let (mut width, mut height) = (width, height);
        let sizes = std::env::var("ZIPP_RESIZE").unwrap_or_default();
        for (i, (w, h)) in sizes
            .split(';')
            .filter_map(|s| s.split_once(','))
            .filter_map(|(w, h)| Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?)))
            .enumerate()
        {
            crate::blog!("[RESIZE] {width}x{height} -> {w}x{h}");
            doc.as_mut().viewport_mut().window_size = (w, h);
            doc.as_mut().resolve(ANIMATION_SETTLE_SECS * (2 + 2 * i) as f64);
            doc.as_mut().resolve(ANIMATION_SETTLE_SECS * (3 + 2 * i) as f64);
            (width, height) = (w, h);
        }
        (width, height)
    };

    // `ZIPP_UICLICK=x,y` sends a real pointer down+up at those client
    // coordinates, so hit-testing, the event driver and the JS bridge all run —
    // the same path a mouse takes. `ZIPP_CLICK` bypasses all of that and only
    // proves the JS half, which is why it once reported success while clicking
    // in the window still did nothing.
    if let Ok(spec) = std::env::var("ZIPP_UICLICK") {
        // Semicolon-separated points, clicked in order: `x,y;x,y;...`. A single
        // point is the common case and behaves exactly as before. A SEQUENCE is
        // what you need to reproduce anything that depends on getting somewhere
        // first — following a link and then using a control on the page you
        // landed on cannot be expressed by repeating one coordinate.
        let points: Vec<(f32, f32)> = spec
            .split(';')
            .filter_map(|p| p.split_once(','))
            .filter_map(|(sx, sy)| {
                match (sx.trim().parse::<f32>(), sy.trim().parse::<f32>()) {
                    (Ok(x), Ok(y)) => Some((x, y)),
                    _ => None,
                }
            })
            .collect();
        if !points.is_empty() {
            {
                use zipp_dom::Document;
                use zipp_dom::traits_src::events::{
                    MouseEventButton, MouseEventButtons, PointerCoords, PointerDetails,
                    PointerEvent, PointerId, UiEvent,
                };
                let mk = |x: f32, y: f32| PointerEvent {
                    id: PointerId::Mouse,
                    is_primary: true,
                    coords: PointerCoords {
                        screen_x: x, screen_y: y,
                        client_x: x, client_y: y,
                        page_x: x, page_y: y,
                    },
                    button: MouseEventButton::Main,
                    buttons: MouseEventButtons::Primary,
                    mods: Default::default(),
                    details: PointerDetails::default(),
                    movement_x: 0.0,
                    movement_y: 0.0,
                };
                let clicks: u32 = std::env::var("ZIPP_UICLICK_N")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1);
                let total = clicks as usize * points.len();
                for i in 0..total {
                    let (x, y) = points[i % points.len()];
                    crate::blog!("[UICLICK] click {} at ({x}, {y})", i + 1);
                    doc.handle_ui_event(UiEvent::PointerMove(mk(x, y)));
                    doc.handle_ui_event(UiEvent::PointerDown(mk(x, y)));
                    doc.handle_ui_event(UiEvent::PointerUp(mk(x, y)));
                    // Settle layout between clicks so the next hit-test runs
                    // against the tree the previous click produced.
                    // Two resolves: the first creates the animations the
                    // re-render introduced, the second advances past them, so
                    // the next hit-test runs against settled geometry.
                    doc.as_mut().resolve(ANIMATION_SETTLE_SECS * (2 + i * 2) as f64);
                    doc.as_mut().resolve(ANIMATION_SETTLE_SECS * (3 + i * 2) as f64);
                }
                // Pump post-click async work (e.g. dynamic ESM imports, GLB/HDR
                // model loads, and WebGL animation frames) before painting.
                let t_click = std::time::Instant::now();
                let click_budget = std::time::Duration::from_secs(5);
                let mut frames_drawn = 0u32;
                while t_click.elapsed() < click_budget && frames_drawn < 12 {
                    let _ = doc.run_tasks();
                    let animating = doc.animation_frame();
                    let _ = doc.poll(None);
                    doc.as_mut().resolve(ANIMATION_SETTLE_SECS * (2 + total * 2) as f64);
                    if animating {
                        frames_drawn += 1;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
                // Advance PAST the settle time: nodes inserted by the click
                // start their entrance animations at "now", so resolving at the
                // same instant would capture them at opacity 0 and the page
                // would look blank for reasons that have nothing to do with the
                // click.
                // Two frames. The re-render builds BRAND NEW nodes, so their
                // entrance animations are created on the next resolve and
                // stamped with that moment — sampling at the same instant shows
                // every one of them at its 0% keyframe (opacity:0), i.e. a blank
                // page. The second resolve advances past their duration.
                // Past the LAST click's clock, not a fixed multiple: with N
                // clicks the loop above has already advanced to
                // SETTLE*(3+2(N-1)), so a hardcoded 4/8 lands mid-animation for
                // N>=3 and screenshots a half-faded page that looks like a
                // rendering bug.
                let after = ANIMATION_SETTLE_SECS * (2.0 * total as f64 + 2.0);
                // Several frames, spread out. Each re-render builds BRAND NEW
                // nodes whose entrance animations are created on the next
                // resolve and stamped with that moment, and the site staggers
                // them with per-item delays. One extra frame is not enough to
                // clear the longest delay, which is why a late screenshot
                // showed a blank hero and a missing nav item.
                for step in [0.0, 4.0, 12.0, 30.0] {
                    doc.as_mut().resolve(after + ANIMATION_SETTLE_SECS * step);
                }
                if let Some(state) = js_state.as_mut()
                    && let Ok(JsValue::String(after)) =
                        state.call_global("__getRenderedHTML", &[])
                    {
                        let _ = std::fs::write(format!("{out_path}.click.html"), &after);
                        crate::blog!("[UICLICK] wrote {out_path}.click.html");
                    }
            }
        }
    }

    // `ZIPP_SCROLL=<pixels>` scrolls the page before painting, so the scrolled
    // frame can be inspected without a window.
    if let Some(dy) = std::env::var("ZIPP_SCROLL").ok().and_then(|v| v.parse::<f64>().ok()) {
        use zipp_dom::Document;
        use zipp_dom::traits_src::events::{
            MouseEventButtons, PointerCoords, UiEvent, WheelDelta, WheelEvent,
        };
        // Move the pointer first: the wheel is delivered to the hovered node,
        // and without a prior move there is no hover target.
        {
            use zipp_dom::traits_src::events::{
                MouseEventButton, PointerDetails, PointerEvent, PointerId,
            };
            let c = PointerCoords {
                screen_x: (width / 2) as f32, screen_y: (height / 2) as f32,
                client_x: (width / 2) as f32, client_y: (height / 2) as f32,
                page_x: (width / 2) as f32, page_y: (height / 2) as f32,
            };
            doc.handle_ui_event(UiEvent::PointerMove(PointerEvent {
                id: PointerId::Mouse,
                is_primary: true,
                coords: c,
                button: MouseEventButton::Main,
                buttons: MouseEventButtons::empty(),
                mods: Default::default(),
                details: PointerDetails::default(),
                movement_x: 0.0,
                movement_y: 0.0,
            }));
        }
        doc.handle_ui_event(UiEvent::Wheel(WheelEvent {
            delta: WheelDelta::Pixels(0.0, -dy),
            coords: PointerCoords {
                screen_x: (width / 2) as f32, screen_y: (height / 2) as f32,
                client_x: (width / 2) as f32, client_y: (height / 2) as f32,
                page_x: (width / 2) as f32, page_y: (height / 2) as f32,
            },
            buttons: MouseEventButtons::empty(),
            mods: Default::default(),
        }));
        let _ = doc.run_tasks();
        doc.as_mut().resolve(ANIMATION_SETTLE_SECS * 2.0);
        doc.as_mut().resolve(ANIMATION_SETTLE_SECS * 6.0);
        let vs = doc.as_ref().viewport_scroll();
        crate::blog!("[SCROLL] requested {dy}px -> viewport_scroll.y={}", vs.y);
    }

    // `ZIPP_DEVTOOLS=elements|source|scripts|console|output` opens the Chrome-style
    // DevTools drawer before painting so headless screenshots can verify every tab.
    if let Ok(tab_name) = std::env::var("ZIPP_DEVTOOLS") {
        let tab = match tab_name.trim().to_ascii_lowercase().as_str() {
            "elements" | "inspect" => devtools::Tab::Elements,
            "source" => devtools::Tab::Source,
            "scripts" => devtools::Tab::Scripts,
            "output" | "log" | "logs" => devtools::Tab::Output,
            _ => devtools::Tab::Console,
        };
        if let Ok(src_mode) = std::env::var("ZIPP_DEVTOOLS_SOURCE")
            && src_mode.eq_ignore_ascii_case("rendered")
        {
            devtools::set_source_mode(devtools::SourceMode::Rendered);
        }
        if let Ok(sel) = std::env::var("ZIPP_DEVTOOLS_INSPECT")
            && let Ok(Some(node_id)) = doc.as_ref().query_selector(sel.trim())
        {
            devtools::inspect_node(doc.as_ref(), node_id);
        }
        devtools::set_tab(tab);
        let token = chrome_token();
        if let Ok(Some(style)) = doc.as_ref().query_selector("#__zipp_chrome_css") {
            doc.as_mut().mutate().set_inner_html(
                style,
                &chrome_css(console::is_open(), is_mobile_view()),
            );
        }
        if let Ok(Some(hdr)) = doc.as_ref().query_selector("#__zipp_dt_header") {
            doc.as_mut()
                .mutate()
                .set_inner_html(hdr, &devtools::header_html(token, false));
        }
        if let Ok(Some(body)) = doc.as_ref().query_selector("#__zipp_console_lines") {
            let html = devtools::body_html(Some(doc.as_ref()));
            doc.as_mut().mutate().set_inner_html(body, &html);
        }
        doc.as_mut().resolve(ANIMATION_SETTLE_SECS * 2.0);
    }

    // `ZIPP_DUMP_TREE=1` prints the resolved Taffy layout tree — the fastest way
    // to tell a cascade problem (wrong computed style) from a layout problem
    // (right style, wrong box).
    if std::env::var_os("ZIPP_DUMP_TREE").is_some() {
        doc.as_ref().print_taffy_tree();
        if let Ok(iframes) = doc.as_ref().query_selector_all("iframe") {
            for id in iframes {
                if let Some(sub) = doc.as_ref().get_node(id).and_then(|n| n.subdoc()) {
                    eprintln!("=== SUBDOCUMENT (iframe NodeId({id})) ===");
                    sub.inner().print_taffy_tree();
                }
            }
        }
    }

    let t_paint = std::time::Instant::now();
    let mut painter = zipp_renderer::tinyskia::TinySkiaPainter::new(width, height);
    zipp_renderer::paint_scene(&mut painter, doc.as_ref(), 1.0, width, height, 0, 0);
    let paint_ms = t_paint.elapsed().as_millis();

    crate::blog!(
        "[PERF] Render: parse={parse_ms}ms net-wait={net_ms}ms layout={layout_ms}ms settle={settle_ms}ms paint={paint_ms}ms"
    );

    worker::terminate_page(shot_page);

    match painter.pixmap.save_png(out_path) {
        Ok(()) => {
            crate::blog!("[SHOT] wrote {out_path}");
            true
        }
        Err(e) => {
            crate::blog!("[SHOT] failed to write {out_path}: {e}");
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Zipp JS execution
// ---------------------------------------------------------------------------

/// Run JavaScript through the Zipp VM with DOM shim.
///
/// Returns `Some((html_string, event_map_json, script_state))` on success.
/// The second element is a JSON string mapping JS node IDs to their event
/// types (e.g. `{"42":["click"]}`), extracted from the `__eventHandlers`
/// registry that the dom shim populates during `addEventListener` calls.
/// The third element is the live `ScriptState` so that event handlers can
/// be called later without re-compiling the script.
///
/// Phase 2 of the Live DOM Bridge: the ScriptState is kept alive on the
/// main thread so that click (etc.) events can invoke actual JS handlers
/// via `eval_in_context`.
fn run_zipp_js(
    html: &str,
    page_url: &str,
    viewport: (u32, u32),
) -> Option<(String, String, ScriptState)> {
    run_zipp_js_with_scope(html, page_url, viewport, None)
}

fn run_zipp_js_with_scope(
    html: &str,
    page_url: &str,
    viewport: (u32, u32),
    preallocated_scope: Option<u64>,
) -> Option<(String, String, ScriptState)> {
    run_zipp_js_with_scope_and_origin(html, page_url, page_url, viewport, preallocated_scope)
}

fn run_zipp_js_with_scope_and_origin(
    html: &str,
    base_url_for_scripts: &str,
    origin_url: &str,
    viewport: (u32, u32),
    preallocated_scope: Option<u64>,
) -> Option<(String, String, ScriptState)> {
    // Grow the stack here rather than at each call site. JS recursion itself is
    // safe — zipp-vm keeps JS frames in an explicit Vec, not the native stack —
    // but PARSING and COMPILING a bundle is recursive over the AST on the native
    // stack, and a real page's minified bundle nests deeply enough to blow a
    // default thread stack. The prerender worker used to skip this and crashed
    // the process a few pages in.
    stacker::maybe_grow(64 * 1024 * 1024, 64 * 1024 * 1024, || {
        run_zipp_js_inner(html, base_url_for_scripts, origin_url, viewport, preallocated_scope)
    })
}

/// Find the closing `>` of an HTML opening tag starting at `abs`, ignoring `>`
/// inside single- or double-quoted attribute values.
fn find_html_tag_end(html: &str, abs: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = abs;
    let mut quote: u8 = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// WHATWG Infra §4.6 JavaScript MIME type essence match (after stripping `;params`).
fn is_js_mime_type(ty: &str) -> bool {
    let essence = ty.split(';').next().unwrap_or("").trim();
    essence.is_empty()
        || matches!(
            essence,
            "text/javascript"
                | "application/javascript"
                | "application/ecmascript"
                | "application/x-ecmascript"
                | "application/x-javascript"
                | "text/ecmascript"
                | "text/javascript1.0"
                | "text/javascript1.1"
                | "text/javascript1.2"
                | "text/javascript1.3"
                | "text/javascript1.4"
                | "text/javascript1.5"
                | "text/jscript"
                | "text/livescript"
                | "text/x-ecmascript"
                | "text/x-javascript"
        )
}

enum ScriptSlot {
    External { url: String, defer: bool, dom_idx: usize },
    Inline { url: String, code: String, dom_idx: usize },
}

struct ScriptPlan {
    base_url: String,
    script_slots: Vec<ScriptSlot>,
    module_entries: Vec<String>,
    module_preloads: Vec<String>,
    inline_modules: HashMap<String, String>,
    import_map: esm::ImportMap,
    importmap_records: Vec<(String, String)>,
}

fn extract_script_plan(html: &str, page_url: &str) -> Option<ScriptPlan> {
    let base_url = extract_base_url(html, page_url);
    let mut script_slots: Vec<ScriptSlot> = Vec::new();
    let mut module_entries: Vec<String> = Vec::new();
    let mut module_preloads: Vec<String> = Vec::new();
    let mut inline_modules: HashMap<String, String> = HashMap::new();
    let mut import_map = esm::ImportMap::default();
    let mut importmap_records: Vec<(String, String)> = Vec::new();
    let lower_html = html.to_ascii_lowercase();
    let bytes = lower_html.as_bytes();
    let mut pos = 0;
    let mut script_dom_counter: usize = 0;
    // Track nesting inside `<template>` so inert scripts inside templates are never executed.
    let mut template_depth: usize = 0;

    while pos < bytes.len() {
        let Some(lt_rel) = lower_html[pos..].find('<') else {
            break;
        };
        let abs = pos + lt_rel;
        if bytes[abs..].starts_with(b"<!--") {
            pos = match lower_html[abs + 4..].find("-->") {
                Some(end_rel) => abs + 4 + end_rel + 3,
                None => break,
            };
            continue;
        }
        if bytes[abs..].starts_with(b"</template")
            && matches!(bytes.get(abs + 10), Some(b'>' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            template_depth = template_depth.saturating_sub(1);
            pos = find_html_tag_end(html, abs).unwrap_or(bytes.len());
            continue;
        }
        if bytes[abs..].starts_with(b"<template")
            && matches!(bytes.get(abs + 9), Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/'))
        {
            template_depth += 1;
            pos = find_html_tag_end(html, abs).unwrap_or(bytes.len());
            continue;
        }
        if template_depth > 0 {
            pos = abs + 1;
            continue;
        }
        let mut skipped_raw = false;
        for &(open, close) in &[
            ("<textarea", "</textarea"),
            ("<noscript", "</noscript"),
            ("<style", "</style"),
            ("<title", "</title"),
            ("<xmp", "</xmp"),
        ] {
            if lower_html[abs..].starts_with(open)
                && matches!(
                    bytes.get(abs + open.len()),
                    Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')
                )
            {
                let Some(tag_end) = find_html_tag_end(html, abs) else {
                    pos = bytes.len();
                    skipped_raw = true;
                    break;
                };
                pos = match lower_html[tag_end..].find(close) {
                    Some(end_rel) => find_html_tag_end(html, tag_end + end_rel).unwrap_or(bytes.len()),
                    None => bytes.len(),
                };
                skipped_raw = true;
                break;
            }
        }
        if skipped_raw {
            continue;
        }

        if bytes[abs..].starts_with(b"<link")
            && matches!(bytes.get(abs + 5), Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'))
        {
            let Some(tag_end) = find_html_tag_end(html, abs) else {
                break;
            };
            let tag = &html[abs..tag_end];
            if let Some(rel) = attr(tag, "rel")
                && rel
                    .split_ascii_whitespace()
                    .any(|t| t.eq_ignore_ascii_case("modulepreload"))
                && let Some(href) = attr(tag, "href")
            {
                let full = resolve(&base_url, href.trim());
                if !full.is_empty() && !module_preloads.contains(&full) {
                    module_preloads.push(full);
                }
            }
            pos = tag_end;
            continue;
        }

        if bytes[abs..].starts_with(b"<script")
            && matches!(bytes.get(abs + 7), Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'))
        {
            let Some(tag_end) = find_html_tag_end(html, abs) else {
                break;
            };
            let tag = &html[abs..tag_end];
            let dom_idx = script_dom_counter;
            script_dom_counter += 1;

            let (body_slice, next_pos) = match lower_html[tag_end..].find("</script") {
                Some(close_rel) => {
                    let close_abs = tag_end + close_rel;
                    let after_close = find_html_tag_end(html, close_abs).unwrap_or(bytes.len());
                    (&html[tag_end..close_abs], after_close)
                }
                None => (&html[tag_end..], bytes.len()),
            };

            let ty_raw = attr(tag, "type").unwrap_or_default();
            let ty_lower = ty_raw.trim().to_ascii_lowercase();
            let ty_essence = ty_lower.split(';').next().unwrap_or("").trim();
            let is_nomodule = attr(tag, "nomodule").is_some();
            let is_module = !is_nomodule && ty_essence == "module";
            let is_js = !is_nomodule && (is_module || is_js_mime_type(&ty_lower));
            let is_defer = attr(tag, "defer").is_some() && attr(tag, "async").is_none();

            if let Some(src) = attr(tag, "src") {
                let full = resolve(&base_url, src.trim());
                if is_module {
                    module_entries.push(full);
                } else if is_js {
                    script_slots.push(ScriptSlot::External {
                        url: full,
                        defer: is_defer,
                        dom_idx,
                    });
                }
            } else if ty_essence == "importmap" {
                import_map.add(body_slice, &base_url, &resolve);
                importmap_records.push((format!("{page_url}#importmap{abs}"), body_slice.to_string()));
            } else if is_js && !body_slice.trim().is_empty() {
                if is_module {
                    let url = format!("{base_url}#inline-module-{}", inline_modules.len());
                    inline_modules.insert(url.clone(), body_slice.to_string());
                    module_entries.push(url);
                } else {
                    let inline_url = format!("{page_url}#inline{abs}");
                    script_slots.push(ScriptSlot::Inline {
                        url: inline_url,
                        code: body_slice.to_string(),
                        dom_idx,
                    });
                }
            }
            pos = next_pos;
            continue;
        }

        pos = abs + 1;
    }
    if script_slots.is_empty() && module_entries.is_empty() {
        return None;
    }
    Some(ScriptPlan {
        base_url,
        script_slots,
        module_entries,
        module_preloads,
        inline_modules,
        import_map,
        importmap_records,
    })
}

thread_local! {
    /// Per-page boot config read once by `dom_shim.js` via `__zippHostCall("page_init")`
    /// during `run_init()`, allowing `BASE_SHIM` to be precompiled once into ZBC bytecode.
    static PAGE_INIT_JSON: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

struct PageInitGuard {
    prev: String,
}

impl PageInitGuard {
    fn enter(json: &str) -> Self {
        let prev = PAGE_INIT_JSON.with(|p| std::mem::replace(&mut *p.borrow_mut(), json.to_string()));
        Self { prev }
    }
}

impl Drop for PageInitGuard {
    fn drop(&mut self) {
        PAGE_INIT_JSON.with(|p| *p.borrow_mut() = std::mem::take(&mut self.prev));
    }
}

fn fnv1a_64_pair(a: &[u8], b: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &byte in a.iter().chain(std::iter::once(&0xff)).chain(b.iter()) {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Decode a cached binary ZBC `Program` from disk (keyed by `ZIPP_VM_VERSION` +
/// source hash) or compile `source` to ZBC once and persist it for instant cold
/// starts on future launches.
pub(crate) fn load_or_compile_zbc_program(
    kind: &str,
    source: &str,
) -> Result<zipp_vm::bytecode_ir::bytecode::Program, String> {
    let ver = env!("ZIPP_VM_VERSION");
    let hash = fnv1a_64_pair(ver.as_bytes(), source.as_bytes());
    let cache_path = zipp_shell::profile::dir().map(|dir| {
        dir.join("shim_cache")
            .join(format!("{kind}_{ver}_{hash:016x}.zbc"))
    });
    if let Some(ref path) = cache_path
        && let Ok(bytes) = std::fs::read(path)
        && let Ok(prog) = zipp_vm::bytecode_ir::codec::decode(&bytes, None)
    {
        return Ok(prog);
    }
    let zbc = zipp_vm::zbc::encode_js_source(source, false)?;
    if let Some(ref path) = cache_path
        && let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        let tmp = path.with_extension("zbc.tmp");
        if std::fs::write(&tmp, &zbc).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
    zipp_vm::bytecode_ir::codec::decode(&zbc, None)
}

fn base_shim_source() -> &'static str {
    static BASE_SHIM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BASE_SHIM.get_or_init(|| {
        let dom_shim = platform_shim_desktop(&format!(
            "{}\n{}",
            include_str!("console_shim.js"),
            include_str!("dom_shim.js")
        ));
        let boot_trailer = r#"
if (typeof __zippBoot === "object" && __zippBoot) {
  if (__zippBoot.zipp && typeof __zippDefNavLazy === "function") __zippDefNavLazy("zipp", "zipp", []);
  if (__zippBoot.ua && typeof __zippSetUserAgent === "function") __zippSetUserAgent(__zippBoot.ua, __zippBoot.plat || "", __zippBoot.vendor || "");
  if (__zippBoot.mobile && typeof __zippSetMobileMode === "function") __zippSetMobileMode(true);
  if ((__zippBoot.hasParent || __zippBoot.referrer) && typeof __zippSetFrameContext === "function") __zippSetFrameContext(!!__zippBoot.hasParent, !!__zippBoot.parentIsTop, __zippBoot.referrer || "");
}
"#;
        let combined = format!(
            "{HOST_PRELUDE_JS}\n{dom_shim}\n{LAZY_OPTIONAL_SHIMS_JS}\n{}\n{boot_trailer}",
            include_str!("canvas_core_shim.js"),
        );
        let neutralized = replace_placeholders(
            &combined,
            &[
                ("__PAGE_URL__", "about:blank"),
                ("__PAGE_TITLE__", ""),
                ("__VIEWPORT_W__", "1280"),
                ("__VIEWPORT_H__", "800"),
                ("__PREFERS_DARK__", "false"),
            ],
        );
        strip_js_shim(&neutralized)
    })
}

fn cached_dom_shim_program() -> Result<&'static zipp_vm::bytecode_ir::bytecode::Program, String> {
    static PROG: std::sync::OnceLock<Result<zipp_vm::bytecode_ir::bytecode::Program, String>> =
        std::sync::OnceLock::new();
    match PROG.get_or_init(|| {
        let t0 = std::time::Instant::now();
        let res = js_sandbox::guarded_compile("dom_shim_zbc", || {
            load_or_compile_zbc_program("dom_shim", base_shim_source())
        });
        if res.is_ok() {
            crate::blog!(
                "[PERF] Precompiled DOM shim bytecode ready in {}ms",
                t0.elapsed().as_millis()
            );
        }
        res
    }) {
        Ok(p) => Ok(p),
        Err(e) => Err(e.clone()),
    }
}

fn warm_shim_cache_in_background() {
    let _ = std::thread::Builder::new()
        .name("zipp-shim-warmup".into())
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let _ = cached_dom_shim_program();
        });
}

fn build_page_init_json(html: &str, page_url: &str, viewport: (u32, u32)) -> String {
    let active_ua = active_user_agent();
    let (ua, plat, vendor) = if active_ua != USER_AGENT {
        let (p, v) = settings::navigator_metadata(&active_ua);
        (Some(active_ua), p, v)
    } else {
        (None, "", "")
    };
    let rel = frame_bus::frame_relation(async_fetch::current_scope());
    serde_json::json!({
        "url": page_url,
        "title": page_title(html),
        "vw": viewport.0,
        "vh": viewport.1,
        "dark": system_prefers_dark(),
        "zipp": system::allowed(),
        "ua": ua,
        "plat": plat,
        "vendor": vendor,
        "mobile": is_mobile_view(),
        "hasParent": rel.has_parent,
        "parentIsTop": rel.parent_is_top,
        "referrer": rel.referrer,
    })
    .to_string()
}

fn boot_dom_shim_state() -> Result<(ScriptState, u128), String> {
    let t0 = std::time::Instant::now();
    let prog = cached_dom_shim_program()?;
    let st = js_sandbox::guarded_compile("dom_shim_boot", || {
        ScriptState::from_validated_program(prog.clone())
    })?;
    Ok((st, t0.elapsed().as_millis()))
}

type PreparedClassic = (
    Vec<(devtools::ScriptKind, String, String, Option<String>)>,
    Vec<(String, String, bool, usize)>,
);

fn fetch_and_prepare_classic_scripts(
    slots_ref: &[ScriptSlot],
    page_url: &str,
    fetch_scope: u64,
    js_from_ref: &Option<String>,
    js_to_ref: &Option<String>,
) -> PreparedClassic {
    let router_helpers = include_str!("router_helpers.js");
    let ext_indices: Vec<usize> = slots_ref
        .iter()
        .enumerate()
        .filter_map(|(i, s)| matches!(s, ScriptSlot::External { .. }).then_some(i))
        .collect();
    let mut fetched_ext: HashMap<usize, Result<String, String>> = HashMap::new();
    if ext_indices.len() == 1 {
        let idx = ext_indices[0];
        if let ScriptSlot::External { url, .. } = &slots_ref[idx] {
            let _pg = ThreadPageGuard::enter(page_url);
            let _fg = async_fetch::ScopeGuard::enter(fetch_scope);
            fetched_ext.insert(idx, fetch(url));
        }
    } else if ext_indices.len() > 1 {
        let workers = ext_indices.len().min(8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results: Vec<Mutex<Option<Result<String, String>>>> =
            (0..ext_indices.len()).map(|_| Mutex::new(None)).collect();
        std::thread::scope(|inner| {
            for _ in 0..workers {
                inner.spawn(|| {
                    let _pg = ThreadPageGuard::enter(page_url);
                    let _fg = async_fetch::ScopeGuard::enter(fetch_scope);
                    loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if k >= ext_indices.len() {
                            break;
                        }
                        let idx = ext_indices[k];
                        if let ScriptSlot::External { url, .. } = &slots_ref[idx] {
                            let r = fetch(url);
                            *results[k].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                        }
                    }
                });
            }
        });
        for (idx, slot) in ext_indices.into_iter().zip(results) {
            let r = slot
                .into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .unwrap_or_else(|| Err("script fetch did not complete".into()));
            fetched_ext.insert(idx, r);
        }
    }

    let mut records: Vec<(devtools::ScriptKind, String, String, Option<String>)> =
        Vec::with_capacity(slots_ref.len());
    let mut raw_scripts: Vec<(String, String, bool, usize)> =
        Vec::with_capacity(slots_ref.len());
    let mut total_bytes = 0usize;
    for (i, slot) in slots_ref.iter().enumerate() {
        let (kind, script_url, source, is_defer, dom_idx) = match slot {
            ScriptSlot::External { url, defer, dom_idx } => match fetched_ext.remove(&i) {
                Some(Ok(src)) => (devtools::ScriptKind::Classic, url.clone(), src, *defer, *dom_idx),
                Some(Err(err)) => {
                    records.push((
                        devtools::ScriptKind::Classic,
                        url.clone(),
                        String::new(),
                        Some(err),
                    ));
                    continue;
                }
                None => continue,
            },
            ScriptSlot::Inline { url, code, dom_idx } => {
                (devtools::ScriptKind::Inline, url.clone(), code.clone(), false, *dom_idx)
            }
        };
        records.push((kind, script_url.clone(), source.clone(), None));
        let patched = if source.contains("function v(e,t,n,r){let a=D(")
            || source.contains("let i=null;for(let l=0;null==i&&l<o.length;++l){let e=R(a);i=T(o[l],e,r)}")
        {
            source
                .replace(
                    "function v(e,t,n,r){let a=D(",
                    &format!("function v(e,t,n,r){{{router_helpers}let a=__RD("),
                )
                .replace(
                    "let i=null;for(let l=0;null==i&&l<o.length;++l){let e=R(a);i=T(o[l],e,r)}",
                    "var i=null;for(var __ml=0;null==i&&__ml<o.length;++__ml){var __me=__RR(a);i=__RT(o[__ml],__me,r)}",
                )
        } else {
            source
        };
        let patched = match (js_from_ref, js_to_ref) {
            (Some(from), Some(to)) if patched.contains(from.as_str()) => {
                crate::blog!("[JS] substituted {} bytes of page source", from.len());
                patched.replace(from.as_str(), to.as_str())
            }
            _ => patched,
        };
        total_bytes += patched.len();
        raw_scripts.push((script_url, patched, is_defer, dom_idx));
    }

    // Parallelize `oxc` AST pre-compilation across classic scripts when multiple
    // non-trivial bundles are present, preserving exact document execution order.
    let prepared_scripts: Vec<(String, String, bool, usize)> =
        if raw_scripts.len() >= 2 && total_bytes >= 8192 {
            let max_threads = std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .min(raw_scripts.len())
                .min(8);
            let next_idx = std::sync::atomic::AtomicUsize::new(0);
            type PreparedScriptItem = (String, String, bool, usize);
            let slots: Vec<Mutex<Option<PreparedScriptItem>>> =
                raw_scripts.into_iter().map(|p| Mutex::new(Some(p))).collect();
            let slots_ref = &slots;
            std::thread::scope(|s| {
                for _ in 0..max_threads {
                    s.spawn(|| loop {
                        let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= slots_ref.len() {
                            break;
                        }
                        let taken = slots_ref[i]
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take();
                        if let Some((script_url, patched, is_defer, dom_idx)) = taken {
                            let prepared = js_opt::prepare_script_owned(patched);
                            *slots_ref[i].lock().unwrap_or_else(|e| e.into_inner()) =
                                Some((script_url, prepared, is_defer, dom_idx));
                        }
                    });
                }
            });
            slots
                .into_iter()
                .filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
                .collect()
        } else {
            raw_scripts
                .into_iter()
                .map(|(script_url, patched, is_defer, dom_idx)| {
                    (script_url, js_opt::prepare_script_owned(patched), is_defer, dom_idx)
                })
                .collect()
        };
    (records, prepared_scripts)
}

fn prepare_esm_module_defs(raw_defs: Vec<(String, String)>) -> Vec<(String, String)> {
    if raw_defs.len() >= 2 {
        let max_threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .min(raw_defs.len())
            .min(8);
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<(String, String)>>> =
            raw_defs.into_iter().map(|p| Mutex::new(Some(p))).collect();
        let slots_ref = &slots;
        std::thread::scope(|s| {
            for _ in 0..max_threads {
                s.spawn(|| {
                    loop {
                        let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= slots_ref.len() {
                            break;
                        }
                        let taken = slots_ref[i]
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take();
                        if let Some((u, def)) = taken {
                            let prep = js_opt::prepare_script_owned(def);
                            *slots_ref[i].lock().unwrap_or_else(|e| e.into_inner()) = Some((u, prep));
                        }
                    }
                });
            }
        });
        slots
            .into_iter()
            .filter_map(|m| m.into_inner().ok().flatten())
            .collect()
    } else {
        raw_defs
            .into_iter()
            .map(|(u, def)| (u, js_opt::prepare_script_owned(def)))
            .collect()
    }
}

/// Prepare all page scripts, ES modules, AST rewrites, and DOM seed JSON completely
/// off the UI thread so progressive navigation never blocks the window event loop.
fn prepare_page_scripts(
    html: &str,
    page_url: &str,
    viewport: (u32, u32),
    fetch_scope: u64,
    tab_id: u64,
    nav_gen: u64,
) -> Option<PreparedPageScripts> {
    prepare_page_scripts_with_origin(html, page_url, page_url, viewport, fetch_scope, tab_id, nav_gen)
}

fn prepare_page_scripts_with_origin(
    html: &str,
    script_base_url: &str,
    origin_url: &str,
    viewport: (u32, u32),
    fetch_scope: u64,
    tab_id: u64,
    nav_gen: u64,
) -> Option<PreparedPageScripts> {
    stacker::maybe_grow(64 * 1024 * 1024, 64 * 1024 * 1024, || {
        let _page_guard = ThreadPageGuard::enter(origin_url);
        let _fetch_guard = async_fetch::ScopeGuard::enter(fetch_scope);
        let plan = extract_script_plan(html, script_base_url)?;
        if nav_gen != 0 && !tabs::is_active_nav_gen(tab_id, nav_gen) {
            return None;
        }
        let page_init_json = build_page_init_json(html, origin_url, viewport);
        // Ensure the precompiled DOM shim Program is warm off the UI thread while
        // page scripts fetch over the network.
        let _ = cached_dom_shim_program();
        let js_from = std::env::var("ZIPP_JS_FROM").ok();
        let js_to = std::env::var("ZIPP_JS_TO").ok();

        let (seed_json, classic_out, esm_out) = std::thread::scope(|scope| {
            let classic_handle = if plan.script_slots.is_empty() {
                None
            } else {
                let slots_ref = &plan.script_slots;
                let js_from_ref = &js_from;
                let js_to_ref = &js_to;
                Some(scope.spawn(move || {
                    fetch_and_prepare_classic_scripts(
                        slots_ref,
                        origin_url,
                        fetch_scope,
                        js_from_ref,
                        js_to_ref,
                    )
                }))
            };
            let esm_handle = if plan.module_entries.is_empty() {
                None
            } else {
                let entries_ref = &plan.module_entries;
                let preloads_ref = &plan.module_preloads;
                let inline_ref = &plan.inline_modules;
                let import_map_ref = &plan.import_map;
                Some(scope.spawn(move || {
                    let t_link = std::time::Instant::now();
                    let fetch_module = |url: &str| match inline_ref.get(url) {
                        Some(code) => Ok((code.clone(), url.to_string())),
                        None => {
                            let _pg = ThreadPageGuard::enter(origin_url);
                            let _fg = async_fetch::ScopeGuard::enter(fetch_scope);
                            fetch_module_with_final_url(url)
                        }
                    };
                    let resolve_module = |base: &str, spec: &str| {
                        import_map_ref.resolve_specifier(base, spec, &resolve)
                    };
                    let linked = esm::link_graph_lazy_with_preloads(
                        entries_ref,
                        preloads_ref,
                        import_map_ref.fingerprint(),
                        &fetch_module,
                        &resolve_module,
                    );
                    let link_ms = t_link.elapsed().as_millis();
                    (linked, link_ms)
                }))
            };

            let seed_json = seed::body_json(html).unwrap_or_default();
            let classic_out = classic_handle.and_then(|h| h.join().ok());
            let esm_out = esm_handle.and_then(|h| h.join().ok());
            (seed_json, classic_out, esm_out)
        });

        if nav_gen != 0 && !tabs::is_active_nav_gen(tab_id, nav_gen) {
            return None;
        }

        let (mut classic_records, prepared_scripts) = classic_out.unwrap_or_default();
        for (im_url, im_src) in plan.importmap_records {
            classic_records.insert(0, (devtools::ScriptKind::ImportMap, im_url, im_src, None));
        }

        let mut esm_loaded_modules = Vec::new();
        let mut esm_failures = Vec::new();
        let mut esm_runtime_preamble = None;
        let mut esm_module_defs = Vec::new();
        let mut esm_entry_runs = Vec::new();
        let mut esm_module_count = 0usize;
        let esm_entry_count = plan.module_entries.len();
        let mut esm_link_ms = 0u128;

        if let Some((linked, link_ms)) = esm_out {
            esm_module_count = linked.module_count;
            esm_link_ms = link_ms;
            if let Ok(path) = std::env::var("ZIPP_DUMP_LINKED") {
                let _ = std::fs::write(&path, linked.combined_source());
                crate::blog!("[ESM] wrote linked graph to {path}");
            }
            esm_loaded_modules = linked.loaded_modules;
            esm_failures = linked.failures;
            let mut preamble = String::with_capacity(esm::MODULE_RUNTIME_JS.len() + 256);
            if std::env::var_os("ZIPP_DEBUG_ESM").is_some() {
                preamble.push_str("\nvar __zippEsmDebug=true;\n");
            }
            preamble.push_str(&format!("\nvar __zippImportMap = {};\n", plan.import_map.to_js()));
            preamble.push_str(esm::MODULE_RUNTIME_JS);
            esm_module_defs = prepare_esm_module_defs(linked.module_defs);
            esm_runtime_preamble = Some(preamble);
            esm_entry_runs = linked.entry_runs;
        }

        Some(PreparedPageScripts {
            tab_id,
            nav_gen,
            seed_json,
            import_map: plan.import_map,
            page_init_json,
            classic_records,
            prepared_scripts,
            esm_loaded_modules,
            esm_failures,
            esm_runtime_preamble,
            esm_module_defs,
            esm_entry_runs,
            esm_module_count,
            esm_entry_count,
            esm_link_ms,
        })
    })
}

/// Compile and initialize the DOM shim on the UI thread from background-prepared
/// scripts, recording scripts in DevTools and setting `SEED` + `IMPORT_MAP`.
pub(crate) fn init_script_state_from_prepared(
    prep: &PreparedPageScripts,
) -> Result<(ScriptState, u128), String> {
    stacker::maybe_grow(64 * 1024 * 1024, 64 * 1024 * 1024, || {
        IMPORT_MAP.with(|m| *m.borrow_mut() = prep.import_map.clone());
        SEED.with(|s| *s.borrow_mut() = prep.seed_json.clone());
        for (kind, url, src, err) in &prep.classic_records {
            devtools::record_script(*kind, url, src.clone(), err.clone());
        }
        if prep.esm_runtime_preamble.is_some() {
            crate::blog!(
                "[ESM] Linked {} modules from {} entr{} in {}ms (lazy dynamic imports)",
                prep.esm_module_count,
                prep.esm_entry_count,
                if prep.esm_entry_count == 1 { "y" } else { "ies" },
                prep.esm_link_ms,
            );
            for (mod_url, mod_src) in &prep.esm_loaded_modules {
                let kind = if mod_url.contains("#inline-module-") {
                    devtools::ScriptKind::Inline
                } else {
                    devtools::ScriptKind::Module
                };
                devtools::record_script(kind, mod_url, mod_src.clone(), None);
            }
            for (url, err) in &prep.esm_failures {
                crate::blog!("[ESM] FAILED {url}: {err}");
                console::push(console::Level::Error, format!("module {url} failed to load: {err}"));
                devtools::record_script(devtools::ScriptKind::Module, url, String::new(), Some(err.clone()));
            }
        }
        let esm_source_len: usize = prep
            .esm_runtime_preamble
            .as_ref()
            .map_or(0, |p| p.len())
            + prep.esm_module_defs.iter().map(|(_, d)| d.len()).sum::<usize>();
        let total_bytes: usize = base_shim_source().len()
            + prep.prepared_scripts.iter().map(|(_, s, _, _)| s.len()).sum::<usize>()
            + esm_source_len;
        crate::blog!(
            "[JS] Compiling {} bytes ({} script{}, {})...",
            total_bytes,
            prep.prepared_scripts.len(),
            if prep.prepared_scripts.len() == 1 { "" } else { "s" },
            if prep.esm_runtime_preamble.is_some() { "+esm" } else { "classic" }
        );
        let _init_guard = PageInitGuard::enter(&prep.page_init_json);
        let (mut s, compile_ms) = boot_dom_shim_state()?;
        let mut sandbox = js_sandbox::SandboxContext::new(
            async_fetch::current_scope(),
            is_subdocument(),
        );
        let init_budget = js_sandbox::SliceBudget::init();
        sandbox.attach(&mut s, init_budget.max_steps);
        s.set_host_call_ctx(Box::new(browser_host_call_ctx));
        match sandbox.run_slice(&mut s, init_budget, |vm| vm.run_init()) {
            js_sandbox::SliceOutcome::Ok(res) => {
                res?;
            }
            js_sandbox::SliceOutcome::TimedOut { reason, .. } => {
                return Err(format!("SandboxError: shim init timed out ({reason})"));
            }
            js_sandbox::SliceOutcome::Panicked | js_sandbox::SliceOutcome::Quarantined => {
                return Err("SandboxError: shim init quarantined".into());
            }
        }
        if s.set_promise_rejection_hook("__zippOnPromiseRejection").is_err() {
            s.set_unhandled_rejection_sink(Box::new(|reason| {
                crate::blog!("[JS] Uncaught (in promise) {reason}");
                console::push(console::Level::Error, format!("Uncaught (in promise) {reason}"));
            }));
        } else if std::env::var_os("ZIPP_LOG_ALL_REJECTIONS").is_some() {
            let _ = s.run_script("__zippLogAllRejections = true;");
        }
        Ok((s, compile_ms))
    })
}

pub(crate) fn run_one_page_script(state: &mut ScriptState, label: &str, code: &str) {
    let mut sandbox = js_sandbox::SandboxContext::new(
        async_fetch::current_scope(),
        is_subdocument(),
    );
    if sandbox.is_quarantined() {
        return;
    }
    stacker::maybe_grow(64 * 1024 * 1024, 64 * 1024 * 1024, || {
        let budget = js_sandbox::SliceBudget::init();
        let res = sandbox.run_slice(state, budget, |vm| {
            let r = vm.run_script(code);
            vm.run_microtasks();
            r
        });
        match res {
            js_sandbox::SliceOutcome::Ok(Ok(_)) => {}
            js_sandbox::SliceOutcome::Ok(Err(e)) if js_opt::is_register_limit_error(&e) => {
                crate::blog!("[JS] {label}: hit 32768-register limit, retrying with aggressive AST split...");
                let agg = js_sandbox::guarded_compile(label, || Ok(js_opt::prepare_script_aggressive(code)))
                    .unwrap_or_default();
                if !agg.is_empty()
                    && let js_sandbox::SliceOutcome::Ok(Err(e2)) =
                        sandbox.run_slice(state, budget, |vm| {
                            let r = vm.run_script(&agg);
                            vm.run_microtasks();
                            r
                        })
                {
                    crate::blog!("[JS] Script error ({label}): {e2}");
                    console::push(console::Level::Error, e2);
                }
            }
            js_sandbox::SliceOutcome::Ok(Err(e)) => {
                let line = e
                    .split("<anonymous>:")
                    .nth(1)
                    .and_then(|at| at.split(':').next()?.trim().parse::<usize>().ok())
                    .and_then(|n| code.lines().nth(n.saturating_sub(1)))
                    .map(|l| l.chars().take(240).collect::<String>());
                crate::blog!("[JS] Uncaught ({label}): {e}");
                if let Some(line) = &line {
                    crate::blog!("[JS]   at: {line}");
                }
                console::push(
                    console::Level::Error,
                    match line {
                        Some(line) => format!("{e}\n  at: {line}"),
                        None => e,
                    },
                );
            }
            js_sandbox::SliceOutcome::TimedOut { reason, .. } => {
                crate::blog!("[JS] Script preempted ({label}): {reason}");
            }
            js_sandbox::SliceOutcome::Panicked | js_sandbox::SliceOutcome::Quarantined => {}
        }
    });
}

pub(crate) fn run_classic_page_script(state: &mut ScriptState, label: &str, code: &str, dom_idx: usize) {
    let _ = state.call_global("__zippSetCurrentScript", &[JsValue::Number(dom_idx as f64)]);
    run_one_page_script(state, label, code);
    let _ = state.call_global("__zippSetCurrentScript", &[JsValue::Number(-1.0)]);
}

pub(crate) fn run_esm_entry_call(state: &mut ScriptState, entry_url: &str) {
    let call = format!("__zippRunModule({});", json_quote(entry_url));
    run_one_page_script(state, entry_url, &call);
}

fn run_zipp_js_inner(
    html: &str,
    script_base_url: &str,
    origin_url: &str,
    viewport: (u32, u32),
    preallocated_scope: Option<u64>,
) -> Option<(String, String, ScriptState)> {
    let _page_guard = ThreadPageGuard::enter(origin_url);
    let fetch_scope = match preallocated_scope {
        Some(scope) => scope,
        None => {
            let s = async_fetch::new_scope();
            frame_bus::register_top(s, origin_url);
            s
        }
    };
    let _fetch_guard = async_fetch::ScopeGuard::enter(fetch_scope);
    let plan = extract_script_plan(html, script_base_url)?;
    let base_url = plan.base_url;
    for (im_url, im_src) in plan.importmap_records {
        devtools::record_script(devtools::ScriptKind::ImportMap, &im_url, im_src, None);
    }
    IMPORT_MAP.with(|m| *m.borrow_mut() = plan.import_map.clone());
    let page_init_json = build_page_init_json(html, origin_url, viewport);

    // Overlap main-thread DOM seeding + shim compilation + `run_init()` with
    // parallel background fetching & AST preparation of classic scripts and ESM
    // module graphs so JS startup latency hides behind network RTT.
    let mut compile_ms = 0u128;
    let mut init_start = std::time::Instant::now();
    let js_from = std::env::var("ZIPP_JS_FROM").ok();
    let js_to = std::env::var("ZIPP_JS_TO").ok();
    let (state_res, classic_out, esm_out) = std::thread::scope(|scope| {
        let classic_handle = if plan.script_slots.is_empty() {
            None
        } else {
            let slots_ref = &plan.script_slots;
            let js_from_ref = &js_from;
            let js_to_ref = &js_to;
            Some(scope.spawn(move || {
                fetch_and_prepare_classic_scripts(
                    slots_ref,
                    origin_url,
                    fetch_scope,
                    js_from_ref,
                    js_to_ref,
                )
            }))
        };

        let esm_handle = if plan.module_entries.is_empty() {
            None
        } else {
            let entries_ref = &plan.module_entries;
            let preloads_ref = &plan.module_preloads;
            let inline_ref = &plan.inline_modules;
            let import_map_ref = &plan.import_map;
            Some(scope.spawn(move || {
                let t_link = std::time::Instant::now();
                let fetch_module = |url: &str| match inline_ref.get(url) {
                    Some(code) => Ok((code.clone(), url.to_string())),
                    None => {
                        let _pg = ThreadPageGuard::enter(origin_url);
                        let _fg = async_fetch::ScopeGuard::enter(fetch_scope);
                        fetch_module_with_final_url(url)
                    }
                };
                let resolve_module =
                    |base: &str, spec: &str| import_map_ref.resolve_specifier(base, spec, &resolve);
                let linked = esm::link_graph_lazy_with_preloads(
                    entries_ref,
                    preloads_ref,
                    import_map_ref.fingerprint(),
                    &fetch_module,
                    &resolve_module,
                );
                let link_ms = t_link.elapsed().as_millis();
                (linked, link_ms)
            }))
        };

        // Main thread: seed DOM + compile & initialize the shim while network runs!
        let seed = seed::body_json(html).unwrap_or_default();
        SEED.with(|s| *s.borrow_mut() = seed);

        let _init_guard = PageInitGuard::enter(&page_init_json);
        let state_res = boot_dom_shim_state().and_then(|(mut s, c_ms)| {
            compile_ms = c_ms;
            init_start = std::time::Instant::now();
            let mut sandbox = js_sandbox::SandboxContext::new(fetch_scope, is_subdocument());
            let init_budget = js_sandbox::SliceBudget::init();
            sandbox.attach(&mut s, init_budget.max_steps);
            s.set_host_call_ctx(Box::new(browser_host_call_ctx));
            match sandbox.run_slice(&mut s, init_budget, |vm| vm.run_init()) {
                js_sandbox::SliceOutcome::Ok(res) => {
                    res?;
                }
                js_sandbox::SliceOutcome::TimedOut { reason, .. } => {
                    return Err(format!("SandboxError: shim init timed out ({reason})"));
                }
                js_sandbox::SliceOutcome::Panicked | js_sandbox::SliceOutcome::Quarantined => {
                    return Err("SandboxError: shim init quarantined".into());
                }
            }
            if s.set_promise_rejection_hook("__zippOnPromiseRejection").is_err() {
                s.set_unhandled_rejection_sink(Box::new(|reason| {
                    crate::blog!("[JS] Uncaught (in promise) {reason}");
                    console::push(console::Level::Error, format!("Uncaught (in promise) {reason}"));
                }));
            } else if std::env::var_os("ZIPP_LOG_ALL_REJECTIONS").is_some() {
                let _ = s.run_script("__zippLogAllRejections = true;");
            }
            Ok(s)
        });

        let classic_out = classic_handle.and_then(|h| h.join().ok());
        let esm_out = esm_handle.and_then(|h| h.join().ok());
        (state_res, classic_out, esm_out)
    });

    let (classic_records, prepared_scripts) = classic_out.unwrap_or_default();
    for (kind, url, src, err) in classic_records {
        devtools::record_script(kind, &url, src, err);
    }

    let mut esm_runtime_preamble: Option<String> = None;
    let mut esm_module_defs: Vec<(String, String)> = Vec::new();
    let mut esm_entry_runs: Vec<String> = Vec::new();
    let mut esm_source_len: usize = 0;
    if let Some((linked, link_ms)) = esm_out {
        crate::blog!(
            "[ESM] Linked {} modules from {} entr{} in {}ms (lazy dynamic imports)",
            linked.module_count,
            plan.module_entries.len(),
            if plan.module_entries.len() == 1 { "y" } else { "ies" },
            link_ms,
        );
        if let Ok(path) = std::env::var("ZIPP_DUMP_LINKED") {
            let _ = std::fs::write(&path, linked.combined_source());
            crate::blog!("[ESM] wrote linked graph to {path}");
        }
        for (mod_url, mod_src) in linked.loaded_modules {
            let kind = if mod_url.contains("#inline-module-") {
                devtools::ScriptKind::Inline
            } else {
                devtools::ScriptKind::Module
            };
            devtools::record_script(kind, &mod_url, mod_src, None);
        }
        for (url, err) in &linked.failures {
            crate::blog!("[ESM] FAILED {url}: {err}");
            console::push(console::Level::Error, format!("module {url} failed to load: {err}"));
            devtools::record_script(devtools::ScriptKind::Module, url, String::new(), Some(err.clone()));
        }
        let mut preamble = String::with_capacity(esm::MODULE_RUNTIME_JS.len() + 256);
        if std::env::var_os("ZIPP_DEBUG_ESM").is_some() {
            preamble.push_str("\nvar __zippEsmDebug=true;\n");
        }
        preamble.push_str(&format!("\nvar __zippImportMap = {};\n", plan.import_map.to_js()));
        preamble.push_str(esm::MODULE_RUNTIME_JS);
        esm_module_defs = prepare_esm_module_defs(linked.module_defs);
        esm_source_len = preamble.len()
            + esm_module_defs.iter().map(|(_, d)| d.len()).sum::<usize>();
        esm_runtime_preamble = Some(preamble);
        esm_entry_runs = linked.entry_runs;
    }

    let total_bytes: usize = base_shim_source().len()
        + prepared_scripts.iter().map(|(_, s, _, _)| s.len()).sum::<usize>()
        + esm_source_len;
    if let Ok(path) = std::env::var("ZIPP_DUMP_PROGRAM") {
        let mut dump = base_shim_source().to_string();
        for (u, s, _, _) in &prepared_scripts {
            dump.push_str(&format!("\n/* === {u} === */\n"));
            dump.push_str(s);
            dump.push('\n');
        }
        if let Some(p) = &esm_runtime_preamble {
            dump.push_str("\n/* === ESM === */\n");
            dump.push_str(p);
            for (u, def) in &esm_module_defs {
                dump.push_str(&format!("\n/* === ESM: {u} === */\n"));
                dump.push_str(def);
            }
        }
        let _ = std::fs::write(&path, &dump);
        crate::blog!("[JS] wrote the program to {path}");
    }
    crate::blog!(
        "[JS] Compiling {} bytes ({} script{}, {})...",
        total_bytes,
        prepared_scripts.len(),
        if prepared_scripts.len() == 1 { "" } else { "s" },
        if esm_runtime_preamble.is_some() { "+esm" } else { "classic" }
    );
    let mut state = match state_res {
        Ok(s) => s,
        Err(e) => {
            crate::blog!("[JS] Shim compile/init error: {e}");
            console::push(console::Level::Error, format!("SyntaxError: {e}"));
            return None;
        }
    };
    let t_init = init_start;

    // Phase 1: parser-blocking classic scripts (inline + non-defer external) in document order.
    for (script_url, code, is_defer, dom_idx) in &prepared_scripts {
        if !is_defer {
            run_classic_page_script(&mut state, script_url, code, *dom_idx);
        }
    }
    // Phase 2: deferred classic scripts in document order.
    for (script_url, code, is_defer, dom_idx) in &prepared_scripts {
        if *is_defer {
            run_classic_page_script(&mut state, script_url, code, *dom_idx);
        }
    }
    // Phase 3: ES modules (deferred by spec; isolated per-module registration & entry run).
    if let Some(preamble) = &esm_runtime_preamble {
        run_one_page_script(&mut state, "esm-runtime", preamble);
        for (mod_url, def_code) in &esm_module_defs {
            run_one_page_script(&mut state, mod_url, def_code);
        }
        for entry_url in &esm_entry_runs {
            run_esm_entry_call(&mut state, entry_url);
        }
    }
    // Phase 4: Document lifecycle events (`readyState` interactive -> `DOMContentLoaded` ->
    // `readyState` complete -> `window` `load` & `pageshow`).
    let _ = state.call_global("__zippFinishDocumentLoad", &[]);
    state.run_microtasks();
    // Settle: run the page's event loop until it is quiet -- each due timer
    // and posted message as a task, the VM's microtasks after each (an awaited
    // fetch's continuation, a `.then`), and up to two animation frames once
    // nothing else is due. A page can reschedule forever (a spinner, a poll),
    // so it stops after a fixed number of tasks.
    //
    // Without settling, a client-rendered app is serialised mid-boot:
    // formlogic.local fetched its session, got its 401, and would have
    // rendered the logged-out UI, but the tree was read before the
    // continuation that sets `isInitialized` ever ran.
    let init_ms = t_init.elapsed().as_millis();
    let t_settle = std::time::Instant::now();
    event_bridge::run_page_tasks(&mut state, 600, 2, std::time::Duration::from_secs(3));
    // Give any worker started during init a brief moment for an immediate reply
    // without blocking interactive window startup; wake immediately via Condvar
    // and break early once a reply lands and settles.
    if worker::has_active_for(fetch_scope) {
        let brief = std::time::Duration::from_millis(250);
        let t_w = std::time::Instant::now();
        let mut saw_work = false;
        while let Some(rem) = brief.checked_sub(t_w.elapsed()) {
            let seq = worker::activity_seq();
            let ran = event_bridge::run_page_tasks(&mut state, 100, 1, rem.min(std::time::Duration::from_millis(100)));
            if ran > 0 {
                saw_work = true;
                continue;
            }
            if saw_work && !async_fetch::has_pending(fetch_scope) {
                break;
            }
            if !worker::has_active_for(fetch_scope) {
                break;
            }
            worker::wait_for_activity(seq, rem.min(std::time::Duration::from_millis(40)));
        }
    }
    // Settled: from here on the page's timers keep real time.
    let _ = state.call_global("__zippEndSettle", &[]);
    // A page drawing with WebGL shows its first frame from the start: present
    // it now, for the document `build_document` makes from this render.
    if matches!(state.call_global("__zippWebGLContexts", &[]), Ok(JsValue::Number(n)) if n > 0.0) {
        let _ = state.call_global("__zippAnimationFrame", &[JsValue::Number(0.0)]);
        state.run_microtasks();
    }
    // Split so it is obvious whether time goes into compiling the script or
    // running it -- they need completely different fixes.
    crate::blog!(
        "[PERF] JS: compile={compile_ms}ms init={init_ms}ms settle={}ms",
        t_settle.elapsed().as_millis()
    );
    for line in state.take_output() {
        crate::blog!("[JS] {line}");
        console::push(console::Level::Log, line);
    }
    for line in state.take_errput() {
        crate::blog!("[JS] {line}");
        if !js_sandbox::is_host_limit_message(&line) {
            console::push(console::Level::Error, line);
        }
    }

    if let Ok(JsValue::String(rendered)) = state.call_global("__getRenderedHTML", &[])
        && !rendered.is_empty() {
            // Extract the event handler map before we lose the state.
            let event_map_json = match state.call_global("__getEventMap", &[]) {
                Ok(JsValue::String(s)) => s,
                _ => "{}".to_string(),
            };

            let (body_attrs, inner) = split_body_element(&rendered);
            let inner = make_urls_absolute(inner, &base_url);
            let inner = inner
                .replace("\\xa9", "\u{00A9}")
                .replace("\\u2019", "\u{2019}")
                .replace("\\u2018", "\u{2018}")
                .replace("\\u2014", "\u{2014}");
            let static_head = make_urls_absolute(&head_content(html), &base_url);
            let head_extras = match state.call_global("__getHeadExtras", &[]) {
                Ok(JsValue::String(s)) => s,
                _ => "[]".to_string(),
            };
            let head = merge_head_extras(&static_head, &head_extras, &base_url);
            crate::blog!("[JS] Rendered {} bytes", inner.len());
            // `ZIPP_DUMP_ROOT=<path>` writes what the page's JS actually built.
            // For a client-rendered app this IS the page; without it a short
            // render is indistinguishable from a blank one.
            if let Ok(path) = std::env::var("ZIPP_DUMP_ROOT") {
                let _ = std::fs::write(&path, &inner);
            }
            // Whatever the page put on <html> — the theme class above all.
            // Its CSS is built on `:root.dark`, so this has to land on the real
            // document element, not merely somewhere inside the body.
            let html_attrs = match state.call_global("__getHtmlClass", &[]) {
                Ok(JsValue::String(a)) if !a.trim().is_empty() => format!(" {a}"),
                _ => String::new(),
            };
            let html_out = format!(
                "<!DOCTYPE html><html{html_attrs}><head>{head}</head><body{body_attrs}>{inner}</body></html>"
            );
            return Some((html_out, event_map_json, state));
        }
    // The page shows its own markup, not the script's tree (see
    // `__getRenderedHTML`), but its script lives on: its timers run and the
    // console can reach it. An empty event map says so (`JsEventBridge::new`).
    Some((html.to_string(), String::new(), state))
}

// ---------------------------------------------------------------------------
// Navigation provider
// ---------------------------------------------------------------------------

/// Handles link clicks, tab commands, and form submissions internally.
struct BrowserNavProvider {
    proxy: ShellProxy,
}

/// Records navigations instead of performing them, for `--screenshot`.
///
/// The screenshot path had NO navigation provider at all, so a link click could
/// never trigger a real navigation there — which meant the harness happily
/// reported the SPA working while the windowed browser threw its JS state away
/// on the first link click and left the next page dead. A harness that cannot
/// reach the broken path is worse than none: it reports success.
struct RecordingNavProvider;

impl NavigationProvider for RecordingNavProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        crate::blog!("[NAV-WOULD] {}", options.url);
    }
}

impl NavigationProvider for BrowserNavProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        let mut url = options.url.to_string();
        crate::blog!("[NAV] {url}");

        // Back, forward, reload, home, settings, history, incognito, and tab controls.
        // Every `zipp-nav:` action requires either a native keyboard shortcut
        // (`application/x-zipp-shortcut`) or our unforgeable `__zipp_chrome`
        // token so untrusted web pages cannot hijack tabs, spawn windows, or clear data.
        if let Some(rest) = url.strip_prefix("zipp-nav:") {
            let trusted = options.content_type == "application/x-zipp-shortcut" || from_chrome(&url);
            if !trusted {
                crate::blog!("[NAV] refused unauthenticated zipp-nav action: {url}");
                return;
            }
            let (command, query) = rest.split_once('?').unwrap_or((rest, ""));
            let param_u64 = |key: &str| -> Option<u64> {
                url::form_urlencoded::parse(query.as_bytes())
                    .find(|(k, _)| k == key)
                    .and_then(|(_, v)| v.parse::<u64>().ok())
            };
            match command {
                "incognito" => {
                    launch_incognito_window();
                    return;
                }
                "new-tab" => {
                    let (_, target) = tabs::open_new_tab(None, true, false);
                    if let Some(target) = target {
                        self.load_target(target);
                    }
                    return;
                }
                "close-tab" => {
                    let id = param_u64("id");
                    match tabs::close_tab(id) {
                        tabs::CloseResult::Switched(target) => self.load_target(target),
                        tabs::CloseResult::ClosedBackground => self.wake_tabbar(),
                        tabs::CloseResult::NotFound => {}
                    }
                    return;
                }
                "reopen-tab" => {
                    if let Some(target) = tabs::reopen_closed_tab() {
                        self.load_target(target);
                    }
                    return;
                }
                "switch-tab" => {
                    let Some(id) = param_u64("id") else {
                        return;
                    };
                    // Middle-clicking a tab in the tab strip closes that tab, just like Chrome/Firefox.
                    if options.new_tab {
                        match tabs::close_tab(Some(id)) {
                            tabs::CloseResult::Switched(target) => self.load_target(target),
                            tabs::CloseResult::ClosedBackground => self.wake_tabbar(),
                            tabs::CloseResult::NotFound => {}
                        }
                        return;
                    }
                    if let Some(target) = tabs::switch_to_id(id) {
                        self.load_target(target);
                    }
                    return;
                }
                "next-tab" => {
                    if let Some(target) = tabs::switch_by_offset(1) {
                        self.load_target(target);
                    }
                    return;
                }
                "prev-tab" => {
                    if let Some(target) = tabs::switch_by_offset(-1) {
                        self.load_target(target);
                    }
                    return;
                }
                cmd if cmd.starts_with("tab-") => {
                    if let Some(slot) = cmd.strip_prefix("tab-").and_then(|s| s.parse::<usize>().ok())
                        && let Some(target) = tabs::switch_to_slot(slot)
                    {
                        self.load_target(target);
                    }
                    return;
                }
                "back" => {
                    match tabs::active_back() {
                        Some(target) => self.load_target(target),
                        None => crate::blog!("[NAV] nothing to go back to"),
                    }
                    return;
                }
                "forward" => {
                    match tabs::active_forward() {
                        Some(target) => self.load_target(target),
                        None => crate::blog!("[NAV] nothing to go forward to"),
                    }
                    return;
                }
                "home" => {
                    let home = normalize_url(&settings::start_page());
                    let target = tabs::navigate_active(home);
                    self.load_target(target);
                    return;
                }
                "settings" => {
                    let target = tabs::navigate_active("zipp:settings".to_string());
                    self.load_target(target);
                    return;
                }
                "history" => {
                    let target = tabs::navigate_active("zipp:history".to_string());
                    self.load_target(target);
                    return;
                }
                "stop" => {
                    js_sandbox::abort_scope(async_fetch::peek_last_scope());
                    clear_pending_progressive();
                    tabs::stop_active_loading();
                    self.wake_tabbar();
                    return;
                }
                "reload-or-stop" => {
                    if tabs::active_is_loading() {
                        js_sandbox::abort_scope(async_fetch::peek_last_scope());
                        clear_pending_progressive();
                        tabs::stop_active_loading();
                        self.wake_tabbar();
                    } else {
                        let current = tabs::active_url();
                        PAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).remove(&current);
                        zipp_shell::cache::invalidate(&current);
                        let target = tabs::active_reload();
                        self.load_target(target);
                    }
                    return;
                }
                "reload" => {
                    let current = tabs::active_url();
                    PAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).remove(&current);
                    zipp_shell::cache::invalidate(&current);
                    let target = tabs::active_reload();
                    self.load_target(target);
                    return;
                }
                "hard-reload" | "clear-cache" => {
                    clear_browser_cache();
                    let target = tabs::active_reload();
                    self.load_target(target);
                    return;
                }
                "clear-data" => {
                    clear_all_site_data();
                    let target = tabs::active_reload();
                    self.load_target(target);
                    return;
                }
                _ => {
                    crate::blog!("[NAV] unknown zipp-nav command: {command}");
                    return;
                }
            }
        }

        // Properties panel actions (`zipp-settings:<action>?__zipp_chrome=<token>&...`).
        // Strictly authenticated with the per-run chrome token so untrusted web
        // pages can never alter settings, cache, or history.
        if let Some(rest) = url.strip_prefix("zipp-settings:") {
            if !from_chrome(&url) {
                crate::blog!("[NAV] refused unauthenticated zipp-settings action: {url}");
                return;
            }
            let (action, query) = rest.split_once('?').unwrap_or((rest, ""));
            let params: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let last_web = tabs::last_web_url();
            let (page_url, notice, filter): (&str, Option<String>, Option<String>) = match action {
                "save-start" | "set-start" => {
                    let raw = params
                        .get("start_page")
                        .or_else(|| params.get("url"))
                        .map(String::as_str)
                        .unwrap_or("")
                        .trim();
                    let next = if raw.is_empty() {
                        settings::DEFAULT_START_PAGE.to_string()
                    } else {
                        normalize_url(raw)
                    };
                    settings::update(|s| s.start_page = next.clone());
                    let suffix = if zipp_shell::profile::is_incognito() {
                        " (for this Incognito session only)"
                    } else {
                        ""
                    };
                    ("zipp:settings", Some(format!("Start page set to {next}{suffix}.")), None)
                }
                "set-ua" => {
                    let preset = params
                        .get("preset")
                        .map(String::as_str)
                        .unwrap_or(settings::DEFAULT_UA_PRESET)
                        .trim()
                        .to_ascii_lowercase();
                    let updated = settings::update(|s| {
                        s.user_agent_preset = preset.clone();
                    });
                    let label = settings::preset_label(&updated.user_agent_preset);
                    crate::blog!("[SETTINGS] User-Agent preset -> {label} ({})", active_user_agent());
                    (
                        "zipp:settings",
                        Some(format!("User-Agent switched to {label}. Reload open sites to apply.")),
                        None,
                    )
                }
                "save-ua" => {
                    let raw = params.get("ua").map(String::as_str).unwrap_or("");
                    let cleaned = settings::sanitize_user_agent(raw);
                    if cleaned.is_empty() {
                        settings::update(|s| {
                            s.user_agent_preset = settings::DEFAULT_UA_PRESET.to_string();
                            s.custom_user_agent.clear();
                        });
                        ("zipp:settings", Some("User-Agent reset to ZIPP Default.".to_string()), None)
                    } else if let Some((id, label, _)) = settings::UA_PRESETS
                        .iter()
                        .find(|(_, _, ua)| *ua == cleaned)
                    {
                        settings::update(|s| {
                            s.user_agent_preset = (*id).to_string();
                        });
                        ("zipp:settings", Some(format!("User-Agent switched to {label}.")), None)
                    } else {
                        settings::update(|s| {
                            s.user_agent_preset = "custom".to_string();
                            s.custom_user_agent = cleaned.clone();
                        });
                        crate::blog!("[SETTINGS] Custom User-Agent -> {cleaned}");
                        (
                            "zipp:settings",
                            Some("Custom User-Agent applied. Reload open sites to use it.".to_string()),
                            None,
                        )
                    }
                }
                "reset-ua" => {
                    settings::set_cli_user_agent(None);
                    settings::update(|s| {
                        s.user_agent_preset = settings::DEFAULT_UA_PRESET.to_string();
                        s.custom_user_agent.clear();
                    });
                    ("zipp:settings", Some("User-Agent reset to ZIPP Default.".to_string()), None)
                }
                "toggle-cache" => {
                    let updated = settings::update(|s| s.cache_enabled = !s.cache_enabled);
                    let msg = if updated.cache_enabled {
                        "HTTP cache enabled."
                    } else {
                        "HTTP cache disabled."
                    };
                    ("zipp:settings", Some(msg.to_string()), None)
                }
                "cache-limit" => {
                    let mb = params
                        .get("mb")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(settings::DEFAULT_CACHE_MAX_DISK_MB);
                    let updated = settings::update(|s| s.cache_max_disk_mb = mb);
                    (
                        "zipp:settings",
                        Some(format!("Disk cache limit updated to {} MB.", updated.cache_max_disk_mb)),
                        None,
                    )
                }
                "clear-cache" => {
                    let (entries, bytes) = clear_browser_cache();
                    let mb = bytes as f64 / (1024.0 * 1024.0);
                    (
                        "zipp:settings",
                        Some(format!("Cleared HTTP cache ({entries} entries, {mb:.2} MB freed).")),
                        None,
                    )
                }
                "clear-data" => {
                    let (entries, bytes, cookies) = clear_all_site_data();
                    let mb = bytes as f64 / (1024.0 * 1024.0);
                    (
                        "zipp:settings",
                        Some(format!(
                            "Cleared all site data ({entries} cache entries / {mb:.2} MB, {cookies} cookies, and site storage)."
                        )),
                        None,
                    )
                }
                "toggle-mute" => {
                    let updated = settings::update(|s| s.mute_media = !s.mute_media);
                    let msg = if updated.mute_media {
                        "Browser audio & video muted."
                    } else {
                        "Browser audio & video unmuted."
                    };
                    ("zipp:settings", Some(msg.to_string()), None)
                }
                "clear-history" => {
                    let n = history::clear();
                    (
                        "zipp:history",
                        Some(format!("Cleared browsing history ({n} entries removed).")),
                        None,
                    )
                }
                "delete-history" => {
                    let id = params.get("id").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                    let removed = history::delete(id);
                    let msg = if removed {
                        Some("Removed entry from browsing history.".to_string())
                    } else {
                        None
                    };
                    ("zipp:history", msg, None)
                }
                "filter-history" => {
                    let q = params.get("q").cloned().filter(|s| !s.trim().is_empty());
                    ("zipp:history", None, q)
                }
                _ => ("zipp:settings", None, None),
            };
            let html = properties_page::render(
                chrome_token(),
                notice.as_deref(),
                filter.as_deref(),
                last_web.as_deref(),
                page_url == "zipp:history",
            );
            let title = if page_url == "zipp:history" { "History" } else { "Properties" };
            tabs::set_active_internal(page_url, title);
            self.proxy.send_event(zipp_shell::ShellEvent::NavigationLoad {
                url: page_url.to_string(),
                contents: html,
                retain_scroll_position: false,
                is_md: false,
            });
            return;
        }

        // The console's and viewport toggle's own links: handled directly by the event bridge.
        if url.starts_with("zipp-console:")
            || url.starts_with("zipp-devtools:")
            || url.starts_with("zipp-view:")
        {
            return;
        }
        // Code typed into the console. Its line is a form posting back to the
        // page, like the address bar's; the code waits here for the page's
        // thread (`JsEventBridge::run_tasks`).
        let chrome = from_chrome(&url);
        if chrome && url.contains("__js=")
            && let Ok(parsed) = url::Url::parse(&url)
                && let Some((_, code)) = parsed.query_pairs().find(|(k, _)| k == "__js") {
                    console::submit(code.into_owned());
                    return;
                }

        // The PDF viewer's Save button: write the file to Downloads and show the
        // viewer again with a note of where it went.
        if url.starts_with("zipp-save:") {
            if !chrome {
                crate::blog!("[NAV] refused unauthenticated zipp-save action");
                return;
            }
            let target = url::Url::parse(&url)
                .ok()
                .and_then(|u| u.query_pairs().find(|(k, _)| k == "url").map(|(_, v)| v.into_owned()))
                .unwrap_or_default();
            // The file showing, and no other: a page's link could otherwise
            // copy any file to Downloads.
            if target.is_empty() || target != tabs::active_url() {
                crate::blog!("[NAV] refused to save {target}: it is not the page showing");
                return;
            }
            let (save_tab, save_gen) = tabs::active_id_and_gen();
            let proxy = self.proxy.clone();
            std::thread::spawn(move || match viewers::save_pdf(&target) {
                Ok(html) => {
                    if tabs::is_active_nav_gen(save_tab, save_gen) {
                        proxy.send_event(zipp_shell::ShellEvent::NavigationLoad {
                            contents: html,
                            url: target,
                            retain_scroll_position: true,
                            is_md: false,
                        });
                    }
                }
                Err(e) => crate::blog!("[DOWNLOAD] saving {target} failed: {e}"),
            });
            return;
        }

        // Script `location.reload()` / `location.replace()` / `history.go(delta)` helpers.
        if options.content_type == "application/x-zipp-reload" {
            let current = tabs::active_url();
            PAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).remove(&current);
            zipp_shell::cache::invalidate(&current);
            let target = tabs::active_reload();
            self.load_target(target);
            return;
        }
        if options.content_type == "application/x-zipp-go" {
            let delta = url::Url::parse(&url)
                .ok()
                .and_then(|u| {
                    u.query_pairs()
                        .find(|(k, _)| k == "delta")
                        .and_then(|(_, v)| v.parse::<isize>().ok())
                })
                .unwrap_or(0);
            if let Some(target) = tabs::active_go(delta) {
                self.load_target(target);
            }
            return;
        }

        // A link to a fragment of the page already showing is a scroll, not a
        // navigation (unless the user asked to open it in a new tab or POST a form).
        let is_post_form = options.method == zipp_dom::traits_src::net::Method::POST;
        if !options.new_tab
            && !is_post_form
            && let Ok(target) = url::Url::parse(&url)
            && let Some(fragment) = target.fragment() {
                let current = tabs::active_url();
                let same_document = url::Url::parse(&current).is_ok_and(|mut current| {
                    let mut target = target.clone();
                    current.set_fragment(None);
                    target.set_fragment(None);
                    current == target
                });
                if same_document {
                    let fragment = urlencoding::decode(fragment)
                        .map(|f| f.into_owned())
                        .unwrap_or_else(|_| fragment.to_string());
                    crate::blog!("[NAV] Same-document link -> scroll to #{fragment}");
                    self.proxy
                        .send_event(zipp_shell::ShellEvent::ScrollToFragment { fragment });
                    return;
                }
            }
        // Preserve `#fragment` across cross-document navigations (OAuth `#access_token=...`,
        // hash routers, anchor links): HTTP requests strip `#fragment` on the wire while
        // `viewers::fetch_document_with_request` preserves it on `final_url`.

        // Check if this is an address bar or New Tab search form submission.
        let mut from_address_bar = false;
        if chrome && url.contains("__nav_url=") {
            if let Ok(parsed) = url::Url::parse(&url)
                && let Some((_, typed)) = parsed.query_pairs().find(|(k, _)| k == "__nav_url")
            {
                if typed.trim().is_empty() {
                    return;
                }
                url = normalize_url(&typed);
                from_address_bar = true;
                crate::blog!("[NAV] Address bar -> {url}");
            }
        } else {
            let lower = url.to_ascii_lowercase();
            // Handle `javascript:` links by executing in the active page's JS VM
            // rather than destroying the document with a failed navigation!
            if let Some(raw_js) = url
                .strip_prefix("javascript:")
                .or_else(|| url.strip_prefix("JAVASCRIPT:"))
                .or_else(|| {
                    lower
                        .starts_with("javascript:")
                        .then(|| &url["javascript:".len()..])
                })
            {
                let decoded = urlencoding::decode(raw_js)
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| raw_js.to_string());
                if !decoded.trim().is_empty() {
                    push_pending_js_url(0, decoded);
                    self.wake_tabbar();
                }
                return;
            }
            // External non-document schemes (`mailto:`, `tel:`, etc.) must never
            // replace the active document with an error page.
            if lower.starts_with("mailto:")
                || lower.starts_with("tel:")
                || lower.starts_with("sms:")
                || lower.starts_with("magnet:")
                || lower.starts_with("intent:")
            {
                crate::blog!("[NAV] ignored external link scheme: {url}");
                return;
            }
            let active = tabs::active_url();
            if lower.starts_with("file:") && !active.starts_with("file:") {
                crate::blog!("[NAV] refused: a page on the web may not open {url}");
                console::push(console::Level::Error, format!("Not allowed to load local resource: {url}"));
                return;
            }
            if !chrome
                && !tabs::is_internal_url(&active)
                && (lower.starts_with("zipp:")
                    || lower.starts_with("zipp-")
                    || lower.starts_with("about:settings")
                    || lower.starts_with("about:properties")
                    || lower.starts_with("about:history"))
            {
                crate::blog!("[NAV] refused: web page may not navigate to internal URL {url}");
                return;
            }
        }

        let initiator_url = if from_address_bar {
            None
        } else {
            let active = tabs::active_url();
            (!active.is_empty() && !tabs::is_internal_url(&active)).then_some(active)
        };

        let post_payload = if is_post_form {
            page_cache_clear();
            let (ct, bytes) = match &options.document_resource {
                zipp_dom::traits_src::net::Body::Form(form_data) => {
                    viewers::encode_form_body(&options.content_type, form_data)
                }
                zipp_dom::traits_src::net::Body::Bytes(b) => {
                    (options.content_type.clone(), b.to_vec())
                }
                zipp_dom::traits_src::net::Body::Empty => {
                    (options.content_type.clone(), Vec::new())
                }
            };
            Some(viewers::FormPostPayload {
                content_type: ct,
                body: bytes,
            })
        } else {
            None
        };

        if options.new_tab {
            if options.background {
                let (tab_id, _) = tabs::open_new_tab(Some(url.clone()), false, true);
                self.wake_tabbar();
                self.prefetch_background_tab(tab_id, url, initiator_url);
            } else {
                let (_, target) = tabs::open_new_tab(Some(url), true, true);
                if let Some(target) = target {
                    self.load_target_with_request(target, post_payload, initiator_url);
                }
            }
            return;
        }

        let target = if options.content_type == "application/x-zipp-replace" {
            tabs::replace_active(url)
        } else {
            tabs::navigate_active(url)
        };
        self.load_target_with_request(target, post_payload, initiator_url);
    }
}

impl BrowserNavProvider {
    /// Wake the window event loop so `JsEventBridge::run_tasks` updates the tab strip
    /// in-place without reloading the active document.
    fn wake_tabbar(&self) {
        self.proxy
            .send_event(zipp_shell::ShellEvent::Embedder(Arc::new(())));
    }

    /// Fetch a background tab asynchronously to populate its title & cached HTML
    /// without disturbing the active tab.
    fn prefetch_background_tab(&self, tab_id: u64, url: String, initiator_url: Option<String>) {
        if tabs::is_internal_url(&url) {
            return;
        }
        let proxy = self.proxy.clone();
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let (final_url, contents) = match page_cache_get(&url) {
                    Some(hit) => hit,
                    None => match viewers::fetch_document_with_request(
                        &url,
                        None,
                        initiator_url.as_deref(),
                        false,
                    ) {
                        Ok(doc) => {
                            page_cache_put(url.clone(), doc.final_url.clone(), doc.html.clone(), doc.cacheable);
                            (doc.final_url, doc.html)
                        }
                        Err(e) => (url.clone(), error_page(&url, &e)),
                    },
                };
                if final_url != url {
                    tabs::update_tab_url_if_matches(tab_id, &url, &final_url);
                }
                let title = history::extract_html_title(&contents);
                tabs::store_tab_html(tab_id, &final_url, contents, title.as_deref());
                proxy.send_event(zipp_shell::ShellEvent::Embedder(Arc::new(())));
            })
            .ok();
    }

    /// Show `target`: serve internal pages and cached tab switches immediately,
    /// or fetch on a worker thread guarded by `(tab_id, nav_gen)` so late
    /// responses never clobber a tab the user has already switched away from.
    fn load_target(&self, target: tabs::TabTarget) {
        self.load_target_with_request(target, None, None);
    }

    fn load_target_with_request(
        &self,
        target: tabs::TabTarget,
        post: Option<viewers::FormPostPayload>,
        initiator_url: Option<String>,
    ) {
        clear_pending_progressive();
        let last_web = tabs::last_web_url();
        if post.is_none()
            && let Some(html) = internal_page_html(&target.url, None, None, last_web.as_deref())
        {
            tabs::set_active_loading(false);
            self.proxy.send_event(zipp_shell::ShellEvent::NavigationLoad {
                url: target.url,
                contents: html,
                retain_scroll_position: false,
                is_md: false,
            });
            return;
        }
        let proxy = self.proxy.clone();
        let tab_id = target.id;
        let nav_gen = target.nav_gen;
        let url = target.url;
        let pre_cached_html = if post.is_none() { target.cached_html } else { None };

        // Immediately show the spinning loading wheel & progress bar on the chrome!
        if pre_cached_html.is_some() {
            tabs::set_tab_loading(tab_id, nav_gen, true);
        }
        self.wake_tabbar();

        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let is_post = post.is_some();
                let (final_url, contents) = if let Some(cached_html) = pre_cached_html {
                    crate::blog!("[NAV] Instant tab switch -> {url}");
                    (url.clone(), cached_html)
                } else {
                    let cached = if is_post { None } else { page_cache_get(&url) };
                    match cached {
                        Some((final_url, html)) => {
                            crate::blog!("[NAV] Cache hit for {url}");
                            (final_url, html)
                        }
                        None => {
                            crate::blog!("[NAV] {} {url}...", if is_post { "POST" } else { "Loading" });
                            match viewers::fetch_document_with_request(
                                &url,
                                post,
                                initiator_url.as_deref(),
                                true,
                            ) {
                                Ok(doc) if doc.no_content => {
                                    // HTTP 204/205: keep the current document intact per RFC 9110.
                                    crate::blog!("[NAV] 204/205 No Content for {url}; keeping current page");
                                    tabs::set_tab_loading(tab_id, nav_gen, false);
                                    proxy.send_event(zipp_shell::ShellEvent::Embedder(Arc::new(())));
                                    return;
                                }
                                Ok(mut doc) => {
                                    // Follow immediate 0-second `<meta http-equiv="refresh">` (and HTTP `Refresh:`)
                                    // on scriptless redirect stubs where JS never executes.
                                    let mut meta_hops = 0u8;
                                    while meta_hops < 5
                                        && !has_script_tag(&doc.html)
                                        && let Some((0, next_url)) = extract_meta_refresh(&doc.html, &doc.final_url)
                                        && next_url != doc.final_url
                                        && (next_url.starts_with("http://") || next_url.starts_with("https://"))
                                    {
                                        meta_hops += 1;
                                        crate::blog!("[NAV] <meta refresh 0s> -> {next_url}");
                                        match viewers::fetch_document_with_request(
                                            &next_url,
                                            None,
                                            Some(&doc.final_url),
                                            true,
                                        ) {
                                            Ok(next_doc) if !next_doc.no_content => doc = next_doc,
                                            _ => break,
                                        }
                                    }
                                    if !is_post {
                                        page_cache_put(url.clone(), doc.final_url.clone(), doc.html.clone(), doc.cacheable);
                                    }
                                    (doc.final_url, doc.html)
                                }
                                Err(e) => {
                                    crate::blog!("[NAV] Fetch error: {e}");
                                    (url.clone(), error_page(&url, &e))
                                }
                            }
                        }
                    }
                };
                if final_url != url {
                    tabs::update_tab_url_if_matches(tab_id, &url, &final_url);
                }
                let has_scripts = has_script_tag(&contents);
                let title = history::extract_html_title(&contents);
                tabs::store_tab_html_keeping_loading(
                    tab_id,
                    &final_url,
                    contents.clone(),
                    title.as_deref(),
                    true,
                );
                if !tabs::is_active_nav_gen(tab_id, nav_gen) {
                    tabs::set_tab_loading(tab_id, nav_gen, false);
                    proxy.send_event(zipp_shell::ShellEvent::Embedder(Arc::new(())));
                    return;
                }

                // Stage 1: paint the initial HTML immediately on the UI thread while
                // stylesheets, images, and scripts stream in progressively!
                let fetch_scope = async_fetch::new_scope();
                set_next_progressive_nav(Some(ProgressiveNavStart {
                    url: final_url.clone(),
                    tab_id,
                    nav_gen,
                    fetch_scope,
                    has_scripts,
                }));
                let scroll_fragment = final_url
                    .split_once('#')
                    .map(|(_, f)| f)
                    .filter(|f| !f.is_empty())
                    .map(|f| {
                        urlencoding::decode(f)
                            .map(|d| d.into_owned())
                            .unwrap_or_else(|_| f.to_string())
                    });
                proxy.send_event(zipp_shell::ShellEvent::NavigationLoad {
                    url: final_url.clone(),
                    contents: contents.clone(),
                    retain_scroll_position: false,
                    is_md: false,
                });
                if let Some(fragment) = scroll_fragment {
                    proxy.send_event(zipp_shell::ShellEvent::ScrollToFragment { fragment });
                }

                // Stage 2: download & prepare all `<script>` tags and ES modules
                // off the UI thread, then hand them to `JsEventBridge::run_tasks`.
                if has_scripts {
                    let viewport = last_viewport();
                    let prepared = prepare_page_scripts(
                        &contents,
                        &final_url,
                        viewport,
                        fetch_scope,
                        tab_id,
                        nav_gen,
                    );
                    if !tabs::is_active_nav_gen(tab_id, nav_gen) {
                        return;
                    }
                    match prepared {
                        Some(prep) => set_progressive_payload(ProgressivePayload::Ready(Box::new(prep))),
                        None => set_progressive_payload(ProgressivePayload::NoScripts { tab_id, nav_gen }),
                    }
                } else {
                    set_progressive_payload(ProgressivePayload::NoScripts { tab_id, nav_gen });
                }
                proxy.send_event(zipp_shell::ShellEvent::Embedder(Arc::new(())));
            })
            .ok();
    }
}

// ---------------------------------------------------------------------------
// Toolbar CSS + HTML
// ---------------------------------------------------------------------------

/// Styles for the injected browser chrome.
///
/// Deliberately TINY. The toolbar's own markup is styled entirely with inline
/// `style` attributes; this is only the room the root makes for it. Anything
/// broader leaks into the page, because the chrome is part of the page's own
/// document and shares its CSS namespace.
///
/// This used to carry ~60 `!important` rules redefining generic Tailwind utility
/// names (`.grid`, `.flex`, `.w-full`, ...), which overrode the design system of
/// every Tailwind site -- `.grid{display:flex}` alone turned every CSS Grid into
/// a flex row. Rule of thumb for anything added here: if a page could plausibly
/// use the same selector, it does not belong.
///
/// The toolbar sits in a band across the top of the root: `<html>` reserves it
/// with a transparent top border, and the toolbar -- `<html>`'s own child,
/// beside `<body>` (see `mount_chrome`) -- is placed absolutely into it, from
/// the root's padding box, hence `top:-42px`. A border rather than padding, so
/// a page's own `html` padding still applies. With the console open the band
/// grows to hold it too, under the toolbar; opening and closing it rewrites
/// this stylesheet (`JsEventBridge::show_console`).
const TAB_BAR_HEIGHT: u32 = 36;
const NAV_BAR_HEIGHT: u32 = 44;
const TOOLBAR_HEIGHT: u32 = TAB_BAR_HEIGHT + NAV_BAR_HEIGHT;

pub(crate) fn chrome_css(console_open: bool, mobile_open: bool) -> String {
    let panel = console::PANEL_HEIGHT;
    let band = if console_open { TOOLBAR_HEIGHT + panel } else { TOOLBAR_HEIGHT };
    let incognito = zipp_shell::profile::is_incognito();
    let active_bg = if incognito { "rgba(167, 139, 250, 0.22)" } else { "#dbeafe" };
    let hover_bg = if incognito { "rgba(167, 139, 250, 0.14)" } else { "rgba(15, 23, 42, 0.07)" };
    let tab_hover_bg = if incognito { "rgba(139, 92, 246, 0.16)" } else { "rgba(255, 255, 255, 0.62)" };
    let close_hover_bg = if incognito { "rgba(167, 139, 250, 0.28)" } else { "rgba(15, 23, 42, 0.12)" };
    let close_hover_fg = if incognito { "#ffffff" } else { "#0f172a" };
    let (display, console_bg, inspect_bg, form_display) = if console_open {
        let active_tab = devtools::active_tab();
        let on_console = active_tab == devtools::Tab::Console;
        let on_terminal = matches!(active_tab, devtools::Tab::Console | devtools::Tab::Output);
        (
            "flex",
            if on_terminal { active_bg } else { "transparent" },
            if on_terminal { "transparent" } else { active_bg },
            if on_console { "flex" } else { "none" },
        )
    } else {
        ("none", "transparent", "transparent", "none")
    };
    let mobile_bg = if mobile_open { active_bg } else { "transparent" };
    let (strip_bg, bar_bg, spin_track, spin_arc, prog_bg) = if incognito {
        (
            "linear-gradient(180deg, #100c1e 0%, #0d0a18 100%)",
            "linear-gradient(180deg, #1b162e 0%, #151026 100%)",
            "rgba(196, 181, 253, 0.24)",
            "#c4b5fd",
            "linear-gradient(90deg, rgba(167,139,250,0) 0%, #a78bfa 45%, #c4b5fd 75%, rgba(196,181,253,0) 100%)",
        )
    } else {
        (
            "linear-gradient(180deg, #e2e8f0 0%, #dbe3ee 100%)",
            "linear-gradient(180deg, #ffffff 0%, #f4f6fa 100%)",
            "rgba(124, 58, 237, 0.20)",
            "#7c3aed",
            "linear-gradient(90deg, rgba(124,58,237,0) 0%, #7c3aed 40%, #3b82f6 80%, rgba(59,130,246,0) 100%)",
        )
    };
    format!(
        "html {{ border-top:{band}px solid transparent !important; box-sizing:border-box !important; margin:0 !important; max-width:none !important; }}\n\
         @keyframes __zipp_spin {{ from {{ transform:rotate(0deg); }} to {{ transform:rotate(360deg); }} }}\n\
         @keyframes __zipp_bar {{ 0% {{ transform:translateX(-100%) scaleX(0.35); }} 50% {{ transform:translateX(35%) scaleX(0.5); }} 100% {{ transform:translateX(100%) scaleX(0.25); }} }}\n\
         #__zipp_chrome, #__zipp_chrome *:not(.__zt_spin):not(.__zt_prog_bar):not(#__zipp_progress), #__zipp_console, #__zipp_console * {{ margin:0; padding:0; border:0; border-radius:0; background:transparent; box-shadow:none; text-shadow:none; transform:none; filter:none; letter-spacing:normal; word-spacing:normal; text-transform:none; text-indent:0; float:none; clear:none; position:static; min-width:0; min-height:0; max-width:none; max-height:none; opacity:1; visibility:visible; vertical-align:baseline; font-style:normal; font-variant:normal; outline:none; }}\n\
         #__zipp_chrome, #__zipp_chrome *:not(#__zipp_tabbar):not(#__zipp_navbar):not(#__zipp_incognito_badge):not(.__zt_prog_bar), #__zipp_console, #__zipp_console * {{ background-image:none !important; list-style-image:none !important; border-image:none !important; mask-image:none !important; }}\n\
         #__zipp_chrome *::before, #__zipp_chrome *::after, #__zipp_console *::before, #__zipp_console *::after {{ content:none !important; background-image:none !important; }}\n\
         #__zipp_chrome svg, #__zipp_console svg {{ display:block !important; margin:0 !important; padding:0 !important; border:0 !important; background:transparent !important; opacity:1 !important; transform:none !important; filter:none !important; position:static !important; float:none !important; box-shadow:none !important; max-width:none !important; max-height:none !important; }}\n\
         #__zipp_chrome {{ position:fixed !important; left:0 !important; right:0 !important; top:-{band}px !important; z-index:2147483647 !important; display:flex !important; visibility:visible !important; opacity:1 !important; }}\n\
         #__zipp_tabbar {{ background:{strip_bg} !important; }}\n\
         #__zipp_navbar {{ background:{bar_bg} !important; }}\n\
         #__zipp_incognito_badge {{ background:linear-gradient(180deg,#8b5cf6 0%,#6d28d9 100%) !important; }}\n\
         #__zipp_chrome .__zt_spin {{ display:inline-block !important; width:14px !important; height:14px !important; border-radius:999px !important; border:2px solid {spin_track} !important; border-top-color:{spin_arc} !important; box-sizing:border-box !important; flex-shrink:0 !important; animation:__zipp_spin 0.75s linear infinite !important; }}\n\
         #__zipp_progress {{ position:absolute !important; left:0 !important; right:0 !important; bottom:0 !important; height:2px !important; overflow:hidden !important; pointer-events:none !important; background:transparent !important; margin:0 !important; padding:0 !important; }}\n\
         #__zipp_progress .__zt_prog_bar {{ display:block !important; position:absolute !important; top:0 !important; bottom:0 !important; left:0 !important; width:100% !important; height:2px !important; border-radius:999px !important; transform-origin:0 50% !important; background:{prog_bg} !important; animation:__zipp_bar 1.15s ease-in-out infinite !important; }}\n\
         #__zipp_navbar a:hover {{ background:{hover_bg}; }}\n\
         #__zipp_tabbar .__zt_inactive:hover {{ background:{tab_hover_bg} !important; }}\n\
         #__zipp_tabbar .__zt_close:hover {{ background:{close_hover_bg} !important; color:{close_hover_fg} !important; }}\n\
         #__zipp_tabbar #__zipp_new_tab_btn:hover {{ background:{hover_bg} !important; }}\n\
         #__zipp_console {{ display:{display}; position:fixed !important; left:0 !important; right:0 !important; top:-{panel}px !important; height:{panel}px !important; z-index:2147483646 !important; }}\n\
         #__zipp_console_form {{ display:{form_display} !important; }}\n\
         #__zipp_console_copy:hover {{ background:rgba(96,165,250,0.24) !important; }}\n\
         #__zipp_dt_header a:hover {{ background:rgba(148,163,184,0.16); }}\n\
         #__zipp_console_lines a:hover {{ background:rgba(148,163,184,0.12); }}\n\
         #__zipp_inspect_button {{ background:{inspect_bg}; }}\n\
         #__zipp_console_button {{ background:{console_bg}; }}\n\
         #__zipp_mobile_button {{ background:{mobile_bg}; }}\n\
         @media (max-width: 520px) {{ #__zipp_tabbar {{ padding:4px 4px 0 4px !important; gap:3px !important; }} #__zipp_navbar {{ padding:0 6px !important; gap:2px !important; }} #__zipp_navbar a {{ width:26px !important; height:26px !important; }} #__zipp_navbar > span {{ display:none !important; }} }}\n"
    )
}

/// Add the browser chrome to a page.
///
/// The page's own document is kept whole -- its `<html>` and `<body>` with
/// their attributes, the page's `body` rules, the default body margin -- and
/// the toolbar goes in at the end of the body, to be moved up beside it by
/// `mount_chrome` once the document is parsed.
///
/// It used to be the other way round: the document was rebuilt around the
/// chrome, a full-height flex column in a `<body>` reset inline to
/// `margin:0;padding:0`, with the page poured into a `<div>` inside it. No
/// `body` rule could reach the page -- example.com's
/// `max-width:26em;margin:auto;padding:25vh 2em 2em`, `body{display:grid}`,
/// `body > header` -- and the page's body attributes were dropped, taking
/// `body.home .hero`-style selectors with them.
/// Ensure standards-mode `<!DOCTYPE html>` without splicing browser chrome into
/// untrusted page HTML strings (chrome is mounted via isolated fragment parsing
/// in `mount_chrome` after the page document is parsed).
fn ensure_standards_doctype(html: &str) -> String {
    if NO_CHROME.load(std::sync::atomic::Ordering::Relaxed) {
        return html.to_string();
    }
    let trimmed = html.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("<!doctype"))
    {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len() + 15);
    out.push_str("<!DOCTYPE html>");
    out.push_str(html);
    out
}

/// Mount browser chrome (`#__zipp_chrome` and `#__zipp_console`) directly under
/// `<html>` by parsing trusted `toolbar_markup(current_url)` inside an isolated
/// detached fragment. Untrusted page HTML (unclosed `<textarea>`, `<!--`,
/// `<form>`, or spoofed `#__zipp_chrome`) can never swallow or hijack chrome.
fn mount_chrome(doc: &mut HtmlDocument, current_url: &str) {
    if !chrome_shown() {
        return;
    }
    let Some(root_el) = doc.as_ref().try_root_element() else {
        return;
    };
    let root = root_el.id;
    let markup = toolbar_markup(current_url);
    let mut mutr = doc.mutate();
    let temp = mutr.create_element(
        html5ever::QualName::new(
            None,
            html5ever::ns!(html),
            zipp_dom::LocalName::from("div"),
        ),
        Vec::new(),
    );
    zipp_dom::html_parser::DocumentHtmlParser::parse_inner_html_into_mutator(&mut mutr, temp, &markup);
    let children = mutr.child_ids(temp);
    if !children.is_empty() {
        mutr.append_children(root, &children);
    }
    mutr.remove_and_drop_node(temp);
}

/// Parse a page built by `render_page` and put its chrome in place, with any
/// WebGL frame the page drew while it settled.
fn build_document(final_html: &str, config: DocumentConfig) -> HtmlDocument {
    let chrome_url = config.base_url.clone().unwrap_or_else(|| {
        CURRENT_URL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    });
    let mut doc = HtmlDocument::from_html(final_html, config);
    mount_chrome(&mut doc, &chrome_url);
    let scope = async_fetch::peek_last_scope();
    canvas::forget_shown();
    canvas::retain_scope(scope);
    apply_canvas_frames_for(&mut doc, scope);
    doc
}

/// Auto-focus the address bar on the New Tab page so the user can type a URL immediately.
fn focus_newtab_address_bar(doc: &mut HtmlDocument, url: &str) {
    if url == tabs::NEW_TAB_URL
        && chrome_shown()
        && let Ok(nodes) = doc.as_ref().query_selector_all("#__zipp_url_input")
        && let Some(input_id) = nodes.into_iter().next_back()
    {
        doc.as_mut().set_focus_to(input_id);
    }
}

// ---------------------------------------------------------------------------
// Dynamic <head> merging + live <iframe> sub-document mounting
// ---------------------------------------------------------------------------

/// Pending `javascript:` link payloads keyed by document `fetch_scope` (0 = top-level)
/// so iframe `javascript:` links execute only inside their own VM, never in the parent.
static PENDING_JS_URLS: std::sync::LazyLock<Mutex<std::collections::HashMap<u64, Vec<String>>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

fn push_pending_js_url(scope: u64, code: String) {
    if let Ok(mut map) = PENDING_JS_URLS.lock() {
        map.entry(scope).or_default().push(code);
    }
}

pub(crate) fn take_pending_js_urls_for_scope(scope: u64, include_top_level: bool) -> Vec<String> {
    let Ok(mut map) = PENDING_JS_URLS.lock() else {
        return Vec::new();
    };
    let mut out = if include_top_level && scope != 0 {
        map.remove(&0).unwrap_or_default()
    } else {
        Vec::new()
    };
    if let Some(mut own) = map.remove(&scope) {
        out.append(&mut own);
    }
    out
}

/// NavigationProvider wrapper for embedded `<iframe>` sub-documents that enforces
/// HTML `sandbox` flags, blocks internal browser/chrome schemes, and routes
/// `javascript:` links strictly into the iframe's own VM scope.
struct IframeNavProvider {
    parent: Arc<dyn NavigationProvider>,
    child_scope: u64,
    sandbox: SandboxFlags,
    iframe_url: String,
}

impl NavigationProvider for IframeNavProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        let url = options.url.as_str();
        let lower = url.to_ascii_lowercase();
        if let Some(raw_js) = lower
            .starts_with("javascript:")
            .then(|| &url["javascript:".len()..])
        {
            if self.sandbox.scripts {
                let decoded = urlencoding::decode(raw_js)
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| raw_js.to_string());
                if !decoded.trim().is_empty() {
                    push_pending_js_url(self.child_scope, decoded);
                    if let Some(proxy) = SHELL_PROXY.get() {
                        proxy.send_event(zipp_shell::ShellEvent::Embedder(Arc::new(())));
                    }
                }
            } else {
                crate::blog!("[IFRAME] blocked javascript: link in sandboxed iframe");
            }
            return;
        }
        // Embedded iframes may never invoke chrome or internal browser URLs.
        if lower.starts_with("zipp:")
            || lower.starts_with("zipp-")
            || lower.starts_with("about:settings")
            || lower.starts_with("about:properties")
            || lower.starts_with("about:history")
        {
            crate::blog!("[IFRAME] refused navigation to internal URL: {url}");
            return;
        }
        if lower.starts_with("file:")
            && !(self.sandbox.same_origin
                && self
                    .iframe_url
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("file:")))
        {
            crate::blog!("[IFRAME] refused file: navigation from iframe: {url}");
            return;
        }
        let is_form = options.method == zipp_dom::traits_src::net::Method::POST
            || matches!(
                options.document_resource,
                zipp_dom::traits_src::net::Body::Form(_)
            );
        if is_form && !self.sandbox.forms {
            crate::blog!("[IFRAME] blocked form submission in sandboxed iframe");
            return;
        }
        if options.new_tab {
            if !self.sandbox.popups {
                crate::blog!("[IFRAME] blocked popup/new-tab navigation in sandboxed iframe");
                return;
            }
        } else {
            let allow_top = self.sandbox.top_navigation
                || (self.sandbox.top_navigation_by_user_activation && user_just_acted());
            if !allow_top {
                crate::blog!("[IFRAME] blocked top-level navigation from sandboxed iframe");
                return;
            }
        }
        self.parent.navigate_to(options);
    }
}

/// Extract `<meta http-equiv="refresh" content="DELAY; url=TARGET">` from HTML,
/// resolving `TARGET` against `<base href>` / `page_url`.
fn extract_meta_refresh(html: &str, page_url: &str) -> Option<(u64, String)> {
    let base_url = extract_base_url(html, page_url);
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let Some(lt_rel) = lower[pos..].find('<') else {
            break;
        };
        let abs = pos + lt_rel;
        if bytes[abs..].starts_with(b"<!--") {
            pos = match lower[abs + 4..].find("-->") {
                Some(end) => abs + 4 + end + 3,
                None => break,
            };
            continue;
        }
        if bytes[abs..].starts_with(b"<meta")
            && matches!(bytes.get(abs + 5), Some(b' ' | b'\t' | b'\n' | b'\r' | b'/'))
        {
            let Some(tag_end) = find_html_tag_end(html, abs) else {
                break;
            };
            let tag = &html[abs..tag_end];
            if attr(tag, "http-equiv")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("refresh"))
                && let Some(content) = attr(tag, "content")
            {
                let trimmed = content.trim();
                let mut parts = trimmed.splitn(2, [';', ',']);
                let delay_str = parts.next().unwrap_or("").trim();
                let delay = delay_str.parse::<f64>().ok().map(|d| d.max(0.0).floor() as u64).unwrap_or(0);
                let target = if let Some(rest) = parts.next() {
                    let rest = rest.trim();
                    let url_val = if rest
                        .as_bytes()
                        .get(..4)
                        .is_some_and(|b| b.eq_ignore_ascii_case(b"url="))
                    {
                        rest[4..].trim().trim_matches('"').trim_matches('\'')
                    } else {
                        rest.trim_matches('"').trim_matches('\'')
                    };
                    if url_val.is_empty() {
                        page_url.to_string()
                    } else {
                        resolve(&base_url, url_val)
                    }
                } else {
                    page_url.to_string()
                };
                return Some((delay, target));
            }
            pos = tag_end;
            continue;
        }
        pos = abs + 1;
    }
    None
}

/// Resolve `<base href="...">` inside `<head>` (or before `<body>` if `<head>`
/// is omitted) while skipping HTML comments, otherwise return `page_url`.
fn extract_base_url(html: &str, page_url: &str) -> String {
    let head = head_content(html);
    let scan_slice: &str = if !head.is_empty() {
        head.as_str()
    } else {
        let low = html.to_ascii_lowercase();
        let end = low
            .find("<body")
            .unwrap_or_else(|| html.floor_char_boundary(html.len().min(4096)));
        &html[..end]
    };
    let lower = scan_slice.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let Some(lt_rel) = lower[pos..].find('<') else {
            break;
        };
        let abs = pos + lt_rel;
        if bytes[abs..].starts_with(b"<!--") {
            pos = match lower[abs + 4..].find("-->") {
                Some(end_rel) => abs + 4 + end_rel + 3,
                None => break,
            };
            continue;
        }
        if bytes[abs..].starts_with(b"<base")
            && matches!(bytes.get(abs + 5), Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'))
            && let Some(tag_end) = find_html_tag_end(scan_slice, abs)
        {
            let tag = &scan_slice[abs..tag_end];
            if let Some(href) = attr(tag, "href")
                && !href.trim().is_empty()
            {
                return resolve(page_url, href.trim());
            }
            pos = tag_end;
            continue;
        }
        pos = abs + 1;
    }
    page_url.to_string()
}

/// Check whether `head` already contains a `<link rel="...stylesheet..." href="<url>">`.
fn head_has_stylesheet_link(head: &str, abs_href: &str) -> bool {
    let lower = head.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<link") {
        let abs = pos + rel;
        let Some(end_rel) = head[abs..].find('>') else {
            break;
        };
        let tag = &head[abs..abs + end_rel + 1];
        if let Some(r) = attr(tag, "rel")
            && r.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("stylesheet"))
            && let Some(h) = attr(tag, "href")
            && h == abs_href
        {
            return true;
        }
        pos = abs + end_rel + 1;
    }
    false
}

fn escape_style_close(css: &str) -> String {
    let lower = css.to_ascii_lowercase();
    if !lower.contains("</style") {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len() + 8);
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("</style") {
        let abs = pos + rel;
        out.push_str(&css[pos..abs]);
        out.push_str("<\\/style");
        pos = abs + 7;
    }
    out.push_str(&css[pos..]);
    out
}

/// Merge dynamically promoted/injected `<link rel="stylesheet">` and `<style>`
/// elements reported by `__getHeadExtras()` into the static `<head>` markup.
pub(crate) fn merge_head_extras(static_head: &str, extras_json: &str, base_url: &str) -> String {
    let Ok(items) = serde_json::from_str::<Vec<Vec<String>>>(extras_json) else {
        return static_head.to_string();
    };
    if items.is_empty() {
        return static_head.to_string();
    }
    let base_is_file = base_url.starts_with("file:");
    let mut out = static_head.to_string();
    let mut added_links = std::collections::HashSet::new();
    for entry in items {
        let Some(kind) = entry.first().map(String::as_str) else {
            continue;
        };
        let val = entry.get(1).map(String::as_str).unwrap_or("");
        let media = entry.get(2).map(String::as_str).unwrap_or("").trim();
        if kind == "link" {
            let abs = resolve(base_url, val.trim());
            let scheme_ok = abs.starts_with("http://")
                || abs.starts_with("https://")
                || abs.starts_with("data:")
                || abs.starts_with("blob:")
                || (base_is_file && abs.starts_with("file:"));
            if abs.is_empty() || !scheme_ok || !added_links.insert((abs.clone(), media.to_string())) {
                continue;
            }
            // If a static `<link media="print">` was promoted to `media="all"` (or `""`)
            // by async-CSS `onload="this.media='all'"`, append an active `<link>` without
            // `media="print"` so Stylo applies it.
            let is_screen_media = media.is_empty() || !media.eq_ignore_ascii_case("print");
            let has_link = head_has_stylesheet_link(&out, &abs);
            let should_emit = !has_link
                || (is_screen_media && {
                    let low = out.to_ascii_lowercase();
                    low.contains("media=\"print\"") || low.contains("media='print'")
                });
            if should_emit {
                let esc = escape_html_attr(&abs);
                if media.is_empty() {
                    out.push_str(&format!(r#"<link rel="stylesheet" href="{esc}" />"#));
                } else {
                    let esc_m = escape_html_attr(media);
                    out.push_str(&format!(
                        r#"<link rel="stylesheet" href="{esc}" media="{esc_m}" />"#
                    ));
                }
            }
        } else if kind == "style" {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                let safe_css = escape_style_close(trimmed);
                if !out.contains(&safe_css) {
                    out.push_str("<style>");
                    out.push_str(&safe_css);
                    out.push_str("</style>");
                }
            }
        }
    }
    out
}

/// Failed iframe URLs on the current page so we don't retry broken frames every tick.
static FAILED_IFRAMES: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

fn clear_failed_iframes() {
    if let Ok(mut set) = FAILED_IFRAMES.lock() {
        set.clear();
    }
}

/// Match a single CSP3 `frame-ancestors` source expression against an ancestor URL.
///
/// Supports `'none'`, `'self'`, `*`, scheme-sources (`https:`), and host-sources
/// including scheme + wildcard subdomain (`https://*.yahoo.com`), wildcard ports
/// (`https://*.yahoo.com:*`), explicit ports, and optional path prefixes.
fn csp_frame_ancestor_matches(src: &str, anc: &url::Url, frame_url: &url::Url) -> bool {
    let s = src.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("'none'") {
        return false;
    }
    if s == "*" {
        return matches!(anc.scheme(), "http" | "https");
    }
    if s.eq_ignore_ascii_case("'self'") {
        return anc.origin() == frame_url.origin();
    }
    if let Some(scheme_only) = s.strip_suffix(':')
        && !scheme_only.contains('/')
    {
        return anc.scheme().eq_ignore_ascii_case(scheme_only);
    }

    let (req_scheme, rest) = match s.split_once("://") {
        Some((sc, r)) => (Some(sc), r),
        None => (None, s),
    };
    if let Some(sc) = req_scheme {
        let anc_sc = anc.scheme();
        let scheme_ok = anc_sc.eq_ignore_ascii_case(sc)
            || (sc.eq_ignore_ascii_case("http") && anc_sc.eq_ignore_ascii_case("https"));
        if !scheme_ok {
            return false;
        }
    } else {
        // Per CSP3 §6.7.2.5: host-source without an explicit scheme inherits the
        // protected resource's scheme (allowing http -> https upgrade, never https -> http downgrade).
        let frame_sc = frame_url.scheme();
        let anc_sc = anc.scheme();
        let scheme_ok = anc_sc.eq_ignore_ascii_case(frame_sc)
            || (frame_sc.eq_ignore_ascii_case("http") && anc_sc.eq_ignore_ascii_case("https"));
        if !scheme_ok {
            return false;
        }
    }

    let (authority, req_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], Some(&rest[idx..])),
        None => (rest, None),
    };
    if authority.is_empty() {
        return false;
    }

    // Split optional `:port` (preserving IPv6 literals like `[::1]:8080`).
    let (host_pat, port_pat) = if let Some(bracket_end) = authority.rfind(']') {
        let host = &authority[..=bracket_end];
        let after = &authority[bracket_end + 1..];
        if let Some(p) = after.strip_prefix(':') {
            (host, Some(p))
        } else {
            (host, None)
        }
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, Some(p))
    } else {
        (authority, None)
    };

    let Some(anc_host) = anc.host_str() else {
        return false;
    };
    let hl = anc_host.to_ascii_lowercase();
    let host_ok = if host_pat == "*" {
        true
    } else if let Some(suffix) = host_pat.strip_prefix("*.") {
        let pl = suffix.to_ascii_lowercase();
        !pl.is_empty() && hl.ends_with(&format!(".{pl}"))
    } else {
        hl == host_pat.to_ascii_lowercase()
    };
    if !host_ok {
        return false;
    }

    let port_ok = match port_pat {
        Some("*") => true,
        Some(p) => p
            .parse::<u16>()
            .ok()
            .is_some_and(|want| anc.port_or_known_default() == Some(want)),
        None => anc.port().is_none(),
    };
    if !port_ok {
        return false;
    }

    if let Some(p) = req_path
        && p != "/"
    {
        if p.ends_with('/') {
            if !anc.path().starts_with(p) {
                return false;
            }
        } else if anc.path() != p {
            return false;
        }
    }

    true
}

/// Enforce `X-Frame-Options` and CSP `frame-ancestors` against EVERY ancestor
/// in the browsing-context chain (prevents nested-iframe `evil -> bank -> bank`
/// clickjacking bypasses).
fn iframe_framing_allowed(
    headers: &reqwest::header::HeaderMap,
    frame_url: &url::Url,
    ancestors: &[url::Url],
) -> Result<(), String> {
    // CSP `frame-ancestors` takes precedence over `X-Frame-Options` per CSP3.
    // Multiple policies coalesced into one header with `,` ALL apply independently.
    let mut saw_frame_ancestors = false;
    for csp_val in headers.get_all("content-security-policy") {
        let Ok(csp) = csp_val.to_str() else { continue };
        for policy in csp.split(',') {
            for directive in policy.split(';') {
                let trimmed = directive.trim();
                let mut parts = trimmed.split_ascii_whitespace();
                let Some(name) = parts.next() else { continue };
                if !name.eq_ignore_ascii_case("frame-ancestors") {
                    continue;
                }
                saw_frame_ancestors = true;
                let sources: Vec<&str> = parts.collect();
                let ancestor_matches = |anc: &url::Url| -> bool {
                    sources
                        .iter()
                        .any(|src| csp_frame_ancestor_matches(src, anc, frame_url))
                };
                let allowed = !ancestors.is_empty() && ancestors.iter().all(ancestor_matches);
                if !allowed {
                    return Err(format!(
                        "blocked by Content-Security-Policy frame-ancestors ({trimmed})"
                    ));
                }
                // Within a single policy, only the first `frame-ancestors` directive applies.
                break;
            }
        }
    }
    if saw_frame_ancestors {
        return Ok(());
    }
    for xfo_val in headers.get_all("x-frame-options") {
        let Ok(raw) = xfo_val.to_str() else { continue };
        for part in raw.split(',') {
            let v = part.trim().to_ascii_uppercase();
            if v == "DENY" {
                return Err("blocked by X-Frame-Options: DENY".to_string());
            }
            if v == "SAMEORIGIN"
                && (ancestors.is_empty()
                    || !ancestors.iter().all(|a| a.origin() == frame_url.origin()))
            {
                return Err("blocked by X-Frame-Options: SAMEORIGIN".to_string());
            }
        }
    }
    Ok(())
}

/// Fetch an embedded `<iframe>` document via the manual 20-hop redirect loop,
/// returning `(final_url, html, allow_html_scripts)` so redirects update the
/// iframe's origin safely, attachments are blocked, non-HTML responses render
/// safely without executing scripts, and `SameSite`/`Referer`/framing headers hold.
fn fetch_iframe_document(
    url: &str,
    ancestor_urls: &[String],
    no_referrer: bool,
    allow_same_origin: bool,
) -> Result<(String, String, bool), String> {
    const MAX_IFRAME_BYTES: usize = 32 * 1024 * 1024;
    if url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) {
        let (ct, bytes) = decode_data_url(url).ok_or_else(|| format!("invalid iframe data URL: {url}"))?;
        let (html, allow_js) = viewers::classify_iframe_response(
            url,
            bytes,
            (!ct.is_empty()).then_some(ct.as_str()),
            false,
            false,
        )?;
        return Ok((url.to_string(), html, allow_js));
    }
    if url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("blob:")) {
        let parent_url = ancestor_urls.last().map(String::as_str);
        let (ct, bytes) = if allow_same_origin {
            lookup_blob_for_navigation(url, parent_url)
        } else {
            lookup_blob_for_caller(url)
        }
        .ok_or_else(|| format!("blob URL not found: {url}"))?;
        let (html, allow_js) = viewers::classify_iframe_response(
            url,
            bytes,
            (!ct.is_empty()).then_some(ct.as_str()),
            false,
            false,
        )?;
        return Ok((url.to_string(), html, allow_js));
    }
    if url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:")) {
        return fetch(url).map(|html| (url.to_string(), html, true));
    }
    if !url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        && !url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return Err(format!("unsupported iframe scheme: {url}"));
    }

    let ua = active_user_agent();
    let jar = zipp_shell::cookies::jar();
    let parsed_ancestors: Vec<url::Url> = ancestor_urls
        .iter()
        .filter_map(|u| url::Url::parse(u).ok())
        .collect();
    let parent_parsed = parsed_ancestors.last().cloned();
    let mut cur_url = url::Url::parse(url).map_err(|e| format!("invalid iframe URL {url}: {e}"))?;
    let mut cur_fragment = cur_url.fragment().map(str::to_string);
    cur_url.set_fragment(None);

    let mut chain_same_site = allow_same_origin
        && !parsed_ancestors.is_empty()
        && parsed_ancestors
            .iter()
            .all(|a| zipp_shell::cookies::is_same_site(a, &cur_url));
    let mut chain_same_origin = allow_same_origin
        && !parsed_ancestors.is_empty()
        && parsed_ancestors.iter().all(|a| a.origin() == cur_url.origin());

    const MAX_REDIRECTS: usize = 20;
    let mut hops = 0usize;
    let resp = loop {
        if !allow_same_origin
            || parsed_ancestors.is_empty()
            || !parsed_ancestors
                .iter()
                .all(|a| zipp_shell::cookies::is_same_site(a, &cur_url))
        {
            chain_same_site = false;
            chain_same_origin = false;
        } else if !parsed_ancestors.iter().all(|a| a.origin() == cur_url.origin()) {
            chain_same_origin = false;
        }
        let sec_site = if !allow_same_origin || !chain_same_site {
            "cross-site"
        } else if chain_same_origin {
            "same-origin"
        } else {
            "same-site"
        };
        let build_iframe_req = |client: &reqwest::blocking::Client| {
            let mut req = client
                .get(cur_url.clone())
                .header(reqwest::header::USER_AGENT, ua.as_str())
                .header(
                    "Accept",
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                )
                .header("Sec-Fetch-Dest", "iframe")
                .header("Sec-Fetch-Mode", "navigate")
                .header("Sec-Fetch-Site", sec_site);
            if let Some(ref p) = parent_parsed
                && let Some(ref_val) = compute_referer(p, &cur_url, no_referrer)
            {
                req = req.header("Referer", ref_val);
            }
            if allow_same_origin
                && let Some(cookie_hdr) = jar.cookies_for_context(
                    &cur_url,
                    zipp_shell::cookies::CookieRequestContext::Subresource {
                        is_same_site: chain_same_site,
                    },
                )
            {
                req = req.header(reqwest::header::COOKIE, cookie_hdr);
            }
            req
        };
        let resp = match build_iframe_req(raw_http_client_for(&cur_url)).send() {
            Ok(r) => r,
            Err(e) if zipp_shell::net::is_http2_error(&e) => {
                zipp_shell::net::mark_http1_fallback(&cur_url);
                build_iframe_req(raw_http1_client())
                    .send()
                    .map_err(|e2| format!("iframe fetch {cur_url}: {e2}"))?
            }
            Err(e) => return Err(format!("iframe fetch {cur_url}: {e}")),
        };
        if allow_same_origin {
            jar.set_cookies_from_headers(resp.headers(), &cur_url);
        }
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
        {
            if hops >= MAX_REDIRECTS {
                return Err(format!("iframe too many redirects: {url}"));
            }
            let mut next_url = cur_url
                .join(loc.trim())
                .map_err(|e| format!("invalid iframe redirect {loc:?}: {e}"))?;
            if !matches!(next_url.scheme(), "http" | "https") {
                return Err(format!("refused iframe redirect to scheme: {next_url}"));
            }
            if !zipp_shell::cookies::is_same_site(&cur_url, &next_url) {
                chain_same_site = false;
                chain_same_origin = false;
            } else if cur_url.origin() != next_url.origin() {
                chain_same_origin = false;
            }
            if let Some(f) = next_url.fragment()
                && !f.is_empty()
            {
                cur_fragment = Some(f.to_string());
            }
            next_url.set_fragment(None);
            cur_url = next_url;
            hops += 1;
            continue;
        }
        break resp;
    };

    iframe_framing_allowed(resp.headers(), &cur_url, &parsed_ancestors)?;
    let mut final_url = cur_url.as_str().to_string();
    if let Some(frag) = cur_fragment
        && !frag.is_empty()
    {
        final_url.push('#');
        final_url.push_str(&frag);
    }
    let status = resp.status().as_u16();
    let raw_ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let nosniff = resp
        .headers()
        .get_all("x-content-type-options")
        .iter()
        .any(|v| v.to_str().is_ok_and(|s| s.trim().eq_ignore_ascii_case("nosniff")));
    let is_attachment = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("attachment"))
        });
    let bytes = read_response_capped(resp, MAX_IFRAME_BYTES, &final_url)?;
    crate::blog!("[IFRAME] GET {url} -> {final_url} ({status}, {} bytes)", bytes.len());
    if status >= 400 && bytes.is_empty() {
        return Err(format!("HTTP {status}"));
    }
    let (rendered_html, allow_html_scripts) = viewers::classify_iframe_response(
        &final_url,
        bytes,
        raw_ct.as_deref(),
        nosniff,
        is_attachment,
    )?;
    Ok((final_url, rendered_html, allow_html_scripts))
}

/// Build a live, interactive `HtmlDocument` for an `<iframe>` without browser
/// chrome or mutating top-level page state (`CURRENT_URL`, history, tabs, etc.).
#[allow(clippy::too_many_arguments)]
fn build_iframe_document(
    parent: &BaseDocument,
    iframe_url: &str,
    ancestor_urls: &[String],
    html: &str,
    iframe_size: (u32, u32),
    parent_scope: u64,
    iframe_flid: u32,
    depth: u8,
    sandbox: SandboxFlags,
    allow_html_scripts: bool,
    is_srcdoc: bool,
    no_referrer: bool,
) -> HtmlDocument {
    use zipp_dom::traits_src::shell::Viewport;

    let parent_url = ancestor_urls.last().map(String::as_str).unwrap_or("about:blank");
    // Per HTML §4.8.5:
    // - Non-sandboxed (or `allow-same-origin`) `srcdoc` inherits the parent's origin & base URL.
    // - Sandboxed frames without `allow-same-origin` have an opaque origin (`"about:blank"`),
    //   while still resolving relative `<script src>` / assets against `iframe_url`.
    let origin_url = if !sandbox.same_origin {
        "about:blank"
    } else if is_srcdoc {
        parent_url
    } else {
        iframe_url
    };
    let script_base_url = if is_srcdoc && sandbox.same_origin {
        parent_url
    } else {
        iframe_url
    };
    let effective_scripts = sandbox.scripts && allow_html_scripts;

    let _page_guard = ThreadPageGuard::enter(origin_url);
    let _subdoc_guard = SubdocumentGuard::enter(true);
    let _sandbox_guard = SandboxGuard::enter(sandbox);
    let _iframe_guard = devtools::IframeScope::enter();
    let saved_import_map = IMPORT_MAP.with(|m| m.borrow().clone());

    let child_scope = async_fetch::new_scope();
    let referrer = ancestor_urls
        .last()
        .and_then(|p| url::Url::parse(p).ok())
        .zip(url::Url::parse(script_base_url).ok())
        .and_then(|(from, to)| compute_referer(&from, &to, no_referrer))
        .unwrap_or_default();
    frame_bus::register_child(parent_scope, iframe_flid, child_scope, origin_url, referrer);

    devtools::record_script(
        devtools::ScriptKind::Iframe,
        iframe_url,
        html.to_string(),
        None,
    );

    let (rendered, event_map_json, js_state) = if effective_scripts && has_script_tag(html) {
        match run_zipp_js_with_scope_and_origin(
            html,
            script_base_url,
            origin_url,
            iframe_size,
            Some(child_scope),
        ) {
            Some((r, emap, state)) => (r, Some(emap), Some(state)),
            None => (html.to_string(), None, None),
        }
    } else {
        (html.to_string(), None, None)
    };

    // Restore parent page's import map immediately after iframe script init.
    IMPORT_MAP.with(|m| *m.borrow_mut() = saved_import_map);

    // Only strip `<noscript>` / toggle `no-js` when scripts are enabled for this frame.
    let out = if effective_scripts {
        strip_noscript(&rendered)
            .replace("class=\"no-js", "class=\"js")
            .replace("class=\"client-nojs", "class=\"client-js")
    } else {
        rendered
    };
    let iframe_base = extract_base_url(&out, script_base_url);
    let out = inline_images(&out, &iframe_base);

    let pvp = parent.viewport();
    let scale = pvp.scale();
    let vp = Viewport::new(
        ((iframe_size.0 as f32) * scale).round().max(1.0) as u32,
        ((iframe_size.1 as f32) * scale).round().max(1.0) as u32,
        scale,
        pvp.color_scheme,
    );
    let iframe_waker = SHELL_PROXY
        .get()
        .map(|p| Arc::new(p.clone()) as Arc<dyn zipp_dom::traits_src::net::NetWaker>);
    let iframe_net = zipp_shell::net::Provider::shared_scoped(
        iframe_waker,
        url::Url::parse(origin_url).ok(),
        sandbox.same_origin,
    );
    let iframe_nav: Arc<dyn NavigationProvider> = Arc::new(IframeNavProvider {
        parent: parent.navigation_provider.clone(),
        child_scope,
        sandbox,
        iframe_url: origin_url.to_string(),
    });
    let config = DocumentConfig {
        font_ctx: Some(parent.clone_font_ctx()),
        preloaded_fonts: parent.clone_registered_fonts(),
        base_url: Some(iframe_base),
        net_provider: Some(iframe_net),
        navigation_provider: Some(iframe_nav),
        shell_provider: Some(parent.shell_provider.clone()),
        html_parser_provider: Some(parent.html_parser_provider.clone()),
        media_provider: parent.media_provider.clone(),
        viewport: Some(vp),
        ..Default::default()
    };

    let mut sub_doc = HtmlDocument::from_html(&out, config);
    apply_canvas_frames_for(&mut sub_doc, child_scope);

    let emap_json = event_map_json.unwrap_or_else(|| "{}".to_string());
    let flid_map = event_bridge::build_flid_map(sub_doc.as_ref());
    let bridge = event_bridge::JsEventBridge::new_subdocument(
        flid_map,
        &emap_json,
        js_state,
        origin_url,
        child_scope,
        depth + 1,
        sandbox,
    );
    sub_doc.set_event_handler(Box::new(bridge));
    let mut child_ancestors = ancestor_urls.to_vec();
    child_ancestors.push(origin_url.to_string());
    sync_iframes_with_ancestors(
        sub_doc.as_mut(),
        &child_ancestors,
        child_scope,
        depth + 1,
        sandbox,
    );
    sub_doc.as_mut().resolve(0.0);
    sub_doc
}

/// Mount or update live `SubDocument`s for all `<iframe>` elements in `doc`.
///
/// Safe to call repeatedly (after initial parse, after JS re-renders, and in
/// `run_tasks`): already-mounted iframes whose `src`/`srcdoc` matches are
/// skipped in O(1), while newly-added or `src`-changed iframes (e.g. clicking
/// "Reset" on a live sandbox demo) are fetched and mounted immediately.
pub(crate) fn sync_iframes(
    doc: &mut BaseDocument,
    parent_url: &str,
    parent_scope: u64,
    depth: u8,
) -> bool {
    sync_iframes_with_sandbox(doc, parent_url, parent_scope, depth, SandboxFlags::unrestricted())
}

pub(crate) fn sync_iframes_with_sandbox(
    doc: &mut BaseDocument,
    parent_url: &str,
    parent_scope: u64,
    depth: u8,
    parent_sandbox: SandboxFlags,
) -> bool {
    let mut ancestors = Vec::with_capacity(2);
    if depth > 0 {
        let top = CURRENT_URL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !top.is_empty() && top != parent_url {
            ancestors.push(top);
        }
    }
    ancestors.push(parent_url.to_string());
    sync_iframes_with_ancestors(doc, &ancestors, parent_scope, depth, parent_sandbox)
}

/// Background-fetched and script-prepared `<iframe>` payload ready to mount on
/// the UI thread with zero blocking HTTP I/O or 3-second settle stall.
struct PreparedIframePayload {
    final_url: String,
    origin_url: String,
    script_base_url: String,
    html: String,
    effective_scripts: bool,
    sandbox: SandboxFlags,
    iframe_size: (u32, u32),
    child_scope: u64,
    prepared_scripts: Option<PreparedPageScripts>,
    ancestor_urls: Vec<String>,
}

type ReadyIframeMap = HashMap<(u64, String), Result<PreparedIframePayload, String>>;
static READY_IFRAMES: std::sync::LazyLock<Mutex<ReadyIframeMap>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

static INFLIGHT_IFRAMES: std::sync::LazyLock<Mutex<std::collections::HashSet<(u64, String)>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

static DROPPED_IFRAME_SCOPES: std::sync::LazyLock<Mutex<std::collections::HashSet<u64>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

static ACTIVE_IFRAME_THREADS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

const MAX_CONCURRENT_IFRAME_LOADS: usize = 8;

pub(crate) fn has_ready_iframes_for(parent_scope: u64) -> bool {
    if parent_scope == 0 {
        return false;
    }
    READY_IFRAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|(s, _)| *s == parent_scope)
}

pub(crate) fn has_inflight_iframes_for(parent_scope: u64) -> bool {
    if parent_scope == 0 {
        return false;
    }
    INFLIGHT_IFRAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(s, _)| *s == parent_scope)
}

pub(crate) fn drop_pending_iframes_for_scope(parent_scope: u64) {
    if parent_scope == 0 {
        return;
    }
    {
        let mut dropped = DROPPED_IFRAME_SCOPES.lock().unwrap_or_else(|e| e.into_inner());
        if dropped.len() > 256 {
            dropped.clear();
        }
        dropped.insert(parent_scope);
    }
    READY_IFRAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(s, _), _| *s != parent_scope);
    INFLIGHT_IFRAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(s, _)| *s != parent_scope);
}

#[allow(clippy::too_many_arguments)]
fn build_iframe_document_from_prepared(
    parent: &BaseDocument,
    payload: PreparedIframePayload,
    depth: u8,
) -> HtmlDocument {
    use zipp_dom::traits_src::shell::Viewport;

    let _iframe_guard = devtools::IframeScope::enter();
    devtools::record_script(
        devtools::ScriptKind::Iframe,
        &payload.final_url,
        payload.html.clone(),
        None,
    );

    let out = if payload.effective_scripts {
        strip_noscript(&payload.html)
            .replace("class=\"no-js", "class=\"js")
            .replace("class=\"client-nojs", "class=\"client-js")
    } else {
        payload.html
    };
    let iframe_base = extract_base_url(&out, &payload.script_base_url);
    let out = inline_images(&out, &iframe_base);

    let pvp = parent.viewport();
    let scale = pvp.scale();
    let vp = Viewport::new(
        ((payload.iframe_size.0 as f32) * scale).round().max(1.0) as u32,
        ((payload.iframe_size.1 as f32) * scale).round().max(1.0) as u32,
        scale,
        pvp.color_scheme,
    );
    let iframe_waker = SHELL_PROXY
        .get()
        .map(|p| Arc::new(p.clone()) as Arc<dyn zipp_dom::traits_src::net::NetWaker>);
    let iframe_net = zipp_shell::net::Provider::shared_scoped(
        iframe_waker,
        url::Url::parse(&payload.origin_url).ok(),
        payload.sandbox.same_origin,
    );
    let iframe_nav: Arc<dyn NavigationProvider> = Arc::new(IframeNavProvider {
        parent: parent.navigation_provider.clone(),
        child_scope: payload.child_scope,
        sandbox: payload.sandbox,
        iframe_url: payload.origin_url.clone(),
    });
    let config = DocumentConfig {
        font_ctx: Some(parent.clone_font_ctx()),
        preloaded_fonts: parent.clone_registered_fonts(),
        base_url: Some(iframe_base),
        net_provider: Some(iframe_net),
        navigation_provider: Some(iframe_nav),
        shell_provider: Some(parent.shell_provider.clone()),
        html_parser_provider: Some(parent.html_parser_provider.clone()),
        media_provider: parent.media_provider.clone(),
        viewport: Some(vp),
        ..Default::default()
    };

    let mut sub_doc = HtmlDocument::from_html(&out, config);
    apply_canvas_frames_for(&mut sub_doc, payload.child_scope);

    let flid_map = event_bridge::build_flid_map(sub_doc.as_ref());
    let bridge = match payload.prepared_scripts {
        Some(prep) => event_bridge::JsEventBridge::new_subdocument_progressive(
            flid_map,
            &payload.origin_url,
            payload.child_scope,
            depth + 1,
            payload.sandbox,
            prep,
        ),
        None => event_bridge::JsEventBridge::new_subdocument(
            flid_map,
            "{}",
            None,
            &payload.origin_url,
            payload.child_scope,
            depth + 1,
            payload.sandbox,
        ),
    };
    sub_doc.set_event_handler(Box::new(bridge));
    let mut child_ancestors = payload.ancestor_urls;
    child_ancestors.push(payload.origin_url);
    sync_iframes_with_ancestors(
        sub_doc.as_mut(),
        &child_ancestors,
        payload.child_scope,
        depth + 1,
        payload.sandbox,
    );
    sub_doc.as_mut().resolve(0.0);
    sub_doc
}

pub(crate) fn sync_iframes_with_ancestors(
    doc: &mut BaseDocument,
    ancestor_urls: &[String],
    parent_scope: u64,
    depth: u8,
    parent_sandbox: SandboxFlags,
) -> bool {
    const MAX_IFRAME_DEPTH: u8 = 2;
    if depth >= MAX_IFRAME_DEPTH || ancestor_urls.is_empty() {
        return false;
    }
    let parent_url = ancestor_urls.last().map(String::as_str).unwrap_or("");
    let Ok(iframe_ids) = doc.query_selector_all("iframe") else {
        return false;
    };
    if iframe_ids.is_empty() {
        return false;
    }

    let mut mounted_any = false;
    let src_attr = zipp_dom::LocalName::from("src");
    let srcdoc_attr = zipp_dom::LocalName::from("srcdoc");
    let refpol_attr = zipp_dom::LocalName::from("referrerpolicy");
    let sandbox_attr = zipp_dom::LocalName::from("sandbox");
    let allowfullscreen_attr = zipp_dom::LocalName::from("allowfullscreen");
    let allow_attr = zipp_dom::LocalName::from("allow");

    for iframe_id in iframe_ids {
        let Some(node) = doc.get_node(iframe_id) else {
            continue;
        };
        let Some(el) = node.element_data() else {
            continue;
        };
        let raw_src = el.attr(src_attr.clone()).map(str::trim).unwrap_or("");
        let raw_srcdoc = el.attr(srcdoc_attr.clone()).map(str::to_string);
        let no_referrer = el
            .attr(refpol_attr.clone())
            .is_some_and(|v| v.eq_ignore_ascii_case("no-referrer"));
        let allow_fs_attr = el.attr(allowfullscreen_attr.clone()).is_some()
            || el
                .attr(allow_attr.clone())
                .is_some_and(|v| v.to_ascii_lowercase().contains("fullscreen"));
        let own_sandbox = SandboxFlags::from_attr(el.attr(sandbox_attr.clone()), allow_fs_attr);
        let sandbox = parent_sandbox.intersect(own_sandbox);

        let is_srcdoc = raw_srcdoc.is_some();
        let target_url = if let Some(ref sd) = raw_srcdoc {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            sd.hash(&mut h);
            format!("about:srcdoc#{}", h.finish())
        } else if !raw_src.is_empty()
            && !raw_src.eq_ignore_ascii_case("about:blank")
            && !raw_src.to_ascii_lowercase().starts_with("javascript:")
        {
            resolve(parent_url, raw_src)
        } else {
            // Unmount any previously mounted sub-document when `src`/`srcdoc` is cleared.
            if matches!(el.special_data, zipp_dom::node::SpecialElementData::SubDocument(_))
                && let Some(el_mut) = doc.get_node_mut(iframe_id).and_then(|n| n.element_data_mut())
            {
                el_mut.special_data = zipp_dom::node::SpecialElementData::None;
                mounted_any = true;
            }
            continue;
        };

        // Guard against recursive self-embedding loops.
        if target_url == parent_url {
            continue;
        }

        // Skip if already mounted for this exact requested or final URL.
        let mounted_src_attr = zipp_dom::LocalName::from("data-zipp-iframe-src");
        if let zipp_dom::node::SpecialElementData::SubDocument(ref existing) = el.special_data
            && (existing.inner().base_url() == target_url
                || el.attr(mounted_src_attr.clone()) == Some(target_url.as_str()))
        {
            continue;
        }

        // Skip previously failed iframe fetches on this page so we don't spin.
        if FAILED_IFRAMES
            .lock()
            .is_ok_and(|set| set.contains(&target_url))
        {
            continue;
        }

        // Estimate the iframe's CSS viewport size from its layout box (or sensible default).
        let (_, _, bw, bh) = node.transformed_border_rect();
        let iframe_w = if bw >= 64.0 { bw.round() as u32 } else { 800 };
        let iframe_h = if bh >= 64.0 { bh.round() as u32 } else { 560 };

        let flid_attr = zipp_dom::LocalName::from("data-flid");
        let iframe_flid = el
            .attr(flid_attr)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);

        // In interactive window mode, fetch iframe documents and prepare their
        // scripts/ES modules asynchronously on a background thread so slow or
        // third-party iframes never stall the main UI thread. Headless mode
        // (`--screenshot` / tests) stays synchronous for deterministic captures.
        if !js_sandbox::is_headless_mode() && parent_scope != 0 {
            let key = (parent_scope, target_url.clone());
            let ready = READY_IFRAMES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            if let Some(result) = ready {
                match result {
                    Ok(payload) => {
                        let sub_doc = build_iframe_document_from_prepared(doc, payload, depth);
                        if let Some(el_mut) =
                            doc.get_node_mut(iframe_id).and_then(|n| n.element_data_mut())
                        {
                            el_mut.attrs.set(
                                html5ever::QualName::new(
                                    None,
                                    html5ever::ns!(),
                                    zipp_dom::LocalName::from("data-zipp-iframe-src"),
                                ),
                                &target_url,
                            );
                        }
                        doc.set_sub_document(iframe_id, Box::new(sub_doc));
                        if iframe_flid != 0 {
                            frame_bus::queue_iframe_load(parent_scope, iframe_flid);
                        }
                        mounted_any = true;
                    }
                    Err(e) => {
                        crate::blog!("[IFRAME] failed to load {target_url}: {e}");
                        console::push(console::Level::Warn, format!("iframe {target_url}: {e}"));
                        if let Ok(mut set) = FAILED_IFRAMES.lock() {
                            set.insert(target_url);
                        }
                    }
                }
                continue;
            }
            let already_inflight = INFLIGHT_IFRAMES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&key);
            if !already_inflight
                && ACTIVE_IFRAME_THREADS.load(std::sync::atomic::Ordering::Relaxed)
                    < MAX_CONCURRENT_IFRAME_LOADS
            {
                INFLIGHT_IFRAMES
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.clone());
                ACTIVE_IFRAME_THREADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let bg_target = target_url.clone();
                let bg_ancestors = ancestor_urls.to_vec();
                let bg_srcdoc = raw_srcdoc;
                let _ = std::thread::Builder::new()
                    .name("zipp-iframe-loader".into())
                    .stack_size(64 * 1024 * 1024)
                    .spawn(move || {
                        struct ThreadCounterGuard;
                        impl Drop for ThreadCounterGuard {
                            fn drop(&mut self) {
                                ACTIVE_IFRAME_THREADS
                                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                        let _cg = ThreadCounterGuard;
                        let outcome = (|| -> Result<PreparedIframePayload, String> {
                            let (final_url, html, allow_html_scripts) = match bg_srcdoc {
                                Some(sd) => (bg_target.clone(), sd, true),
                                None => fetch_iframe_document(
                                    &bg_target,
                                    &bg_ancestors,
                                    no_referrer,
                                    sandbox.same_origin,
                                )?,
                            };
                            let parent_u = bg_ancestors
                                .last()
                                .map(String::as_str)
                                .unwrap_or("about:blank");
                            let origin_url = if !sandbox.same_origin {
                                "about:blank".to_string()
                            } else if is_srcdoc {
                                parent_u.to_string()
                            } else {
                                final_url.clone()
                            };
                            let script_base_url = if is_srcdoc && sandbox.same_origin {
                                parent_u.to_string()
                            } else {
                                final_url.clone()
                            };
                            let effective_scripts = sandbox.scripts && allow_html_scripts;
                            let child_scope = async_fetch::new_scope();
                            let referrer = bg_ancestors
                                .last()
                                .and_then(|p| url::Url::parse(p).ok())
                                .zip(url::Url::parse(&script_base_url).ok())
                                .and_then(|(from, to)| compute_referer(&from, &to, no_referrer))
                                .unwrap_or_default();
                            frame_bus::register_child(
                                parent_scope,
                                iframe_flid,
                                child_scope,
                                &origin_url,
                                referrer,
                            );
                            let prepared_scripts = if effective_scripts && has_script_tag(&html) {
                                let _sub = SubdocumentGuard::enter(true);
                                let _sb = SandboxGuard::enter(sandbox);
                                prepare_page_scripts_with_origin(
                                    &html,
                                    &script_base_url,
                                    &origin_url,
                                    (iframe_w, iframe_h),
                                    child_scope,
                                    0,
                                    0,
                                )
                            } else {
                                None
                            };
                            Ok(PreparedIframePayload {
                                final_url,
                                origin_url,
                                script_base_url,
                                html,
                                effective_scripts,
                                sandbox,
                                iframe_size: (iframe_w, iframe_h),
                                child_scope,
                                prepared_scripts,
                                ancestor_urls: bg_ancestors,
                            })
                        })();
                        INFLIGHT_IFRAMES
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&key);
                        let scope_dropped = DROPPED_IFRAME_SCOPES
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .contains(&parent_scope);
                        if !scope_dropped {
                            READY_IFRAMES
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(key, outcome);
                            worker::wake();
                        }
                    });
            }
            continue;
        }

        let (final_iframe_url, html, allow_html_scripts) = match raw_srcdoc {
            Some(sd) => (target_url.clone(), sd, true),
            None => match fetch_iframe_document(
                &target_url,
                ancestor_urls,
                no_referrer,
                sandbox.same_origin,
            ) {
                Ok(res) => res,
                Err(e) => {
                    crate::blog!("[IFRAME] failed to load {target_url}: {e}");
                    console::push(console::Level::Warn, format!("iframe {target_url}: {e}"));
                    if let Ok(mut set) = FAILED_IFRAMES.lock() {
                        set.insert(target_url);
                    }
                    continue;
                }
            },
        };

        // Pass post-redirect `final_iframe_url` so redirected iframes NEVER inherit
        // the pre-redirect origin (prevents open-redirect UXSS / origin spoofing).
        let sub_doc = build_iframe_document(
            doc,
            &final_iframe_url,
            ancestor_urls,
            &html,
            (iframe_w, iframe_h),
            parent_scope,
            iframe_flid,
            depth,
            sandbox,
            allow_html_scripts,
            is_srcdoc,
            no_referrer,
        );
        if let Some(el_mut) = doc.get_node_mut(iframe_id).and_then(|n| n.element_data_mut()) {
            el_mut.attrs.set(
                html5ever::QualName::new(
                    None,
                    html5ever::ns!(),
                    zipp_dom::LocalName::from("data-zipp-iframe-src"),
                ),
                &target_url,
            );
        }
        doc.set_sub_document(iframe_id, Box::new(sub_doc));
        if iframe_flid != 0 {
            frame_bus::queue_iframe_load(parent_scope, iframe_flid);
        }
        mounted_any = true;
    }

    if mounted_any {
        doc.shell_provider.request_redraw();
    }
    mounted_any
}

/// Show the WebGL, WebGPU, and Canvas 2D frames presented for `scope` since
/// the last call: each becomes the image of its canvas element (found by
/// `data-flid`), which is painted, and sized when the canvas has no size of
/// its own, like any image. True when there were any.
pub(crate) fn apply_canvas_frames_for(doc: &mut BaseDocument, scope: u64) -> bool {
    show_canvas_frames(doc, canvas::take_frames_for(scope), None)
}

/// Faster variant using the event bridge's cached `flid -> node` map (O(1) per frame),
/// scoped to `scope` so parent and iframe canvases never collide.
pub(crate) fn apply_canvas_frames_with_map(doc: &mut BaseDocument, scope: u64, flids: &HashMap<u32, usize>) -> bool {
    show_canvas_frames(doc, canvas::take_frames_for(scope), Some(flids))
}

/// After a re-render rebuilt the body: each canvas in `scope` shows its frame again,
/// reusing the caller's already-built `flids` map to avoid a duplicate map clone.
pub(crate) fn reapply_canvas_frames_with_flids(
    doc: &mut BaseDocument,
    scope: u64,
    flids: &HashMap<u32, usize>,
) {
    show_canvas_frames(doc, canvas::shown_frames_for(scope), Some(flids));
}

fn show_canvas_frames(
    doc: &mut BaseDocument,
    frames: Vec<(u32, canvas::Shown)>,
    cached_flids: Option<&HashMap<u32, usize>>,
) -> bool {
    use zipp_dom::node::{ImageData, RasterImageData, SpecialElementData};
    if frames.is_empty() {
        return false;
    }
    let owned_flids;
    let flids = match cached_flids {
        Some(map) => map,
        None => {
            owned_flids = event_bridge::build_flid_map(doc);
            &owned_flids
        }
    };
    for (flid, shown) in frames {
        let Some(&node) = flids.get(&flid) else {
            continue;
        };
        if let Some(element) = doc.get_node_mut(node).and_then(|n| n.element_data_mut()) {
            let image = RasterImageData::from_blob(
                shown.width,
                shown.height,
                shown.data,
                shown.is_opaque,
                shown.is_premultiplied,
                shown.flip_y,
            );
            element.special_data = SpecialElementData::Image(Box::new(ImageData::Raster(image)));
            doc.mark_canvas_dirty(node);
        }
    }
    true
}

/// Split a serialized `<body ...>...</body>` element into its attribute text
/// (with its leading space, or empty) and its contents. Anything else is all
/// contents.
fn split_body_element(html: &str) -> (&str, &str) {
    let start = html
        .match_indices("<body")
        .map(|(i, _)| i)
        .find(|&i| matches!(html.as_bytes().get(i + 5), Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')));
    match (start, html.rfind("</body>")) {
        (Some(start), Some(end)) => {
            let Some(open_end) = html[start..].find('>').map(|e| start + e) else {
                return ("", html);
            };
            if open_end >= end {
                return ("", html);
            }
            (html[start + 5..open_end].trim_end_matches('/'), &html[open_end + 1..end])
        }
        _ => ("", html),
    }
}

/// The page's new body contents after a JS re-render.
///
/// `__getRenderedHTML()` hands back the page's own `<body>` element. Strip that
/// wrapper and re-absolutise its URLs against the page (the initial load does
/// this; skipping it broke every relative image on the first click). The chrome
/// is not part of it: it lives beside the body, and a re-render replaces only
/// the body's contents.
pub(crate) fn rerender_body(rendered_body: &str, page_url: &str) -> String {
    let (_, inner) = split_body_element(rendered_body);
    make_urls_absolute(inner, page_url)
}

/// The toolbar: back, forward, reload and the address bar.
///
/// The address bar is a GET form back to the current page; the navigation
/// provider picks `__nav_url` out of the submitted URL. It is in normal flow of
/// nothing -- absolutely placed in the root's band -- so it scrolls away with
/// the page (`position:sticky` is inert here: the Stylo->Taffy conversion maps
/// Sticky to Relative). Real chrome belongs outside the document; until then a
/// correctly-rendering page is worth more than a pinned URL bar.
///
/// It is the top stacking layer. Anything a page parks just above its content
/// -- a skip link at `translateY(-150%)`, a header slid out of view -- lands in
/// the band; a real browser clips that at the viewport edge, here the chrome
/// has to cover it, or a `z-index:100` skip link paints over the URL bar.
/// The console's input line, inside its form (put back empty after each run).
pub(crate) fn console_input() -> String {
    format!(r#"<input type="hidden" name="__zipp_chrome" value="{}" />{CONSOLE_INPUT}"#, chrome_token())
}

const CONSOLE_INPUT: &str = r#"<span style="color:#60a5fa;font-weight:700">›</span><input id="__zipp_console_input" type="text" name="__js" placeholder="Run JavaScript in the page, then Enter" style="flex:1;min-width:0;height:24px;border:0;outline:none;font-family:Consolas,'Liberation Mono',monospace;font-size:12px;background:transparent;color:#e2e8f0" />"#;

/// The console button's icon, and its badge counting the page's errors.
pub(crate) fn console_button_inner(badge: &str) -> String {
    let display = if badge.is_empty() { "none" } else { "inline-block" };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m4 17 6-6-6-6"/><path d="M12 19h8"/></svg><span id="__zipp_console_badge" style="display:{display};min-width:16px;padding:0 5px;border-radius:999px;background:#ef4444;color:white;font-size:10px;font-weight:700;line-height:16px;text-align:center">{badge}</span>"#
    )
}

/// Inner markup for the DevTools panel's Copy button (`Copy` / `Copied!`).
pub(crate) fn console_copy_button_inner(copied: bool) -> String {
    devtools::copy_button_inner(copied)
}

/// Render the inner HTML of `#__zipp_tabbar` (all open tabs + the `+` New Tab button).
/// Called both during initial chrome injection and in-place by `JsEventBridge`
/// whenever background tabs open/close or `document.title` changes.
pub(crate) fn tabbar_inner_html(fallback_url: &str) -> String {
    let token = chrome_token();
    let incognito = zipp_shell::profile::is_incognito();
    let items = tabs::chrome_items(fallback_url);

    let (
        active_bg,
        active_fg,
        active_border,
        active_bottom,
        active_top_accent,
        inactive_fg,
        inactive_divider,
        close_color,
        new_btn_color,
        mono_bg_active,
        mono_fg_active,
        mono_bg_inactive,
        mono_fg_inactive,
    ) = if incognito {
        (
            "#1b162e",
            "#f8fafc",
            "#35285c",
            "#1b162e",
            "2px solid #8b5cf6",
            "#a799cc",
            "rgba(167, 139, 250, 0.18)",
            "#9b8ec4",
            "#c4b5fd",
            "rgba(139, 92, 246, 0.28)",
            "#ddd6fe",
            "rgba(139, 92, 246, 0.14)",
            "#a78bfa",
        )
    } else {
        (
            "#ffffff",
            "#0f172a",
            "#cbd5e1",
            "#ffffff",
            "2px solid #7c3aed",
            "#475569",
            "rgba(100, 116, 139, 0.24)",
            "#64748b",
            "#475569",
            "#ede9fe",
            "#6d28d9",
            "rgba(15, 23, 42, 0.08)",
            "#475569",
        )
    };

    let mut html = String::with_capacity(items.len() * 640 + 512);
    for item in &items {
        let title_esc = escape_html_attr(&item.title);
        let url_esc = escape_html_attr(&item.url);
        let icon_bg = if item.active { mono_bg_active } else { mono_bg_inactive };
        let icon_fg = if item.active { mono_fg_active } else { mono_fg_inactive };

        let tab_icon = if item.loading {
            r#"<span class="__zt_spin" aria-label="Loading"></span>"#.to_string()
        } else if item.url.starts_with("zipp:newtab") || item.url.starts_with("about:newtab") {
            format!(
                r#"<span style="width:16px;height:16px;border-radius:5px;background:{icon_bg};color:{icon_fg};display:inline-flex;align-items:center;justify-content:center;flex-shrink:0"><svg xmlns="http://www.w3.org/2000/svg" width="11" height="11" viewBox="0 0 256 256"><path d="M92 0 0 122h58l-25 86L142 69h-62z" transform="translate(57 24)" fill="currentColor"/></svg></span>"#
            )
        } else if item.url.starts_with("zipp:settings") || item.url.starts_with("zipp:properties") {
            format!(
                r#"<span style="width:16px;height:16px;border-radius:5px;background:{icon_bg};color:{icon_fg};display:inline-flex;align-items:center;justify-content:center;flex-shrink:0"><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M12 1v4"/><path d="M12 19v4"/><path d="M4.22 4.22l2.83 2.83"/><path d="M16.95 16.95l2.83 2.83"/><path d="M1 12h4"/><path d="M19 12h4"/></svg></span>"#
            )
        } else if item.url.starts_with("zipp:history") {
            format!(
                r#"<span style="width:16px;height:16px;border-radius:5px;background:{icon_bg};color:{icon_fg};display:inline-flex;align-items:center;justify-content:center;flex-shrink:0"><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15 14"/></svg></span>"#
            )
        } else {
            let letter = url::Url::parse(&item.url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.strip_prefix("www.").unwrap_or(h).to_string()))
                .and_then(|h| h.chars().find(|c| c.is_ascii_alphanumeric()))
                .or_else(|| item.title.chars().find(|c| c.is_ascii_alphanumeric()))
                .unwrap_or('W')
                .to_ascii_uppercase();
            format!(
                r#"<span style="width:16px;height:16px;border-radius:5px;background:{icon_bg};color:{icon_fg};display:inline-flex;align-items:center;justify-content:center;font-size:10px;font-weight:700;flex-shrink:0">{letter}</span>"#
            )
        };

        let (cls, box_style, weight) = if item.active {
            (
                "__zt_tab __zt_active",
                format!(
                    "flex:1 1 170px;max-width:228px;min-width:74px;height:31px;margin-bottom:-1px;display:flex;align-items:center;border-radius:9px 9px 0 0;background:{active_bg};color:{active_fg};border-left:1px solid {active_border};border-right:1px solid {active_border};border-top:{active_top_accent};border-bottom:1px solid {active_bottom};box-sizing:border-box;overflow:hidden"
                ),
                "600",
            )
        } else {
            (
                "__zt_tab __zt_inactive",
                format!(
                    "flex:1 1 160px;max-width:216px;min-width:68px;height:28px;margin-bottom:2px;display:flex;align-items:center;border-radius:8px;background:transparent;color:{inactive_fg};border-right:1px solid {inactive_divider};box-sizing:border-box;overflow:hidden"
                ),
                "500",
            )
        };

        html.push_str(&format!(
            r#"<div class="{cls}" data-tab-id="{id}" style="{box_style}"><a class="__zt_switch" href="zipp-nav:switch-tab?id={id}&amp;__zipp_chrome={token}" title="{url_esc}" style="flex:1;min-width:0;height:100%;display:flex;align-items:center;gap:7px;padding:0 4px 0 9px;text-decoration:none;color:inherit;overflow:hidden">{tab_icon}<span style="flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:12px;font-weight:{weight}">{title_esc}</span></a><a class="__zt_close" href="zipp-nav:close-tab?id={id}&amp;__zipp_chrome={token}" title="Close Tab (Ctrl+W)" style="width:18px;height:18px;margin-right:5px;border-radius:999px;display:flex;align-items:center;justify-content:center;text-decoration:none;color:{close_color};font-size:14px;line-height:1;flex-shrink:0">&times;</a></div>"#,
            id = item.id,
        ));
    }

    html.push_str(&format!(
        r#"<a id="__zipp_new_tab_btn" href="zipp-nav:new-tab?__zipp_chrome={token}" title="New Tab (Ctrl+T)" style="width:28px;height:28px;margin:0 0 2px 2px;border-radius:8px;display:flex;align-items:center;justify-content:center;text-decoration:none;color:{new_btn_color};flex-shrink:0"><svg xmlns="http://www.w3.org/2000/svg" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg></a>"#
    ));
    html
}

pub(crate) fn reload_button_inner(loading: bool) -> &'static str {
    if loading {
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>"#
    } else {
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/></svg>"#
    }
}

pub(crate) fn progress_bar_inner(loading: bool) -> &'static str {
    if loading {
        r#"<span class="__zt_prog_bar"></span>"#
    } else {
        ""
    }
}

fn toolbar_markup(current_url: &str) -> String {
    let css = chrome_css(console::is_open(), is_mobile_view());
    let token = chrome_token();
    let console_line = console_input();
    let button = console_button_inner(&console::badge_text());
    let dt_header = devtools::header_html(token, false);
    let lines = devtools::body_html(None);
    let tabs_html = tabbar_inner_html(current_url);
    let is_loading = tabs::active_is_loading();
    let reload_icon = reload_button_inner(is_loading);
    let reload_title = if is_loading { "Stop loading (Esc)" } else { "Reload (F5)" };
    let progress_html = progress_bar_inner(is_loading);
    let (can_back, can_forward) = tabs::active_nav_state();
    let incognito = zipp_shell::profile::is_incognito();
    let on_settings = current_url == "zipp:settings" || current_url == "zipp:properties";
    let on_history = current_url == "zipp:history";
    let (
        strip_bg,
        strip_border,
        bar_bg,
        bar_border,
        icon_color,
        divider_color,
        omni_bg,
        omni_border,
        input_fg,
        active_pill,
        incog_pill,
    ) = if incognito {
        (
            "linear-gradient(180deg, #100c1e 0%, #0d0a18 100%)",
            "#2d234a",
            "linear-gradient(180deg, #1b162e 0%, #151026 100%)",
            "#2d234a",
            "#c4b5fd",
            "#2f254f",
            "#241d3d",
            "#3e3168",
            "#f8fafc",
            "rgba(167, 139, 250, 0.24)",
            r#"<span id="__zipp_incognito_badge" style="display:inline-flex;align-items:center;gap:5px;background:linear-gradient(180deg,#8b5cf6 0%,#6d28d9 100%);color:#ffffff;font-size:11px;font-weight:700;padding:3px 9px;border-radius:999px;white-space:nowrap;letter-spacing:0.01em"><svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/><path d="m3 3 18 18"/></svg>Incognito</span>"#,
        )
    } else {
        (
            "linear-gradient(180deg, #e2e8f0 0%, #dbe3ee 100%)",
            "#cbd5e1",
            "linear-gradient(180deg, #ffffff 0%, #f4f6fa 100%)",
            "#dde3ec",
            "#475569",
            "#e2e8f0",
            "#eef2f7",
            "#d5dde8",
            "#0f172a",
            "#ede9fe",
            "",
        )
    };
    let proto_icon = if current_url.starts_with("https://") {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="#10b981" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" style="flex-shrink:0"><rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/></svg>"##
    } else if current_url.starts_with("zipp:") || current_url.starts_with("about:") {
        if incognito {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 256 256" style="flex-shrink:0"><path d="M92 0 0 122h58l-25 86L142 69h-62z" transform="translate(57 24)" fill="#c4b5fd"/></svg>"##
        } else {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 256 256" style="flex-shrink:0"><path d="M92 0 0 122h58l-25 86L142 69h-62z" transform="translate(57 24)" fill="#7c3aed"/></svg>"##
        }
    } else {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="#64748b" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" style="flex-shrink:0"><circle cx="12" cy="12" r="10"/><path d="M2 12h20"/><path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z"/></svg>"##
    };
    let settings_bg = if on_settings { active_pill } else { "transparent" };
    let history_bg = if on_history { active_pill } else { "transparent" };
    let back_extra = if can_back { "opacity:1" } else { "opacity:0.38;cursor:default" };
    let fwd_extra = if can_forward { "opacity:1" } else { "opacity:0.38;cursor:default" };
    let is_newtab = current_url == tabs::NEW_TAB_URL
        || current_url.eq_ignore_ascii_case("about:newtab")
        || current_url.eq_ignore_ascii_case("about:blank");
    let form_action = if current_url.starts_with("zipp:") || current_url.starts_with("about:") {
        tabs::NEW_TAB_URL
    } else {
        current_url
    };
    let form_action_esc = escape_html_attr(form_action);
    // Keep the omnibox empty on New Tab so the user can type a URL immediately
    // without clearing "zipp:newtab" first.
    let omnibox_value_esc = if is_newtab {
        String::new()
    } else {
        escape_html_attr(current_url)
    };
    let btn_style = format!(
        "display:flex;align-items:center;justify-content:center;width:30px;height:30px;border-radius:8px;text-decoration:none;color:{icon_color};flex-shrink:0"
    );
    format!(
        r#"<div id="__zipp_chrome" style="position:fixed;left:0;right:0;z-index:2147483647;height:{TOOLBAR_HEIGHT}px;display:flex;flex-direction:column;font-family:'Segoe UI',Arial,sans-serif;font-size:13px;line-height:normal;text-align:left;box-sizing:border-box;margin:0">
    <style id="__zipp_chrome_css">{css}</style>
    <div id="__zipp_tabbar" style="height:{TAB_BAR_HEIGHT}px;background:{strip_bg};border-bottom:1px solid {strip_border};display:flex;align-items:flex-end;gap:4px;padding:4px 8px 0 8px;box-sizing:border-box;overflow:hidden;flex-shrink:0">{tabs_html}</div>
    <form id="__zipp_navbar" action="{form_action_esc}" method="GET" style="height:{NAV_BAR_HEIGHT}px;color:{input_fg};background:{bar_bg};border-bottom:1px solid {bar_border};display:flex;align-items:center;padding:0 10px;gap:4px;box-sizing:border-box;margin:0;flex-shrink:0">
      <input type="hidden" name="__zipp_chrome" value="{token}" />
      <a href="zipp-nav:back?__zipp_chrome={token}" title="Back (Alt+Left)" style="{btn_style};{back_extra}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="m15 18-6-6 6-6"/></svg></a>
      <a href="zipp-nav:forward?__zipp_chrome={token}" title="Forward (Alt+Right)" style="{btn_style};{fwd_extra}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="m9 18 6-6-6-6"/></svg></a>
      <a id="__zipp_reload_btn" href="zipp-nav:reload-or-stop?__zipp_chrome={token}" title="{reload_title}" style="{btn_style}">{reload_icon}</a>
      <a id="__zipp_home_button" href="zipp-nav:home?__zipp_chrome={token}" title="Home / Start Page (Alt+Home)" style="{btn_style}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m3 9 9-7 9 7v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><polyline points="9 22 9 12 15 12 15 22"/></svg></a>
      <span style="width:1px;height:18px;background:{divider_color};margin:0 3px;flex-shrink:0"></span>
      {incog_pill}
      <div style="flex:1;min-width:0;height:31px;display:flex;align-items:center;gap:8px;padding:0 12px;background:{omni_bg};border:1px solid {omni_border};border-radius:10px;box-sizing:border-box;cursor:text">
        {proto_icon}
        <input id="__zipp_url_input" type="text" name="__nav_url" value="{omnibox_value_esc}" placeholder="Search or enter URL..." style="flex:1;min-width:0;height:27px;padding:0;border:0;font-family:'Segoe UI',Arial,sans-serif;font-size:13px;font-weight:normal;font-style:normal;letter-spacing:normal;background:transparent;color:{input_fg};outline:none;box-sizing:border-box" />
      </div>
      <span style="width:1px;height:18px;background:{divider_color};margin:0 3px;flex-shrink:0"></span>
      <a id="__zipp_incognito_button" href="zipp-nav:incognito?__zipp_chrome={token}" title="New Incognito Window (Ctrl+Shift+N)" style="{btn_style}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/><path d="m3 3 18 18"/></svg></a>
      <a id="__zipp_history_button" href="zipp-nav:history?__zipp_chrome={token}" title="Browsing History (Ctrl+H)" style="{btn_style};background:{history_bg}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/></svg></a>
      <a id="__zipp_cache_button" href="zipp-nav:clear-cache?__zipp_chrome={token}" title="Clear Cache &amp; Reload (Ctrl+Shift+Delete)" style="{btn_style}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M10 11v6"/><path d="M14 11v6"/></svg></a>
      <a id="__zipp_settings_button" href="zipp-nav:settings?__zipp_chrome={token}" title="Properties, Cache &amp; History (Ctrl+,)" style="{btn_style};background:{settings_bg}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.604.852.997 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg></a>
      <a id="__zipp_mobile_button" href="zipp-view:mobile" title="Toggle Mobile View (Ctrl+Shift+M)" style="{btn_style}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="14" height="20" x="5" y="2" rx="2" ry="2"/><path d="M12 18h.01"/></svg></a>
      <a id="__zipp_inspect_button" href="zipp-devtools:inspect" title="Inspect Page, Source &amp; Scripts (Ctrl+Shift+I)" style="{btn_style}"><svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/></svg></a>
      <a id="__zipp_console_button" href="zipp-console:toggle" title="Console &amp; Output (F12 / Ctrl+Shift+O)" style="display:flex;align-items:center;justify-content:center;gap:4px;min-width:30px;height:30px;padding:0 6px;border-radius:8px;text-decoration:none;color:{icon_color};flex-shrink:0">{button}</a>
    </form>
    <div id="__zipp_progress">{progress_html}</div>
  </div>
  <div id="__zipp_console" style="position:fixed;left:0;right:0;z-index:2147483646;flex-direction:column;background:#0f172a;border-bottom:1px solid #1e293b;font-family:Consolas,'Liberation Mono',monospace;font-size:12px;line-height:17px;color:#e2e8f0;text-align:left;box-sizing:border-box;margin:0">
    <div id="__zipp_dt_header" style="display:flex;align-items:center;gap:8px;padding:5px 12px;background:#131b2c;border-bottom:1px solid #1f2a40;font-family:'Segoe UI',Arial,sans-serif;font-size:12px;flex-shrink:0;overflow:hidden">{dt_header}</div>
    <div id="__zipp_console_lines" style="flex:1;overflow:auto;min-height:0;padding:0">{lines}</div>
    <form id="__zipp_console_form" action="{form_action_esc}" method="GET" style="display:flex;align-items:center;gap:8px;margin:0;padding:4px 12px;background:#0a0e17;border-top:1px solid #1f2a40;flex-shrink:0">{console_line}</form>
  </div>"#
    )
}

fn escape_html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Image URL resolution
// ---------------------------------------------------------------------------

/// Make relative image `src` attributes absolute so zipp-dom's net_provider
/// can fetch them. Does not inline image data -- zipp-dom handles raster
/// (via image crate) and SVG (via usvg) natively.
/// Remove `<noscript>...</noscript>` blocks from HTML.
/// Our browser supports JS, so noscript fallback content should not render.
fn strip_noscript(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if !lower.contains("<noscript") {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    while let Some(rel_start) = lower[pos..].find("<noscript") {
        let start = pos + rel_start;
        out.push_str(&html[pos..start]);
        if let Some(rel_end) = lower[start..].find("</noscript>") {
            pos = start + rel_end + 11;
        } else {
            out.push_str(&html[start..]);
            return out;
        }
    }
    out.push_str(&html[pos..]);
    out
}

fn inline_images(html: &str, base_url: &str) -> String {
    if !html.contains("src=\"") {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len() + 256);
    let mut copied = 0;
    let mut search_pos = 0;

    while let Some(idx) = html[search_pos..].find("src=\"") {
        let attr_start = search_pos + idx;
        let boundary_ok = attr_start == 0
            || html.as_bytes()[attr_start - 1].is_ascii_whitespace();
        let abs_idx = attr_start + 5;
        let Some(end) = html[abs_idx..].find('"') else {
            break;
        };
        let src = &html[abs_idx..abs_idx + end];
        if boundary_ok
            && !src.is_empty()
            && !src.starts_with("data:")
            && !src.starts_with("http://")
            && !src.starts_with("https://")
            && !src.starts_with("blob:")
        {
            let full_url = resolve(base_url, src);
            out.push_str(&html[copied..abs_idx]);
            out.push_str(&full_url);
            copied = abs_idx + end;
        }
        search_pos = abs_idx + end + 1;
    }
    out.push_str(&html[copied..]);
    out
}

// ---------------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------------

/// Resolve every `src` and `href` attribute in `html` against `page_url`, as
/// the document itself would: `//cdn.example/x.png`, `/x.png`, `x.png` and
/// `../x.png` alike. Fragment-only (`#top`) and already-absolute values
/// (`https:`, `data:`, `mailto:`, ...) are left as they are.
///
/// This used to splice the page's origin in front of anything starting with
/// `/`, so a protocol-relative `//upload.wikimedia.org/...` became
/// `https://en.wikipedia.org//upload.wikimedia.org/...` -- why Wikipedia's
/// article images never loaded. It also matched inside `data-src="`, and put
/// bare relative paths at the site root rather than beside the page.
pub(crate) fn make_urls_absolute(html: &str, page_url: &str) -> String {
    let base = url::Url::parse(page_url).ok();
    make_urls_absolute_with_base(html, base.as_ref()).into_owned()
}

pub(crate) fn make_urls_absolute_with_base<'a>(
    html: &'a str,
    base: Option<&url::Url>,
) -> std::borrow::Cow<'a, str> {
    let Some(base) = base else {
        return std::borrow::Cow::Borrowed(html);
    };
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut pos = 0;
    while let Some(found) = html[pos..].find("=\"") {
        let eq = pos + found;
        let value_start = eq + 2;
        let Some(len) = html[value_start..].find('"') else {
            break;
        };
        let value_end = value_start + len;
        // The attribute name runs back from `=` to the whitespace before it, so
        // `data-src` is not mistaken for `src`.
        let name_start = html[..eq]
            .rfind(|c: char| c.is_ascii_whitespace())
            .map_or(eq, |ws| ws + 1);
        let name = &html[name_start..eq];
        if (name.eq_ignore_ascii_case("src") || name.eq_ignore_ascii_case("href"))
            && let Some(absolute) = absolutize(base, &html[value_start..value_end])
        {
            let buf = out.get_or_insert_with(|| String::with_capacity(html.len() + 256));
            buf.push_str(&html[copied..value_start]);
            buf.push_str(&absolute);
            copied = value_end;
        }
        pos = value_end + 1;
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&html[copied..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(html),
    }
}

/// `value` resolved against `base`, or `None` to leave it untouched.
pub(crate) fn absolutize(base: &url::Url, value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('#') {
        return None;
    }
    // Already absolute: a scheme before any `/`, `?` or `#`.
    let scheme_end = value.find(':');
    let path_start = value.find(['/', '?', '#']);
    if scheme_end.is_some_and(|colon| path_start.is_none_or(|p| colon < p)) {
        return None;
    }
    base.join(value).ok().map(|u| u.to_string())
}

/// Whether the OS asks apps for a dark colour scheme.
///
/// The window hands Stylo the OS theme for `prefers-color-scheme`, but the
/// page's JS runs before there is a window to ask, so read the same setting
/// directly. `ZIPP_COLOR_SCHEME=light|dark` overrides it, which keeps
/// screenshots comparable across machines.
fn system_prefers_dark() -> bool {
    if let Ok(scheme) = std::env::var("ZIPP_COLOR_SCHEME") {
        return scheme.eq_ignore_ascii_case("dark");
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let value = wide("AppsUseLightTheme");
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: both strings are NUL-terminated and outlive the call; `data`
        // and `size` describe a writable DWORD, which RRF_RT_REG_DWORD restricts
        // the result to.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut data as *mut u32).cast(),
                &mut size,
            )
        };
        return status == 0 && data == 0;
    }
    #[allow(unreachable_code)]
    false
}

#[inline]
fn normalize_url(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return "https://html.duckduckgo.com".to_string();
    }
    let lower = s.to_ascii_lowercase();
    if matches!(lower.as_str(), "zipp:newtab" | "about:newtab" | "about:blank") {
        return tabs::NEW_TAB_URL.to_string();
    }
    if matches!(
        lower.as_str(),
        "zipp:settings" | "zipp:properties" | "about:settings" | "about:properties"
    ) {
        return "zipp:settings".to_string();
    }
    if matches!(lower.as_str(), "zipp:history" | "about:history") {
        return "zipp:history".to_string();
    }
    if s.starts_with("http://") || s.starts_with("https://") || s.starts_with("file://") || s.starts_with("zipp:") {
        return s.to_string();
    }
    // A local path, with or without a drive letter: treat it as a file URL
    // rather than guessing it is a search term.
    if std::path::Path::new(s).is_absolute() && std::path::Path::new(s).exists() {
        return format!("file:///{}", s.replace('\\', "/"));
    }
    if s.contains('.') && !s.contains(' ') {
        let mut url = String::with_capacity(8 + s.len());
        url.push_str("https://");
        url.push_str(s);
        return url;
    }
    let encoded = urlencoding::encode(s);
    let mut url = String::with_capacity(37 + encoded.len());
    url.push_str("https://html.duckduckgo.com/?q=");
    url.push_str(&encoded);
    url
}

#[inline]
fn resolve(base: &str, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    url::Url::parse(base)
        .ok()
        .and_then(|b| b.join(rel).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| rel.to_string())
}

// ---------------------------------------------------------------------------
// HTML attribute extraction
// ---------------------------------------------------------------------------

/// The value of attribute `name` in an HTML start tag (`<script src=...>`),
/// read as the HTML parser reads it: double-, single- or un-quoted, the name
/// matched whole and without regard to case. It used to find only
/// `name="value"`, by substring -- so a minified `<script type=module
/// src=/assets/app.js>` was never loaded, and asking for `src` found
/// `data-src="..."` first.
fn attr(tag: &str, name: &str) -> Option<String> {
    let b = tag.as_bytes();
    let space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c');
    // Past `<` and the tag name.
    let mut i = 1;
    while i < b.len() && !space(b[i]) && b[i] != b'>' && b[i] != b'/' {
        i += 1;
    }
    loop {
        while i < b.len() && (space(b[i]) || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() || b[i] == b'>' {
            return None;
        }
        let name_start = i;
        // The first character may be `=`; after that it ends the name.
        i += 1;
        while i < b.len() && !space(b[i]) && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let found = &tag[name_start..i];
        while i < b.len() && space(b[i]) {
            i += 1;
        }
        let mut value = "";
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && space(b[i]) {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let quote = b[i];
                let start = i + 1;
                let end = tag[start..].bytes().position(|c| c == quote).map_or(b.len(), |e| start + e);
                value = &tag[start..end];
                i = end + 1;
            } else {
                let start = i;
                while i < b.len() && !space(b[i]) && b[i] != b'>' {
                    i += 1;
                }
                value = &tag[start..i];
            }
        }
        if found.eq_ignore_ascii_case(name) {
            // Decode common HTML entities in attribute values; `&amp;` last, so
            // `&amp;lt;` stays the text `&lt;`.
            return Some(
                value
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&#39;", "'")
                    .replace("&amp;", "&"),
            );
        }
    }
}

#[inline]
/// The text of the page's `<title>`, its common character references decoded.
fn page_title(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let Some(open) = lower.find("<title") else {
        return String::new();
    };
    let Some(start) = lower[open..].find('>').map(|i| open + i + 1) else {
        return String::new();
    };
    let end = lower[start..].find("</title").map_or(start, |i| start + i);
    let text = html[start..end].split_whitespace().collect::<Vec<_>>().join(" ");
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// Lazy stubs for heavy optional browser APIs (WebGL, Canvas2D, WebAudio,
/// IndexedDB, WebGPU, WebUSB, structuredClone, Workers, navigator.zipp): pages
/// that never touch them avoid parsing/compiling ~230 KB of JS, while first
/// access transparently tears down every lazy getter for that shim and evaluates
/// the full implementation.
const LAZY_OPTIONAL_SHIMS_JS: &str = r#"
(function() {
  var loaded = {};
  var teardowns = {};
  function addTeardown(shimName, fn) {
    var prev = teardowns[shimName];
    teardowns[shimName] = prev ? function() { prev(); fn(); } : fn;
  }
  function loadShim(name) {
    if (loaded[name]) return;
    loaded[name] = true;
    var td = teardowns[name];
    if (td) { delete teardowns[name]; td(); }
    var src = __zippHostCall("shim", name);
    if (src) (0, eval)(src);
  }
  globalThis.__zippLoadShim = loadShim;
  if (typeof window !== "undefined" && window !== globalThis) {
    window.__zippLoadShim = loadShim;
  }
  function defLazy(keys, shimName) {
    addTeardown(shimName, function() {
      for (var j = 0; j < keys.length; j++) {
        try { delete globalThis[keys[j]]; } catch (e) {}
        if (typeof window !== "undefined" && window !== globalThis) {
          try { delete window[keys[j]]; } catch (e) {}
        }
      }
    });
    for (var i = 0; i < keys.length; i++) {
      (function(k) {
        var desc = {
          configurable: true,
          enumerable: true,
          get: function() {
            loadShim(shimName);
            return globalThis[k];
          },
          set: function(v) {
            Object.defineProperty(this, k, { value: v, writable: true, configurable: true, enumerable: true });
          }
        };
        try { Object.defineProperty(globalThis, k, desc); } catch (e) {}
        if (typeof window !== "undefined" && window !== globalThis) {
          try { Object.defineProperty(window, k, desc); } catch (e) {}
        }
      })(keys[i]);
    }
  }
  var navTargets = [navigator];
  if (typeof window !== "undefined" && window.navigator && window.navigator !== navigator) {
    navTargets.push(window.navigator);
  }
  function defNavLazy(prop, shimName, extraGlobals) {
    addTeardown(shimName, function() {
      for (var j = 0; j < navTargets.length; j++) {
        try { delete navTargets[j][prop]; } catch (e) {}
      }
    });
    for (var i = 0; i < navTargets.length; i++) {
      (function(nav) {
        try {
          Object.defineProperty(nav, prop, {
            configurable: true,
            enumerable: true,
            get: function() {
              loadShim(shimName);
              return nav[prop];
            },
            set: function(v) {
              Object.defineProperty(this, prop, { value: v, writable: true, configurable: true, enumerable: true });
            }
          });
        } catch (e) {}
      })(navTargets[i]);
    }
    if (extraGlobals && extraGlobals.length) defLazy(extraGlobals, shimName);
  }
  globalThis.__zippDefNavLazy = defNavLazy;

  defLazy(["__zippClone", "structuredClone"], "clone");
  defLazy(["Worker"], "worker");
  defLazy([
    "WebGLRenderingContext", "WebGL2RenderingContext", "WebGLBuffer", "WebGLTexture",
    "WebGLProgram", "WebGLShader", "WebGLFramebuffer", "WebGLRenderbuffer",
    "WebGLUniformLocation", "WebGLVertexArrayObject", "WebGLSampler",
    "WebGLQuery", "WebGLSync", "WebGLTransformFeedback"
  ], "webgl");
  defLazy([
    "CanvasRenderingContext2D", "CanvasGradient", "CanvasPattern", "Path2D", "ImageData"
  ], "canvas2d");
  defLazy([
    "AudioContext", "webkitAudioContext", "OfflineAudioContext", "BaseAudioContext",
    "AudioNode", "AudioParam", "AudioBuffer", "GainNode", "OscillatorNode",
    "AudioBufferSourceNode", "ConstantSourceNode", "StereoPannerNode",
    "DelayNode", "BiquadFilterNode", "AnalyserNode", "Audio"
  ], "webaudio");
  defLazy([
    "indexedDB", "IDBFactory", "IDBDatabase", "IDBTransaction",
    "IDBObjectStore", "IDBIndex", "IDBCursor", "IDBCursorWithValue",
    "IDBKeyRange", "IDBRequest", "IDBOpenDBRequest", "IDBVersionChangeEvent"
  ], "indexeddb");
  defNavLazy("gpu", "webgpu", ["GPUBufferUsage", "GPUTextureUsage", "GPUShaderStage", "GPUMapMode", "GPUColorWrite"]);
  defNavLazy("usb", "webusb", ["USBDevice"]);
  var usbStub = function(id, json) {
    loadShim("webusb");
    if (typeof globalThis.__zippUsbComplete === "function" && !globalThis.__zippUsbComplete.__isStub) {
      return globalThis.__zippUsbComplete(id, json);
    }
  };
  usbStub.__isStub = true;
  globalThis.__zippUsbComplete = usbStub;
})();
"#;

/// Strip full-line `//` comments, blank lines, and leading indentation from
/// built-in JS shims while preserving multiline template literals verbatim.
pub(crate) fn strip_js_shim(src: &str) -> String {
    let mut out = String::with_capacity(src.len() * 4 / 5);
    let mut in_template = false;
    for raw_line in src.lines() {
        if in_template {
            out.push_str(raw_line);
            out.push('\n');
            let mut esc = false;
            for b in raw_line.bytes() {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'`' {
                    in_template = !in_template;
                }
            }
            continue;
        }
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        let bytes = trimmed.as_bytes();
        let mut i = 0;
        let mut quote: u8 = 0;
        let mut esc = false;
        while i < bytes.len() {
            let b = bytes[i];
            if esc {
                esc = false;
                i += 1;
                continue;
            }
            if quote != 0 {
                if b == b'\\' {
                    esc = true;
                } else if b == quote {
                    quote = 0;
                }
                i += 1;
                continue;
            }
            if !in_template && b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                break;
            }
            if b == b'\'' || b == b'"' {
                if !in_template {
                    quote = b;
                }
            } else if b == b'`' {
                in_template = !in_template;
            }
            i += 1;
        }
        out.push_str(trimmed);
        out.push('\n');
    }
    out
}

/// Replace all `(token, value)` placeholders in a single left-to-right pass so
/// substituted values are never re-scanned for other placeholder tokens.
fn replace_placeholders(src: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(src.len() + 256);
    let mut pos = 0;
    while pos < src.len() {
        let mut best: Option<(usize, usize, &str)> = None;
        for &(tok, val) in pairs {
            if let Some(rel) = src[pos..].find(tok)
                && best.is_none_or(|(b_rel, _, _)| rel < b_rel)
            {
                best = Some((rel, tok.len(), val));
            }
        }
        match best {
            Some((rel, tok_len, val)) => {
                out.push_str(&src[pos..pos + rel]);
                out.push_str(val);
                pos += rel + tok_len;
            }
            None => {
                out.push_str(&src[pos..]);
                break;
            }
        }
    }
    out
}

fn head_content(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let s = lower
        .find("<head")
        .and_then(|i| lower[i..].find('>').map(|e| i + e + 1));
    let e = s.and_then(|start| lower[start..].find("</head>").map(|rel| start + rel));
    match (s, e) {
        (Some(s), Some(e)) if e >= s => {
            let head = &html[s..e];
            let head_lower = &lower[s..e];
            let mut result = String::new();
            let mut p = 0;
            while p < head.len() {
                if let Some(ss) = head_lower[p..].find("<script") {
                    result.push_str(&head[p..p + ss]);
                    p += ss
                        + head_lower[p + ss..]
                            .find("</script>")
                            .map(|end| end + 9)
                            .unwrap_or(head.len() - (p + ss));
                } else {
                    result.push_str(&head[p..]);
                    break;
                }
            }
            result
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_keeps_its_own_body() {
        tabs::init("https://example.com/");
        let page = r#"<!doctype html><html lang=en><head><style>body{margin:auto}</style></head><body class="home" style="padding:20px"><p>Hi</p></body></html>"#;
        let out = ensure_standards_doctype(page);
        assert!(out.starts_with("<!doctype html><html lang=en>"));
        let doc = build_document(
            &out,
            DocumentConfig {
                base_url: Some("https://example.com/".to_string()),
                html_parser_provider: Some(Arc::new(HtmlProvider) as _),
                ..Default::default()
            },
        );
        let root = doc.as_ref().root_element();
        let body = doc.as_ref().query_selector("body.home").unwrap();
        assert!(body.is_some());
        let direct_ids: Vec<&str> = root
            .children
            .iter()
            .filter_map(|&cid| {
                doc.as_ref()
                    .get_node(cid)
                    .and_then(|n| n.element_data())
                    .and_then(|el| el.id.as_deref())
            })
            .collect();
        assert!(direct_ids.contains(&"__zipp_chrome"));
        assert!(direct_ids.contains(&"__zipp_console"));

        // A page with no doctype gets standards mode, and unclosed rawtext/comment
        // elements cannot swallow or hijack chrome mounted via isolated fragment parsing.
        let bare = ensure_standards_doctype("<p>bare<textarea>unclosed");
        assert!(bare.starts_with("<!DOCTYPE html><p>bare"));
        let doc2 = build_document(
            &bare,
            DocumentConfig {
                base_url: Some("https://example.com/".to_string()),
                html_parser_provider: Some(Arc::new(HtmlProvider) as _),
                ..Default::default()
            },
        );
        assert!(doc2.as_ref().query_selector("#__zipp_chrome #__zipp_navbar").unwrap().is_some());
    }

    #[test]
    fn body_element_splits_into_attributes_and_contents() {
        assert_eq!(
            split_body_element(r#"<body data-flid="4" class="a"><div>x</div></body>"#),
            (r#" data-flid="4" class="a""#, "<div>x</div>")
        );
        assert_eq!(split_body_element("<body><b>y</b></body>"), ("", "<b>y</b>"));
        // Not a body element: all contents.
        assert_eq!(split_body_element("<bodyguard>z</bodyguard>"), ("", "<bodyguard>z</bodyguard>"));
        assert_eq!(split_body_element("<p>w</p>"), ("", "<p>w</p>"));
    }

    #[test]
    fn attributes_read_as_the_parser_reads_them() {
        let tag = r#"<script type=module data-src="no.js" SRC='/a.js' defer>"#;
        assert_eq!(attr(tag, "src").as_deref(), Some("/a.js"));
        assert_eq!(attr(tag, "type").as_deref(), Some("module"));
        assert_eq!(attr(tag, "defer").as_deref(), Some(""));
        assert_eq!(attr(tag, "async"), None);
        assert_eq!(attr("<script src=/s.js>", "src").as_deref(), Some("/s.js"));
        assert_eq!(attr(r#"<script src="/x.js?a=1&amp;b=2">"#, "src").as_deref(), Some("/x.js?a=1&b=2"));
        assert_eq!(attr("<script>", "src"), None);
        // Unterminated quote: the rest of the tag.
        assert_eq!(attr(r#"<script src="/y.js"#, "src").as_deref(), Some("/y.js"));
    }

    #[test]
    fn urls_resolve_against_the_page() {
        let page = "https://en.wikipedia.org/wiki/Web_browser";
        let html = r##"<img src="//upload.wikimedia.org/a.png"><img data-src="/lazy.png" src="/b.png"><a href="#top">t</a><a href="mailto:x@y.z">m</a><img src="c.png"><a href="../d">d</a><img src="data:image/png;base64,AA">"##;
        assert_eq!(
            make_urls_absolute(html, page),
            r##"<img src="https://upload.wikimedia.org/a.png"><img data-src="/lazy.png" src="https://en.wikipedia.org/b.png"><a href="#top">t</a><a href="mailto:x@y.z">m</a><img src="https://en.wikipedia.org/wiki/c.png"><a href="https://en.wikipedia.org/d">d</a><img src="data:image/png;base64,AA">"##
        );
    }

    #[test]
    fn prerender_only_follows_page_links() {
        assert!(looks_like_page("https://example.com"));
        assert!(looks_like_page("https://example.com/about/"));
        assert!(looks_like_page("https://example.com/post.html"));
        assert!(looks_like_page("https://example.com/v1.2/notes"));
        assert!(!looks_like_page("https://example.com/assets/index-Car7W7dH.css"));
        assert!(!looks_like_page("https://example.com/favicon.svg"));
        assert!(!looks_like_page("https://example.com/downloads/guide.pdf"));
        assert!(!looks_like_page("not a url"));
    }

    #[test]
    fn cli_parses_mobile_viewport_and_app_modes() {
        let s = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_cli_args(&s(&["--help"])), Ok(CliAction::Help));
        assert_eq!(parse_cli_args(&s(&["-V"])), Ok(CliAction::Version));
        assert_eq!(parse_cli_args(&s(&["--clear-cache"])), Ok(CliAction::ClearCacheOnly));
        assert_eq!(parse_cli_args(&s(&["--clear-data"])), Ok(CliAction::ClearDataOnly));
        assert_eq!(
            parse_cli_args(&s(&["--incognito", "https://example.com"])),
            Ok(CliAction::Run {
                url: "https://example.com".into(),
                mobile: false,
                incognito: true,
                viewport: None,
                kiosk: false,
                app: false,
                app_files: vec![],
                clear_cache: false,
                clear_data: false,
                no_cache: false,
                user_agent: None,
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--mobile", "--no-cache", "https://example.com"])),
            Ok(CliAction::Run {
                url: "https://example.com".into(),
                mobile: true,
                incognito: false,
                viewport: None,
                kiosk: false,
                app: false,
                app_files: vec![],
                clear_cache: false,
                clear_data: false,
                no_cache: true,
                user_agent: None,
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--mobile", "--app", "index.html", "app.softn"])),
            Ok(CliAction::Run {
                url: "index.html".into(),
                mobile: true,
                incognito: false,
                viewport: None,
                kiosk: false,
                app: true,
                app_files: vec!["app.softn".into()],
                clear_cache: false,
                clear_data: false,
                no_cache: false,
                user_agent: None,
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--viewport", "390x844", "--clear-cache", "https://example.com"])),
            Ok(CliAction::Run {
                url: "https://example.com".into(),
                mobile: false,
                incognito: false,
                viewport: Some((390, 844)),
                kiosk: false,
                app: false,
                app_files: vec![],
                clear_cache: true,
                clear_data: false,
                no_cache: false,
                user_agent: None,
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--user-agent", "firefox", "https://example.com"])),
            Ok(CliAction::Run {
                url: "https://example.com".into(),
                mobile: false,
                incognito: false,
                viewport: None,
                kiosk: false,
                app: false,
                app_files: vec![],
                clear_cache: false,
                clear_data: false,
                no_cache: false,
                user_agent: Some(settings::preset_user_agent("firefox").unwrap().to_string()),
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--mobile", "--incognito", "--screenshot", "out.png", "https://example.com"])),
            Ok(CliAction::Screenshot {
                out: "out.png".into(),
                url: "https://example.com".into(),
                width: MOBILE_WINDOW_SIZE.0,
                height: MOBILE_WINDOW_SIZE.1,
                mobile: true,
                incognito: true,
                no_chrome: false,
                clear_cache: false,
                clear_data: false,
                no_cache: false,
                user_agent: None,
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--mobile", "--app", "--screenshot", "out.png", "index.html"])),
            Ok(CliAction::Screenshot {
                out: "out.png".into(),
                url: "index.html".into(),
                width: MOBILE_WINDOW_SIZE.0,
                height: MOBILE_WINDOW_SIZE.1,
                mobile: true,
                incognito: false,
                no_chrome: true,
                clear_cache: false,
                clear_data: false,
                no_cache: false,
                user_agent: None,
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--kiosk", "--app", "file:///app/softn/index.html", "/app/softn/examples/Fieldnotes.softn"])),
            Ok(CliAction::Run {
                url: "file:///app/softn/index.html".into(),
                mobile: false,
                incognito: false,
                viewport: None,
                kiosk: true,
                app: true,
                app_files: vec!["/app/softn/examples/Fieldnotes.softn".into()],
                clear_cache: false,
                clear_data: false,
                no_cache: false,
                user_agent: None,
            })
        );
        assert!(parse_cli_args(&s(&["--viewport", "bad"])).is_err());
        assert!(strip_js_shim("  // comment\n  var x = `line1\n  // keep\nline2`;\n").contains("  // keep\n"));
        assert!(!strip_js_shim("  // comment\n  var x = 1;\n").contains("// comment"));
    }

    #[test]
    fn toolbar_includes_mobile_view_and_clear_cache_controls() {
        tabs::init("https://example.com/");
        let out = toolbar_markup("https://example.com/");
        assert!(out.contains(r#"id="__zipp_tabbar""#));
        assert!(out.contains(r#"id="__zipp_new_tab_btn""#));
        assert!(out.contains(r#"href="zipp-nav:new-tab?__zipp_chrome="#));
        assert!(out.contains(r#"href="zipp-nav:switch-tab?id="#));
        assert!(out.contains(r#"href="zipp-nav:close-tab?id="#));
        assert!(out.contains(r#"id="__zipp_home_button""#));
        assert!(out.contains(r#"id="__zipp_incognito_button""#));
        assert!(out.contains(r#"id="__zipp_settings_button""#));
        assert!(out.contains(r#"id="__zipp_mobile_button""#));
        assert!(out.contains(r#"href="zipp-view:mobile""#));
        assert!(out.contains(r#"id="__zipp_cache_button""#));
        assert!(out.contains(r#"href="zipp-nav:clear-cache?__zipp_chrome="#));
        assert!(out.contains(r#"href="zipp-nav:clear-data?__zipp_chrome="#));
        assert!(out.contains(r#"href="zipp-nav:settings?__zipp_chrome="#));
        assert!(out.contains(r#"id="__zipp_console_copy""#));
        assert!(out.contains(r#"href="zipp-console:copy""#));
        assert!(out.contains(r#"href="zipp-nav:incognito?__zipp_chrome="#));
        assert!(out.contains(r#"id="__zipp_url_input""#));
        assert!(out.contains(r#"value="https://example.com/""#));

        // New Tab keeps the address bar blank (no "zipp:newtab" prefilled) with a placeholder.
        let newtab_bar = toolbar_markup(tabs::NEW_TAB_URL);
        assert!(newtab_bar.contains(r#"id="__zipp_url_input" type="text" name="__nav_url" value="" placeholder="Search or enter URL...""#));
        assert!(!newtab_bar.contains(r#"value="zipp:newtab""#));
    }

    #[test]
    fn properties_page_and_internal_url_normalization() {
        assert_eq!(normalize_url("about:newtab"), "zipp:newtab");
        assert_eq!(normalize_url("about:blank"), "zipp:newtab");
        assert_eq!(normalize_url("about:settings"), "zipp:settings");
        assert_eq!(normalize_url("about:history"), "zipp:history");
        assert_eq!(normalize_url("zipp:properties"), "zipp:settings");
        let newtab = internal_page_html("zipp:newtab", None, None, None).expect("newtab page html");
        assert!(newtab.contains("ZIPP Browser"));
        assert!(newtab.contains("Part of the ZIPP Project"));
        assert!(newtab.contains("Quick Access"));
        assert!(newtab.contains(r#"name="__nav_url""#));
        assert!(newtab.contains("Ctrl+T"));
        assert!(newtab.contains(r#"action="zipp:newtab""#));
        assert!(!newtab.contains(r#"action="https://lance.name""#));
        assert_eq!(settings::DEFAULT_START_PAGE, "zipp:newtab");
        let html = internal_page_html("zipp:settings", Some("Start page saved"), None, Some("https://softn.com"))
            .expect("properties page html");
        assert!(html.contains("Start Page"));
        assert!(html.contains("Cache &amp; Storage Management"));
        assert!(html.contains("Browsing History"));
        assert!(html.contains("New Incognito Window"));
        assert!(html.contains("Start page saved"));
        assert!(html.contains("Use Current Page"));
        assert!(!html.contains("Default (lance.name)"));
    }

    #[test]
    fn end_to_end_cookies_sessions_headers_and_http_cache() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let port = listener.local_addr().unwrap().port();
        let asset_hits = Arc::new(AtomicUsize::new(0));
        let asset_hits_srv = Arc::clone(&asset_hits);

        let handle = std::thread::spawn(move || {
            for _ in 0..16 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let cookie_hdr = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                    .map(|l| l[7..].trim().to_string())
                    .unwrap_or_default();
                let auth_hdr = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("x-token:"))
                    .map(|l| l[8..].trim().to_string())
                    .unwrap_or_default();

                let resp = match (method, path) {
                    ("POST", "/login") => {
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: sid=sess_42; Path=/; HttpOnly\r\nSet-Cookie: user=alice; Path=/; Max-Age=3600\r\nX-Session-State: active\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}".to_string()
                    }
                    ("GET", "/me") => {
                        let body = format!(
                            "{{\"cookie\":{},\"token\":{}}}",
                            json_quote(&cookie_hdr),
                            json_quote(&auth_hdr)
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    ("GET", "/cached.js") => {
                        let hits = asset_hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
                        let body = format!("// hit {hits}");
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nCache-Control: public, max-age=3600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    ("POST", "/logout") => {
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: sid=; Path=/; Max-Age=0; HttpOnly\r\nSet-Cookie: user=; Path=/; Max-Age=0\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}".to_string()
                    }
                    ("GET", "/binary.softn") => {
                        let bin: [u8; 8] = [0x50, 0x4b, 0x03, 0x04, 0x00, 0xff, 0x80, 0xfe];
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: public, max-age=600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bin.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&bin);
                        continue;
                    }
                    ("GET", "/done") => {
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                        break;
                    }
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let base = format!("http://127.0.0.1:{port}");
        let page = format!("{base}/app");
        set_thread_page(page.clone());
        DOC_URL.with(|d| *d.borrow_mut() = url::Url::parse(&page).ok());
        zipp_shell::cache::clear();

        // 1. Login sets HttpOnly session cookie + persistent user cookie + custom response header.
        let login_res = browser_host_call(
            "http",
            &[
                "POST".into(),
                format!("{base}/login"),
                "{}".into(),
                "application/json".into(),
                "same-origin".into(),
                "{}".into(),
            ],
        )
        .expect("login");
        let login_json: serde_json::Value = serde_json::from_str(&login_res).unwrap();
        assert_eq!(login_json["status"], 200);
        assert_eq!(login_json["headers"]["x-session-state"], "active");
        // Set-Cookie must never be exposed in Response.headers.
        assert!(login_json["headers"].get("set-cookie").is_none());

        // 2. Same-origin GET sends BOTH HttpOnly and non-HttpOnly cookies + custom request header.
        let me_res = browser_host_call(
            "http",
            &[
                "GET".into(),
                format!("{base}/me"),
                String::new(),
                String::new(),
                "same-origin".into(),
                r#"{"X-Token":"jwt-99"}"#.into(),
            ],
        )
        .expect("me");
        let me_json: serde_json::Value = serde_json::from_str(&me_res).unwrap();
        let me_body: serde_json::Value = serde_json::from_str(me_json["body"].as_str().unwrap()).unwrap();
        let sent_cookie = me_body["cookie"].as_str().unwrap();
        assert!(sent_cookie.contains("sid=sess_42"), "missing HttpOnly session cookie: {sent_cookie}");
        assert!(sent_cookie.contains("user=alice"), "missing user cookie: {sent_cookie}");
        assert_eq!(me_body["token"], "jwt-99");

        // 3. `credentials: "omit"` sends NO cookies even on same-origin.
        let omit_res = browser_host_call(
            "http",
            &[
                "GET".into(),
                format!("{base}/me"),
                String::new(),
                String::new(),
                "omit".into(),
                "{}".into(),
            ],
        )
        .expect("omit");
        let omit_json: serde_json::Value = serde_json::from_str(&omit_res).unwrap();
        let omit_body: serde_json::Value = serde_json::from_str(omit_json["body"].as_str().unwrap()).unwrap();
        assert_eq!(omit_body["cookie"], "");

        // 4. `document.cookie` hides HttpOnly `sid` and lets script add/read its own cookie.
        let doc_cookie = browser_host_call("cookie_get", std::slice::from_ref(&page)).unwrap();
        assert!(!doc_cookie.contains("sid="), "HttpOnly leaked to document.cookie: {doc_cookie}");
        assert!(doc_cookie.contains("user=alice"), "{doc_cookie}");
        let _ = browser_host_call("cookie_set", &[page.clone(), "ui=compact; Path=/".into()]);
        assert!(browser_host_call("cookie_get", std::slice::from_ref(&page)).unwrap().contains("ui=compact"));

        // 5. Persistent HTTP cache serves second fetch without hitting the server, and clear_browser_cache forces fresh fetch.
        let asset_url = format!("{base}/cached.js");
        let first = fetch(&asset_url).expect("first fetch");
        let second = fetch(&asset_url).expect("cached fetch");
        assert_eq!(first, "// hit 1");
        assert_eq!(second, "// hit 1");
        assert_eq!(asset_hits.load(Ordering::SeqCst), 1);

        clear_browser_cache();
        let third = fetch(&asset_url).expect("post-clear fetch");
        assert_eq!(third, "// hit 2");
        assert_eq!(asset_hits.load(Ordering::SeqCst), 2);

        // 5b. Caching a binary fetch via `http` must preserve exact raw bytes for `arrayBuffer()`/`fetch_bytes_with_mime`.
        let bin_url = format!("{base}/binary.softn");
        let _ = browser_host_call(
            "http",
            &[
                "GET".into(),
                bin_url.clone(),
                String::new(),
                String::new(),
                "same-origin".into(),
                "{}".into(),
            ],
        )
        .expect("binary http fetch");
        let (bstatus, _, bbytes) =
            fetch_bytes_with_mime(&bin_url, CredentialsMode::SameOrigin).expect("cached binary fetch");
        assert_eq!(bstatus, 200);
        assert_eq!(bbytes, vec![0x50, 0x4b, 0x03, 0x04, 0x00, 0xff, 0x80, 0xfe]);

        // 6. Per-origin sessionStorage survives across reads and clears on clear_sessions().
        let _ = browser_host_call("site_write", &["session".into(), "".into(), r#"{"step":"2"}"#.into()]);
        let sess = browser_host_call("site_read", &["session".into(), "".into()]).unwrap();
        assert_eq!(sess, r#"{"step":"2"}"#);
        site_storage::clear_sessions();
        assert_eq!(browser_host_call("site_read", &["session".into(), "".into()]).unwrap(), "");

        // 7. Logout clears session cookies via Max-Age=0.
        let _ = browser_host_call("http", &["POST".into(), format!("{base}/logout"), String::new(), String::new(), "same-origin".into(), "{}".into()]);
        let after_logout = browser_host_call("http", &["GET".into(), format!("{base}/me"), String::new(), String::new(), "same-origin".into(), "{}".into()]).unwrap();
        let after_json: serde_json::Value = serde_json::from_str(&after_logout).unwrap();
        let after_body: serde_json::Value = serde_json::from_str(after_json["body"].as_str().unwrap()).unwrap();
        assert!(!after_body["cookie"].as_str().unwrap().contains("sid=sess_42"));

        let _ = fetch(&format!("{base}/done"));
        let _ = handle.join();
    }

    #[test]
    fn round1_form_post_login_prg_redirects_utc_logout_tab_session_and_xfo() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut lines = req.lines();
                let first = lines.next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let mut cookie_hdr = String::new();
                let mut ct_hdr = String::new();
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("cookie") {
                            cookie_hdr = v.trim().to_string();
                        } else if k.eq_ignore_ascii_case("content-type") {
                            ct_hdr = v.trim().to_string();
                        }
                    }
                }
                let body = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                let resp = match (method, path) {
                    ("GET", "/login") => concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/html\r\n",
                        "Set-Cookie: __Host-csrf=tok42; Path=/; Secure; HttpOnly\r\n",
                        "Set-Cookie: theme=dark; Path=/\r\n",
                        "Content-Length: 19\r\nConnection: close\r\n\r\n",
                        "<html>Login!</html>"
                    )
                    .to_string(),
                    ("POST", "/login") => {
                        let has_csrf = cookie_hdr.contains("__Host-csrf=tok42");
                        let has_creds = body.contains("email=alice%40example.com")
                            && body.contains("password=secret123")
                            && !body.contains("+secret123");
                        if has_csrf && has_creds && ct_hdr.contains("application/x-www-form-urlencoded") {
                            concat!(
                                "HTTP/1.1 302 Found\r\n",
                                "Location: /dashboard#welcome\r\n",
                                "Set-Cookie: sid=sess_r1; Path=/; HttpOnly; SameSite=Lax\r\n",
                                "Content-Length: 0\r\nConnection: close\r\n\r\n"
                            )
                            .to_string()
                        } else {
                            let err = format!("bad login: csrf={has_csrf} ct={ct_hdr} body={body}");
                            format!(
                                "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",
                                err.len()
                            )
                        }
                    }
                    ("GET", "/dashboard") => {
                        if cookie_hdr.contains("sid=sess_r1") {
                            let html = "<html><title>Dashboard</title><body>Welcome alice!</body></html>";
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: max-age=300\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                                html.len()
                            )
                        } else {
                            "HTTP/1.1 401 Unauthorized\r\nContent-Type: text/html\r\nContent-Length: 12\r\nConnection: close\r\n\r\nUnauthorized".to_string()
                        }
                    }
                    ("POST", "/api/bounce") => {
                        "HTTP/1.1 307 Temporary Redirect\r\nLocation: /api/echo\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                    }
                    ("GET", "/api/bounce") => {
                        "HTTP/1.1 302 Found\r\nLocation: /api/echo\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                    }
                    ("POST", "/api/echo") => {
                        let out = format!(
                            "{{\"method\":\"POST\",\"body\":{},\"authed\":{}}}",
                            json_quote(body),
                            cookie_hdr.contains("sid=sess_r1")
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                            out.len()
                        )
                    }
                    ("POST", "/logout") => concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: application/json\r\n",
                        "Set-Cookie: sid=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 UTC\r\n",
                        "Content-Length: 11\r\nConnection: close\r\n\r\n",
                        "{\"ok\":true}"
                    )
                    .to_string(),
                    ("GET", "/done") => {
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                        break;
                    }
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let base = format!("http://127.0.0.1:{port}");
        let login_url = format!("{base}/login");
        let _page_guard = ThreadPageGuard::enter(&login_url);
        zipp_shell::cache::clear();

        // 1. GET /login sets __Host-csrf (loopback trustworthy origin!) + theme=dark.
        let login_doc = viewers::fetch_document_with_request(&login_url, None, None, true).expect("GET /login");
        assert!(login_doc.html.contains("Login!"));
        let dc = zipp_shell::cookies::jar().document_cookie(&url::Url::parse(&login_url).unwrap());
        assert!(dc.contains("theme=dark") && !dc.contains("__Host-csrf"), "doc cookie: {dc}");

        // 2. Native HTML form POST /login -> 302 PRG redirect -> GET /dashboard#welcome with HttpOnly session cookie!
        let mut form = zipp_dom::traits_src::net::FormData::new();
        form.0.push(zipp_dom::traits_src::net::Entry {
            name: "email".into(),
            value: zipp_dom::traits_src::net::EntryValue::String("alice@example.com".into()),
        });
        form.0.push(zipp_dom::traits_src::net::Entry {
            name: "password".into(),
            value: zipp_dom::traits_src::net::EntryValue::String("secret123".into()),
        });
        let (ct, body) = viewers::encode_form_body("application/x-www-form-urlencoded", &form);
        let dash = viewers::fetch_document_with_request(
            &login_url,
            Some(viewers::FormPostPayload { content_type: ct, body }),
            Some(&login_url),
            true,
        )
        .expect("POST /login");
        assert_eq!(dash.final_url, format!("{base}/dashboard#welcome"));
        assert!(dash.html.contains("Welcome alice!"), "got: {}", dash.html);

        // 3. JS fetch POST 307 redirect preserves method, body & cookies and sets redirected=true & final url!
        let _dash_guard = ThreadPageGuard::enter(&dash.final_url);
        let bounce_res = browser_host_call(
            "http",
            &[
                "POST".into(),
                format!("{base}/api/bounce"),
                "hello=world".into(),
                "application/x-www-form-urlencoded".into(),
                "same-origin".into(),
                "{}".into(),
                r#"{"redirect":"follow"}"#.into(),
            ],
        )
        .expect("307 bounce");
        let bounce_json: serde_json::Value = serde_json::from_str(&bounce_res).unwrap();
        assert_eq!(bounce_json["redirected"], true);
        assert_eq!(bounce_json["url"], format!("{base}/api/echo"));
        let echo_body: serde_json::Value = serde_json::from_str(bounce_json["body"].as_str().unwrap()).unwrap();
        assert_eq!(echo_body["method"], "POST");
        assert_eq!(echo_body["body"], "hello=world");
        assert_eq!(echo_body["authed"], true);
        let body_id = bounce_json["bodyId"].as_u64().unwrap();
        assert!(body_id > 0);
        assert_eq!(
            read_fetch_body(body_id).unwrap().as_slice(),
            bounce_json["body"].as_str().unwrap().as_bytes()
        );

        // 4. fetch redirect: "manual" returns opaqueredirect; "error" rejects!
        let manual_res = browser_host_call(
            "http",
            &[
                "GET".into(),
                format!("{base}/api/bounce"),
                String::new(),
                String::new(),
                "same-origin".into(),
                "{}".into(),
                r#"{"redirect":"manual"}"#.into(),
            ],
        )
        .expect("manual redirect");
        let manual_json: serde_json::Value = serde_json::from_str(&manual_res).unwrap();
        assert_eq!(manual_json["type"], "opaqueredirect");
        assert_eq!(manual_json["status"], 0);

        let err_res = browser_host_call(
            "http",
            &[
                "GET".into(),
                format!("{base}/api/bounce"),
                String::new(),
                String::new(),
                "same-origin".into(),
                "{}".into(),
                r#"{"redirect":"error"}"#.into(),
            ],
        );
        assert!(err_res.is_err(), "redirect:error must fail");

        // 5. Logout with `Expires=Thu, 01 Jan 1970 00:00:00 UTC` clears `sid` AND invalidates cached /dashboard!
        let _ = browser_host_call(
            "http",
            &[
                "POST".into(),
                format!("{base}/logout"),
                String::new(),
                String::new(),
                "same-origin".into(),
                "{}".into(),
            ],
        )
        .expect("logout");
        let after = viewers::fetch_document_with_request(&format!("{base}/dashboard"), None, None, true)
            .expect("GET /dashboard post-logout");
        assert!(
            after.html.contains("Unauthorized"),
            "cached pre-logout dashboard leaked or UTC Expires failed: {}",
            after.html
        );

        // 6. Per-tab `sessionStorage` isolation & cleanup on tab close.
        let origin_doc = url::Url::parse(&dash.final_url).unwrap();
        {
            let _t1 = site_storage::TabIdGuard::enter(101);
            site_storage::write(&origin_doc, "session", "", Some(r#"{"pkce":"tab1"}"#.into())).unwrap();
            assert_eq!(
                site_storage::read(&origin_doc, "session", "").unwrap().as_deref(),
                Some(r#"{"pkce":"tab1"}"#)
            );
        }
        {
            let _t2 = site_storage::TabIdGuard::enter(202);
            assert_eq!(site_storage::read(&origin_doc, "session", "").unwrap(), None);
        }
        site_storage::clear_tab_session(101);
        {
            let _t1 = site_storage::TabIdGuard::enter(101);
            assert_eq!(site_storage::read(&origin_doc, "session", "").unwrap(), None);
        }

        // 7. `X-Frame-Options` & CSP `frame-ancestors` enforcement across full ancestor chain.
        let frame_u = url::Url::parse("https://bank.example/embed").unwrap();
        let same_p = url::Url::parse("https://bank.example/app").unwrap();
        let evil_p = url::Url::parse("https://evil.example/").unwrap();
        let mut h_deny = reqwest::header::HeaderMap::new();
        h_deny.insert("x-frame-options", reqwest::header::HeaderValue::from_static("DENY"));
        assert!(iframe_framing_allowed(&h_deny, &frame_u, std::slice::from_ref(&same_p)).is_err());
        let mut h_same = reqwest::header::HeaderMap::new();
        h_same.insert("x-frame-options", reqwest::header::HeaderValue::from_static("SAMEORIGIN"));
        assert!(iframe_framing_allowed(&h_same, &frame_u, std::slice::from_ref(&same_p)).is_ok());
        assert!(iframe_framing_allowed(&h_same, &frame_u, std::slice::from_ref(&evil_p)).is_err());
        // Nested clickjacking (`evil -> bank -> bank`) MUST be blocked!
        assert!(iframe_framing_allowed(&h_same, &frame_u, &[evil_p.clone(), same_p.clone()]).is_err());
        let mut h_csp = reqwest::header::HeaderMap::new();
        h_csp.insert(
            "content-security-policy",
            reqwest::header::HeaderValue::from_static("frame-ancestors 'self' https://partner.example"),
        );
        assert!(iframe_framing_allowed(&h_csp, &frame_u, std::slice::from_ref(&same_p)).is_ok());
        assert!(iframe_framing_allowed(&h_csp, &frame_u, std::slice::from_ref(&evil_p)).is_err());
        assert!(iframe_framing_allowed(&h_csp, &frame_u, &[evil_p.clone(), same_p.clone()]).is_err());

        // Wildcard scheme+subdomain CSP3 `frame-ancestors https://*.yahoo.com`
        let mut h_wild = reqwest::header::HeaderMap::new();
        h_wild.insert(
            "content-security-policy",
            reqwest::header::HeaderValue::from_static("frame-ancestors https://*.yahoo.com https://*.ouryahoo.com"),
        );
        let yahoo_www = url::Url::parse("https://www.yahoo.com/games/play/circuits/").unwrap();
        let yahoo_sub = url::Url::parse("https://au.games.yahoo.com/").unwrap();
        let yahoo_http = url::Url::parse("http://www.yahoo.com/").unwrap();
        let yahoo_lookalike = url::Url::parse("https://evilyahoo.com/").unwrap();
        let yahoo_apex = url::Url::parse("https://yahoo.com/").unwrap();
        assert!(iframe_framing_allowed(&h_wild, &frame_u, std::slice::from_ref(&yahoo_www)).is_ok());
        assert!(iframe_framing_allowed(&h_wild, &frame_u, std::slice::from_ref(&yahoo_sub)).is_ok());
        assert!(iframe_framing_allowed(&h_wild, &frame_u, std::slice::from_ref(&yahoo_http)).is_err());
        assert!(iframe_framing_allowed(&h_wild, &frame_u, std::slice::from_ref(&yahoo_lookalike)).is_err());
        assert!(iframe_framing_allowed(&h_wild, &frame_u, std::slice::from_ref(&yahoo_apex)).is_err());

        let _ = fetch(&format!("{base}/done"));
        let _ = handle.join();
    }

    #[test]
    fn round5_utf8_parsers_fetch_body_isolation_and_js_opt_parens() {
        // 1. S8: Multi-byte UTF-8 boundaries must never panic in HTML/CSS/meta parsers.
        let utf8_4096 = format!("{}<base href=\"https://example.com/\">", "é".repeat(2050));
        let _ = extract_base_url(&utf8_4096, "https://fallback.example/");
        let _ = extract_meta_refresh(
            "<meta http-equiv=\"refresh\" content=\"0;ééé\">",
            "https://example.com/",
        );
        let _ = extract_css_import_urls("@import ééé;".as_bytes(), "https://example.com/");

        // 2. S2: FETCH_BODIES entries are isolated by (scope, origin) and cleaned on scope drop.
        let s1 = async_fetch::new_scope();
        let s2 = async_fetch::new_scope();
        let body_id = {
            let _pg = ThreadPageGuard::enter("https://bank.example/app");
            let _sg = async_fetch::ScopeGuard::enter(s1);
            store_fetch_body(b"secret-token".to_vec())
        };
        assert_ne!(body_id, 0);
        // Same scope + same origin reads successfully.
        {
            let _pg = ThreadPageGuard::enter("https://bank.example/other");
            let _sg = async_fetch::ScopeGuard::enter(s1);
            assert_eq!(
                read_fetch_body(body_id).as_deref().map(Vec::as_slice),
                Some(b"secret-token".as_slice())
            );
        }
        // Cross-origin cannot read even with same scope.
        {
            let _pg = ThreadPageGuard::enter("https://evil.example/");
            let _sg = async_fetch::ScopeGuard::enter(s1);
            assert!(read_fetch_body(body_id).is_none());
        }
        // Different tab/scope cannot read even on same origin.
        {
            let _pg = ThreadPageGuard::enter("https://bank.example/app");
            let _sg = async_fetch::ScopeGuard::enter(s2);
            assert!(read_fetch_body(body_id).is_none());
        }
        // Dropping scope purges its bodies.
        async_fetch::drop_scope(s1);
        {
            let _pg = ThreadPageGuard::enter("https://bank.example/app");
            let _sg = async_fetch::ScopeGuard::enter(s1);
            assert!(read_fetch_body(body_id).is_none());
        }

        // 3. S12: js_opt parenthesizes SequenceExpression computed keys & spread arguments.
        let mut fields = String::from("var o = { [(1, 'a')]: 1, ...(2, { b: 2 })");
        for i in 0..500 {
            fields.push_str(&format!(", key_item_{i}: {i}"));
        }
        fields.push_str(" }; var ok = o.a === 1 && o.b === 2 && o.key_item_499 === 499;");
        let rewritten = js_opt::prepare_script(&fields);
        assert!(
            rewritten.contains("Object.defineProperty(__zo,(1, 'a')"),
            "computed SequenceExpression key must be parenthesized: {}",
            &rewritten[..rewritten.len().min(300)]
        );
        assert!(
            rewritten.contains("Object.assign(__zo,(2, { b: 2 }))"),
            "spread SequenceExpression argument must be parenthesized: {}",
            &rewritten[..rewritten.len().min(300)]
        );
        let mut st = compile_script(&rewritten).expect("rewritten object IIFE compiles");
        st.run_init().unwrap();
        assert_eq!(st.run_script("ok").unwrap(), JsValue::Bool(true));
    }

    #[test]
    fn audit_regression_security_sandbox_csp_xfo_nocors_prerender_and_crypto() {
        // 1. prerender_linked_pages handles trailing/unclosed `href="` and UTF-8 without panicking.
        prerender_linked_pages("<a href=\"", "https://example.com/");
        prerender_linked_pages("<a href=\"é", "https://example.com/");

        // 2. CSP comma-separated policies, schemeless https->http downgrade block, and comma XFO.
        let frame_https = url::Url::parse("https://frame.example/embed").unwrap();
        let anc_http = vec![url::Url::parse("http://parent.example/").unwrap()];
        let anc_https = vec![url::Url::parse("https://parent.example/").unwrap()];
        let mut h_csp = reqwest::header::HeaderMap::new();
        h_csp.insert(
            "content-security-policy",
            reqwest::header::HeaderValue::from_static("frame-ancestors parent.example"),
        );
        assert!(
            iframe_framing_allowed(&h_csp, &frame_https, &anc_http).is_err(),
            "schemeless CSP host-source must not downgrade https frame to http ancestor"
        );
        assert!(iframe_framing_allowed(&h_csp, &frame_https, &anc_https).is_ok());

        let mut h_multi = reqwest::header::HeaderMap::new();
        h_multi.insert(
            "content-security-policy",
            reqwest::header::HeaderValue::from_static(
                "frame-ancestors https://parent.example, frame-ancestors 'none'",
            ),
        );
        assert!(
            iframe_framing_allowed(&h_multi, &frame_https, &anc_https).is_err(),
            "comma-separated second CSP policy must be enforced"
        );

        let mut h_xfo = reqwest::header::HeaderMap::new();
        h_xfo.insert(
            "x-frame-options",
            reqwest::header::HeaderValue::from_static("SAMEORIGIN, DENY"),
        );
        assert!(
            iframe_framing_allowed(&h_xfo, &frame_https, std::slice::from_ref(&frame_https)).is_err(),
            "comma-separated X-Frame-Options: DENY must be enforced"
        );

        // 3. NoCors rejects PUT and strips non-safelisted headers & Content-Type.
        let _pg = ThreadPageGuard::enter("https://app.example/");
        let put_err = prepare_http_request(&[
            "PUT".into(),
            "https://api.other.example/x".into(),
            "body".into(),
            "application/json".into(),
            "same-origin".into(),
            r#"{"X-Secret":"1"}"#.into(),
            r#"{"mode":"no-cors"}"#.into(),
        ]);
        assert!(put_err.is_err(), "PUT must be rejected in no-cors mode");
        let post_ok = prepare_http_request(&[
            "POST".into(),
            "https://api.other.example/x".into(),
            "body".into(),
            "application/json".into(),
            "same-origin".into(),
            r#"{"X-Secret":"1","Accept-Language":"en"}"#.into(),
            r#"{"mode":"no-cors"}"#.into(),
        ]);
        match post_ok {
            Ok(PreparedHttp::Network(req)) => {
                assert!(req.content_type.is_empty(), "non-safelisted Content-Type must be stripped in no-cors");
                assert!(
                    req.extra_headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("x-secret")),
                    "non-safelisted headers must be stripped in no-cors: {:?}",
                    req.extra_headers
                );
            }
            _ => panic!("expected PreparedHttp::Network for POST no-cors"),
        }

        // 4. SandboxFlags::intersect strictly tightens child sandboxes.
        let parent = SandboxFlags::from_attr(Some("allow-scripts allow-forms"), false);
        let child = SandboxFlags::from_attr(Some("allow-scripts allow-same-origin allow-popups"), true);
        let eff = parent.intersect(child);
        assert!(eff.scripts && !eff.same_origin && !eff.forms && !eff.popups && !eff.allow_fullscreen);

        // 5. crypto::pbkdf2_bytes caps excessive output length & TabHistory::go avoids signed overflow.
        assert!(crypto::pbkdf2_bytes("SHA-256", b"pw", b"salt", 1, (2 * 1024 * 1024) * 8).is_err());

        // 6. js_opt skips `super.__proto__ = x`, handles chained `.__proto__ =`, and rejects unsafe JSON keys.
        let sup = "class A {} class B extends A { f(x) { super.__proto__ = x; } }";
        let sup_out = js_opt::prepare_script(sup);
        assert!(sup_out.contains("super.__proto__ = x"), "must not rewrite super.__proto__: {sup_out}");
        let chained = "var a = {}, b = {}, c = {}; a.__proto__ = b.__proto__ = c;";
        let chained_out = js_opt::prepare_script(chained);
        assert_eq!(chained_out.matches("__zippSetProto").count(), 2, "got: {chained_out}");
    }

    #[test]
    fn zbc_dom_shim_boot_and_cors_cached_headers_validation() {
        // 1. Precompiled ZBC DOM shim boots cleanly and picks up per-page `page_init`.
        let init_json = build_page_init_json(
            "<html><head><title>ZBC Parity</title></head><body></body></html>",
            "https://example.test/path?q=1",
            (1280, 720),
        );
        let _ig = PageInitGuard::enter(&init_json);
        let (mut state, _) = boot_dom_shim_state().expect("boot_dom_shim_state should succeed");
        state.set_host_call_ctx(Box::new(browser_host_call_ctx));
        state.run_init().expect("ZBC DOM shim run_init should succeed");
        let summary = state
            .run_script(
                "document.title + '|' + location.href + '|' + window.innerWidth + 'x' + window.innerHeight",
            )
            .expect("script against ZBC-booted shim should succeed");
        assert_eq!(
            summary.as_str(),
            Some("ZBC Parity|https://example.test/path?q=1|1280x720")
        );

        // 1b. Verify an iframe sandbox (`is_subdocument = true`) boots the full DOM shim
        // cleanly without tripping the memory budget on x86-64 JIT register reservation.
        let mut iframe_sb = js_sandbox::SandboxContext::new(0, true);
        let (mut iframe_state, _) = boot_dom_shim_state().expect("dom shim program");
        iframe_sb.attach(&mut iframe_state, js_sandbox::SliceBudget::init().max_steps);
        iframe_state.set_host_call_ctx(Box::new(browser_host_call_ctx));
        match iframe_sb.run_slice(&mut iframe_state, js_sandbox::SliceBudget::init(), |vm| vm.run_init()) {
            js_sandbox::SliceOutcome::Ok(Ok(_)) => {}
            js_sandbox::SliceOutcome::Ok(Err(e)) => panic!("iframe DOM shim init error: {e}"),
            js_sandbox::SliceOutcome::TimedOut { reason, .. } => {
                panic!("iframe DOM shim init timed out: {reason}")
            }
            js_sandbox::SliceOutcome::Panicked | js_sandbox::SliceOutcome::Quarantined => {
                panic!("iframe DOM shim init quarantined/panicked")
            }
        }

        // 2. Cross-origin CORS cache header validation matches Fetch §4.9.
        let wild = vec![("access-control-allow-origin".into(), "*".into())];
        assert!(cors_allows_cached_headers(&wild, "https://a.example", CredentialsMode::SameOrigin));
        assert!(!cors_allows_cached_headers(&wild, "https://a.example", CredentialsMode::Include));

        let exact = vec![
            ("access-control-allow-origin".into(), "https://a.example".into()),
            ("access-control-allow-credentials".into(), "true".into()),
        ];
        assert!(cors_allows_cached_headers(&exact, "https://a.example", CredentialsMode::Include));
        assert!(!cors_allows_cached_headers(&exact, "https://b.example", CredentialsMode::Include));
        assert!(!cors_allows_cached_headers(&exact, "https://b.example", CredentialsMode::SameOrigin));

        let dup = vec![
            ("access-control-allow-origin".into(), "*".into()),
            ("access-control-allow-origin".into(), "*".into()),
        ];
        assert!(!cors_allows_cached_headers(&dup, "https://a.example", CredentialsMode::SameOrigin));
    }
}
