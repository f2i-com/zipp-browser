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
type RequestBuilder = reqwest_middleware::RequestBuilder;
#[cfg(not(feature = "cache"))]
type RequestBuilder = reqwest::RequestBuilder;

#[cfg(feature = "cache")]
fn get_cache_path() -> std::path::PathBuf {
    use directories::ProjectDirs;
    let path = ProjectDirs::from("com", "Zipp", "Zipp")
        .expect("Failed to find cache directory")
        .cache_dir()
        .to_owned();
    #[cfg(feature = "tracing")]
    tracing::info!(path = ?path.display(), "Using cache dir");
    path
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

/// Process-wide shared async HTTP client so warm TCP/TLS/HTTP2 connections are
/// reused across navigations, tabs, iframes, and subresource fetches.
static SHARED_CLIENT: std::sync::LazyLock<Client> = std::sync::LazyLock::new(|| {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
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
    let client = reqwest_middleware::ClientBuilder::new(client)
        .with(Cache(HttpCache {
            mode: CacheMode::Default,
            manager: CACacheManager::new(get_cache_path(), true),
            options: HttpCacheOptions::default(),
        }))
        .build();

    client
});

pub struct Provider {
    client: Client,
    waker: Arc<dyn NetWaker>,
    /// `None` tracks [`active_user_agent()`] dynamically; `Some(ua)` pins a fixed UA.
    user_agent_override: Option<String>,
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
            active: Arc::new(AtomicUsize::new(0)),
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
            active: Arc::new(AtomicUsize::new(0)),
        }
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
/// `<img>`, CSS `url(blob:...)`, and `<link href="blob:...">` load natively.
pub type BlobResolver = fn(&str) -> Option<Vec<u8>>;
static BLOB_RESOLVER: std::sync::OnceLock<BlobResolver> = std::sync::OnceLock::new();

pub fn set_blob_resolver(resolver: BlobResolver) {
    let _ = BLOB_RESOLVER.set(resolver);
}

// ---------------------------------------------------------------------------
// One-shot per-navigation speculative preload map (HTML preload scanner)
// ---------------------------------------------------------------------------

type PreloadResult = Option<Option<(String, Bytes)>>;
type PreloadSlot = tokio::sync::watch::Receiver<PreloadResult>;
const MAX_PRELOAD_SLOTS: usize = 32;

static PRELOAD_MAP: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(u64, String), PreloadSlot>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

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
}

impl Drop for PreloadHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(None));
        }
    }
}

/// Clear any unconsumed speculative preload entries from the previous navigation.
pub fn begin_page_preload() {
    PRELOAD_MAP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Register a speculative preload for `url` scoped to the active User-Agent bucket.
/// Returns `None` if already registered or full.
pub fn register_preload(url: &str) -> Option<PreloadHandle> {
    let ua_tag = crate::cache::global().ua_tag();
    let key = (ua_tag, url.to_string());
    let mut map = PRELOAD_MAP.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_PRELOAD_SLOTS || map.contains_key(&key) {
        return None;
    }
    let (tx, rx) = tokio::sync::watch::channel(None);
    map.insert(key, rx);
    Some(PreloadHandle { tx: Some(tx) })
}

async fn take_preloaded(url: &str) -> Option<(String, Bytes)> {
    let ua_tag = crate::cache::global().ua_tag();
    let mut rx = PRELOAD_MAP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(ua_tag, url.to_string()))
        .cloned()?;
    // Fast path: already completed before the document requested it.
    if let Some(ref ready) = *rx.borrow() {
        return ready.clone();
    }
    let res = tokio::time::timeout(
        Duration::from_secs(15),
        rx.wait_for(|v| v.is_some()),
    )
    .await
    .ok()?
    .ok()?;
    res.as_ref().and_then(|opt| opt.clone())
}

impl Provider {
    async fn fetch_inner(
        client: Client,
        request: Request,
        user_agent: String,
    ) -> Result<(String, Bytes), ProviderError> {
        Ok(match request.url.scheme() {
            "blob" => {
                let url_str = request.url.as_str();
                let bytes = BLOB_RESOLVER
                    .get()
                    .and_then(|resolve| resolve(url_str))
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

                if is_get && !has_auth && let Some(hit) = take_preloaded(&url_str).await {
                    return Ok(hit);
                }

                let revalidate = if is_get && !has_auth {
                    match cache.lookup("sub", &url_str) {
                        crate::cache::Lookup::Fresh(entry) => {
                            return Ok((entry.url, Bytes::from_owner(SharedVec(entry.body))));
                        }
                        crate::cache::Lookup::Revalidate(entry) => Some(entry),
                        crate::cache::Lookup::Miss => None,
                    }
                } else {
                    None
                };

                let mut req = client
                    .request(request.method, request.url)
                    .headers(request.headers)
                    .header("User-Agent", user_agent.as_str());
                if !request.content_type.is_empty() {
                    req = req.header("Content-Type", request.content_type.as_str());
                }
                if let Some(ref prev) = revalidate {
                    if let Some(ref etag) = prev.etag {
                        req = req.header(reqwest::header::IF_NONE_MATCH, etag.as_str());
                    }
                    if let Some(ref lm) = prev.last_modified {
                        req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
                    }
                }
                let mut response = req
                    .apply_body(request.body, request.content_type.as_str())
                    .await
                    .send()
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
                let final_url = response.url().to_string();
                let will_cache = is_get && !has_auth && final_url == url_str && !cache.is_disabled();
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
        spawn(async move {
            let result = Self::fetch_inner(client, request, ua).await;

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
        let result = Self::fetch_inner(client, request, self.user_agent()).await;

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
                    Box::pin(async move { Self::fetch_inner(client, request, ua2).await }),
                )
                .await
            } else {
                Self::fetch_inner(client, request, ua).await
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

trait ReqwestExt {
    async fn apply_body(self, body: Body, content_type: &str) -> Self;
}
impl ReqwestExt for RequestBuilder {
    async fn apply_body(self, body: Body, content_type: &str) -> Self {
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
