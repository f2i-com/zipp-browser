//! Web Workers: each runs on a thread of its own, in a zipp-vm of its own.
//!
//! The page's side is `worker_page.js` (`new Worker(url)`), the worker's
//! global scope `worker_shim.js`. Messages cross as structured clones encoded
//! as JSON (`clone.js`), over channels: the page posts straight to the
//! worker's thread, which sleeps until a message comes or its next timer is
//! due; a worker's messages wait for the page's thread, which the worker wakes
//! (`set_waker`), and the event bridge hands them to the page
//! (`JsEventBridge::run_tasks`).
//!
//! A module worker's graph is fetched and linked on its own thread as it
//! starts, as a page's is (esm.rs). Its console lines go to the page's console,
//! marked as the worker's.
//!
//! `terminate()` stops a worker between tasks. zipp-vm cannot interrupt
//! running script, so a worker stuck in a loop keeps its thread busy until the
//! browser exits, though the page no longer hears from it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use zipp_vm::embed::{HostCtx, JsValue, ScriptState, compile_script};

use crate::console::{self, Level};

enum ToWorker {
    Message(String),
    Terminate,
}

/// What a worker sends its page: a message (a clone), or an uncaught error.
pub(crate) enum FromWorker {
    Message(String),
    Error(String),
}

struct Handle {
    to: Sender<ToWorker>,
    from: Receiver<FromWorker>,
    /// The page that started it (`new_page`).
    page: u64,
    /// Document scope (`async_fetch::current_scope()`) so top-level pages and
    /// embedded `<iframe>` sub-documents never steal each other's worker replies.
    scope: u64,
}

thread_local! {
    /// The workers this thread's page started, by id.
    static WORKERS: RefCell<HashMap<u32, Handle>> = RefCell::new(HashMap::new());
    static NEXT_ID: Cell<u32> = const { Cell::new(1) };
    /// Which page this thread is running: a navigation builds the next page,
    /// its workers starting, before the last page's document is dropped, so a
    /// page's going must stop its own workers only.
    static PAGE: Cell<u64> = const { Cell::new(0) };
    /// Whether this thread's page may start workers: the window's may, not a
    /// page prerendered in the background, which would start them for nothing.
    static ALLOWED: Cell<bool> = const { Cell::new(false) };
    /// On a worker's thread: where its messages go, and whether it closed itself.
    static OUTBOX: RefCell<Option<Sender<FromWorker>>> = const { RefCell::new(None) };
    static CLOSED: Cell<bool> = const { Cell::new(false) };
}

static WAKER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static ACTIVITY: std::sync::LazyLock<(std::sync::Mutex<u64>, std::sync::Condvar)> =
    std::sync::LazyLock::new(|| (std::sync::Mutex::new(0), std::sync::Condvar::new()));

/// How a worker wakes the window's thread when it has sent something.
pub(crate) fn set_waker(wake: Box<dyn Fn() + Send + Sync>) {
    let _ = WAKER.set(wake);
}

/// Monotonic sequence number bumped whenever any worker or async fetch signals activity.
pub(crate) fn activity_seq() -> u64 {
    *ACTIVITY.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wait until `activity_seq()` advances past `seen`, or `timeout` elapses.
pub(crate) fn wait_for_activity(seen: u64, timeout: Duration) {
    if timeout.is_zero() {
        return;
    }
    let (lock, cvar) = &*ACTIVITY;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if *guard != seen {
        return;
    }
    let _ = cvar.wait_timeout(guard, timeout);
}

thread_local! {
    /// With `ZIPP_DEBUG_WORKERS`: the host calls this worker made since it
    /// last reported, by kind -- how many, and how long they took.
    static HOST_TIME: RefCell<Vec<(String, u32, Duration)>> = const { RefCell::new(Vec::new()) };
}

/// `ZIPP_DEBUG_WORKERS=1` logs the messages that cross.
fn debug() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIPP_DEBUG_WORKERS").is_some())
}

/// Wake the window's thread: a worker sent something, or a USB transfer
/// finished (usb.rs).
pub(crate) fn wake() {
    {
        let mut seq = ACTIVITY.0.lock().unwrap_or_else(|e| e.into_inner());
        *seq = seq.wrapping_add(1);
    }
    ACTIVITY.1.notify_all();
    if let Some(wake) = WAKER.get() {
        wake();
    }
}

/// A new page on this thread: the workers it starts are its own.
pub(crate) fn new_page() {
    PAGE.set(PAGE.get() + 1);
}

/// The page this thread is running, for its event bridge to remember.
pub(crate) fn current_page() -> u64 {
    PAGE.get()
}

/// Let this thread's page start workers (the window's thread).
pub(crate) fn allow_on_this_thread() {
    ALLOWED.set(true);
}

/// Maximum concurrent Web Workers per document scope.
const MAX_WORKERS_PER_SCOPE: usize = 16;

/// `new Worker(url)`: its id.
pub(crate) fn start(url: &str, module: bool) -> Result<u32, String> {
    // The page that started it, for good: see `page_url`.
    let page = crate::page_url();
    let parsed = url::Url::parse(url).map_err(|_| format!("SyntaxError: invalid Worker URL {url}"))?;
    match parsed.scheme() {
        "http" | "https" => {
            let same_origin = url::Url::parse(&page)
                .ok()
                .filter(|b| matches!(b.scheme(), "http" | "https"))
                .is_some_and(|b| b.origin() == parsed.origin());
            if !same_origin {
                return Err(format!("SecurityError: cannot load cross-origin Worker {url}"));
            }
        }
        "file" => {
            if !page.starts_with("file:") {
                return Err(format!("SecurityError: cannot load file: Worker {url}"));
            }
        }
        "blob" | "data" => {}
        other => {
            return Err(format!("SecurityError: unsupported Worker scheme {other}:"));
        }
    }
    let scope = crate::async_fetch::current_scope();
    let active_in_scope = WORKERS.with(|w| {
        w.borrow()
            .values()
            .filter(|h| h.scope == scope)
            .count()
    });
    if active_in_scope >= MAX_WORKERS_PER_SCOPE {
        return Err("QuotaExceededError: too many active Workers".into());
    }
    let id = NEXT_ID.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    });
    if !ALLOWED.get() {
        // A worker that never starts: the page still gets an object to talk to.
        return Ok(id);
    }
    crate::blog!("[WORKER] {id}: starting {url} ({})", if module { "module" } else { "classic" });
    let (to_tx, to_rx) = mpsc::channel();
    let (from_tx, from_rx) = mpsc::channel();
    let url = url.to_string();
    std::thread::Builder::new()
        .name(format!("zipp-worker-{id}"))
        // Compiling a module graph recurses over its syntax tree on the native
        // stack, as the page's does (`run_zipp_js`).
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            crate::set_thread_page(page);
            run(&url, module, to_rx, from_tx)
        })
        .map_err(|e| format!("Error: cannot start a worker: {e}"))?;
    WORKERS.with(|w| w.borrow_mut().insert(id, Handle { to: to_tx, from: from_rx, page: PAGE.get(), scope }));
    Ok(id)
}

/// `worker.postMessage(data)`, `data` already encoded.
pub(crate) fn post(id: u32, data: String) {
    if debug() {
        crate::blog!("[WORKER] {id} posted {}", data.chars().take(60).collect::<String>());
    }
    let scope = crate::async_fetch::current_scope();
    WORKERS.with(|w| {
        if let Some(handle) = w.borrow().get(&id)
            && (handle.scope == 0 || handle.scope == scope)
        {
            let _ = handle.to.send(ToWorker::Message(data));
        }
    });
}

/// `worker.terminate()`.
pub(crate) fn terminate(id: u32) {
    let scope = crate::async_fetch::current_scope();
    let removed = WORKERS.with(|w| {
        let mut map = w.borrow_mut();
        if map.get(&id).is_some_and(|h| h.scope == 0 || h.scope == scope) {
            map.remove(&id)
        } else {
            None
        }
    });
    if let Some(handle) = removed {
        let _ = handle.to.send(ToWorker::Terminate);
    }
}

/// Page `page` is going: so are its workers.
pub(crate) fn terminate_page(page: u64) {
    let gone: Vec<Handle> = WORKERS.with(|w| {
        let mut w = w.borrow_mut();
        let ids: Vec<u32> = w.iter().filter(|(_, h)| h.page == page).map(|(&id, _)| id).collect();
        ids.into_iter().filter_map(|id| w.remove(&id)).collect()
    });
    for handle in gone {
        let _ = handle.to.send(ToWorker::Terminate);
    }
}

/// Terminate every worker belonging to pages older than the current page.
pub(crate) fn terminate_stale_pages() {
    let cur = PAGE.get();
    let gone: Vec<Handle> = WORKERS.with(|w| {
        let mut w = w.borrow_mut();
        let ids: Vec<u32> = w.iter().filter(|(_, h)| h.page != cur).map(|(&id, _)| id).collect();
        ids.into_iter().filter_map(|id| w.remove(&id)).collect()
    });
    for handle in gone {
        let _ = handle.to.send(ToWorker::Terminate);
    }
}

/// Document `scope` (an iframe) is going: stop only its workers.
pub(crate) fn terminate_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    let gone: Vec<Handle> = WORKERS.with(|w| {
        let mut w = w.borrow_mut();
        let ids: Vec<u32> = w.iter().filter(|(_, h)| h.scope == scope).map(|(&id, _)| id).collect();
        ids.into_iter().filter_map(|id| w.remove(&id)).collect()
    });
    for handle in gone {
        let _ = handle.to.send(ToWorker::Terminate);
    }
}

/// Whether the current document scope has any live worker threads.
pub(crate) fn has_active_for(scope: u64) -> bool {
    WORKERS.with(|w| {
        let map = w.borrow();
        map.values().any(|h| if scope == 0 { h.scope == 0 } else { h.scope == scope || h.scope == 0 })
    })
}

/// Whether this thread currently has any live worker threads.
pub(crate) fn has_active() -> bool {
    WORKERS.with(|w| !w.borrow().is_empty())
}

/// What workers owned by `scope` have sent since last asked.
/// Also prunes self-closed/exited worker handles so `has_active*()` does not leak.
pub(crate) fn take_messages_for(scope: u64) -> Vec<(u32, FromWorker)> {
    WORKERS.with(|w| {
        let mut map = w.borrow_mut();
        let mut out = Vec::new();
        let mut dead = Vec::new();
        for (&id, handle) in map.iter() {
            let matches = if scope == 0 {
                handle.scope == 0
            } else {
                handle.scope == scope || handle.scope == 0
            };
            if !matches {
                continue;
            }
            loop {
                match handle.from.try_recv() {
                    Ok(message) => out.push((id, message)),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        dead.push(id);
                        break;
                    }
                }
            }
        }
        for id in dead {
            map.remove(&id);
        }
        out
    })
}

/// A worker's thread: build its scope and script, run it, then answer
/// messages and timers until it is terminated or closes itself.
fn run(url: &str, module: bool, inbox: Receiver<ToWorker>, outbox: Sender<FromWorker>) {
    console::record_this_thread();
    console::label_this_thread("worker");
    crate::devtools::record_this_thread();
    OUTBOX.with(|o| *o.borrow_mut() = Some(outbox.clone()));
    let report = |message: String| {
        console::push(Level::Error, message.clone());
        let _ = outbox.send(FromWorker::Error(message));
        wake();
    };
    let program = match program(url, module) {
        Ok(program) => program,
        Err(e) => return report(e),
    };
    crate::blog!("[WORKER] {url}: compiling {} bytes", program.len());
    let t0 = std::time::Instant::now();
    let mut state = match compile_script(&program) {
        Ok(state) => state,
        Err(e) => return report(format!("SyntaxError: {e}")),
    };
    state.set_host_call_ctx(Box::new(host_call));
    state.set_unhandled_rejection_sink(Box::new(|reason| {
        console::push(Level::Error, format!("Uncaught (in promise) {reason}"));
    }));
    if let Err(e) = state.run_init() {
        report(format!("Uncaught {e}"));
    }
    settle(&mut state);
    crate::blog!("[WORKER] {url}: running ({}ms to start)", t0.elapsed().as_millis());
    while !CLOSED.get() {
        let wait = match state.call_global("__zippWorkerNextTimer", &[]) {
            Ok(JsValue::Number(ms)) if ms.is_finite() && ms >= 0.0 => {
                Duration::from_millis(ms.min(3_600_000.0) as u64)
            }
            _ => Duration::from_secs(3600),
        };
        let mut received = None;
        match inbox.recv_timeout(wait) {
            Ok(ToWorker::Message(data)) => {
                received = Some(std::time::Instant::now());
                if debug() {
                    crate::blog!("[WORKER] {url} <- {}", data.chars().take(200).collect::<String>());
                }
                if let Err(e) = state.call_global("__zippWorkerReceive", &[JsValue::String(data)]) {
                    report(format!("Uncaught {e}"));
                }
            }
            Ok(ToWorker::Terminate) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        settle(&mut state);
        // How long the message kept the worker: its handler, and the promises
        // and timers it set going.
        if let Some(received) = received.filter(|_| debug()) {
            let host: Vec<String> = HOST_TIME.with(|h| {
                h.borrow_mut().drain(..).map(|(k, n, t)| format!("{k} x{n} {}ms", t.as_millis())).collect()
            });
            crate::blog!("[WORKER] {url}: busy {}ms (host: {})", received.elapsed().as_millis(), host.join(", "));
        }
    }
}

/// The worker's whole program: its scope, then its script -- a classic one
/// as fetched, a module with its graph linked.
fn program(url: &str, module: bool) -> Result<String, String> {
    static WORKER_BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let base = WORKER_BASE.get_or_init(|| {
        let scope_tpl = crate::platform_shim(include_str!("worker_shim.js"));
        #[cfg(any(windows, target_os = "linux"))]
        let lazy_gpu = r#"
(function(){
  var loaded=false, extra=["GPUBufferUsage","GPUTextureUsage","GPUShaderStage","GPUMapMode","GPUColorWrite"];
  function loadGpu(){
    if(loaded) return;
    loaded=true;
    try{delete navigator.gpu;}catch(e){}
    for(var i=0;i<extra.length;i++){try{delete globalThis[extra[i]];}catch(e){}}
    var src=__zippHostCall("shim","webgpu");
    if(src)(0,eval)(src);
  }
  try{Object.defineProperty(navigator,"gpu",{configurable:true,enumerable:true,get:function(){loadGpu();return navigator.gpu;},set:function(v){Object.defineProperty(this,"gpu",{value:v,writable:true,configurable:true,enumerable:true});}});}catch(e){}
  for(var i=0;i<extra.length;i++){(function(k){try{Object.defineProperty(globalThis,k,{configurable:true,enumerable:true,get:function(){loadGpu();return globalThis[k];},set:function(v){Object.defineProperty(this,k,{value:v,writable:true,configurable:true,enumerable:true});}});}catch(e){}})(extra[i]);}
})();"#;
        #[cfg(not(any(windows, target_os = "linux")))]
        let lazy_gpu = "";
        let raw = format!(
            "{}\n{}\n{scope_tpl}\n{lazy_gpu}\n",
            include_str!("console_shim.js"),
            include_str!("clone.js"),
        );
        crate::strip_js_shim(&raw)
    });
    let prelude = base.replace("__WORKER_URL__", &crate::js_quoted(url));
    if !module {
        let source = crate::fetch(url).map_err(|e| format!("worker script {url} failed to load: {e}"))?;
        crate::devtools::record_script(crate::devtools::ScriptKind::Worker, url, source.clone(), None);
        let prepared = crate::js_opt::prepare_script_owned(source);
        return Ok(format!("{prelude}\n;\n{prepared}"));
    }
    let import_map = crate::esm::ImportMap::default();
    let resolve_module = |base: &str, spec: &str| import_map.resolve_specifier(base, spec, &crate::resolve);
    let fetch_mod = |u: &str| crate::fetch_module_with_final_url(u).map(|(src, _)| src);
    let linked = crate::esm::link_graph(&[url.to_string()], &fetch_mod, &resolve_module);
    for (mod_url, mod_src) in &linked.loaded_modules {
        crate::devtools::record_script(crate::devtools::ScriptKind::Worker, mod_url, mod_src.clone(), None);
    }
    for (failed, e) in &linked.failures {
        crate::blog!("[ESM] FAILED {failed}: {e}");
        console::push(Level::Error, format!("module {failed} failed to load: {e}"));
        crate::devtools::record_script(crate::devtools::ScriptKind::Worker, failed, String::new(), Some(e.clone()));
    }
    if linked.module_count == 0 {
        return Err(format!("worker module {url} failed to load"));
    }
    let prepared = crate::js_opt::prepare_script_owned(linked.source);
    Ok(format!("{prelude}\n{}\n{prepared}", crate::esm::MODULE_RUNTIME_JS))
}

/// Run what is due -- promise jobs, timers -- until the worker is quiet, and
/// pass on what it logged.
fn settle(state: &mut ScriptState) {
    let mut quiet = 0;
    for _ in 0..200 {
        state.run_microtasks();
        let ran = matches!(state.call_global("__zippWorkerRunTimers", &[]), Ok(JsValue::Number(n)) if n > 0.0);
        quiet = if ran { 0 } else { quiet + 1 };
        if quiet >= 2 {
            break;
        }
    }
    for line in state.take_output() {
        console::push(Level::Log, line);
    }
    for line in state.take_errput() {
        console::push(Level::Error, line);
    }
}

/// A worker's host calls: its messages out, then whatever a page may ask.
fn host_call(ctx: &mut dyn HostCtx, kind: &str, args: &[String]) -> Result<String, String> {
    let send = |message: FromWorker| {
        OUTBOX.with(|o| {
            if let Some(outbox) = o.borrow().as_ref() {
                let _ = outbox.send(message);
            }
        });
        wake();
    };
    match kind {
        "worker_reply" => {
            let data = args.first().cloned().unwrap_or_default();
            if debug() {
                crate::blog!("[WORKER] -> {}", data.chars().take(200).collect::<String>());
            }
            send(FromWorker::Message(data))
        }
        "worker_error" => send(FromWorker::Error(args.first().cloned().unwrap_or_default())),
        "worker_close" => CLOSED.set(true),
        "worker_start" => return Err("Error: a worker cannot start workers yet".into()),
        "window_title"
        | "fullscreen"
        | "clipboard_read"
        | "clipboard_write"
        | "navigate"
        | "open_tab"
        | "choose_file"
        | "submit_form"
        | "history_go" => {
            return Err(format!("SecurityError: {kind} is not available in a Worker"));
        }
        _ if debug() => {
            let t = std::time::Instant::now();
            let r = crate::browser_host_call_ctx(ctx, kind, args);
            HOST_TIME.with(|h| {
                let mut h = h.borrow_mut();
                let e = t.elapsed();
                match h.iter_mut().find(|(k, _, _)| k == kind) {
                    Some(entry) => {
                        entry.1 += 1;
                        entry.2 += e;
                    }
                    None => h.push((kind.to_string(), 1, e)),
                }
            });
            return r;
        }
        _ => return crate::browser_host_call_ctx(ctx, kind, args),
    }
    Ok(String::new())
}

/// `new URL(input, base)`, for a page's or a worker's `URL`: its parts, as
/// JSON, as the URL standard's getters give them (an empty query is no
/// `search`, as in a browser).
pub(crate) fn url_parts(input: &str, base: &str) -> Result<String, String> {
    let parsed = if base.is_empty() {
        url::Url::parse(input)
    } else {
        url::Url::parse(base).and_then(|b| b.join(input))
    }
    .map_err(|e| format!("TypeError: Invalid URL: {e}"))?;
    Ok(parts_json(&parsed))
}

fn parts_json(u: &url::Url) -> String {
    use url::quirks as q;
    serde_json::json!({
        "href": q::href(u),
        "origin": q::origin(u),
        "protocol": q::protocol(u),
        "username": q::username(u),
        "password": q::password(u),
        "host": q::host(u),
        "hostname": q::hostname(u),
        "port": q::port(u),
        "pathname": q::pathname(u),
        "search": q::search(u),
        "hash": q::hash(u),
    })
    .to_string()
}

/// `url.<part> = value`: the URL with that part set as the URL standard's
/// setter sets it, as `url_parts` gives it. A value the setter refuses (a
/// port that is not one) leaves the URL as it was, as in a browser.
pub(crate) fn url_set(href: &str, part: &str, value: &str) -> Result<String, String> {
    use url::quirks as q;
    let mut u = url::Url::parse(href).map_err(|e| format!("TypeError: Invalid URL: {e}"))?;
    let _ = match part {
        "protocol" => q::set_protocol(&mut u, value),
        "username" => q::set_username(&mut u, value),
        "password" => q::set_password(&mut u, value),
        "host" => q::set_host(&mut u, value),
        "hostname" => q::set_hostname(&mut u, value),
        "port" => q::set_port(&mut u, value),
        "pathname" => { q::set_pathname(&mut u, value); Ok(()) }
        "search" => { q::set_search(&mut u, value); Ok(()) }
        "hash" => { q::set_hash(&mut u, value); Ok(()) }
        _ => return Err(format!("unknown URL part {part:?}")),
    };
    Ok(parts_json(&u))
}
