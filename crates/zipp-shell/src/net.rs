//! Networking (HTTP, filesystem, Data URIs) for the Zipp browser engine.
//!
//! Provides [`Provider`], an implementation of the
//! [`zipp_dom::traits_src::net::NetProvider`] trait that fetches resources
//! over HTTP (via reqwest), from the local filesystem, or from `data:` URIs.
//! An optional HTTP response cache is available behind the `cache` feature.

// use zipp_dom::traits_src::net::{Body, Bytes, NetHandler, NetProvider, NetWaker, Request};
use zipp_dom::traits_src::net::{AbortSignal, Body, Bytes, NetHandler, NetProvider, NetWaker, Request};
use data_url::DataUrl;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use std::{marker::PhantomData, pin::Pin, sync::Arc, task::Poll};

/// Maximum single subresource response size (128 MiB) to prevent OOM from unbounded streams.
const MAX_RESOURCE_BYTES: usize = 128 * 1024 * 1024;

fn accept_invalid_certs() -> bool {
    std::env::var("ZIPP_ACCEPT_INVALID_CERTS")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

struct ActiveFetchGuard(Arc<AtomicUsize>);
impl Drop for ActiveFetchGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(feature = "cache")]
use http_cache_reqwest::{CACacheManager, Cache, CacheMode, HttpCache, HttpCacheOptions};

/// Default User-Agent string. Mimics a modern Chrome browser for maximum site compatibility.
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0";

/// Global runtime User-Agent read by [`Provider::new`] on every request so
/// changing User-Agent in browser settings takes effect immediately without
/// dropping warm HTTP/2 connections.
static ACTIVE_USER_AGENT: std::sync::LazyLock<std::sync::RwLock<String>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(DEFAULT_USER_AGENT.to_owned()));

/// Update the active global User-Agent used by [`Provider::new`].
pub fn set_user_agent(ua: String) {
    let trimmed = ua.trim();
    let value = if trimmed.is_empty() {
        DEFAULT_USER_AGENT.to_owned()
    } else {
        trimmed.to_owned()
    };
    if let Ok(mut guard) = ACTIVE_USER_AGENT.write() {
        *guard = value;
    }
}

/// Snapshot of the currently active global User-Agent.
pub fn active_user_agent() -> String {
    ACTIVE_USER_AGENT
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| DEFAULT_USER_AGENT.to_owned())
}

#[cfg(feature = "cache")]
type Client = reqwest_middleware::ClientWithMiddleware;
#[cfg(not(feature = "cache"))]
type Client = reqwest::Client;

#[cfg(feature = "cache")]
fn get_cache_path() -> Option<std::path::PathBuf> {
    if crate::profile::is_incognito() {
        return None;
    }
    let path = crate::profile::dir()
        .map(|d| d.join("reqwest-cache"))
        .or_else(|| {
            use directories::ProjectDirs;
            ProjectDirs::from("com", "Zipp", "Zipp").map(|p| p.cache_dir().to_owned())
        })?;
    #[cfg(feature = "tracing")]
    tracing::info!(path = ?path.display(), "Using cache dir");
    Some(path)
}

#[cfg(target_arch = "wasm32")]
fn spawn(fut: impl Future + 'static) {
    wasm_bindgen_futures::spawn_local(async move {
        fut.await;
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn<F>(fut: F)
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(fut);
}

/// Cookie-free, no-auto-redirect async HTTP/2 client so subresource fetches and
/// speculative preloads enforce schemeful `SameSite` and `Sec-Fetch-Site` across
/// every hop of a redirect chain.
static RAW_ASYNC_CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(60)))
        .http2_adaptive_window(true)
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .http2_keep_alive_while_idle(true)
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        .danger_accept_invalid_certs(accept_invalid_certs())
        .build()
        .unwrap()
});

/// Hosts that rejected an HTTP/2 stream with a protocol/reset error so
/// subsequent requests to that host use HTTP/1.1 keep-alive immediately.
static HTTP1_FALLBACK_HOSTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

pub fn prefer_http1(url: &url::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let key = host.to_ascii_lowercase();
    HTTP1_FALLBACK_HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
}

pub fn mark_http1_fallback(url: &url::Url) {
    let Some(host) = url.host_str() else {
        return;
    };
    let key = host.to_ascii_lowercase();
    let mut set = HTTP1_FALLBACK_HOSTS.lock().unwrap_or_else(|e| e.into_inner());
    if set.len() >= 256 {
        set.clear();
    }
    set.insert(key);
}

/// Returns `true` when `err` or any error in its `source()` chain indicates an
/// HTTP/2 transport/protocol error (e.g. `RST_STREAM(PROTOCOL_ERROR)` or `GOAWAY`).
pub fn is_http2_error(err: &reqwest::Error) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        let s = e.to_string().to_ascii_lowercase();
        if s.contains("http2")
            || s.contains("protocol error")
            || s.contains("goaway")
            || s.contains("refused_stream")
            || s.contains("stream error")
        {
            return true;
        }
        cur = e.source();
    }
    false
}

static RAW_ASYNC_HTTP1_CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
    reqwest::Client::builder()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(60)))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        .danger_accept_invalid_certs(accept_invalid_certs())
        .build()
        .unwrap()
});

/// Shared cookie-free, no-auto-redirect async HTTP/2 client for callers that
/// enforce per-hop `SameSite`, CORS, and `Sec-Fetch-*` headers explicitly.
pub fn raw_async_client() -> reqwest::Client {
    RAW_ASYNC_CLIENT.clone()
}

/// Choose the shared async HTTP/2 client, or HTTP/1.1 if `url`'s host previously
/// rejected HTTP/2 with a protocol error.
pub fn raw_async_client_for(url: &url::Url) -> reqwest::Client {
    if prefer_http1(url) {
        RAW_ASYNC_HTTP1_CLIENT.clone()
    } else {
        RAW_ASYNC_CLIENT.clone()
    }
}

pub fn raw_async_http1_client() -> reqwest::Client {
    RAW_ASYNC_HTTP1_CLIENT.clone()
}

/// Process-wide shared async HTTP client so warm TCP/TLS/HTTP2 connections are
/// reused across navigations, tabs, iframes, and subresource fetches.
static SHARED_CLIENT: std::sync::LazyLock<Client> = std::sync::LazyLock::new(|| {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(20))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(60)))
        .http2_adaptive_window(true)
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .http2_keep_alive_while_idle(true)
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        // Certificates are checked unless explicitly opted in via `=1` or `=true`.
        .danger_accept_invalid_certs(accept_invalid_certs());
    // The browser's one jar, which pages and their scripts share.
    #[cfg(feature = "cookies")]
    let builder = builder.cookie_provider(crate::cookies::jar());
    let client = builder.build().unwrap();

    #[cfg(feature = "cache")]
    let client = {
        let mut cb = reqwest_middleware::ClientBuilder::new(client);
        if let Some(cache_path) = get_cache_path() {
            cb = cb.with(Cache(HttpCache {
                mode: CacheMode::Default,
                manager: CACacheManager::new(cache_path, true),
                options: HttpCacheOptions::default(),
            }));
        }
        cb.build()
    };

    client
});

pub struct Provider {
    client: Client,
    waker: Arc<dyn NetWaker>,
    /// `None` tracks [`active_user_agent()`] dynamically; `Some(ua)` pins a fixed UA.
    user_agent_override: Option<String>,
    /// Optional per-document initiator URL (e.g. for `<iframe>` sub-documents so they
    /// never inherit the top-level active tab's `SameSite` / `Sec-Fetch-Site` / `file:` gate).
    initiator_override: Option<Option<url::Url>>,
    /// Whether this document is allowed same-origin cookies/credentials (false for
    /// `<iframe sandbox>` without `allow-same-origin`).
    allow_same_origin: bool,
    active: Arc<AtomicUsize>,
}
struct SharedVec(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedVec {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl Provider {
    /// Create a new network provider sharing the global HTTP/2 connection pool
    /// and dynamically tracking [`active_user_agent()`].
    pub fn new(waker: Option<Arc<dyn NetWaker>>) -> Self {
        let waker = waker.unwrap_or(Arc::new(NoOpNetWaker));
        Self {
            client: SHARED_CLIENT.clone(),
            waker,
            user_agent_override: None,
            initiator_override: None,
            allow_same_origin: true,
            active: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Create a scoped clone of this provider pinned to a specific document's
    /// initiator URL and sandbox same-origin permission (used for `<iframe>` sub-documents).
    pub fn scoped_for_document(
        &self,
        initiator_url: Option<url::Url>,
        allow_same_origin: bool,
    ) -> Self {
        Self {
            client: self.client.clone(),
            waker: self.waker.clone(),
            user_agent_override: self.user_agent_override.clone(),
            initiator_override: Some(initiator_url),
            allow_same_origin,
            active: self.active.clone(),
        }
    }

    /// Create a new network provider with a pinned custom User-Agent string
    /// (still reusing the shared HTTP/2 connection pool).
    pub fn with_user_agent(waker: Option<Arc<dyn NetWaker>>, user_agent: String) -> Self {
        let waker = waker.unwrap_or(Arc::new(NoOpNetWaker));
        Self {
            client: SHARED_CLIENT.clone(),
            waker,
            user_agent_override: Some(user_agent),
            initiator_override: None,
            allow_same_origin: true,
            active: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Create a scoped `Arc<dyn NetProvider>` pinned to a specific document's
    /// initiator URL and sandbox same-origin flag (for `<iframe>` sub-documents).
    pub fn shared_scoped(
        waker: Option<Arc<dyn NetWaker>>,
        initiator_url: Option<url::Url>,
        allow_same_origin: bool,
    ) -> Arc<dyn NetProvider> {
        let waker = waker.unwrap_or(Arc::new(NoOpNetWaker));
        Arc::new(Self {
            client: SHARED_CLIENT.clone(),
            waker,
            user_agent_override: None,
            initiator_override: Some(initiator_url),
            allow_same_origin,
            active: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Returns the effective User-Agent string for requests made by this provider.
    #[inline]
    pub fn user_agent(&self) -> String {
        self.user_agent_override
            .clone()
            .unwrap_or_else(active_user_agent)
    }
    #[inline]
    pub fn shared(waker: Option<Arc<dyn NetWaker>>) -> Arc<dyn NetProvider> {
        Arc::new(Self::new(waker))
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.active.load(Ordering::Acquire) == 0
    }
    #[inline]
    pub fn count(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }
}
/// Who decides whether a local file may be loaded for the page showing: the
/// browser, which knows the page. Without one (a tool, not a browser showing
/// the web) anything may be.
static FILE_GATE: std::sync::OnceLock<fn(&std::path::Path) -> bool> = std::sync::OnceLock::new();

/// Have `gate` decide which local files pages may load: stylesheets, images
/// and fonts, which come here, as a page's `fetch` does not.
pub fn set_file_gate(gate: fn(&std::path::Path) -> bool) {
    let _ = FILE_GATE.set(gate);
}

/// Resolves in-memory `blob:` URLs registered by `URL.createObjectURL` so
/// `<img>`, CSS `url(blob:...)`, and `<link href="blob:...">` load natively,
/// while enforcing initiator origin and sandbox isolation.
pub type BlobResolver = fn(&str, Option<&url::Url>, bool) -> Option<Vec<u8>>;
static BLOB_RESOLVER: std::sync::OnceLock<BlobResolver> = std::sync::OnceLock::new();

pub fn set_blob_resolver(resolver: BlobResolver) {
    let _ = BLOB_RESOLVER.set(resolver);
}

// ---------------------------------------------------------------------------
// One-shot per-navigation speculative preload map (HTML preload scanner)
// ---------------------------------------------------------------------------

type PreloadResult = Option<Option<(String, Bytes)>>;
type PreloadSlot = tokio::sync::watch::Receiver<PreloadResult>;
type PreloadKey = (u64, u64, u64, String); // (preload_gen, ua_tag, cookie_gen, url)
const MAX_PRELOAD_SLOTS: usize = 32;

static PRELOAD_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

static PRELOAD_MAP: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PreloadKey, PreloadSlot>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[inline]
fn current_cookie_gen() -> u64 {
    #[cfg(feature = "cookies")]
    {
        crate::cookies::generation()
    }
    #[cfg(not(feature = "cookies"))]
    {
        0
    }
}

/// Current navigation preload generation counter.
pub fn current_preload_gen() -> u64 {
    PRELOAD_GEN.load(Ordering::Acquire)
}

/// RAII handle for an in-flight speculative preload; marks it failed on drop if not finished.
pub struct PreloadHandle {
    tx: Option<tokio::sync::watch::Sender<PreloadResult>>,
}

impl PreloadHandle {
    /// Complete this speculative preload with its final URL and response bytes.
    pub fn finish(mut self, final_url: String, bytes: Vec<u8>) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(Some((final_url, Bytes::from(bytes)))));
        }
    }

    /// Zero-copy completion accepting an already-shared `Arc<Vec<u8>>`.
    pub fn finish_arc(mut self, final_url: String, bytes: Arc<Vec<u8>>) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(Some((final_url, Bytes::from_owner(SharedVec(bytes))))));
        }
    }
}

impl Drop for PreloadHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(None));
        }
    }
}

/// Clear any unconsumed speculative preload entries from the previous navigation
/// and bump the preload generation so in-flight workers from older navigations
/// cannot collide with the new page.
pub fn begin_page_preload() {
    PRELOAD_GEN.fetch_add(1, Ordering::AcqRel);
    PRELOAD_MAP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Register a speculative preload for `url` scoped to the active navigation
/// generation, User-Agent bucket, and cookie jar generation.
/// Returns `None` if already registered or full.
pub fn register_preload(url: &str) -> Option<PreloadHandle> {
    let gen_id = current_preload_gen();
    let ua_tag = crate::cache::global().ua_tag();
    let cgen = current_cookie_gen();
    let key = (gen_id, ua_tag, cgen, url.to_string());
    let mut map = PRELOAD_MAP.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_PRELOAD_SLOTS || map.contains_key(&key) {
        return None;
    }
    let (tx, rx) = tokio::sync::watch::channel(None);
    map.insert(key, rx);
    Some(PreloadHandle { tx: Some(tx) })
}

/// Shared async HTTP/2 client backed by the browser cookie jar and connection pool.
pub fn shared_client() -> Client {
    SHARED_CLIENT.clone()
}

/// Execute a subresource HTTP request with explicit per-hop redirect handling
/// enforcing schemeful `SameSite`, monotonic cross-site chain tainting, and
/// `Sec-Fetch-Site` headers.
#[allow(clippy::too_many_arguments)]
async fn send_subresource_manual_redirects(
    method: reqwest::Method,
    initial_url: url::Url,
    base_headers: reqwest::header::HeaderMap,
    user_agent: &str,
    content_type: &str,
    mut body: Body,
    etag: Option<&str>,
    last_modified: Option<&str>,
    #[allow(unused_variables)]
    initiator_override: Option<&Option<url::Url>>,
    #[allow(unused_variables)]
    allow_same_origin: bool,
) -> Result<(url::Url, reqwest::Response), ProviderError> {
    let mut cur_url = initial_url;
    let mut cur_method = method;
    let has_accept = base_headers.contains_key(reqwest::header::ACCEPT);
    let has_accept_lang = base_headers.contains_key(reqwest::header::ACCEPT_LANGUAGE);
    #[cfg(feature = "cookies")]
    let has_explicit_cookie = base_headers.contains_key(reqwest::header::COOKIE);
    #[cfg(feature = "cookies")]
    let has_explicit_sfs = base_headers.contains_key("sec-fetch-site");

    #[cfg(feature = "cookies")]
    let initiator = match initiator_override {
        Some(ov) => ov.clone(),
        None => crate::cookies::active_document_url(),
    };
    #[cfg(feature = "cookies")]
    let mut chain_same_site = allow_same_origin
        && initiator
            .as_ref()
            .is_none_or(|doc| crate::cookies::is_same_site(doc, &cur_url));
    #[cfg(feature = "cookies")]
    let mut chain_same_origin = allow_same_origin
        && initiator
            .as_ref()
            .is_none_or(|doc| doc.origin() == cur_url.origin());
    #[cfg(feature = "cookies")]
    let mut prev_hop_url: Option<url::Url> = None;

    let mut strip_auth = false;
    let orig_origin = cur_url.origin();

    for hop in 0..=20u8 {
        #[cfg(feature = "cookies")]
        {
            if let Some(ref prev) = prev_hop_url {
                if !crate::cookies::is_same_site(prev, &cur_url) {
                    chain_same_site = false;
                    chain_same_origin = false;
                } else if prev.origin() != cur_url.origin() {
                    chain_same_origin = false;
                }
            }
            if let Some(ref doc) = initiator {
                if !crate::cookies::is_same_site(doc, &cur_url) {
                    chain_same_site = false;
                    chain_same_origin = false;
                } else if doc.origin() != cur_url.origin() {
                    chain_same_origin = false;
                }
            }
        }
        if cur_url.origin() != orig_origin {
            strip_auth = true;
        }

        let can_retry = cur_method == reqwest::Method::GET && matches!(body, Body::Empty);
        let mut attempt = 0u8;
        let mut force_http1 = prefer_http1(&cur_url);
        let response = loop {
            let client = if force_http1 {
                &*RAW_ASYNC_HTTP1_CLIENT
            } else {
                &*RAW_ASYNC_CLIENT
            };
            let mut req = client
                .request(cur_method.clone(), cur_url.clone())
                .header("User-Agent", user_agent);
            for (k, v) in base_headers.iter() {
                if strip_auth
                    && (k == reqwest::header::AUTHORIZATION
                        || k == reqwest::header::PROXY_AUTHORIZATION
                        || k == reqwest::header::COOKIE)
                {
                    continue;
                }
                req = req.header(k, v);
            }
            if !has_accept {
                req = req.header(reqwest::header::ACCEPT, "*/*");
            }
            if !has_accept_lang {
                req = req.header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9");
            }
            if !content_type.is_empty() && !matches!(body, Body::Empty) {
                req = req.header("Content-Type", content_type);
            }
            if hop == 0 {
                if let Some(e) = etag {
                    req = req.header(reqwest::header::IF_NONE_MATCH, e);
                }
                if let Some(lm) = last_modified {
                    req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm);
                }
            }
            #[cfg(feature = "cookies")]
            if !has_explicit_sfs {
                let sfs = if !allow_same_origin {
                    "cross-site"
                } else if initiator.is_none() && prev_hop_url.is_none() {
                    "none"
                } else if chain_same_origin {
                    "same-origin"
                } else if chain_same_site {
                    "same-site"
                } else {
                    "cross-site"
                };
                req = req.header("Sec-Fetch-Site", sfs);
            }
            #[cfg(feature = "cookies")]
            if allow_same_origin && (!has_explicit_cookie || strip_auth) {
                let ctx = crate::cookies::CookieRequestContext::Subresource {
                    is_same_site: chain_same_site,
                };
                if let Some(cookie_hdr) = crate::cookies::jar().cookies_for_context(&cur_url, ctx) {
                    req = req.header(reqwest::header::COOKIE, cookie_hdr);
                }
            }
            let send_res = if can_retry {
                req.send().await
            } else {
                let hop_body = match &body {
                    Body::Bytes(b) => Body::Bytes(b.clone()),
                    Body::Empty => Body::Empty,
                    Body::Form(_) => std::mem::replace(&mut body, Body::Empty),
                };
                req.apply_raw_body(hop_body, content_type).await.send().await
            };
            match send_res {
                Ok(resp) => break resp,
                Err(err) if !force_http1 && is_http2_error(&err) && (can_retry || matches!(body, Body::Empty | Body::Bytes(_))) => {
                    mark_http1_fallback(&cur_url);
                    force_http1 = true;
                    attempt += 1;
                    continue;
                }
                Err(err)
                    if can_retry
                        && attempt == 0
                        && (err.is_connect() || err.is_request()) =>
                {
                    attempt += 1;
                    continue;
                }
                Err(err) => return Err(err.into()),
            }
        };

        #[cfg(feature = "cookies")]
        if allow_same_origin {
            use reqwest::cookie::CookieStore as _;
            let mut set_cookies = response.headers().get_all(reqwest::header::SET_COOKIE).iter();
            crate::cookies::jar().set_cookies(&mut set_cookies, &cur_url);
        }

        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && hop < 20
            && let Some(loc) = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
        {
            let Ok(next_url) = cur_url.join(loc.trim()) else {
                return Ok((cur_url, response));
            };
            if !matches!(next_url.scheme(), "http" | "https") {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("blocked subresource redirect to scheme {}", next_url.scheme()),
                )
                .into());
            }
            if matches!(status, 301..=303) && cur_method != reqwest::Method::HEAD {
                cur_method = reqwest::Method::GET;
                body = Body::Empty;
            }
            #[cfg(feature = "cookies")]
            {
                prev_hop_url = Some(cur_url);
            }
            cur_url = next_url;
            continue;
        }
        return Ok((cur_url, response));
    }

    Err(std::io::Error::other("too many redirects").into())
}

/// Returns the current Tokio runtime handle if inside one, or a shared lazy
/// background runtime for speculative HTML subresource preloads (avoiding
/// spawning a fresh pool of OS threads on every navigation).
#[cfg(not(target_arch = "wasm32"))]
pub fn preload_runtime_handle() -> tokio::runtime::Handle {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        return h;
    }
    static PRELOAD_RT: std::sync::LazyLock<tokio::runtime::Runtime> =
        std::sync::LazyLock::new(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("zipp-preload-rt")
                .enable_all()
                .build()
                .expect("failed to build preload tokio runtime")
        });
    PRELOAD_RT.handle().clone()
}

/// Drive a speculative HTML subresource preload on the shared async HTTP/2 pool
/// (`RAW_ASYNC_CLIENT`) enforcing per-hop `SameSite` and bounded chunked streaming,
/// storing cacheable non-redirect results in `HttpCache` via zero-copy `Arc<Vec<u8>>`.
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_preload_async(
    rt: &tokio::runtime::Handle,
    url: String,
    user_agent: String,
    handle: PreloadHandle,
) {
    rt.spawn(async move {
        let cache = crate::cache::global();
        if let Ok(crate::cache::Lookup::Fresh(entry)) = cache.lookup_mem_or_disk_hint("sub", &url) {
            handle.finish_arc(entry.url, entry.body);
            return;
        }
        let Ok(parsed_url) = url::Url::parse(&url) else {
            return;
        };
        let (final_url_parsed, mut resp) = match send_subresource_manual_redirects(
            reqwest::Method::GET,
            parsed_url,
            reqwest::header::HeaderMap::new(),
            &user_agent,
            "",
            Body::Empty,
            None,
            None,
            None,
            true,
        )
        .await
        {
            Ok(r) => r,
            Err(_) => return,
        };
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return;
        }
        if resp.content_length().is_some_and(|n| n > MAX_RESOURCE_BYTES as u64) {
            return;
        }
        let headers = resp.headers().clone();
        if !crate::cache::is_preload_safe_response(&headers) {
            return;
        }
        let final_url = final_url_parsed.to_string();
        let cap = resp
            .content_length()
            .map(|len| (len as usize).min(4 * 1024 * 1024))
            .unwrap_or(0);
        let mut buf = Vec::with_capacity(cap);
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if buf.len().saturating_add(chunk.len()) > MAX_RESOURCE_BYTES {
                        return;
                    }
                    buf.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                // Never treat a mid-stream network error as EOF (would poison the HTTP cache).
                Err(_) => return,
            }
        }
        let shared = Arc::new(buf);
        // Only cache under the final URL when no redirect occurred (never poison
        // the requested URL with a different redirect target's body/headers).
        if final_url == url {
            cache.store_arc("sub", &url, status, &headers, Arc::clone(&shared));
        }
        handle.finish_arc(final_url, shared);
    });
}

async fn take_preloaded(url: &str) -> Option<(String, Bytes)> {
    let gen_id = current_preload_gen();
    let ua_tag = crate::cache::global().ua_tag();
    let cgen = current_cookie_gen();
    let key = (gen_id, ua_tag, cgen, url.to_string());
    let mut rx = PRELOAD_MAP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()?;
    // Fast path: already completed before the document requested it.
    if let Some(ref ready) = *rx.borrow() {
        let out = ready.clone();
        PRELOAD_MAP.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        if current_cookie_gen() != cgen || current_preload_gen() != gen_id {
            return None;
        }
        return out;
    }
    let res = tokio::time::timeout(
        Duration::from_secs(15),
        rx.wait_for(|v| v.is_some()),
    )
    .await
    .ok()?
    .ok()?;
    let out = res.as_ref().and_then(|opt| opt.clone());
    PRELOAD_MAP.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
    if current_cookie_gen() != cgen || current_preload_gen() != gen_id {
        return None;
    }
    out
}

impl Provider {
    async fn fetch_inner(
        _client: Client,
        request: Request,
        user_agent: String,
        use_preload: bool,
        initiator_override: Option<Option<url::Url>>,
        allow_same_origin: bool,
    ) -> Result<(String, Bytes), ProviderError> {
        Ok(match request.url.scheme() {
            "blob" => {
                let url_str = request.url.as_str();
                #[cfg(feature = "cookies")]
                let active_doc = crate::cookies::active_document_url();
                #[cfg(not(feature = "cookies"))]
                let active_doc: Option<url::Url> = None;
                let doc_initiator = match &initiator_override {
                    Some(over) => over.as_ref(),
                    None => active_doc.as_ref(),
                };
                let bytes = BLOB_RESOLVER
                    .get()
                    .and_then(|resolve| resolve(url_str, doc_initiator, allow_same_origin))
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            format!("blob URL not found: {url_str}"),
                        )
                    })?;
                (url_str.to_string(), Bytes::from(bytes))
            }
            "data" => {
                let url_str = request.url.as_str();
                if url_str.len() > MAX_RESOURCE_BYTES.saturating_mul(2) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "data URL exceeds size limit",
                    )
                    .into());
                }
                let data_url = DataUrl::process(url_str)?;
                let decoded = data_url.decode_to_vec()?;
                if decoded.0.len() > MAX_RESOURCE_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "decoded data URL exceeds size limit",
                    )
                    .into());
                }
                // The returned string is NOT just for logging: it comes back as
                // `resolved_url` and is the key the document looks the waiting
                // nodes up under (`pending_images.remove(url)`), registered
                // against the full URL. Truncating it to 64 chars meant every
                // base64 image -- all of which are longer than that -- decoded
                // successfully and was then dropped on the floor.
                (url_str.to_string(), Bytes::from(decoded.0))
            }
            "file" => {
                // Reject remote/UNC hosts (`file://attacker/share/...`) so pages
                // cannot trigger outbound SMB / NTLM credential leaks on Windows.
                if request
                    .url
                    .host_str()
                    .is_some_and(|h| !h.is_empty() && !h.eq_ignore_ascii_case("localhost"))
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("remote file host not allowed: {}", request.url),
                    )
                    .into());
                }
                // `url.path()` is the URL path, not a filesystem path: on Windows
                // `file:///C:/x` gives `/C:/x`, which the OS rejects, and it stays
                // percent-encoded. `to_file_path` does the platform-correct
                // conversion (drive letters, UNC paths, %20 decoding).
                let path = request
                    .url
                    .to_file_path()
                    .map_err(|()| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!("not a valid file URL: {}", request.url),
                        )
                    })?;
                // Scoped non-file sub-documents (e.g. web iframes) must never read local `file:` paths.
                if let Some(ref init_opt) = initiator_override {
                    let allowed_file_doc = allow_same_origin
                        && init_opt.as_ref().is_some_and(|u| u.scheme() == "file");
                    if !allowed_file_doc {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!("{} is not allowed from this subdocument", request.url),
                        )
                        .into());
                    }
                }
                if FILE_GATE.get().is_some_and(|gate| !gate(&path)) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("{} is not this page's to load", request.url),
                    )
                    .into());
                }
                let url_for_err = request.url.to_string();
                let file_content = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
                    let meta = std::fs::metadata(&path)?;
                    if meta.len() > MAX_RESOURCE_BYTES as u64 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("file exceeds size limit: {url_for_err}"),
                        ));
                    }
                    std::fs::read(&path)
                })
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))??;
                (request.url.to_string(), Bytes::from(file_content))
            }
            _ => {
                let url_str = request.url.as_str().to_string();
                let is_get = request.method == reqwest::Method::GET;
                let has_auth = request.headers.contains_key(reqwest::header::AUTHORIZATION);
                let cache = crate::cache::global();

                if use_preload && is_get && !has_auth && let Some(hit) = take_preloaded(&url_str).await {
                    return Ok(hit);
                }

                let revalidate = if use_preload && is_get && !has_auth {
                    let lookup = match cache.lookup_mem_or_disk_hint("sub", &url_str) {
                        Ok(res) => res,
                        Err((eff, key)) => {
                            let url_for_disk = url_str.clone();
                            tokio::task::spawn_blocking(move || {
                                crate::cache::global().lookup_disk_resolved(&key, &eff, &url_for_disk)
                            })
                            .await
                            .unwrap_or(crate::cache::Lookup::Miss)
                        }
                    };
                    match lookup {
                        crate::cache::Lookup::Fresh(entry) => {
                            return Ok((entry.url, Bytes::from_owner(SharedVec(entry.body))));
                        }
                        crate::cache::Lookup::Revalidate(entry) => Some(entry),
                        crate::cache::Lookup::Miss => None,
                    }
                } else {
                    None
                };

                let etag_ref = revalidate.as_ref().and_then(|p| p.etag.as_deref());
                let lm_ref = revalidate.as_ref().and_then(|p| p.last_modified.as_deref());
                let (final_url_parsed, mut response) = send_subresource_manual_redirects(
                    request.method,
                    request.url,
                    request.headers,
                    user_agent.as_str(),
                    request.content_type.as_str(),
                    request.body,
                    etag_ref,
                    lm_ref,
                    initiator_override.as_ref(),
                    allow_same_origin,
                )
                .await?;

                let status = response.status().as_u16();
                if status == 304
                    && let Some(prev) = revalidate
                {
                    let refreshed = cache.revalidate_304("sub", &url_str, prev, response.headers());
                    return Ok((refreshed.url, Bytes::from_owner(SharedVec(refreshed.body))));
                }
                if !(200..300).contains(&status) {
                    return Err(ProviderError::HttpStatus(status));
                }
                if response
                    .content_length()
                    .is_some_and(|len| len > MAX_RESOURCE_BYTES as u64)
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "HTTP response exceeds size limit",
                    )
                    .into());
                }
                let final_url = final_url_parsed.to_string();
                let will_cache = use_preload && is_get && !has_auth && final_url == url_str && !cache.is_disabled();
                let resp_headers = will_cache.then(|| response.headers().clone());
                let cap = response
                    .content_length()
                    .map(|len| (len as usize).min(8 * 1024 * 1024))
                    .unwrap_or(0);
                let mut buf = Vec::with_capacity(cap);
                while let Some(chunk) = response.chunk().await? {
                    if buf.len().saturating_add(chunk.len()) > MAX_RESOURCE_BYTES {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "HTTP response stream exceeds size limit",
                        )
                        .into());
                    }
                    buf.extend_from_slice(&chunk);
                }
                let shared = Arc::new(buf);
                if let Some(ref headers) = resp_headers {
                    cache.store_arc("sub", &url_str, status, headers, Arc::clone(&shared));
                } else if !is_get {
                    cache.invalidate_url(&url_str);
                }
                let bytes = Bytes::from_owner(SharedVec(shared));
                (final_url, bytes)
            }
        })
    }

    #[allow(clippy::type_complexity)]
    pub fn fetch_with_callback(
        &self,
        request: Request,
        callback: Box<dyn FnOnce(Result<(String, Bytes), ProviderError>) + Send + Sync + 'static>,
    ) {
        #[cfg(feature = "tracing")]
        let url = request.url.to_string();

        let client = self.client.clone();
        let ua = self.user_agent();
        let use_preload = self.user_agent_override.is_none()
            && self.initiator_override.is_none()
            && self.allow_same_origin;
        let initiator_override = self.initiator_override.clone();
        let allow_same_origin = self.allow_same_origin;
        spawn(async move {
            let result = Self::fetch_inner(
                client,
                request,
                ua,
                use_preload,
                initiator_override,
                allow_same_origin,
            )
            .await;

            #[cfg(feature = "tracing")]
            if let Err(e) = &result {
                #[cfg(feature = "tracing")]
                tracing::error!(url = url.as_str(), error = ?e, "Fetching");
            } else {
                #[cfg(feature = "tracing")]
                tracing::info!(url = url.as_str(), "Success fetching");
            }

            callback(result);
        });
    }

    pub async fn fetch_async(&self, request: Request) -> Result<(String, Bytes), ProviderError> {
        #[cfg(feature = "tracing")]
        let url = request.url.to_string();

        let client = self.client.clone();
        let use_preload = self.user_agent_override.is_none()
            && self.initiator_override.is_none()
            && self.allow_same_origin;
        let result = Self::fetch_inner(
            client,
            request,
            self.user_agent(),
            use_preload,
            self.initiator_override.clone(),
            self.allow_same_origin,
        )
        .await;

        #[cfg(feature = "tracing")]
        if let Err(e) = &result {
            #[cfg(feature = "tracing")]
            tracing::error!(url = url.as_str(), error = ?e, "Fetching");
        } else {
            #[cfg(feature = "tracing")]
            tracing::info!(url = url.as_str(), "Success fetching");
        }

        result
    }
}

impl NetProvider for Provider {
    fn fetch(&self, doc_id: usize, mut request: Request, handler: Box<dyn NetHandler>) {
        let client = self.client.clone();
        let ua = self.user_agent();
        let use_preload = self.user_agent_override.is_none()
            && self.initiator_override.is_none()
            && self.allow_same_origin;
        let initiator_override = self.initiator_override.clone();
        let allow_same_origin = self.allow_same_origin;

        #[cfg(feature = "tracing")]
        tracing::info!(url = request.url.as_str(), "Fetching");

        let waker = self.waker.clone();
        self.active.fetch_add(1, Ordering::AcqRel);
        let active = self.active.clone();
        spawn(async move {
            let _guard = ActiveFetchGuard(active);
            #[cfg(feature = "tracing")]
            let _url = request.url.to_string();

            let signal = request.signal.take();
            let result = if let Some(signal) = signal {
                let ua2 = ua.clone();
                AbortFetch::new(
                    signal,
                    Box::pin(async move {
                        Self::fetch_inner(
                            client,
                            request,
                            ua2,
                            use_preload,
                            initiator_override,
                            allow_same_origin,
                        )
                        .await
                    }),
                )
                .await
            } else {
                Self::fetch_inner(
                    client,
                    request,
                    ua,
                    use_preload,
                    initiator_override,
                    allow_same_origin,
                )
                .await
            };

            match result {
                Ok((response_url, bytes)) => {
                    crate::log_line(&format!("[NET] Fetched {} ({} bytes)", response_url, bytes.len()));
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        // Offload CPU-heavy decoding (CSS parse, WOFF2 decompress, image/SVG decode)
                        // off Tokio async I/O workers so parallel downloads never stall.
                        let _ = tokio::task::spawn_blocking(move || {
                            handler.bytes(response_url, bytes);
                        })
                        .await;
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        handler.bytes(response_url, bytes);
                    }
                }
                Err(e) => {
                    crate::log_line(&format!("[NET] Fetch error: {e:?}"));
                    drop(handler);
                }
            }

            // Wake the document AFTER delivering bytes or dropping the handler so
            // `doc.poll()` observes the completed resource immediately.
            waker.wake(doc_id);
        });
    }
}

/// A future that is cancellable using an AbortSignal
struct AbortFetch<F, T> {
    signal: AbortSignal,
    future: F,
    _rt: PhantomData<T>,
}

impl<F, T> AbortFetch<F, T> {
    fn new(signal: AbortSignal, future: F) -> Self {
        Self {
            signal,
            future,
            _rt: PhantomData,
        }
    }
}

impl<F, T> Future for AbortFetch<F, T>
where
    F: Future + Unpin + 'static,
    F::Output: Into<Result<T, ProviderError>> + 'static,
    T: Unpin,
{
    type Output = Result<T, ProviderError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        if self.signal.aborted() {
            return Poll::Ready(Err(ProviderError::Abort));
        }

        match Pin::new(&mut self.future).poll(cx) {
            Poll::Ready(output) => Poll::Ready(output.into()),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[derive(Debug)]
pub enum ProviderError {
    Abort,
    HttpStatus(u16),
    Io(std::io::Error),
    DataUrl(data_url::DataUrlError),
    DataUrlBase64(data_url::forgiving_base64::InvalidBase64),
    ReqwestError(reqwest::Error),
    #[cfg(feature = "cache")]
    ReqwestMiddlewareError(reqwest_middleware::Error),
}

impl From<std::io::Error> for ProviderError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<data_url::DataUrlError> for ProviderError {
    fn from(value: data_url::DataUrlError) -> Self {
        Self::DataUrl(value)
    }
}

impl From<data_url::forgiving_base64::InvalidBase64> for ProviderError {
    fn from(value: data_url::forgiving_base64::InvalidBase64) -> Self {
        Self::DataUrlBase64(value)
    }
}

impl From<reqwest::Error> for ProviderError {
    fn from(value: reqwest::Error) -> Self {
        Self::ReqwestError(value)
    }
}

#[cfg(feature = "cache")]
impl From<reqwest_middleware::Error> for ProviderError {
    fn from(value: reqwest_middleware::Error) -> Self {
        Self::ReqwestMiddlewareError(value)
    }
}

trait RawReqwestExt {
    async fn apply_raw_body(self, body: Body, content_type: &str) -> Self;
}
impl RawReqwestExt for reqwest::RequestBuilder {
    async fn apply_raw_body(self, body: Body, content_type: &str) -> Self {
        match body {
            Body::Bytes(bytes) => self.body(bytes),
            Body::Form(form_data) => match content_type {
                "application/x-www-form-urlencoded" => self.form(&form_data),
                #[cfg(feature = "multipart")]
                "multipart/form-data" => {
                    use zipp_dom::traits_src::net::Entry;
                    use zipp_dom::traits_src::net::EntryValue;
                    let mut form_data = form_data;
                    let mut form = reqwest::multipart::Form::new();
                    for Entry { name, value } in form_data.0.drain(..) {
                        form = match value {
                            EntryValue::String(value) => form.text(name, value),
                            EntryValue::File(path_buf) => match reqwest::multipart::Part::file(&path_buf).await {
                                Ok(part) => form.part(name, part),
                                Err(e) => {
                                    eprintln!("[NET] Failed to read multipart form file {}: {e}", path_buf.display());
                                    form
                                }
                            },
                            EntryValue::EmptyFile => form.part(
                                name,
                                reqwest::multipart::Part::bytes(&[])
                                    .mime_str("application/octet-stream")
                                    .unwrap(),
                            ),
                        };
                    }
                    self.multipart(form)
                }
                _ => self,
            },
            Body::Empty => self,
        }
    }
}

/// A [`NetWaker`] that does nothing, used as the default when no waker is supplied.
struct NoOpNetWaker;
impl NetWaker for NoOpNetWaker {
    #[inline]
    fn wake(&self, _client_id: usize) {}
}
