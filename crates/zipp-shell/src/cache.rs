//! Persistent HTTP & asset cache for Zipp Browser (`<profile>/cache/`).
//!
//! Combines a bounded in-memory LRU cache (fast path for hot subresources like
//! ES modules, stylesheets, images, fonts, and 3D `.glb`/`.hdr` assets) with a
//! persistent disk store honoring RFC 9111 HTTP caching semantics:
//!
//! - `Cache-Control: no-store` -> never stored
//! - `Cache-Control: no-cache` / `max-age=0` -> stored for conditional
//!   revalidation (`If-None-Match` / `If-Modified-Since` -> `304 Not Modified`)
//! - `Cache-Control: max-age=<N>` / `immutable` -> served fresh with zero
//!   network round-trips until expiry
//! - Responses carrying `Set-Cookie` or `Vary: *` / `Vary: Cookie` /
//!   `Vary: Authorization` are never stored, keeping auth/session flows safe
//! - Bucketed by request kind (`"doc"` vs `"sub"`) so navigation HTML and
//!   script/API fetches for the same URL never collide
//! - Bounded disk (128 MiB) and memory (32 MiB) budgets with LRU eviction,
//!   plus [`clear`] for instant full cache purges.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;

/// Maximum in-memory cache bytes (64 MiB).
const MAX_MEM_BYTES: usize = 64 * 1024 * 1024;
/// Maximum in-memory entry count.
const MAX_MEM_ENTRIES: usize = 1024;
/// Maximum size of a single cached response (32 MiB — covers large SoftN game bundles).
const MAX_ENTRY_BYTES: usize = 32 * 1024 * 1024;
/// Default maximum persistent disk cache bytes (128 MiB).
const DEFAULT_MAX_DISK_BYTES: u64 = 128 * 1024 * 1024;
/// Heuristic freshness for static assets when server omits `Cache-Control` (5 min).
const STATIC_HEURISTIC_SECS: u64 = 300;
/// Default freshness when `Cache-Control: immutable` is sent without `max-age` (7 days).
const IMMUTABLE_DEFAULT_SECS: u64 = 7 * 24 * 3600;
/// Run a disk size trim at most every N writes to avoid scanning the directory on every asset.
const TRIM_EVERY_WRITES: u64 = 32;
/// Unique counter for atomic temp filenames during `write_disk()`.
static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// One cached HTTP response.
#[derive(Clone, Debug)]
pub struct CachedEntry {
    pub url: String,
    pub bucket: String,
    pub status: u16,
    pub content_type: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub stored_at: u64,
    pub expires_at: u64,
    pub must_revalidate: bool,
    pub private: bool,
    pub cookie_gen: u64,
    /// When the response varied on `Sec-Fetch-*`, the active document origin that
    /// stored it so cross-origin/cross-site callers never receive a mismatched copy.
    pub sec_fetch_origin: Option<String>,
    /// Safe response headers (`set-cookie`/`set-cookie2` stripped) preserved for
    /// cache hits and `304 Not Modified` header merging.
    pub headers: Vec<(String, String)>,
    pub body: Arc<Vec<u8>>,
}

#[cfg(feature = "cookies")]
#[inline]
fn current_doc_origin() -> String {
    crate::cookies::active_document_url()
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default()
}

#[cfg(not(feature = "cookies"))]
#[inline]
fn current_doc_origin() -> String {
    String::new()
}

#[cfg(feature = "cookies")]
#[inline]
fn current_cookie_gen() -> u64 {
    crate::cookies::generation()
}

#[cfg(not(feature = "cookies"))]
#[inline]
fn current_cookie_gen() -> u64 {
    0
}

fn collect_safe_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, val) in headers {
        let k = name.as_str().to_ascii_lowercase();
        if k == "set-cookie" || k == "set-cookie2" {
            continue;
        }
        if let Ok(v) = val.to_str() {
            out.push((k, sanitize_header(v)));
        }
    }
    out
}

fn merge_304_headers(prev: &[(String, String)], incoming: &HeaderMap) -> Vec<(String, String)> {
    let mut updated_names = HashSet::new();
    let mut out = Vec::new();
    for (name, val) in incoming {
        let k = name.as_str().to_ascii_lowercase();
        if k == "set-cookie" || k == "set-cookie2" {
            continue;
        }
        if let Ok(v) = val.to_str() {
            updated_names.insert(k.clone());
            out.push((k, sanitize_header(v)));
        }
    }
    for (k, v) in prev {
        if !updated_names.contains(k) {
            out.push((k.clone(), v.clone()));
        }
    }
    out
}

/// Result of looking up a URL in the cache.
#[derive(Debug)]
pub enum Lookup {
    /// Entry is still fresh; serve directly without contacting the origin.
    Fresh(CachedEntry),
    /// Entry is stale (or `no-cache`) and has validators (`ETag` / `Last-Modified`);
    /// send a conditional request and call [`HttpCache::revalidate_304`] on 304.
    Revalidate(CachedEntry),
    /// Not cached or expired without validators.
    Miss,
}

/// Snapshot of cache occupancy and hit/miss counters.
#[derive(Clone, Copy, Debug, Default)]
pub struct CacheStats {
    pub mem_entries: usize,
    pub mem_bytes: usize,
    pub disk_entries: usize,
    pub disk_bytes: u64,
    pub hits: u64,
    pub revalidated: u64,
    pub misses: u64,
}

struct MemState {
    entries: HashMap<String, (u64, CachedEntry)>,
    /// Monotonic tick -> cache key index for O(log N) LRU eviction instead of O(N) scan.
    lru_order: BTreeMap<u64, String>,
    total_bytes: usize,
    tick: u64,
}

impl MemState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            lru_order: BTreeMap::new(),
            total_bytes: 0,
            tick: 0,
        }
    }

    fn get(&mut self, key: &str) -> Option<CachedEntry> {
        let (old_tick, entry) = {
            let slot = self.entries.get_mut(key)?;
            self.tick = self.tick.wrapping_add(1);
            let old = slot.0;
            slot.0 = self.tick;
            (old, slot.1.clone())
        };
        self.lru_order.remove(&old_tick);
        self.lru_order.insert(self.tick, key.to_string());
        Some(entry)
    }

    fn insert(&mut self, key: String, entry: CachedEntry) {
        let size = entry.body.len();
        if size > MAX_MEM_BYTES / 2 {
            // Evict any stale copy already in memory so an oversized update never leaves stale data behind.
            self.remove(&key);
            return;
        }
        if let Some((old_tick, old)) = self.entries.remove(&key) {
            self.lru_order.remove(&old_tick);
            self.total_bytes = self.total_bytes.saturating_sub(old.body.len());
        }
        while (self.total_bytes + size > MAX_MEM_BYTES || self.entries.len() >= MAX_MEM_ENTRIES)
            && !self.entries.is_empty()
        {
            let Some((_, oldest_key)) = self.lru_order.pop_first() else {
                break;
            };
            if let Some((_, old)) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(old.body.len());
            }
        }
        self.tick = self.tick.wrapping_add(1);
        self.total_bytes += size;
        self.lru_order.insert(self.tick, key.clone());
        self.entries.insert(key, (self.tick, entry));
    }

    fn remove(&mut self, key: &str) {
        if let Some((old_tick, old)) = self.entries.remove(key) {
            self.lru_order.remove(&old_tick);
            self.total_bytes = self.total_bytes.saturating_sub(old.body.len());
        }
    }

    fn clear(&mut self) -> (usize, u64) {
        let count = self.entries.len();
        let bytes = self.total_bytes as u64;
        self.entries.clear();
        self.lru_order.clear();
        self.total_bytes = 0;
        (count, bytes)
    }
}

enum DiskOp {
    Write { key: String, entry: Box<CachedEntry>, max_disk_bytes: u64 },
    Remove(String),
    Trim(u64),
    Flush(SyncSender<()>),
}

/// Persistent HTTP disk + memory cache.
pub struct HttpCache {
    dir: Option<PathBuf>,
    mem: Mutex<MemState>,
    /// In-memory index of existing `<key>.zcache` files so cold-load cache misses
    /// skip filesystem syscalls completely.
    disk_keys: Arc<RwLock<HashSet<String>>>,
    writer_tx: Mutex<Option<Sender<DiskOp>>>,
    writer_handle: Mutex<Option<JoinHandle<()>>>,
    disabled: AtomicBool,
    ua_tag: AtomicU64,
    max_disk_bytes: AtomicU64,
    writes_since_trim: AtomicU64,
    hits: AtomicU64,
    revalidated: AtomicU64,
    misses: AtomicU64,
}

impl Drop for HttpCache {
    fn drop(&mut self) {
        // Drop sender first so the background disk writer drains all queued writes and exits.
        if let Ok(mut tx) = self.writer_tx.lock() {
            tx.take();
        }
        if let Ok(mut h) = self.writer_handle.lock()
            && let Some(handle) = h.take()
        {
            let _ = handle.join();
        }
    }
}

static GLOBAL_CACHE: OnceLock<HttpCache> = OnceLock::new();

/// The browser's shared cache rooted at `<profile>/cache`.
pub fn global() -> &'static HttpCache {
    GLOBAL_CACHE.get_or_init(|| {
        let dir = crate::profile::dir().map(|d| d.join("cache"));
        HttpCache::with_dir(dir)
    })
}

/// Clear the browser's shared cache (memory + disk).
pub fn clear() -> (usize, u64) {
    global().clear()
}

/// Statistics for the browser's shared cache.
pub fn stats() -> CacheStats {
    global().stats()
}

/// Invalidate cached entries for `url` (both document and subresource buckets).
pub fn invalidate(url: &str) {
    global().invalidate_url(url);
}

/// Enable or disable caching globally (e.g. for `--no-cache` or settings).
pub fn set_disabled(disabled: bool) {
    global().set_disabled(disabled);
}

/// Whether caching is currently disabled.
pub fn is_disabled() -> bool {
    global().is_disabled()
}

/// Toggle desktop vs mobile User-Agent cache bucketing so `Vary: User-Agent`
/// responses never collide across view modes.
pub fn set_mobile_ua(mobile: bool) {
    global().set_mobile_ua(mobile);
}

/// Set the active browser User-Agent string for `Vary: User-Agent` cache bucketing.
/// Default desktop UA maps to tag `0` (preserving `"doc"`/`"sub"` keys); custom or
/// preset UAs (Firefox, Safari, Mobile, etc.) get isolated per-UA buckets.
pub fn set_user_agent(ua: &str) {
    global().set_user_agent(ua);
}

/// Configure the disk cache size ceiling in bytes (minimum 8 MiB) and trim if needed.
pub fn set_max_disk_bytes(bytes: u64) {
    global().set_max_disk_bytes(bytes);
}

/// Current disk cache size ceiling in bytes.
pub fn max_disk_bytes() -> u64 {
    global().max_disk_bytes()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Two independent 64-bit FNV-1a hashes combined into a 32-hex-char filename key.
/// Full URL & bucket are verified inside the file header to eliminate collisions.
fn cache_key(bucket: &str, url: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for b in bucket.bytes().chain([0xff]).chain(url.bytes()) {
        h1 = (h1 ^ b as u64).wrapping_mul(0x100000001b3);
        h2 = h2.rotate_left(7) ^ (b as u64).wrapping_mul(0x9e3779b97f4a7c15);
    }
    format!("{h1:016x}{h2:016x}")
}

fn sanitize_header(s: &str) -> String {
    s.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

fn looks_like_static_asset(url: &str, content_type: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    let static_ext = [
        ".js", ".mjs", ".css", ".wasm", ".softn", ".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg",
        ".ico", ".woff", ".woff2", ".ttf", ".otf", ".glb", ".gltf", ".hdr", ".mp3", ".m4a", ".mp4",
        ".ogg", ".wav", ".avif", ".bmp",
    ]
    .iter()
    .any(|ext| path.ends_with(ext));
    if static_ext {
        return true;
    }
    let ct = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(
        ct.as_str(),
        "text/css"
            | "text/javascript"
            | "application/javascript"
            | "application/x-javascript"
            | "application/wasm"
            | "font/woff"
            | "font/woff2"
            | "font/ttf"
            | "font/otf"
            | "application/font-woff"
            | "application/font-woff2"
            | "model/gltf-binary"
            | "model/gltf+json"
            | "image/vnd.radiance"
    ) || ct.starts_with("image/")
}

struct CacheDirectives {
    no_store: bool,
    no_cache: bool,
    public: bool,
    private: bool,
    must_revalidate: bool,
    immutable: bool,
    max_age: Option<u64>,
}

fn parse_cache_control(headers: &HeaderMap) -> CacheDirectives {
    let mut d = CacheDirectives {
        no_store: false,
        no_cache: false,
        public: false,
        private: false,
        must_revalidate: false,
        immutable: false,
        max_age: None,
    };
    for val in headers.get_all(reqwest::header::CACHE_CONTROL) {
        let Ok(raw) = val.to_str() else { continue };
        for token in raw.split(',') {
            let t = token.trim();
            if t.eq_ignore_ascii_case("no-store") {
                d.no_store = true;
            } else if t.eq_ignore_ascii_case("no-cache") {
                d.no_cache = true;
            } else if t.eq_ignore_ascii_case("public") {
                d.public = true;
            } else if t.eq_ignore_ascii_case("private") {
                d.private = true;
            } else if t.eq_ignore_ascii_case("must-revalidate") {
                d.must_revalidate = true;
            } else if t.eq_ignore_ascii_case("immutable") {
                d.immutable = true;
            } else if let Some((k, v)) = t.split_once('=') {
                let k = k.trim();
                if k.eq_ignore_ascii_case("max-age") {
                    if let Ok(secs) = v.trim().trim_matches('"').parse::<i64>() {
                        d.max_age = Some(secs.max(0) as u64);
                    }
                } else if k.eq_ignore_ascii_case("no-cache") {
                    d.no_cache = true;
                } else if k.eq_ignore_ascii_case("private") {
                    d.private = true;
                }
            }
        }
    }
    if let Some(pragma) = headers.get(reqwest::header::PRAGMA).and_then(|v| v.to_str().ok())
        && pragma.to_ascii_lowercase().contains("no-cache")
        && d.max_age.is_none()
    {
        d.no_cache = true;
    }
    d
}

fn parse_age_secs(headers: &HeaderMap) -> u64 {
    headers
        .get(reqwest::header::AGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn parse_month(s: &str) -> Option<u32> {
    match s.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn parse_hms(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let sec: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || h > 23 || m > 59 || sec > 60 {
        return None;
    }
    Some((h, m, sec.min(59)))
}

/// Parse an HTTP-date (`IMF-fixdate`, obsolete RFC 850, or ANSI C `asctime`) into Unix seconds.
fn parse_http_date(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (year, month, day, hms) = if let Some((_, rest)) = s.split_once(',') {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() == 5 && parts[4].eq_ignore_ascii_case("GMT") {
            // IMF-fixdate: `Sun, 06 Nov 1994 08:49:37 GMT`
            let day: u32 = parts[0].parse().ok()?;
            let month = parse_month(parts[1])?;
            let year: i64 = parts[2].parse().ok()?;
            (year, month, day, parts[3])
        } else if parts.len() == 3 && parts[2].eq_ignore_ascii_case("GMT") {
            // RFC 850: `Sunday, 06-Nov-94 08:49:37 GMT`
            let dmy: Vec<&str> = parts[0].split('-').collect();
            if dmy.len() != 3 {
                return None;
            }
            let day: u32 = dmy[0].parse().ok()?;
            let month = parse_month(dmy[1])?;
            let mut year: i64 = dmy[2].parse().ok()?;
            if dmy[2].len() == 2 {
                year += if year >= 70 { 1900 } else { 2000 };
            }
            (year, month, day, parts[1])
        } else {
            return None;
        }
    } else {
        // asctime: `Sun Nov  6 08:49:37 1994`
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.len() != 5 {
            return None;
        }
        let month = parse_month(parts[1])?;
        let day: u32 = parts[2].parse().ok()?;
        let year: i64 = parts[4].parse().ok()?;
        (year, month, day, parts[3])
    };
    if !(1970..=9999).contains(&year) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let (h, m, sec) = parse_hms(hms)?;
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    let secs = (days as u64)
        .checked_mul(86_400)?
        .checked_add(u64::from(h) * 3600 + u64::from(m) * 60 + u64::from(sec))?;
    Some(secs)
}

fn header_str(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_header)
}

/// Returns `(forbids_cache, varies_on_sec_fetch)`.
/// Responses varying on `Origin`, `Cookie`, `Authorization`, `Accept`,
/// `Accept-Language`, `*`, or custom headers are always rejected.
/// `Sec-Fetch-*` is rejected on `"doc"` (CSRF/Fetch-Metadata protection) and
/// forces memory-only `private` caching on `"sub"` (so Google Fonts CSS still
/// caches in memory while never persisting to disk or leaking across auth changes).
fn inspect_vary(headers: &HeaderMap, bucket: &str) -> (bool, bool) {
    let mut varies_sec_fetch = false;
    for val in headers.get_all(reqwest::header::VARY) {
        let Ok(s) = val.to_str() else { return (true, false) };
        for part in s.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            if p.eq_ignore_ascii_case("sec-fetch-dest")
                || p.eq_ignore_ascii_case("sec-fetch-mode")
                || p.eq_ignore_ascii_case("sec-fetch-site")
            {
                if bucket.starts_with("doc") {
                    return (true, true);
                }
                varies_sec_fetch = true;
                continue;
            }
            let safe = p.eq_ignore_ascii_case("accept-encoding")
                || p.eq_ignore_ascii_case("user-agent")
                || p.eq_ignore_ascii_case("upgrade-insecure-requests");
            if !safe {
                return (true, varies_sec_fetch);
            }
        }
    }
    (false, varies_sec_fetch)
}

/// Returns `true` if a speculative preload response is safe to deliver/reuse
/// (i.e. carries no `Set-Cookie`, no `Cache-Control: no-store`, and no
/// uncacheable `Vary` header).
pub fn is_preload_safe_response(headers: &HeaderMap) -> bool {
    if headers.contains_key(reqwest::header::SET_COOKIE) {
        return false;
    }
    let cc = parse_cache_control(headers);
    if cc.no_store {
        return false;
    }
    let (forbids, _) = inspect_vary(headers, "sub");
    !forbids
}

/// Returns `true` if an HTML document response is safe to keep in the fast
/// in-memory back/forward `PAGE_CACHE` (no `Set-Cookie`, no `no-store`/`no-cache`/`max-age=0`,
/// and no uncacheable `Vary` header).
pub fn is_doc_page_cacheable(headers: &HeaderMap) -> bool {
    if headers.contains_key(reqwest::header::SET_COOKIE) {
        return false;
    }
    let cc = parse_cache_control(headers);
    if cc.no_store || cc.no_cache || cc.max_age == Some(0) {
        return false;
    }
    let (forbids, _) = inspect_vary(headers, "doc");
    !forbids
}

struct CachePolicy {
    expires_at: u64,
    must_revalidate: bool,
    private: bool,
    disk_persist: bool,
}

/// Compute caching policy from response headers (`None` means never store).
fn evaluate_policy(
    bucket: &str,
    url: &str,
    status: u16,
    content_type: &str,
    headers: &HeaderMap,
    has_validators: bool,
    now: u64,
) -> Option<CachePolicy> {
    // Only cache standard GET success statuses (301 is omitted because Location is not stored).
    if !matches!(status, 200 | 203 | 204) {
        return None;
    }
    // Never cache responses carrying Set-Cookie so auth/session state stays exact.
    if headers.contains_key(reqwest::header::SET_COOKIE) {
        return None;
    }
    let (forbids_vary, varies_sec_fetch) = inspect_vary(headers, bucket);
    if forbids_vary {
        return None;
    }
    let cc = parse_cache_control(headers);
    if cc.no_store {
        return None;
    }
    let private = cc.private || varies_sec_fetch;
    let auth_sensitive = bucket.starts_with("doc") || !looks_like_static_asset(url, content_type);
    // Never persist `private` or auth-sensitive (`doc`/non-static API) responses
    // to disk unless explicitly marked `Cache-Control: public`, so cookie-jar
    // mutations (login/logout) can never be bypassed via disk reload.
    let disk_persist = !private && (!auth_sensitive || cc.public);

    if cc.no_cache || cc.max_age == Some(0) {
        // Store only if we can conditionally revalidate later.
        return has_validators.then_some(CachePolicy {
            expires_at: 0,
            must_revalidate: true,
            private,
            disk_persist,
        });
    }

    if let Some(max_age) = cc.max_age {
        let remaining = max_age.saturating_sub(parse_age_secs(headers));
        if remaining == 0 {
            return has_validators.then_some(CachePolicy {
                expires_at: 0,
                must_revalidate: true,
                private,
                disk_persist,
            });
        }
        return Some(CachePolicy {
            expires_at: now.saturating_add(remaining),
            must_revalidate: cc.must_revalidate,
            private,
            disk_persist,
        });
    }

    if cc.immutable {
        return Some(CachePolicy {
            expires_at: now.saturating_add(IMMUTABLE_DEFAULT_SECS),
            must_revalidate: false,
            private,
            disk_persist,
        });
    }

    // Honor `Expires`: valid future HTTP-date sets freshness; invalid / `0` / `-1` / past is stale.
    if let Some(exp) = header_str(headers, reqwest::header::EXPIRES) {
        if let Some(exp_ts) = parse_http_date(&exp)
            && exp_ts > now
        {
            return Some(CachePolicy {
                expires_at: exp_ts,
                must_revalidate: cc.must_revalidate,
                private,
                disk_persist,
            });
        }
        return has_validators.then_some(CachePolicy {
            expires_at: 0,
            must_revalidate: true,
            private,
            disk_persist,
        });
    }

    // Heuristic freshness: static subresources get a short fresh window; dynamic
    // documents/API JSON without explicit `max-age` only keep validators for 304.
    if !bucket.starts_with("doc") && looks_like_static_asset(url, content_type) {
        return Some(CachePolicy {
            expires_at: now.saturating_add(STATIC_HEURISTIC_SECS),
            must_revalidate: false,
            private,
            disk_persist,
        });
    }
    if has_validators {
        return Some(CachePolicy {
            expires_at: 0,
            must_revalidate: true,
            private,
            disk_persist,
        });
    }
    None
}

fn encode_disk_header(entry: &CachedEntry) -> String {
    let mut header = String::with_capacity(256 + entry.url.len());
    header.push_str("ZCACHE2\n");
    header.push_str("url=");
    header.push_str(&sanitize_header(&entry.url));
    header.push('\n');
    header.push_str("bucket=");
    header.push_str(&sanitize_header(&entry.bucket));
    header.push('\n');
    header.push_str(&format!("status={}\n", entry.status));
    header.push_str("content_type=");
    header.push_str(&sanitize_header(&entry.content_type));
    header.push('\n');
    if let Some(etag) = &entry.etag {
        header.push_str("etag=");
        header.push_str(&sanitize_header(etag));
        header.push('\n');
    }
    if let Some(lm) = &entry.last_modified {
        header.push_str("last_modified=");
        header.push_str(&sanitize_header(lm));
        header.push('\n');
    }
    header.push_str(&format!("stored_at={}\n", entry.stored_at));
    header.push_str(&format!("expires_at={}\n", entry.expires_at));
    header.push_str(&format!("must_revalidate={}\n", u8::from(entry.must_revalidate)));
    for (k, v) in &entry.headers {
        let sk = sanitize_header(k);
        let sv = sanitize_header(v);
        if !sk.is_empty() && !sk.contains(':') {
            header.push_str("hdr=");
            header.push_str(&sk);
            header.push(':');
            header.push_str(&sv);
            header.push('\n');
        }
    }
    header.push('\n');
    header
}

fn decode_disk_entry(mut raw: Vec<u8>) -> Option<CachedEntry> {
    let split = raw.windows(2).position(|w| w == b"\n\n")?;
    let mut url = String::new();
    let mut bucket = String::new();
    let mut status = 200u16;
    let mut content_type = String::new();
    let mut etag = None;
    let mut last_modified = None;
    let mut stored_at = 0u64;
    let mut expires_at = 0u64;
    let mut must_revalidate = false;
    let mut hdrs: Vec<(String, String)> = Vec::new();

    {
        let head = std::str::from_utf8(&raw[..split]).ok()?;
        let mut lines = head.lines();
        let magic = lines.next()?;
        if magic != "ZCACHE1" && magic != "ZCACHE2" {
            return None;
        }
        for line in lines {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "url" => url = v.to_string(),
                "bucket" => bucket = v.to_string(),
                "status" => status = v.parse().ok()?,
                "content_type" => content_type = v.to_string(),
                "etag" => etag = Some(v.to_string()),
                "last_modified" => last_modified = Some(v.to_string()),
                "stored_at" => stored_at = v.parse().unwrap_or(0),
                "expires_at" => expires_at = v.parse().unwrap_or(0),
                "must_revalidate" => must_revalidate = v == "1",
                "hdr" => {
                    if let Some((hk, hv)) = v.split_once(':') {
                        let hk_lower = hk.to_ascii_lowercase();
                        if hk_lower != "set-cookie" && hk_lower != "set-cookie2" {
                            hdrs.push((hk_lower, hv.to_string()));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // Strip the small header prefix in-place instead of allocating a second copy of the body.
    raw.drain(..split + 2);
    if url.is_empty() {
        return None;
    }
    if hdrs.is_empty() && !content_type.is_empty() {
        hdrs.push(("content-type".to_string(), content_type.clone()));
    }
    Some(CachedEntry {
        url,
        bucket,
        status,
        content_type,
        etag,
        last_modified,
        stored_at,
        expires_at,
        must_revalidate,
        private: false,
        cookie_gen: current_cookie_gen(),
        sec_fetch_origin: None,
        headers: hdrs,
        body: Arc::new(raw),
    })
}

fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::File::create(path)
    }
}

fn write_entry_to_disk(dir: &Path, key: &str, entry: &CachedEntry) -> bool {
    let path = dir.join(format!("{key}.zcache"));
    let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{key}.{}.{seq}.tmp", std::process::id()));
    let header = encode_disk_header(entry);
    let wrote_ok = create_private_file(&tmp).and_then(|file| {
        let mut w = std::io::BufWriter::new(file);
        w.write_all(header.as_bytes())?;
        w.write_all(&entry.body)?;
        w.flush()
    });
    if wrote_ok.is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return false;
            }
        }
        true
    } else {
        let _ = std::fs::remove_file(&tmp);
        false
    }
}

impl HttpCache {
    /// Construct a cache backed by `dir` (or memory-only if `None`).
    pub fn with_dir(dir: Option<PathBuf>) -> Self {
        let mut initial_keys = HashSet::new();
        let (writer_tx, writer_handle, disk_keys) = if let Some(ref d) = dir {
            let _ = std::fs::create_dir_all(d);
            if let Ok(read) = std::fs::read_dir(d) {
                for entry in read.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("zcache")
                        && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                    {
                        initial_keys.insert(stem.to_string());
                    }
                }
            }
            let disk_keys = Arc::new(RwLock::new(initial_keys));
            let (tx, rx) = mpsc::channel::<DiskOp>();
            let dir_owned = d.clone();
            let keys_bg = Arc::clone(&disk_keys);
            let handle = std::thread::Builder::new()
                .name("zipp-cache-writer".into())
                .spawn(move || {
                    let mut writes: u64 = 0;
                    while let Ok(op) = rx.recv() {
                        match op {
                            DiskOp::Write { key, entry, max_disk_bytes } => {
                                if write_entry_to_disk(&dir_owned, &key, &entry) {
                                    if let Ok(mut k) = keys_bg.write() {
                                        k.insert(key);
                                    }
                                    writes = writes.wrapping_add(1);
                                    if writes.is_multiple_of(TRIM_EVERY_WRITES) {
                                        trim_disk_dir(&dir_owned, max_disk_bytes, Some(&keys_bg));
                                    }
                                } else if let Ok(mut k) = keys_bg.write() {
                                    k.remove(&key);
                                }
                            }
                            DiskOp::Remove(key) => {
                                let _ = std::fs::remove_file(dir_owned.join(format!("{key}.zcache")));
                                if let Ok(mut k) = keys_bg.write() {
                                    k.remove(&key);
                                }
                            }
                            DiskOp::Trim(limit) => {
                                trim_disk_dir(&dir_owned, limit, Some(&keys_bg));
                            }
                            DiskOp::Flush(ack) => {
                                let _ = ack.send(());
                            }
                        }
                    }
                })
                .ok();
            (Some(tx), handle, disk_keys)
        } else {
            (None, None, Arc::new(RwLock::new(initial_keys)))
        };

        Self {
            dir,
            mem: Mutex::new(MemState::new()),
            disk_keys,
            writer_tx: Mutex::new(writer_tx),
            writer_handle: Mutex::new(writer_handle),
            disabled: AtomicBool::new(false),
            ua_tag: AtomicU64::new(0),
            max_disk_bytes: AtomicU64::new(DEFAULT_MAX_DISK_BYTES),
            writes_since_trim: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            revalidated: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn ua_tag(&self) -> u64 {
        self.ua_tag.load(Ordering::Relaxed)
    }

    fn flush_disk_writer(&self) {
        if let Ok(guard) = self.writer_tx.lock()
            && let Some(ref tx) = *guard
        {
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            if tx.send(DiskOp::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
    }

    pub fn set_disabled(&self, disabled: bool) {
        self.disabled.store(disabled, Ordering::Relaxed);
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled.load(Ordering::Relaxed)
    }

    pub fn set_mobile_ua(&self, mobile: bool) {
        self.ua_tag.store(if mobile { 1 } else { 0 }, Ordering::Relaxed);
    }

    pub fn set_user_agent(&self, ua: &str) {
        let tag = if ua.is_empty() || ua == crate::net::DEFAULT_USER_AGENT {
            0
        } else {
            let mut h: u64 = 0xcbf29ce484222325;
            for b in ua.bytes() {
                h = (h ^ b as u64).wrapping_mul(0x100000001b3);
            }
            if h <= 1 { h.wrapping_add(2) } else { h }
        };
        self.ua_tag.store(tag, Ordering::Relaxed);
    }

    fn effective_bucket<'a>(&self, bucket: &'a str) -> std::borrow::Cow<'a, str> {
        match self.ua_tag.load(Ordering::Relaxed) {
            0 => std::borrow::Cow::Borrowed(bucket),
            1 => std::borrow::Cow::Owned(format!("{bucket}-m")),
            tag => std::borrow::Cow::Owned(format!("{bucket}-u{tag:016x}")),
        }
    }

    pub fn set_max_disk_bytes(&self, bytes: u64) {
        let clamped = bytes.max(8 * 1024 * 1024);
        self.max_disk_bytes.store(clamped, Ordering::Relaxed);
        if let Ok(guard) = self.writer_tx.lock()
            && let Some(ref tx) = *guard
        {
            let _ = tx.send(DiskOp::Trim(clamped));
        } else if let Some(dir) = &self.dir {
            trim_disk_dir(dir, clamped, Some(&self.disk_keys));
        }
    }

    pub fn max_disk_bytes(&self) -> u64 {
        self.max_disk_bytes.load(Ordering::Relaxed)
    }

    fn disk_path(&self, key: &str) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{key}.zcache")))
    }

    /// Look up `url` in `bucket` (`"doc"` for HTML navigations, `"sub"` for assets/fetch).
    pub fn lookup(&self, bucket: &str, url: &str) -> Lookup {
        if self.is_disabled() || !(url.starts_with("http://") || url.starts_with("https://")) {
            return Lookup::Miss;
        }
        let eff = self.effective_bucket(bucket);
        let key = cache_key(&eff, url);
        let entry = {
            let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            mem.get(&key).filter(|e| e.url == url && e.bucket == eff.as_ref())
        };
        let entry = match entry {
            Some(e) => e,
            None => match self.read_disk(&key, &eff, url) {
                Some(e) => {
                    self.mem.lock().unwrap_or_else(|e| e.into_inner()).insert(key, e.clone());
                    e
                }
                None => {
                    self.misses.fetch_add(1, Ordering::Relaxed);
                    return Lookup::Miss;
                }
            },
        };
        self.evaluate_lookup_entry(entry)
    }

    /// Non-blocking cache lookup for async callers: resolves memory hits and
    /// definite misses immediately without touching disk; returns
    /// `Err((effective_bucket, key))` only when a disk file exists and should
    /// be loaded via `spawn_blocking` -> [`Self::lookup_disk_resolved`].
    pub fn lookup_mem_or_disk_hint(&self, bucket: &str, url: &str) -> Result<Lookup, (String, String)> {
        if self.is_disabled() || !(url.starts_with("http://") || url.starts_with("https://")) {
            return Ok(Lookup::Miss);
        }
        let eff = self.effective_bucket(bucket);
        let key = cache_key(&eff, url);
        let entry = {
            let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            mem.get(&key).filter(|e| e.url == url && e.bucket == eff.as_ref())
        };
        if let Some(e) = entry {
            return Ok(self.evaluate_lookup_entry(e));
        }
        let has_disk = self.dir.is_some()
            && self
                .disk_keys
                .read()
                .map(|k| k.contains(&key))
                .unwrap_or(false);
        if has_disk {
            Err((eff.into_owned(), key))
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            Ok(Lookup::Miss)
        }
    }

    /// Blocking disk load half paired with [`Self::lookup_mem_or_disk_hint`].
    pub fn lookup_disk_resolved(&self, key: &str, eff_bucket: &str, url: &str) -> Lookup {
        match self.read_disk(key, eff_bucket, url) {
            Some(e) => {
                self.mem
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.to_string(), e.clone());
                self.evaluate_lookup_entry(e)
            }
            None => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                Lookup::Miss
            }
        }
    }

    fn evaluate_lookup_entry(&self, entry: CachedEntry) -> Lookup {
        // Invalidate HTML documents, `private` responses, and non-static API payloads
        // whenever the browser's cookie jar mutates (login/logout/session update) so
        // authenticated state changes are immediately visible.
        let auth_sensitive = entry.bucket.starts_with("doc")
            || entry.private
            || !looks_like_static_asset(&entry.url, &entry.content_type);
        if auth_sensitive && entry.cookie_gen != current_cookie_gen() {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Lookup::Miss;
        }
        if let Some(ref origin) = entry.sec_fetch_origin
            && *origin != current_doc_origin()
        {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return Lookup::Miss;
        }

        let now = unix_now();
        if entry.expires_at > now {
            self.hits.fetch_add(1, Ordering::Relaxed);
            Lookup::Fresh(entry)
        } else if entry.etag.is_some() || entry.last_modified.is_some() {
            Lookup::Revalidate(entry)
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            Lookup::Miss
        }
    }

    /// Store a GET response if permitted by HTTP caching headers.
    pub fn store(&self, bucket: &str, url: &str, status: u16, headers: &HeaderMap, body: Vec<u8>) {
        self.store_arc(bucket, url, status, headers, Arc::new(body));
    }

    /// Zero-copy variant of [`Self::store`] accepting an already-shared `Arc<Vec<u8>>`.
    pub fn store_arc(
        &self,
        bucket: &str,
        url: &str,
        status: u16,
        headers: &HeaderMap,
        body: Arc<Vec<u8>>,
    ) {
        if self.is_disabled() || !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        let eff = self.effective_bucket(bucket);
        let key = cache_key(&eff, url);
        if body.len() > MAX_ENTRY_BYTES {
            self.remove_key(&key);
            return;
        }
        let content_type = header_str(headers, reqwest::header::CONTENT_TYPE).unwrap_or_default();
        let etag = header_str(headers, reqwest::header::ETAG);
        let last_modified = header_str(headers, reqwest::header::LAST_MODIFIED);
        let has_validators = etag.is_some() || last_modified.is_some();
        let now = unix_now();

        let Some(policy) =
            evaluate_policy(bucket, url, status, &content_type, headers, has_validators, now)
        else {
            // If the server explicitly returned `no-store` or `Set-Cookie`, remove any older cached copy.
            self.remove_key(&key);
            return;
        };

        let (_, varies_sec_fetch) = inspect_vary(headers, bucket);
        let entry = CachedEntry {
            url: url.to_string(),
            bucket: eff.into_owned(),
            status,
            content_type,
            etag,
            last_modified,
            stored_at: now,
            expires_at: policy.expires_at,
            must_revalidate: policy.must_revalidate,
            private: policy.private,
            cookie_gen: current_cookie_gen(),
            sec_fetch_origin: varies_sec_fetch.then(current_doc_origin),
            headers: collect_safe_headers(headers),
            body,
        };
        self.mem.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), entry.clone());
        if policy.disk_persist {
            self.write_disk(&key, &entry);
        } else {
            self.remove_disk_key(&key);
        }
    }

    /// Update freshness metadata after a `304 Not Modified` response and return the refreshed entry.
    pub fn revalidate_304(
        &self,
        bucket: &str,
        url: &str,
        previous: CachedEntry,
        headers: &HeaderMap,
    ) -> CachedEntry {
        let now = unix_now();
        let content_type = header_str(headers, reqwest::header::CONTENT_TYPE)
            .unwrap_or(previous.content_type);
        let etag = header_str(headers, reqwest::header::ETAG).or(previous.etag);
        let last_modified = header_str(headers, reqwest::header::LAST_MODIFIED)
            .or(previous.last_modified);
        let has_validators = etag.is_some() || last_modified.is_some();
        let eff = self.effective_bucket(bucket);
        let key = cache_key(&eff, url);
        let merged_headers = merge_304_headers(&previous.headers, headers);
        let cgen = current_cookie_gen();
        self.revalidated.fetch_add(1, Ordering::Relaxed);

        // Build merged HeaderMap so 304 responses that omit Cache-Control/Vary
        // still inherit the stored entry's caching/privacy restrictions (RFC 9111).
        let mut merged_map = HeaderMap::new();
        for (k, v) in &merged_headers {
            if let (Ok(name), Ok(val)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(v),
            ) {
                merged_map.append(name, val);
            }
        }
        for val in headers.get_all(reqwest::header::SET_COOKIE) {
            merged_map.append(reqwest::header::SET_COOKIE, val.clone());
        }

        let Some(policy) =
            evaluate_policy(bucket, url, 200, &content_type, &merged_map, has_validators, now)
        else {
            // 304 carried `no-store`, `Set-Cookie`, or uncacheable `Vary`: evict stored copy.
            self.remove_key(&key);
            return CachedEntry {
                url: previous.url,
                bucket: previous.bucket,
                status: previous.status,
                content_type,
                etag,
                last_modified,
                stored_at: now,
                expires_at: 0,
                must_revalidate: true,
                private: previous.private,
                cookie_gen: cgen,
                sec_fetch_origin: previous.sec_fetch_origin,
                headers: merged_headers,
                body: previous.body,
            };
        };

        let (_, varies_sec_fetch) = inspect_vary(&merged_map, bucket);
        let effective_private = previous.private || policy.private;
        let effective_disk_persist = policy.disk_persist && !effective_private;
        let updated = CachedEntry {
            url: previous.url,
            bucket: previous.bucket,
            status: previous.status,
            content_type,
            etag,
            last_modified,
            stored_at: now,
            expires_at: policy.expires_at,
            must_revalidate: policy.must_revalidate,
            private: effective_private,
            cookie_gen: cgen,
            sec_fetch_origin: if varies_sec_fetch {
                Some(current_doc_origin())
            } else {
                previous.sec_fetch_origin
            },
            headers: merged_headers,
            body: previous.body,
        };
        if effective_disk_persist {
            self.write_disk(&key, &updated);
        } else {
            self.remove_disk_key(&key);
        }
        self.mem.lock().unwrap_or_else(|e| e.into_inner()).insert(key, updated.clone());
        updated
    }

    /// Remove cached entries for `url` across default, mobile, and active User-Agent buckets.
    pub fn invalidate_url(&self, url: &str) {
        for bucket in ["doc", "sub", "doc-m", "sub-m"] {
            self.remove_key(&cache_key(bucket, url));
        }
        let doc_eff = self.effective_bucket("doc");
        let sub_eff = self.effective_bucket("sub");
        self.remove_key(&cache_key(&doc_eff, url));
        self.remove_key(&cache_key(&sub_eff, url));
    }

    fn remove_disk_key(&self, key: &str) {
        // Hold `writer_tx` across both `disk_keys` removal and channel send so
        // `DiskOp::Remove` is always ordered consistently with concurrent `write_disk`.
        let guard = self.writer_tx.lock().unwrap_or_else(|e| e.into_inner());
        let had_disk = self
            .disk_keys
            .write()
            .map(|mut k| k.remove(key))
            .unwrap_or(false);
        if !had_disk {
            return;
        }
        if let Some(ref tx) = *guard {
            let _ = tx.send(DiskOp::Remove(key.to_string()));
        } else if let Some(path) = self.disk_path(key) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn remove_key(&self, key: &str) {
        self.mem.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        self.remove_disk_key(key);
    }

    /// Purge all cached entries from memory and disk. Returns `(entries_removed, bytes_freed)`.
    pub fn clear(&self) -> (usize, u64) {
        // Hold `writer_tx` across flush + clear so no concurrent `write_disk`
        // can enqueue a write between draining the writer and deleting files.
        let guard = self.writer_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref tx) = *guard {
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            if tx.send(DiskOp::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
        let (mem_count, mem_bytes) = self.mem.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if let Ok(mut k) = self.disk_keys.write() {
            k.clear();
        }
        let mut disk_count = 0usize;
        let mut disk_bytes = 0u64;
        if let Some(dir) = &self.dir
            && let Ok(read) = std::fs::read_dir(dir)
        {
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e == "zcache" || e == "tmp") {
                    if let Ok(meta) = entry.metadata() {
                        disk_bytes += meta.len();
                    }
                    if std::fs::remove_file(&path).is_ok() {
                        disk_count += 1;
                    }
                }
            }
        }
        drop(guard);
        self.hits.store(0, Ordering::Relaxed);
        self.revalidated.store(0, Ordering::Relaxed);
        self.misses.store(0, Ordering::Relaxed);
        (disk_count.max(mem_count), disk_bytes.max(mem_bytes))
    }

    /// Current occupancy and hit/miss statistics.
    pub fn stats(&self) -> CacheStats {
        self.flush_disk_writer();
        let (mem_entries, mem_bytes) = {
            let mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            (mem.entries.len(), mem.total_bytes)
        };
        let mut disk_entries = 0usize;
        let mut disk_bytes = 0u64;
        if let Some(dir) = &self.dir
            && let Ok(read) = std::fs::read_dir(dir)
        {
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("zcache") {
                    disk_entries += 1;
                    if let Ok(meta) = entry.metadata() {
                        disk_bytes += meta.len();
                    }
                }
            }
        }
        CacheStats {
            mem_entries,
            mem_bytes,
            disk_entries,
            disk_bytes,
            hits: self.hits.load(Ordering::Relaxed),
            revalidated: self.revalidated.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
    }

    fn read_disk(&self, key: &str, bucket: &str, url: &str) -> Option<CachedEntry> {
        // O(1) in-memory key check avoids NTFS/ext4 ENOENT syscalls on every cold miss.
        if let Ok(keys) = self.disk_keys.read()
            && !keys.contains(key)
        {
            return None;
        }
        let path = self.disk_path(key)?;
        let raw = std::fs::read(&path).ok()?;
        let entry = decode_disk_entry(raw)?;
        if entry.url == url && entry.bucket == bucket {
            Some(entry)
        } else {
            None
        }
    }

    fn write_disk(&self, key: &str, entry: &CachedEntry) {
        if self.dir.is_none() {
            return;
        }
        let guard = self.writer_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(mut k) = self.disk_keys.write() {
            k.insert(key.to_string());
        }
        if let Some(ref tx) = *guard {
            let _ = tx.send(DiskOp::Write {
                key: key.to_string(),
                entry: Box::new(entry.clone()),
                max_disk_bytes: self.max_disk_bytes(),
            });
            return;
        }
        drop(guard);
        // Fallback if background thread couldn't spawn.
        if let Some(ref dir) = self.dir
            && write_entry_to_disk(dir, key, entry)
        {
            if let Ok(mut k) = self.disk_keys.write() {
                k.insert(key.to_string());
            }
            let n = self.writes_since_trim.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_multiple_of(TRIM_EVERY_WRITES) {
                trim_disk_dir(dir, self.max_disk_bytes(), Some(&self.disk_keys));
            }
        }
    }
}

fn trim_disk_dir(dir: &Path, max_bytes: u64, disk_keys: Option<&RwLock<HashSet<String>>>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total = 0u64;
    for entry in read.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("zcache") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            let len = meta.len();
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            total += len;
            files.push((modified, len, path));
        }
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(m, _, _)| *m);
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            if let Some(keys) = disk_keys
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && let Ok(mut k) = keys.write()
            {
                k.remove(stem);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, HeaderValue, SET_COOKIE, VARY};

    fn temp_dir(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "zipp-cache-test-{}-{}-{}",
            label,
            std::process::id(),
            unix_now()
        ));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn stores_persists_to_disk_and_clears() {
        let dir = temp_dir("persist");
        let url = "https://example.com/assets/app.js";
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/javascript"));
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600"));

        {
            let cache = HttpCache::with_dir(Some(dir.clone()));
            assert!(matches!(cache.lookup("sub", url), Lookup::Miss));
            cache.store("sub", url, 200, &headers, b"console.log(1);".to_vec());
            match cache.lookup("sub", url) {
                Lookup::Fresh(e) => {
                    assert_eq!(e.body.as_slice(), b"console.log(1);");
                    assert_eq!(e.content_type, "text/javascript");
                }
                other => panic!("expected Fresh, got {other:?}"),
            }
        }

        // Re-open fresh instance from disk only -> still a Fresh hit!
        let cache2 = HttpCache::with_dir(Some(dir.clone()));
        match cache2.lookup("sub", url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"console.log(1);"),
            other => panic!("expected disk Fresh hit, got {other:?}"),
        }

        // Clear purges both memory and disk.
        let (removed, freed) = cache2.clear();
        assert!(removed >= 1);
        assert!(freed > 0);
        assert!(matches!(cache2.lookup("sub", url), Lookup::Miss));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn respects_no_store_and_set_cookie_and_vary() {
        let dir = temp_dir("nostore");
        let cache = HttpCache::with_dir(Some(dir.clone()));

        let mut no_store = HeaderMap::new();
        no_store.insert(CACHE_CONTROL, HeaderValue::from_static("no-store, max-age=600"));
        cache.store("doc", "https://example.com/secret", 200, &no_store, b"secret".to_vec());
        assert!(matches!(cache.lookup("doc", "https://example.com/secret"), Lookup::Miss));

        let mut with_cookie = HeaderMap::new();
        with_cookie.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=600"));
        with_cookie.insert(SET_COOKIE, HeaderValue::from_static("sid=abc; HttpOnly"));
        cache.store("doc", "https://example.com/login", 200, &with_cookie, b"ok".to_vec());
        assert!(matches!(cache.lookup("doc", "https://example.com/login"), Lookup::Miss));

        let mut vary_cookie = HeaderMap::new();
        vary_cookie.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=600"));
        vary_cookie.insert(VARY, HeaderValue::from_static("Cookie"));
        cache.store("doc", "https://example.com/me", 200, &vary_cookie, b"user".to_vec());
        assert!(matches!(cache.lookup("doc", "https://example.com/me"), Lookup::Miss));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_cache_with_etag_triggers_revalidation_and_304_refreshes() {
        let dir = temp_dir("etag");
        let cache = HttpCache::with_dir(Some(dir.clone()));
        let url = "https://example.com/data.json";

        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        h.insert(ETAG, HeaderValue::from_static("\"v1\""));
        cache.store("sub", url, 200, &h, b"{\"ok\":true}".to_vec());

        let prev = match cache.lookup("sub", url) {
            Lookup::Revalidate(e) => {
                assert_eq!(e.etag.as_deref(), Some("\"v1\""));
                e
            }
            other => panic!("expected Revalidate, got {other:?}"),
        };

        let mut h304 = HeaderMap::new();
        h304.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=120"));
        h304.insert(ETAG, HeaderValue::from_static("\"v1\""));
        let refreshed = cache.revalidate_304("sub", url, prev, &h304);
        assert_eq!(refreshed.body.as_slice(), b"{\"ok\":true}");
        assert!(matches!(cache.lookup("sub", url), Lookup::Fresh(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn doc_and_sub_buckets_do_not_collide() {
        let dir = temp_dir("buckets");
        let cache = HttpCache::with_dir(Some(dir.clone()));
        let url = "https://softn.com/play/demo";

        let mut h = HeaderMap::new();
        h.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=600"));
        cache.store("doc", url, 200, &h, b"<html>app</html>".to_vec());
        cache.store("sub", url, 200, &h, b"{\"api\":1}".to_vec());

        match cache.lookup("doc", url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"<html>app</html>"),
            other => panic!("expected doc Fresh, got {other:?}"),
        }
        match cache.lookup("sub", url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"{\"api\":1}"),
            other => panic!("expected sub Fresh, got {other:?}"),
        }

        cache.invalidate_url(url);
        assert!(matches!(cache.lookup("doc", url), Lookup::Miss));
        assert!(matches!(cache.lookup("sub", url), Lookup::Miss));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vary_user_agent_and_sec_fetch_cache_and_isolate_mobile_mode() {
        let dir = temp_dir("vary_ua");
        let cache = HttpCache::with_dir(Some(dir.clone()));

        let js_url = "https://www.lance.name/assets/index.js";
        let mut h_ua = HeaderMap::new();
        h_ua.insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
        h_ua.insert(VARY, HeaderValue::from_static("Accept-Encoding, User-Agent"));
        cache.store("sub", js_url, 200, &h_ua, b"desktop_js".to_vec());
        match cache.lookup("sub", js_url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"desktop_js"),
            other => panic!("expected Fresh for desktop UA, got {other:?}"),
        }

        // Switching to mobile UA isolates cached entries so Vary: User-Agent never collides.
        cache.set_mobile_ua(true);
        assert!(matches!(cache.lookup("sub", js_url), Lookup::Miss));
        cache.store("sub", js_url, 200, &h_ua, b"mobile_js".to_vec());
        match cache.lookup("sub", js_url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"mobile_js"),
            other => panic!("expected Fresh for mobile UA, got {other:?}"),
        }

        cache.set_mobile_ua(false);
        match cache.lookup("sub", js_url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"desktop_js"),
            other => panic!("expected desktop copy still intact, got {other:?}"),
        }

        // Switching to a custom User-Agent (e.g. Firefox) gets its own isolated bucket.
        cache.set_user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:136.0) Gecko/20100101 Firefox/136.0");
        assert!(matches!(cache.lookup("sub", js_url), Lookup::Miss));
        cache.store("sub", js_url, 200, &h_ua, b"firefox_js".to_vec());
        match cache.lookup("sub", js_url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"firefox_js"),
            other => panic!("expected Firefox UA copy, got {other:?}"),
        }
        cache.set_user_agent(crate::net::DEFAULT_USER_AGENT);
        match cache.lookup("sub", js_url) {
            Lookup::Fresh(e) => assert_eq!(e.body.as_slice(), b"desktop_js"),
            other => panic!("expected default desktop copy still intact, got {other:?}"),
        }

        // Google Fonts style `Vary: Sec-Fetch-Dest, Sec-Fetch-Mode, Sec-Fetch-Site` caches in memory.
        let css_url = "https://fonts.googleapis.com/css2?family=DM+Sans";
        let mut h_gf = HeaderMap::new();
        h_gf.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
        h_gf.insert(VARY, HeaderValue::from_static("Sec-Fetch-Dest, Sec-Fetch-Mode, Sec-Fetch-Site"));
        cache.store("sub", css_url, 200, &h_gf, b"@font-face{}".to_vec());
        assert!(matches!(cache.lookup("sub", css_url), Lookup::Fresh(_)));

        // Document responses with `Vary: Sec-Fetch-Site` must NOT be cached.
        let mut h_doc_sfs = HeaderMap::new();
        h_doc_sfs.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=600"));
        h_doc_sfs.insert(VARY, HeaderValue::from_static("Sec-Fetch-Site"));
        cache.store("doc", "https://bank.example/account", 200, &h_doc_sfs, b"<html>acct</html>".to_vec());
        assert!(matches!(cache.lookup("doc", "https://bank.example/account"), Lookup::Miss));

        // 304 revalidation must preserve `private` and never write private responses to disk.
        let priv_url = "https://bank.example/api/profile.js";
        let mut h_priv = HeaderMap::new();
        h_priv.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
        h_priv.insert(ETAG, HeaderValue::from_static("\"p1\""));
        cache.store("sub", priv_url, 200, &h_priv, b"var user=1;".to_vec());
        let prev_priv = match cache.lookup("sub", priv_url) {
            Lookup::Revalidate(e) => e,
            other => panic!("expected Revalidate for private no-cache, got {other:?}"),
        };
        let mut h304_plain = HeaderMap::new();
        h304_plain.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=300"));
        let refreshed = cache.revalidate_304("sub", priv_url, prev_priv, &h304_plain);
        assert!(refreshed.private, "304 must preserve previous.private");
        cache.flush_disk_writer();
        let cache_disk_only = HttpCache::with_dir(Some(dir.clone()));
        assert!(
            matches!(cache_disk_only.lookup("sub", priv_url), Lookup::Miss),
            "private response must not be persisted to disk after 304"
        );

        // Extreme HTTP-date years must return None instead of overflowing.
        assert!(parse_http_date("Sun, 06 Nov 99999999999999999 08:49:37 GMT").is_none());
        assert!(parse_http_date("Sun, 06 Nov 10000 08:49:37 GMT").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_regression_zcache2_headers_roundtrip_and_sec_fetch_origin_isolation() {
        let dir = temp_dir("zcache2_headers");
        let cache = HttpCache::with_dir(Some(dir.clone()));

        // 1. ZCACHE2 persists safe headers (such as X-Content-Type-Options: nosniff) across cold restarts.
        let url = "https://cdn.example/plain.txt";
        let mut h = HeaderMap::new();
        h.insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600"));
        h.insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
        h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
        cache.store("doc", url, 200, &h, b"%PDF-1.7 fake".to_vec());
        cache.flush_disk_writer();

        let cold = HttpCache::with_dir(Some(dir.clone()));
        match cold.lookup("doc", url) {
            Lookup::Fresh(e) => {
                assert_eq!(e.body.as_slice(), b"%PDF-1.7 fake");
                assert!(
                    e.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("x-content-type-options") && v == "nosniff"),
                    "expected nosniff header persisted in ZCACHE2, got {:?}",
                    e.headers
                );
            }
            other => panic!("expected Fresh from disk ZCACHE2, got {other:?}"),
        }

        // 2. Vary: Sec-Fetch-Site subresources are partitioned by active document origin.
        #[cfg(feature = "cookies")]
        {
            let font_url = "https://fonts.example/css2?family=Inter";
            let mut hf = HeaderMap::new();
            hf.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
            hf.insert(VARY, HeaderValue::from_static("Sec-Fetch-Site"));

            crate::cookies::set_active_document_url(Some("https://site-a.example/page"));
            cache.store("sub", font_url, 200, &hf, b"from-a".to_vec());
            assert!(matches!(cache.lookup("sub", font_url), Lookup::Fresh(_)));

            crate::cookies::set_active_document_url(Some("https://site-b.example/page"));
            assert!(
                matches!(cache.lookup("sub", font_url), Lookup::Miss),
                "Vary: Sec-Fetch-* entry must not leak across document origins"
            );
            crate::cookies::set_active_document_url(None);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
