//! Phase 2 Live DOM Bridge: JS event handler dispatch.
//!
//! After SSR, the dom shim's `__eventHandlers` registry contains a mapping
//! from JS node `_id` values to the event types they listen on.  During
//! serialization, elements with handlers get a `data-flid="<_id>"` attribute
//! injected into the HTML.
//!
//! After blitz-dom parses that HTML we walk the node tree, find every
//! `data-flid` attribute, and build a reverse map from the JS node ID
//! (flid) to the blitz-dom slab index.  Combined with the event-map JSON
//! from the JS side, this tells us which blitz-dom node corresponds to
//! which JS event handler, and for which event types.
//!
//! When a live `ScriptState` is provided (Phase 2), the bridge calls
//! `eval_in_context` to invoke the actual JS handler function via the
//! `__eventHandlers[flid][eventType][0](event)` registry.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use crate::{console, devtools};

use zipp_vm::embed::{HostValue, JsValue, ScriptState};
use zipp_dom::traits_events::{DomEvent, DomEventData, EventState, PointerCoords, PointerId, WheelDelta};
use zipp_dom::{BaseDocument, Document, EventHandler, LocalName};

// ---------------------------------------------------------------------------
// flid map construction
// ---------------------------------------------------------------------------

/// Run the page's event loop until it is quiet, as a browser does: one task
/// at a time -- a due timer, a posted message, and up to `frames` animation
/// frames once nothing else is due -- with the VM's microtasks run after each
/// (`__zippRunTask`). Stops after `max_tasks`, or once `budget` has passed,
/// as a page may reschedule forever -- an app animating on a timer chain whose
/// every step was slow kept a page from appearing for three minutes. What is
/// left runs as the window's timers come due. Returns how many tasks ran,
/// frames not counted.
///
/// The page's timers used to run in batches, the VM's microtasks only between
/// batches, so an `await` continuation ran after every timer that was due
/// rather than before the next one -- out of order, and late enough that an
/// IndexedDB transaction would commit under it.
/// Deliver one worker message for the active document scope.
fn deliver_one_worker_message(state: &mut ScriptState, id: u32, message: crate::worker::FromWorker) {
    let (kind, payload) = match message {
        crate::worker::FromWorker::Message(data) => ("message", data),
        crate::worker::FromWorker::Error(err) => ("error", err),
    };
    let args = [
        JsValue::Number(f64::from(id)),
        JsValue::String(kind.into()),
        JsValue::String(payload),
    ];
    if let Err(e) = state.call_global("__zippWorkerDeliver", &args) {
        crate::blog!("[EVENT] worker message delivery failed: {e}");
    }
    if state.resource_limit_error().is_none() {
        state.run_microtasks();
    }
}

/// Deliver one completed background `window.fetch()` response for the active document scope.
fn deliver_one_async_fetch(state: &mut ScriptState, req_id: u64, res: Result<String, String>) {
    let (ok, payload) = match res {
        Ok(json) => (true, json),
        Err(err) => (false, err),
    };
    let args = [
        JsValue::Number(req_id as f64),
        JsValue::Bool(ok),
        JsValue::String(payload),
    ];
    if let Err(e) = state.call_global("__zippFetchComplete", &args) {
        crate::blog!("[FETCH] delivering response #{req_id} failed: {e}");
    }
    if state.resource_limit_error().is_none() {
        state.run_microtasks();
    }
}

/// Deliver queued background fetches one per sandbox slice until the queue is
/// empty or `budget` expires (always delivering at least one when ready so
/// progress never stalls). Returns `(delivered, more_remaining)`.
fn deliver_async_fetches_budgeted(
    state: &mut ScriptState,
    sandbox: &mut crate::js_sandbox::SandboxContext,
    scope: u64,
    slice_budget: crate::js_sandbox::SliceBudget,
    budget: std::time::Duration,
) -> (usize, bool) {
    let started = Instant::now();
    let mut count = 0usize;
    while !sandbox.is_quarantined() {
        if count > 0 && started.elapsed() >= budget {
            return (count, crate::async_fetch::has_completed(scope));
        }
        let Some((req_id, res)) = crate::async_fetch::take_one_completed(scope) else {
            return (count, false);
        };
        match sandbox.run_slice(state, slice_budget, |vm| {
            deliver_one_async_fetch(vm, req_id, res);
        }) {
            crate::js_sandbox::SliceOutcome::Ok(()) => count += 1,
            _ => return (count, crate::async_fetch::has_completed(scope)),
        }
    }
    (count, false)
}

/// Deliver queued worker messages one per sandbox slice until the queue is
/// empty or `budget` expires. Returns `(delivered, hit_budget)`.
fn deliver_worker_messages_budgeted(
    state: &mut ScriptState,
    sandbox: &mut crate::js_sandbox::SandboxContext,
    scope: u64,
    slice_budget: crate::js_sandbox::SliceBudget,
    budget: std::time::Duration,
) -> (usize, bool) {
    let started = Instant::now();
    let mut count = 0usize;
    while !sandbox.is_quarantined() {
        if count > 0 && started.elapsed() >= budget {
            return (count, true);
        }
        let Some((id, message)) = crate::worker::take_one_message_for(scope) else {
            return (count, false);
        };
        match sandbox.run_slice(state, slice_budget, |vm| {
            deliver_one_worker_message(vm, id, message);
        }) {
            crate::js_sandbox::SliceOutcome::Ok(()) => count += 1,
            _ => return (count, true),
        }
    }
    (count, false)
}

pub(crate) fn run_page_tasks(state: &mut ScriptState, max_tasks: usize, frames: u32, budget: std::time::Duration) -> usize {
    run_page_tasks_with_wait(state, max_tasks, frames, budget, true)
}

pub(crate) fn run_page_tasks_with_wait(
    state: &mut ScriptState,
    max_tasks: usize,
    mut frames: u32,
    budget: std::time::Duration,
    wait_for_fetches: bool,
) -> usize {
    let scope = crate::async_fetch::current_scope();
    let mut sandbox = crate::js_sandbox::SandboxContext::new(scope, crate::is_subdocument());
    if sandbox.is_quarantined() {
        return 0;
    }
    let slice_budget = crate::js_sandbox::SliceBudget::task();
    let start = Instant::now();
    match sandbox.run_slice(state, slice_budget, |vm| vm.run_microtasks()) {
        crate::js_sandbox::SliceOutcome::Ok(()) => {}
        _ => return 0,
    }
    let mut ran = 0;
    while ran < max_tasks && start.elapsed() < budget && !sandbox.is_quarantined() {
        if let Some((req_id, res)) = crate::async_fetch::take_one_completed(scope) {
            match sandbox.run_slice(state, slice_budget, |vm| {
                deliver_one_async_fetch(vm, req_id, res);
            }) {
                crate::js_sandbox::SliceOutcome::Ok(()) => {
                    ran += 1;
                    continue;
                }
                _ => break,
            }
        }
        if let Some((id, msg)) = crate::worker::take_one_message_for(scope) {
            match sandbox.run_slice(state, slice_budget, |vm| {
                deliver_one_worker_message(vm, id, msg);
            }) {
                crate::js_sandbox::SliceOutcome::Ok(()) => {
                    ran += 1;
                    continue;
                }
                _ => break,
            }
        }
        let step = match sandbox.run_slice(state, slice_budget, |vm| {
            let r = vm.call_global("__zippRunTask", &[JsValue::Bool(frames > 0)]);
            if vm.resource_limit_error().is_none() {
                vm.run_microtasks();
            }
            r
        }) {
            crate::js_sandbox::SliceOutcome::Ok(r) => r,
            _ => break,
        };
        match step {
            Ok(JsValue::Number(1.0)) => ran += 1,
            Ok(JsValue::Number(2.0)) => frames = frames.saturating_sub(1),
            _ => {
                if wait_for_fetches
                    && crate::async_fetch::has_pending(scope)
                    && let Some(rem) = budget.checked_sub(start.elapsed())
                {
                    crate::async_fetch::wait_for_update(
                        scope,
                        rem.min(std::time::Duration::from_millis(50)),
                    );
                    continue;
                }
                break;
            }
        }
    }
    ran
}

/// Return a snapshot of the incrementally-maintained `data-flid -> slab node ID`
/// map on `doc` (O(flids) HashMap clone instead of walking the full DOM slab).
pub fn build_flid_map(doc: &BaseDocument) -> HashMap<u32, usize> {
    doc.flid_to_node().clone()
}

// ---------------------------------------------------------------------------
// JsEventBridge
// ---------------------------------------------------------------------------

/// Cached VM global slot indices for O(1) scalar reads (`ScriptState::get_slot`)
/// without creating a JS call frame or draining microtasks on hot tick/frame/pointer paths.
#[derive(Default, Clone, Copy)]
struct VmSlots {
    listener_version: Option<u32>,
    dom_mutations: Option<u32>,
    head_version: Option<u32>,
    location_version: Option<u32>,
    raf_pending: Option<u32>,
    canvas_count: Option<u32>,
}

impl VmSlots {
    fn from_state(state: &ScriptState) -> Self {
        let mut s = Self::default();
        for sym in state.symbols() {
            match sym.name.as_str() {
                "__listenerVersion" => s.listener_version = Some(sym.index),
                "__domMutations" => s.dom_mutations = Some(sym.index),
                "__headVersion" => s.head_version = Some(sym.index),
                "__locationVersion" => s.location_version = Some(sym.index),
                "__rafPendingCount" => s.raf_pending = Some(sym.index),
                "__zippCanvasCount" => s.canvas_count = Some(sym.index),
                _ => {}
            }
        }
        s
    }

    #[inline]
    fn read_num(state: &mut ScriptState, slot: Option<u32>, fallback: &str) -> Option<f64> {
        if let Some(idx) = slot
            && let HostValue::Number(n) = state.get_slot(idx)
        {
            return Some(n);
        }
        match state.call_global(fallback, &[]) {
            Ok(JsValue::Number(n)) => Some(n),
            _ => None,
        }
    }
}

/// Maps blitz-dom node IDs to the JS event types registered on them, and
/// optionally holds a live `ScriptState` for calling handlers at runtime.
pub struct JsEventBridge {
    /// blitz_node_id -> list of event type strings (e.g. "click", "mousedown")
    handler_map: HashMap<usize, Vec<String>>,
    /// Forward map: JS flid -> blitz_node_id (O(1) layout/scroll/canvas lookup).
    flid_to_dom: Arc<HashMap<u32, usize>>,
    /// Reverse map: blitz_node_id -> JS flid (node _id in the dom shim).
    reverse_flid: HashMap<usize, u32>,
    /// The live Zipp VM state.
    js_state: Option<ScriptState>,
    /// Cached global slot indices on `js_state` for O(1) polling.
    vm_slots: VmSlots,
    /// If a click handler caused a DOM update, this holds the new HTML.
    /// The shell should check this after event dispatch and re-render if set.
    pub pending_rerender: Option<String>,
    /// Changes to the drawn page, for the shell to make in place
    /// (`take_pending_patches`): what changed since it was last drawn.
    pending_patches: Vec<zipp_dom::DomPatch>,
    /// Cached JS `flid -> event types` map so `document_rerendered` can rebuild
    /// `handler_map` in pure Rust without calling `__getEventMap()` + JSON.parse
    /// when `listener_version` has not changed.
    flid_event_types: HashMap<u32, Vec<String>>,
    /// The page's listener count (`__zippListenerVersion`) when its handler
    /// map was last read.
    listener_version: f64,
    /// Whether the shell's `animation_frame` loop is actively ticking, so `run_tasks`
    /// only wakes it on an idle -> active transition rather than on every timer tick.
    raf_active: bool,
    /// Last `BaseDocument::layout_epoch()` sent to JS (for `getBoundingClientRect` caching).
    layout_epoch_told: u64,
    /// Last `BaseDocument::layout_epoch()` for which `scroll_metrics` were synced to JS.
    scroll_metrics_epoch: u64,
    /// A `focus()` on an element not shown yet (made by the same listener):
    /// given when the re-render that shows it lands.
    pending_focus: Option<u32>,
    /// The page URL, used to re-absolutise relative URLs and rebuild the
    /// browser chrome when a re-render replaces the document body.
    page_url: String,
    /// When the page started, for its animation frames' timestamps.
    started: std::time::Instant,
    /// Which page this is (`worker::new_page`), so its going stops its own
    /// workers and not the next page's.
    page: u64,
    /// Whether the page shows the script's tree, so its listeners are wired
    /// to it. A page showing its own markup keeps its script for timers and
    /// the console, but hears no events: its listeners were never wired, and
    /// a link-intercepting one (a site's own router) could cancel real
    /// navigations it then cannot carry out.
    live_dom: bool,
    /// When the page's next timer is due, as it last said (`__zippNextTimer`).
    next_timer: Option<Instant>,
    /// The page's DOM mutation count when its tree was last rendered, so
    /// background work re-renders only what changed it.
    rendered_mutations: f64,
    /// The scroll containers among the script's nodes; `None` until found
    /// for the tree as it is now.
    scrollers: Option<Vec<usize>>,
    /// What the script was last told of each one (`Node::scroll_metrics`).
    scroll_metrics: HashMap<u32, [f64; 6]>,
    /// The viewport's size as the script was last told it (`innerWidth`,
    /// `innerHeight`); `None` until the first task.
    viewport_told: Option<(u32, u32)>,
    /// The viewport's scroll offset as the script was last told it
    /// (`window.scrollX`, `window.scrollY`).
    viewport_scroll_told: (f64, f64),
    /// A hash of the tree as last rendered: background work (timers, worker
    /// messages) compares against it, which sees every kind of change.
    rendered_hash: Option<u64>,
    /// The console as the panel last showed it: its generation, when, and
    /// the badge's text.
    console_shown: u64,
    console_refreshed: Instant,
    console_badge: String,
    /// When the console Copy button's temporary "Copied!" label should revert to "Copy".
    console_copied_until: Option<Instant>,
    /// Last tab-strip state generation rendered into `#__zipp_tabbar`.
    tabbar_shown: u64,
    /// Active `<video>` players preserved across JS DOM re-renders, keyed by `flid`.
    video_players: HashMap<u32, (String, Arc<dyn zipp_dom::traits_src::media::MediaPlayer>)>,
    /// Cached `(flid, blitz_node_id)` list of `<video>` elements in the current DOM,
    /// or `None` when the tree needs scanning after initial load / rerender.
    video_nodes: Option<Vec<(u32, usize)>>,
    /// Last time video statuses were pushed to JS (`__zippVideoSync`).
    video_synced: Instant,
    /// Event types registered on `document` / `window` (`"doc"` key in `__getEventMap()`),
    /// or `None` if unknown (conservatively dispatches to document).
    doc_event_types: Option<HashSet<String>>,
    /// True when the DOM may have added/removed/updated `<iframe>` elements and needs `sync_iframes`.
    iframes_dirty: bool,
    /// Known `data-flid` values of `<iframe>` elements currently in the DOM so
    /// `removeAttribute("src"/"srcdoc")` still flags `iframes_dirty`.
    iframe_flids: HashSet<u32>,
    /// True when this bridge drives an embedded `<iframe>` sub-document (no chrome).
    is_subdocument: bool,
    /// Nesting depth of this document (0 = top-level page, 1+ = iframe).
    iframe_depth: u8,
    /// Last `__getHeadVersion()` synced from JS `document.head` into `BaseDocument`.
    head_version_seen: f64,
    /// Last `__locationVersion` synced from JS `location`/`history` into the address bar.
    location_version_seen: f64,
    /// Stylesheet links / `<style>` bodies already injected into `<head>`.
    head_extras_seen: HashSet<String>,
    /// Sandbox flags inherited by this document (unrestricted for top-level pages).
    sandbox: crate::SandboxFlags,
    /// Execution sandbox (step/heap/output limits, watchdog preemption, panic &
    /// error-storm circuit breaker) isolating this document's JS from the main UI.
    vm_sandbox: crate::js_sandbox::SandboxContext,
    /// Async `window.fetch()` scope ID owned by this document bridge.
    fetch_scope: u64,
    /// Text inputs (`<input>` / `<textarea>`) whose value changed since focus, keyed
    /// by stable JS `flid` so blurring dispatches `change` even after a DOM re-render.
    dirty_text_inputs: HashSet<u32>,
    /// Element `data-flid` waiting for Pointer Lock once a pending DOM re-render lands.
    pending_pointer_lock: Option<u32>,
    /// Active non-blocking progressive page load state (background script fetch,
    /// time-sliced JS execution, and critical-resource settle).
    progressive: Option<ProgressiveJs>,
}

enum ProgressiveJs {
    Waiting {
        tab_id: u64,
        nav_gen: u64,
    },
    Running(Box<ProgressiveRunner>),
    Settling {
        tab_id: u64,
        nav_gen: u64,
        since: Instant,
    },
}

struct ProgressiveRunner {
    prep: crate::PreparedPageScripts,
    state: Option<ScriptState>,
    phase: u8,
    idx: usize,
    compile_ms: u128,
    started: Instant,
}

impl ProgressiveRunner {
    fn new(prep: crate::PreparedPageScripts) -> Self {
        Self {
            prep,
            state: None,
            phase: 0,
            idx: 0,
            compile_ms: 0,
            started: Instant::now(),
        }
    }
}

/// The console panel refreshes at most this often, so a page logging every
/// frame does not lay the window out every frame.
const CONSOLE_REFRESH: std::time::Duration = std::time::Duration::from_millis(250);

impl JsEventBridge {
    /// Build the bridge from:
    ///  - `flid_map`: JS node _id -> blitz-dom node id  (from `build_flid_map`)
    ///  - `event_map_json`: JSON string `{"<js_nid>": ["click", ...], ...}`
    ///    produced by `__getEventMap()` in the dom shim.
    ///  - `js_state`: optional live ScriptState for calling handlers.
    pub fn new(
        flid_map: HashMap<u32, usize>,
        event_map_json: &str,
        js_state: Option<ScriptState>,
        page_url: &str,
    ) -> Self {
        let mut fetch_scope = crate::async_fetch::take_last_scope();
        if fetch_scope == 0 {
            fetch_scope = crate::async_fetch::new_scope();
        }
        crate::frame_bus::register_top(fetch_scope, page_url);
        Self::new_inner(
            flid_map,
            event_map_json,
            js_state,
            page_url,
            fetch_scope,
            false,
            0,
            crate::SandboxFlags::unrestricted(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        flid_map: HashMap<u32, usize>,
        event_map_json: &str,
        js_state: Option<ScriptState>,
        page_url: &str,
        fetch_scope: u64,
        is_subdocument: bool,
        iframe_depth: u8,
        sandbox: crate::SandboxFlags,
    ) -> Self {
        let (flid_event_types, doc_event_types) = parse_flid_event_map(event_map_json);
        let handler_map = remap_event_map(&flid_map, &flid_event_types);
        // Build reverse map: blitz_node_id -> JS flid
        let reverse_flid: HashMap<usize, u32> = flid_map
            .iter()
            .map(|(&flid, &blitz_id)| (blitz_id, flid))
            .collect();
        let vm_slots = js_state.as_ref().map(VmSlots::from_state).unwrap_or_default();
        let mut bridge = JsEventBridge {
            handler_map,
            flid_to_dom: Arc::new(flid_map),
            reverse_flid,
            js_state,
            vm_slots,
            pending_rerender: None,
            pending_patches: Vec::new(),
            flid_event_types,
            listener_version: -1.0,
            raf_active: false,
            layout_epoch_told: 0,
            scroll_metrics_epoch: 0,
            pending_focus: None,
            page_url: page_url.to_string(),
            started: std::time::Instant::now(),
            page: crate::worker::current_page(),
            live_dom: !event_map_json.is_empty(),
            next_timer: None,
            rendered_mutations: 0.0,
            scrollers: None,
            scroll_metrics: HashMap::new(),
            viewport_told: None,
            viewport_scroll_told: (0.0, 0.0),
            rendered_hash: None,
            console_shown: 0,
            console_refreshed: Instant::now(),
            console_badge: String::new(),
            console_copied_until: None,
            tabbar_shown: crate::tabs::generation(),
            video_players: HashMap::new(),
            video_nodes: None,
            video_synced: Instant::now(),
            doc_event_types,
            iframes_dirty: true,
            iframe_flids: HashSet::new(),
            is_subdocument,
            iframe_depth,
            sandbox,
            vm_sandbox: crate::js_sandbox::SandboxContext::new(fetch_scope, is_subdocument),
            head_version_seen: -1.0,
            location_version_seen: -1.0,
            head_extras_seen: HashSet::new(),
            fetch_scope,
            dirty_text_inputs: HashSet::new(),
            pending_pointer_lock: None,
            progressive: None,
        };
        bridge.note_rendered();
        bridge.refresh_next_timer();
        bridge
    }

    /// Build a progressive event bridge for an immediately-painted initial HTML
    /// document whose scripts are downloading/preparing on a background thread.
    pub fn new_progressive(
        flid_map: HashMap<u32, usize>,
        page_url: &str,
        tab_id: u64,
        nav_gen: u64,
        fetch_scope: u64,
        has_scripts: bool,
    ) -> Self {
        crate::frame_bus::register_top(fetch_scope, page_url);
        let mut bridge = Self::new_inner(
            flid_map,
            "{}",
            None,
            page_url,
            fetch_scope,
            false,
            0,
            crate::SandboxFlags::unrestricted(),
        );
        bridge.live_dom = false;
        bridge.progressive = Some(if has_scripts {
            ProgressiveJs::Waiting { tab_id, nav_gen }
        } else {
            ProgressiveJs::Settling {
                tab_id,
                nav_gen,
                since: Instant::now(),
            }
        });
        bridge
    }

    /// Build an event bridge for an embedded `<iframe>` sub-document.
    ///
    /// Runs JS events, timers, and DOM patches scoped to the iframe's own URL
    /// without interfering with top-level browser chrome, DevTools, or tabs.
    #[allow(clippy::too_many_arguments)]
    pub fn new_subdocument(
        flid_map: HashMap<u32, usize>,
        event_map_json: &str,
        js_state: Option<ScriptState>,
        iframe_url: &str,
        fetch_scope: u64,
        iframe_depth: u8,
        sandbox: crate::SandboxFlags,
    ) -> Self {
        Self::new_inner(
            flid_map,
            event_map_json,
            js_state,
            iframe_url,
            fetch_scope,
            true,
            iframe_depth,
            sandbox,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_subdocument_progressive(
        flid_map: HashMap<u32, usize>,
        iframe_url: &str,
        fetch_scope: u64,
        iframe_depth: u8,
        sandbox: crate::SandboxFlags,
        prep: crate::PreparedPageScripts,
    ) -> Self {
        let mut bridge = Self::new_inner(
            flid_map,
            "{}",
            None,
            iframe_url,
            fetch_scope,
            true,
            iframe_depth,
            sandbox,
        );
        bridge.live_dom = false;
        bridge.progressive = Some(ProgressiveJs::Running(Box::new(ProgressiveRunner::new(prep))));
        bridge
    }

    /// Return this document's unique scope identifier (for iframe/fetch routing).
    pub fn fetch_scope(&self) -> u64 {
        self.fetch_scope
    }

    /// Number of blitz-dom nodes that have at least one JS event handler.
    pub fn handler_count(&self) -> usize {
        self.handler_map.len()
    }

    /// Whether the bridge has a live JS state for calling handlers.
    pub fn has_js_state(&self) -> bool {
        self.js_state.is_some()
    }

    /// Return the event types registered on a given blitz-dom node, if any.
    #[allow(dead_code)]
    pub fn event_types_for(&self, blitz_node_id: usize) -> Option<&[String]> {
        self.handler_map.get(&blitz_node_id).map(|v| v.as_slice())
    }
}

// ---------------------------------------------------------------------------
// EventHandler implementation
// ---------------------------------------------------------------------------

impl JsEventBridge {
    /// After a click's listeners: settle the page within a UI-friendly budget,
    /// then see whether they changed the DOM.
    fn settle_after_click(&mut self) {
        if self.vm_sandbox.is_quarantined() {
            return;
        }
        let (max_tasks, budget) = if crate::js_sandbox::is_headless_mode() {
            (400, std::time::Duration::from_millis(500))
        } else {
            (64, std::time::Duration::from_millis(40))
        };
        if let Some(state) = self.js_state.as_mut() {
            // React's setState is async — the handler has only queued the re-render
            // at this point. Keep the slice bounded so clicking/typing never freezes the UI.
            run_page_tasks_with_wait(state, max_tasks, 1, budget, false);
            print_console(state);
        }
        if self.vm_sandbox.is_crashed() {
            self.js_state = None;
            return;
        }
        self.collect_render(false);
        self.note_rendered();
        self.refresh_next_timer();
    }

    fn sync_layout_epoch(&mut self, doc: &BaseDocument) {
        let ep = doc.layout_epoch();
        if ep != self.layout_epoch_told
            && let Some(state) = self.js_state.as_mut()
        {
            self.layout_epoch_told = ep;
            let _ = state.call_global("__zippSetLayoutEpoch", &[JsValue::Number(ep as f64)]);
        }
    }

    /// Listeners added to elements already drawn (or taken from them), which
    /// no re-render announced: the handler map is read again without rebuilding
    /// `flid_to_dom`, `reverse_flid`, or dropping `video_nodes`.
    fn refresh_listeners(&mut self, _doc: &BaseDocument) {
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        let Some(version) = VmSlots::read_num(state, self.vm_slots.listener_version, "__zippListenerVersion") else {
            return;
        };
        if version == self.listener_version {
            return;
        }
        let Ok(JsValue::String(event_map_json)) = state.call_global("__getEventMap", &[]) else {
            return;
        };
        self.listener_version = version;
        let (flid_event_types, doc_event_types) = parse_flid_event_map(&event_map_json);
        self.handler_map = remap_event_map(&self.flid_to_dom, &flid_event_types);
        self.flid_event_types = flid_event_types;
        self.doc_event_types = doc_event_types;
    }

    /// What the page changed since it was last drawn, ready for the shell:
    /// patches for the elements that changed, or the whole body (the first
    /// time, or when the body's own attributes or children changed), which
    /// `check_hash` skips when it is what was drawn already.
    fn collect_render(&mut self, check_hash: bool) {
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        // ZIPP_WHOLE_RENDERS: every change drawn as a whole body again, as
        // before patches, to compare (cached once to avoid per-mutation env lookups).
        static WHOLE_RENDERS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let whole = *WHOLE_RENDERS.get_or_init(|| std::env::var_os("ZIPP_WHOLE_RENDERS").is_some());
        let Ok(JsValue::String(out)) = state.call_global(if whole { "__getRenderedHTML" } else { "__zippRenderPatch" }, &[]) else {
            return;
        };
        if out.starts_with('[') {
            let ops: Vec<serde_json::Value> = match serde_json::from_str(&out) {
                Ok(ops) => ops,
                Err(e) => {
                    crate::blog!("[EVENT] the page's changes were not readable: {e}");
                    return;
                }
            };
            let base = url::Url::parse(&self.page_url).ok();
            for op in ops {
                let Some(flid) = op[1].as_u64().map(|n| n as u32) else {
                    continue;
                };
                match op[0].as_str() {
                    Some("a") => {
                        let attrs = op[2]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|pair| {
                                let name = pair[0].as_str()?.to_string();
                                let mut value = pair[1].as_str()?.to_string();
                                // As the whole body's markup has them: absolute (preserving
                                // empty strings, fragments `#sec`, `javascript:`, `data:`, etc.).
                                if matches!(name.as_str(), "src" | "href" | "poster" | "action")
                                    && let Some(full) = base.as_ref().and_then(|b| crate::absolutize(b, &value))
                                {
                                    value = full;
                                }
                                Some((name, value))
                            })
                            .collect();
                        self.pending_patches.push(zipp_dom::DomPatch::Attributes { flid, attrs });
                    }
                    Some("k") => {
                        let html = crate::make_urls_absolute_with_base(
                            op[2].as_str().unwrap_or(""),
                            base.as_ref(),
                        )
                        .into_owned();
                        self.pending_patches.push(zipp_dom::DomPatch::Children { flid, html });
                    }
                    Some("t") => {
                        let text = op[2].as_str().unwrap_or("").to_string();
                        self.pending_patches.push(zipp_dom::DomPatch::Text { flid, text });
                    }
                    Some("r") => {
                        let attrs = op[2]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|pair| {
                                Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string()))
                            })
                            .collect();
                        self.pending_patches.push(zipp_dom::DomPatch::RootAttributes { attrs });
                    }
                    _ => {}
                }
            }
            // What is drawn is no longer any body's markup as a whole.
            self.rendered_hash = None;
            return;
        }
        if out.is_empty() {
            return;
        }
        if check_hash {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            out.hash(&mut hasher);
            let hash = hasher.finish();
            if self.rendered_hash == Some(hash) {
                return;
            }
            self.rendered_hash = Some(hash);
        }
        // `__zippRenderPatch` gives the page's own <body> element; its
        // contents replace the document body's, its relative URLs made
        // absolute as the first render's were. The <html> attributes (the
        // theme) travel separately (`document_element_attributes`).
        let rebuilt = crate::rerender_body(&out, &self.page_url);
        if !self.is_subdocument {
            devtools::set_rendered_html(&out);
        }
        static DUMP_RERENDER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        if let Some(path) = DUMP_RERENDER.get_or_init(|| std::env::var("ZIPP_DUMP_RERENDER").ok()) {
            let _ = std::fs::write(path, &rebuilt);
        }
        self.pending_rerender = Some(rebuilt);
        // Changes from before it are in it.
        self.pending_patches.clear();
    }

    /// Hand the page what was picked in a file dialog -- `value` is zipp-dom's
    /// `[[path, relativePath], ...]` -- with each file's size and time, and let
    /// it read them. Its `change` listener then runs, and the page settles.
    fn files_chosen(&mut self, flid: u32, value: &str) {
        let Ok(picked) = serde_json::from_str::<Vec<(String, String)>>(value) else {
            return;
        };
        let files: Vec<serde_json::Value> = picked
            .iter()
            .map(|(path, relative)| {
                let meta = std::fs::metadata(path).ok();
                let modified = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis() as u64);
                serde_json::json!([path, relative, meta.map_or(0, |m| m.len()), modified])
            })
            .collect();
        crate::allow_chosen_files(picked.iter().map(|(path, _)| std::path::Path::new(path)));
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        let json = serde_json::Value::Array(files).to_string();
        if let Err(e) = state.call_global("__zippFilesChosen", &[JsValue::Number(f64::from(flid)), JsValue::String(json)]) {
            crate::blog!("[EVENT] handing over the chosen files failed: {e}");
        }
        state.run_microtasks();
        // The page reads the files and shows them: settle as after a click.
        self.settle_after_click();
    }

    /// Bring scrolling into line both ways. Where the script scrolled an
    /// element (`scrollTop = ...`) or the window (`window.scrollTo(...)`),
    /// scroll it -- to where it asked: the layout clamps it to the range.
    /// And tell the script where its scroll containers are and how big, so
    /// that `scrollHeight` and `clientHeight` mean something and a console can
    /// keep its newest line in view.
    fn sync_scrolls(&mut self, doc: &mut BaseDocument) {
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        if let Ok(JsValue::String(json)) = state.call_global("__zippTakeScrolls", &[])
            && let Ok(serde_json::Value::Object(asked)) = serde_json::from_str(&json)
        {
            for (nid, to) in asked {
                if nid == "window" {
                    let mut cur = doc.viewport_scroll();
                    if let Some(top) = to.get(0).and_then(serde_json::Value::as_f64) {
                        cur.y = top;
                    }
                    if let Some(left) = to.get(1).and_then(serde_json::Value::as_f64) {
                        cur.x = left;
                    }
                    doc.set_viewport_scroll(cur);
                    doc.scroll_viewport_by(0.0, 0.0);
                    let clamped = doc.viewport_scroll();
                    self.viewport_scroll_told = (clamped.x, clamped.y);
                    continue;
                }
                let Ok(flid) = nid.parse::<u32>() else { continue };
                let Some(&node) = self.flid_to_dom.get(&flid) else {
                    continue;
                };
                let Some(node) = doc.get_node_mut(node) else { continue };
                if let Some(top) = to.get(0).and_then(serde_json::Value::as_f64) {
                    node.scroll_offset.y = top;
                }
                if let Some(left) = to.get(1).and_then(serde_json::Value::as_f64) {
                    node.scroll_offset.x = left;
                }
            }
            doc.shell_provider.request_redraw();
        }
        let epoch = doc.layout_epoch();
        if self.scrollers.is_some() && self.scroll_metrics_epoch == epoch {
            return;
        }
        // Nothing more until the tree has been styled and laid out: just after
        // a re-render its nodes are new, and every overflow would read as the
        // default and every size as zero -- a console told its height is 0
        // would scroll back to its top.
        if self.scrollers.is_none() {
            let laid_out = self
                .reverse_flid
                .keys()
                .any(|&id| doc.get_node(id).is_some_and(|n| n.primary_styles().is_some()));
            if !laid_out {
                return;
            }
            let found = self
                .reverse_flid
                .keys()
                .copied()
                .filter(|&id| doc.get_node(id).is_some_and(|n| n.is_scroll_container()))
                .collect();
            self.scrollers = Some(found);
        }
        self.scroll_metrics_epoch = epoch;
        if let Some(scrollers) = self.scrollers.take() {
            self.tell_scroll_metrics(doc, &scrollers);
            self.scrollers = Some(scrollers);
        }
    }

    /// Notify JS when the viewport scroll offset has changed (mouse wheel,
    /// keyboard scroll, anchor jump, smooth scroll), updating `window.scrollX/Y`,
    /// re-evaluating every `IntersectionObserver`, and dispatching `scroll`.
    fn sync_viewport_scroll(&mut self, doc: &BaseDocument) -> bool {
        let scroll = doc.viewport_scroll();
        let pair = (scroll.x, scroll.y);
        if pair == self.viewport_scroll_told {
            return false;
        }
        self.viewport_scroll_told = pair;
        let Some(state) = self.js_state.as_mut() else {
            return false;
        };
        let args = [JsValue::Number(scroll.x), JsValue::Number(scroll.y)];
        if let Err(e) = state.call_global("__zippViewportScrolled", &args) {
            crate::blog!("[EVENT] telling the page its viewport scroll failed: {e}");
            return false;
        }
        state.run_microtasks();
        print_console(state);
        true
    }

    /// Tell the script how these nodes are scrolled, where that has changed.
    fn tell_scroll_metrics(&mut self, doc: &BaseDocument, nodes: &[usize]) {
        let mut changed = serde_json::Map::new();
        for &id in nodes {
            let (Some(node), Some(&flid)) = (doc.get_node(id), self.reverse_flid.get(&id)) else {
                continue;
            };
            let metrics = node.scroll_metrics();
            if self.scroll_metrics.get(&flid) != Some(&metrics) {
                self.scroll_metrics.insert(flid, metrics);
                changed.insert(flid.to_string(), serde_json::json!(metrics));
            }
        }
        if changed.is_empty() {
            return;
        }
        if let Some(state) = self.js_state.as_mut() {
            let json = serde_json::Value::Object(changed).to_string();
            if let Err(e) = state.call_global("__zippScrollMetrics", &[JsValue::String(json)]) {
                crate::blog!("[EVENT] telling the page its scroll positions failed: {e}");
            }
        }
    }

    /// Give focus where the page's `focus()` last asked for it, if it did.
    fn apply_focus_request(&mut self, doc: &mut BaseDocument) {
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        let Ok(JsValue::Number(n)) = state.call_global("__zippTakeFocus", &[]) else {
            return;
        };
        if n < 0.0 {
            return;
        }
        let flid = n as u32;
        match self.flid_to_dom.get(&flid) {
            Some(&node) => {
                doc.set_focus_to(node);
                self.pending_focus = None;
            }
            None => self.pending_focus = Some(flid),
        }
    }

    /// Apply any pending `requestPointerLock()` / `exitPointerLock()` calls made by
    /// this document's script (both top-level pages and embedded iframes).
    fn apply_pointer_lock_requests(&mut self, doc: &mut BaseDocument) {
        let requests = crate::take_pointer_lock_requests(self.fetch_scope);
        for req in requests {
            match req {
                Some(flid) => {
                    // Blur browser chrome (e.g. address bar / console input) so
                    // WASD/Space/Arrows always go straight to the locked game.
                    if !self.is_subdocument
                        && let Some(focused) = doc.get_focussed_node_id()
                        && node_in_chrome(doc, focused)
                    {
                        doc.clear_focus();
                    }
                    match self.flid_to_dom.get(&flid).copied() {
                        Some(node) => {
                            self.pending_pointer_lock = None;
                            doc.set_pointer_lock(Some(node));
                            if doc.get_node(node).is_some_and(|n| n.is_focussable()) {
                                doc.set_focus_to(node);
                            } else if doc.get_focussed_node_id().is_some() {
                                doc.clear_focus();
                            }
                            if !doc.shell_provider.set_pointer_lock(true) {
                                doc.set_pointer_lock(None);
                                self.notify_pointer_lock_lost(true);
                            }
                        }
                        None => {
                            self.pending_pointer_lock = Some(flid);
                        }
                    }
                }
                None => {
                    self.pending_pointer_lock = None;
                    doc.set_pointer_lock(None);
                    doc.shell_provider.set_pointer_lock(false);
                }
            }
        }
    }

    fn notify_pointer_lock_lost(&mut self, is_error: bool) {
        if let Some(state) = self.js_state.as_mut() {
            let _ = state.call_global("__zippPointerLockLost", &[JsValue::Bool(is_error)]);
            state.run_microtasks();
            print_console(state);
            if self.dom_changed() {
                self.collect_render(true);
                self.note_rendered();
            }
            self.refresh_next_timer();
        }
    }

    /// Whether the page changed its tree since it was last shown.
    fn dom_changed(&mut self) -> bool {
        let slot = self.vm_slots.dom_mutations;
        let rendered = self.rendered_mutations;
        self.js_state.as_mut().is_some_and(|state| {
            VmSlots::read_num(state, slot, "__zippDomMutationCount").is_some_and(|n| n != rendered)
        })
    }

    /// The tree as it is now is the one shown.
    fn note_rendered(&mut self) {
        let slot = self.vm_slots.dom_mutations;
        if let Some(state) = self.js_state.as_mut()
            && let Some(n) = VmSlots::read_num(state, slot, "__zippDomMutationCount")
        {
            self.rendered_mutations = n;
        }
    }

    /// Ask the page when its next timer is due.
    fn refresh_next_timer(&mut self) {
        let Some(state) = self.js_state.as_mut() else {
            self.next_timer = None;
            return;
        };
        self.next_timer = match state.call_global("__zippNextTimer", &[]) {
            Ok(JsValue::Number(ms)) if ms.is_finite() && ms >= 0.0 => {
                let clamped = ms.min(2_147_483_647.0) as u64;
                Instant::now().checked_add(std::time::Duration::from_millis(clamped))
            }
            _ => None,
        };
    }

    /// Run what has come due -- timers, then the promises they settled --
    /// within a bounded budget and render the tree again if that changed it.
    fn run_due_work(&mut self) {
        let budget = if crate::js_sandbox::is_headless_mode() {
            std::time::Duration::from_millis(250)
        } else {
            std::time::Duration::from_millis(24)
        };
        self.run_due_work_budgeted(budget);
    }

    fn run_due_work_budgeted(&mut self, budget: std::time::Duration) {
        if self.vm_sandbox.is_quarantined() || budget.is_zero() {
            return;
        }
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        let max_tasks = if crate::js_sandbox::is_headless_mode() { 250 } else { 64 };
        run_page_tasks_with_wait(state, max_tasks, 0, budget, false);
        print_console(state);
        if self.vm_sandbox.is_crashed() {
            self.js_state = None;
            return;
        }
        if self.dom_changed() {
            self.collect_render(true);
            self.note_rendered();
        }
        self.refresh_next_timer();
    }

    /// Run the code typed into the console, logging it and what it gave.
    fn run_console_input(&mut self) {
        let Some(state) = self.js_state.as_mut() else {
            for code in console::take_submitted() {
                console::push(console::Level::Input, code);
                console::push(console::Level::Error, "This page runs no JavaScript.");
            }
            return;
        };
        for code in console::take_submitted() {
            console::push(console::Level::Input, code.clone());
            match self.vm_sandbox.run_slice(
                state,
                crate::js_sandbox::SliceBudget::console_eval(),
                |vm| vm.call_global("__zippConsoleEval", &[JsValue::String(code)]),
            ) {
                crate::js_sandbox::SliceOutcome::Ok(Ok(JsValue::String(text))) => {
                    match text.strip_prefix('\u{1}') {
                        Some(error) => console::push(console::Level::Error, error),
                        None => console::push(console::Level::Result, text),
                    }
                }
                crate::js_sandbox::SliceOutcome::Ok(Ok(other)) => {
                    console::push(console::Level::Result, format!("{other:?}"));
                }
                crate::js_sandbox::SliceOutcome::Ok(Err(e)) => {
                    console::push(console::Level::Error, e);
                }
                crate::js_sandbox::SliceOutcome::TimedOut { reason, .. } => {
                    console::push_system(
                        console::Level::Error,
                        format!("Console evaluation stopped ({reason})."),
                    );
                }
                crate::js_sandbox::SliceOutcome::Panicked
                | crate::js_sandbox::SliceOutcome::Quarantined => {
                    if self.vm_sandbox.is_crashed() {
                        self.js_state = None;
                    }
                    return;
                }
            }
        }
        self.run_due_work();
    }

    /// Open or close the DevTools/console panel as `console::is_open` says, and fill it.
    fn show_console(&mut self, doc: &mut BaseDocument) {
        if self.is_subdocument {
            return;
        }
        if let Some(style) = find_chrome_element(doc, "__zipp_chrome_css") {
            doc.mutate().set_inner_html(
                style,
                &crate::chrome_css(console::is_open(), crate::is_mobile_view()),
            );
        }
        self.console_shown = u64::MAX;
        self.refresh_console(doc, Instant::now(), true);
        doc.shell_provider.request_redraw();
    }

    /// Bring the toolbar's badge, and the DevTools panel when open, up to date;
    /// when it next should, if it is behind and too soon.
    fn refresh_console(&mut self, doc: &mut BaseDocument, now: Instant, force: bool) -> Option<Instant> {
        if self.is_subdocument {
            return None;
        }
        let generation = devtools::generation();
        if generation == self.console_shown {
            return None;
        }
        let since = now.saturating_duration_since(self.console_refreshed);
        if !force && since < CONSOLE_REFRESH {
            return Some(now + (CONSOLE_REFRESH - since));
        }
        self.console_shown = generation;
        self.console_refreshed = now;
        let badge = console::badge_text();
        let mut changed = false;
        if badge != self.console_badge || force {
            if let Some(button) = find_chrome_element(doc, "__zipp_console_button") {
                doc.mutate().set_inner_html(button, &crate::console_button_inner(&badge));
            }
            self.console_badge = badge;
            changed = true;
        }
        if console::is_open() {
            let copied = self.console_copied_until.is_some();
            if let Some(hdr) = find_chrome_element(doc, "__zipp_dt_header") {
                doc.mutate()
                    .set_inner_html(hdr, &devtools::header_html(crate::chrome_token(), copied));
            }
            if let Some(node) = find_chrome_element(doc, "__zipp_console_lines") {
                let body = devtools::body_html(Some(doc));
                doc.mutate().set_inner_html(node, &body);
            }
            changed = true;
        }
        if changed {
            doc.shell_provider.request_redraw();
        }
        None
    }

    /// Inject any newly added `<link rel="stylesheet">` or `<style>` elements
    /// from the JS shim's `document.head` into the live `BaseDocument`'s `<head>`
    /// (handles Vite lazy route CSS loaded during SPA client-side navigation).
    fn sync_head_extras(&mut self, doc: &mut BaseDocument) {
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        let Some(version) = VmSlots::read_num(state, self.vm_slots.head_version, "__getHeadVersion") else {
            return;
        };
        if version == self.head_version_seen {
            return;
        }
        self.head_version_seen = version;
        let Ok(JsValue::String(json)) = state.call_global("__getHeadExtras", &[]) else {
            return;
        };
        let Ok(items) = serde_json::from_str::<Vec<Vec<String>>>(&json) else {
            return;
        };
        let Ok(Some(head_id)) = doc.query_selector("head") else {
            return;
        };
        let mut added = false;
        let attr_qual = |name: &str| {
            zipp_dom::QualName::new(None, zipp_dom::Namespace::from(""), LocalName::from(name))
        };
        let html_qual = |name: &str| {
            zipp_dom::QualName::new(
                None,
                zipp_dom::Namespace::from("http://www.w3.org/1999/xhtml"),
                LocalName::from(name),
            )
        };
        const MAX_HEAD_EXTRAS: usize = 2048;
        let page_is_file = self.page_url.starts_with("file:");
        for item in items {
            if item.len() < 2 {
                continue;
            }
            let kind = item[0].as_str();
            let val = item[1].as_str();
            if self.head_extras_seen.len() >= MAX_HEAD_EXTRAS {
                break;
            }
            if kind == "link" {
                let abs = crate::resolve(&self.page_url, val.trim());
                let scheme_ok = abs.starts_with("http://")
                    || abs.starts_with("https://")
                    || abs.starts_with("data:")
                    || abs.starts_with("blob:")
                    || (page_is_file && abs.starts_with("file:"));
                if abs.is_empty() || !scheme_ok || !self.head_extras_seen.insert(format!("L:{abs}")) {
                    continue;
                }
                let already = doc.query_selector_all("head link").ok().is_some_and(|ids| {
                    ids.into_iter().any(|id| {
                        doc.get_node(id)
                            .and_then(|n| n.element_data())
                            .is_some_and(|el| {
                                el.attr(LocalName::from("rel")).is_some_and(|r| {
                                    r.split_ascii_whitespace()
                                        .any(|t| t.eq_ignore_ascii_case("stylesheet"))
                                }) && el.attr(LocalName::from("href")) == Some(abs.as_str())
                            })
                    })
                });
                if already {
                    continue;
                }
                let attrs = vec![
                    zipp_dom::Attribute {
                        name: attr_qual("rel"),
                        value: "stylesheet".into(),
                    },
                    zipp_dom::Attribute {
                        name: attr_qual("href"),
                        value: abs,
                    },
                ];
                let mut m = doc.mutate();
                let node_id = m.create_element(html_qual("link"), attrs);
                m.append_children(head_id, &[node_id]);
                added = true;
            } else if kind == "style" {
                let trimmed = val.trim();
                if trimmed.is_empty() || !self.head_extras_seen.insert(format!("S:{trimmed}")) {
                    continue;
                }
                let mut m = doc.mutate();
                let style_id = m.create_element(html_qual("style"), Vec::new());
                let txt_id = m.create_text_node(trimmed);
                m.append_children(style_id, &[txt_id]);
                m.append_children(head_id, &[style_id]);
                added = true;
            }
        }
        if added {
            doc.shell_provider.request_redraw();
        }
    }

    /// Sync SPA `history.pushState` / `replaceState` URL changes into the browser
    /// address bar (`#__zipp_url_input`) and active tab state, strictly enforcing
    /// same-origin so scripts cannot spoof the address bar or escalate privileges.
    fn sync_location_url(&mut self, doc: &mut BaseDocument) {
        if self.is_subdocument {
            return;
        }
        let Some(state) = self.js_state.as_mut() else {
            return;
        };
        if let Some(loc_slot) = self.vm_slots.location_version
            && let HostValue::Number(v) = state.get_slot(loc_slot)
        {
            if v == self.location_version_seen {
                return;
            }
            self.location_version_seen = v;
        }
        let Ok(JsValue::String(href)) = state.call_global("__getLocationHref", &[]) else {
            return;
        };
        if href.is_empty() || href == self.page_url || href.starts_with("about:") {
            return;
        }
        let (Ok(cur), Ok(next)) = (url::Url::parse(&self.page_url), url::Url::parse(&href)) else {
            return;
        };
        if cur.scheme() != next.scheme() {
            return;
        }
        match cur.scheme() {
            "http" | "https" => {
                if cur.origin() != next.origin() {
                    return;
                }
            }
            "file" => {
                // On `file:`, never allow changing the underlying filesystem path.
                if cur.path() != next.path() {
                    return;
                }
            }
            _ => return,
        }
        self.page_url = href.clone();
        crate::tabs::sync_active_spa_url(&href);
        if !crate::chrome_shown() {
            return;
        }
        if let Some(input_id) = find_chrome_element(doc, "__zipp_url_input") {
            // Do not overwrite while the user is actively typing in the address bar.
            if doc.get_focussed_node_id() != Some(input_id) {
                doc.mutate().set_attribute(
                    input_id,
                    zipp_dom::QualName::new(None, zipp_dom::ns!(), zipp_dom::local_name!("value")),
                    &href,
                );
            }
        }
        if let Some(form_id) = find_chrome_element(doc, "__zipp_navbar") {
            doc.mutate().set_attribute(
                form_id,
                zipp_dom::QualName::new(None, zipp_dom::ns!(), zipp_dom::local_name!("action")),
                &href,
            );
        }
        doc.shell_provider.request_redraw();
    }

    /// Refresh `#__zipp_tabbar`, the Reload/Stop button, and the top loading
    /// progress bar whenever tabs or loading state change without a full reload.
    fn refresh_tabbar(&mut self, doc: &mut BaseDocument) {
        let generation = crate::tabs::generation();
        if generation == self.tabbar_shown {
            return;
        }
        self.tabbar_shown = generation;
        let mut updated = false;
        if let Some(tabbar) = find_chrome_element(doc, "__zipp_tabbar") {
            doc.mutate()
                .set_inner_html(tabbar, &crate::tabbar_inner_html(&self.page_url));
            updated = true;
        }
        let is_loading = crate::tabs::active_is_loading();
        if let Some(reload_btn) = find_chrome_element(doc, "__zipp_reload_btn") {
            let mut m = doc.mutate();
            m.set_inner_html(reload_btn, crate::reload_button_inner(is_loading));
            m.set_attribute(
                reload_btn,
                zipp_dom::QualName::new(None, zipp_dom::ns!(), zipp_dom::local_name!("title")),
                if is_loading { "Stop loading (Esc)" } else { "Reload (F5)" },
            );
            updated = true;
        }
        if let Some(prog) = find_chrome_element(doc, "__zipp_progress") {
            doc.mutate()
                .set_inner_html(prog, crate::progress_bar_inner(is_loading));
            updated = true;
        }
        if updated {
            doc.shell_provider.request_redraw();
        }
    }

    /// Advance non-blocking progressive page loading (background script handoff,
    /// time-sliced JS execution, and critical-resource settle) and return when
    /// `run_tasks` should next wake.
    fn step_progressive(&mut self, doc: &mut BaseDocument, now: Instant) -> Option<Instant> {
        let state = self.progressive.take()?;
        match state {
            ProgressiveJs::Waiting { tab_id, nav_gen } => {
                if !crate::tabs::is_active_nav_gen(tab_id, nav_gen) {
                    return None;
                }
                match crate::take_progressive_payload(tab_id, nav_gen) {
                    Some(crate::ProgressivePayload::Ready(prep)) => {
                        self.progressive = Some(ProgressiveJs::Running(Box::new(
                            ProgressiveRunner::new(*prep),
                        )));
                        // Step immediately into shim compilation on this tick.
                        self.step_progressive(doc, Instant::now())
                    }
                    Some(crate::ProgressivePayload::NoScripts { tab_id, nav_gen }) => {
                        self.progressive = Some(ProgressiveJs::Settling {
                            tab_id,
                            nav_gen,
                            since: Instant::now(),
                        });
                        Some(now + std::time::Duration::from_millis(25))
                    }
                    None => {
                        self.progressive = Some(ProgressiveJs::Waiting { tab_id, nav_gen });
                        Some(now + std::time::Duration::from_millis(25))
                    }
                }
            }
            ProgressiveJs::Running(mut runner) => {
                let tab_id = runner.prep.tab_id;
                let nav_gen = runner.prep.nav_gen;
                if !self.is_subdocument && !crate::tabs::is_active_nav_gen(tab_id, nav_gen) {
                    return None;
                }
                const SLICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(25);
                let slice_start = Instant::now();
                let mut finished_js: Option<ScriptState> = None;

                {
                    let _layout = LayoutScope::enter(
                        doc,
                        &self.flid_to_dom,
                        &self.page_url,
                        self.fetch_scope,
                        self.is_subdocument,
                        self.sandbox,
                    );
                    loop {
                        match runner.phase {
                            0 => {
                                match crate::init_script_state_from_prepared(&runner.prep) {
                                    Ok((st, compile_ms)) => {
                                        runner.state = Some(st);
                                        runner.compile_ms = compile_ms;
                                        runner.phase = 1;
                                        runner.idx = 0;
                                    }
                                    Err(e) => {
                                        crate::blog!("[JS] Shim compile/init error: {e}");
                                        console::push(
                                            console::Level::Error,
                                            format!("SyntaxError: {e}"),
                                        );
                                        runner.phase = 99;
                                        break;
                                    }
                                }
                            }
                            1 => {
                                // Non-defer classic scripts in document order.
                                let Some(st) = runner.state.as_mut() else {
                                    runner.phase = 99;
                                    break;
                                };
                                while runner.idx < runner.prep.prepared_scripts.len() {
                                    let (ref url, ref code, is_defer, dom_idx) =
                                        runner.prep.prepared_scripts[runner.idx];
                                    runner.idx += 1;
                                    if !is_defer {
                                        crate::run_classic_page_script(st, url, code, dom_idx);
                                        if slice_start.elapsed() >= SLICE_BUDGET {
                                            break;
                                        }
                                    }
                                }
                                if runner.idx >= runner.prep.prepared_scripts.len() {
                                    runner.phase = 2;
                                    runner.idx = 0;
                                }
                            }
                            2 => {
                                // Deferred classic scripts in document order.
                                let Some(st) = runner.state.as_mut() else {
                                    runner.phase = 99;
                                    break;
                                };
                                while runner.idx < runner.prep.prepared_scripts.len() {
                                    let (ref url, ref code, is_defer, dom_idx) =
                                        runner.prep.prepared_scripts[runner.idx];
                                    runner.idx += 1;
                                    if is_defer {
                                        crate::run_classic_page_script(st, url, code, dom_idx);
                                        if slice_start.elapsed() >= SLICE_BUDGET {
                                            break;
                                        }
                                    }
                                }
                                if runner.idx >= runner.prep.prepared_scripts.len() {
                                    runner.phase = 3;
                                    runner.idx = 0;
                                }
                            }
                            3 => {
                                // ES module runtime preamble.
                                let Some(st) = runner.state.as_mut() else {
                                    runner.phase = 99;
                                    break;
                                };
                                if let Some(ref preamble) = runner.prep.esm_runtime_preamble {
                                    crate::run_one_page_script(st, "esm-runtime", preamble);
                                    runner.phase = 4;
                                    runner.idx = 0;
                                } else {
                                    runner.phase = 6;
                                }
                            }
                            4 => {
                                // ES module registrations.
                                let Some(st) = runner.state.as_mut() else {
                                    runner.phase = 99;
                                    break;
                                };
                                while runner.idx < runner.prep.esm_module_defs.len() {
                                    let (ref mod_url, ref def_code) =
                                        runner.prep.esm_module_defs[runner.idx];
                                    runner.idx += 1;
                                    crate::run_one_page_script(st, mod_url, def_code);
                                    if slice_start.elapsed() >= SLICE_BUDGET {
                                        break;
                                    }
                                }
                                if runner.idx >= runner.prep.esm_module_defs.len() {
                                    runner.phase = 5;
                                    runner.idx = 0;
                                }
                            }
                            5 => {
                                // ES module entry evaluations.
                                let Some(st) = runner.state.as_mut() else {
                                    runner.phase = 99;
                                    break;
                                };
                                while runner.idx < runner.prep.esm_entry_runs.len() {
                                    let entry_url = &runner.prep.esm_entry_runs[runner.idx];
                                    runner.idx += 1;
                                    crate::run_esm_entry_call(st, entry_url);
                                    if slice_start.elapsed() >= SLICE_BUDGET {
                                        break;
                                    }
                                }
                                if runner.idx >= runner.prep.esm_entry_runs.len() {
                                    runner.phase = 6;
                                }
                            }
                            6 => {
                                // Lifecycle finish (`DOMContentLoaded`, `load`, `pageshow`) +
                                // brief non-blocking microtask/timer pump (never blocking 3s!).
                                if let Some(mut st) = runner.state.take() {
                                    let _ = self.vm_sandbox.run_slice(
                                        &mut st,
                                        crate::js_sandbox::SliceBudget::init(),
                                        |vm| {
                                            let _ = vm.call_global("__zippFinishDocumentLoad", &[]);
                                            if vm.resource_limit_error().is_none() {
                                                vm.run_microtasks();
                                            }
                                        },
                                    );
                                    run_page_tasks_with_wait(
                                        &mut st,
                                        120,
                                        1,
                                        std::time::Duration::from_millis(25),
                                        false,
                                    );
                                    let _ = self.vm_sandbox.run_slice(
                                        &mut st,
                                        crate::js_sandbox::SliceBudget::frame(),
                                        |vm| {
                                            let _ = vm.call_global("__zippEndSettle", &[]);
                                            if matches!(
                                                vm.call_global("__zippWebGLContexts", &[]),
                                                Ok(JsValue::Number(n)) if n > 0.0
                                            ) {
                                                let _ = vm.call_global(
                                                    "__zippAnimationFrame",
                                                    &[JsValue::Number(0.0)],
                                                );
                                                if vm.resource_limit_error().is_none() {
                                                    vm.run_microtasks();
                                                }
                                            }
                                        },
                                    );
                                    print_console(&mut st);
                                    crate::blog!(
                                        "[PERF] Progressive JS: compile={}ms total={}ms",
                                        runner.compile_ms,
                                        runner.started.elapsed().as_millis()
                                    );
                                    if !self.vm_sandbox.is_crashed() {
                                        finished_js = Some(st);
                                    }
                                }
                                runner.phase = 99;
                                break;
                            }
                            _ => break,
                        }
                        if slice_start.elapsed() >= SLICE_BUDGET {
                            break;
                        }
                    }
                }

                if let Some(st) = finished_js {
                    self.vm_slots = VmSlots::from_state(&st);
                    self.js_state = Some(st);
                    self.live_dom = true;
                    {
                        let _layout = LayoutScope::enter(
                            doc,
                            &self.flid_to_dom,
                            &self.page_url,
                            self.fetch_scope,
                            self.is_subdocument,
                            self.sandbox,
                        );
                        self.refresh_listeners(doc);
                        self.collect_render(false);
                        self.note_rendered();
                        self.refresh_next_timer();
                    }
                    self.iframes_dirty = true;
                    if !self.is_subdocument {
                        self.progressive = Some(ProgressiveJs::Settling {
                            tab_id,
                            nav_gen,
                            since: Instant::now(),
                        });
                    }
                    doc.shell_provider.request_redraw();
                    return Some(Instant::now() + std::time::Duration::from_millis(16));
                }

                if runner.phase >= 99 {
                    if !self.is_subdocument {
                        self.progressive = Some(ProgressiveJs::Settling {
                            tab_id,
                            nav_gen,
                            since: Instant::now(),
                        });
                        return Some(Instant::now() + std::time::Duration::from_millis(25));
                    }
                    return None;
                }

                // More JS slices remain: yield to keep UI responsive without forcing
                // a full-page layout/repaint when no DOM patches landed yet.
                self.progressive = Some(ProgressiveJs::Running(runner));
                doc.shell_provider.request_animation_tick();
                Some(Instant::now() + std::time::Duration::from_millis(4))
            }
            ProgressiveJs::Settling {
                tab_id,
                nav_gen,
                since,
            } => {
                if !crate::tabs::is_active_nav_gen(tab_id, nav_gen) {
                    return None;
                }
                let still_busy = doc.has_pending_critical_resources()
                    || crate::async_fetch::has_pending(self.fetch_scope);
                if !still_busy || since.elapsed() >= std::time::Duration::from_secs(4) {
                    crate::tabs::set_tab_loading(tab_id, nav_gen, false);
                    return None;
                }
                self.progressive = Some(ProgressiveJs::Settling {
                    tab_id,
                    nav_gen,
                    since,
                });
                Some(now + std::time::Duration::from_millis(60))
            }
        }
    }

    fn sources_key(doc: &BaseDocument, node_id: usize) -> String {
        doc.media_sources_for(node_id)
            .into_iter()
            .map(|s| s.url)
            .collect::<Vec<_>>()
            .join("|")
    }

    /// Snapshot any live `<video>` players attached to the DOM (e.g. started
    /// by native controls click or autoplay) so JS DOM re-renders don't drop them.
    fn capture_video_players(&mut self, doc: &BaseDocument) {
        let video_nodes = self.video_nodes.get_or_insert_with(|| {
            let mut found = Vec::new();
            for (&flid, &node_id) in self.flid_to_dom.iter() {
                let is_video = doc.get_node(node_id).is_some_and(|n| {
                    n.element_data()
                        .is_some_and(|el| el.name.local.as_ref().eq_ignore_ascii_case("video"))
                });
                if is_video || doc.media_player(node_id).is_some() {
                    found.push((flid, node_id));
                }
            }
            found
        });
        for &(flid, node_id) in video_nodes.iter() {
            if let Some(player) = doc.media_player(node_id) {
                let key = Self::sources_key(doc, node_id);
                self.video_players.insert(flid, (key, player));
            }
        }
    }

    /// Re-attach preserved `<video>` players after a DOM re-render if the
    /// element's source URLs still match.
    fn restore_video_players(&mut self, doc: &mut BaseDocument) {
        let preserved = std::mem::take(&mut self.video_players);
        for (flid, (old_key, player)) in preserved {
            if let Some(&node_id) = self.flid_to_dom.get(&flid) {
                let new_key = Self::sources_key(doc, node_id);
                if !new_key.is_empty() && new_key == old_key {
                    doc.attach_media_player(node_id, player.clone());
                    self.video_players.insert(flid, (old_key, player));
                }
            }
        }
    }

    /// Drain queued JS `<video>` commands (`play`, `pause`, `load`, `seek`, etc.).
    fn apply_pending_video_ops(&mut self, doc: &mut BaseDocument) {
        let ops = take_pending_video_ops_for(self.fetch_scope);
        if ops.is_empty() {
            return;
        }
        for (flid, op) in ops {
            let Some(&node_id) = self.flid_to_dom.get(&flid) else {
                continue;
            };
            match op {
                PendingVideoOp::Load => {
                    let key = Self::sources_key(doc, node_id);
                    if let Some(existing) = doc.media_player(node_id)
                        && self.video_players.get(&flid).is_none_or(|(k, _)| k == &key)
                        && !key.is_empty()
                    {
                        self.video_players.insert(flid, (key, existing));
                    } else {
                        self.video_players.remove(&flid);
                        doc.reset_media_player(node_id);
                        if let Some(player) = doc.start_media_player(node_id, false) {
                            self.video_players.insert(flid, (key, player));
                        }
                    }
                }
                PendingVideoOp::Play => {
                    if let Some(player) = doc.start_media_player(node_id, true) {
                        player.play();
                        let key = Self::sources_key(doc, node_id);
                        self.video_players.insert(flid, (key, player));
                    }
                }
                PendingVideoOp::Pause => {
                    if let Some(player) = doc.media_player(node_id) {
                        player.pause();
                    }
                }
                PendingVideoOp::Seek(secs) => {
                    if let Some(player) = doc.start_media_player(node_id, false) {
                        player.seek(secs);
                        let key = Self::sources_key(doc, node_id);
                        self.video_players.insert(flid, (key, player));
                    }
                }
                PendingVideoOp::Mute(m) => {
                    if let Some(player) = doc.media_player(node_id) {
                        player.set_muted(m);
                    }
                }
                PendingVideoOp::Volume(v) => {
                    if let Some(player) = doc.media_player(node_id) {
                        player.set_volume(v);
                    }
                }
                PendingVideoOp::Rate(r) => {
                    if let Some(player) = doc.media_player(node_id) {
                        player.set_playback_rate(r);
                    }
                }
                PendingVideoOp::Loop(l) => {
                    if let Some(player) = doc.media_player(node_id) {
                        player.set_loop(l);
                    }
                }
            }
        }
        doc.shell_provider.request_paint();
    }

    /// Push live native `<video>` status snapshots to JS so media events fire.
    fn sync_videos(&mut self, doc: &BaseDocument, now: Instant) -> Option<Instant> {
        self.capture_video_players(doc);
        if self.video_players.is_empty() {
            return None;
        }
        const VIDEO_SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_millis(150);
        if now.duration_since(self.video_synced) < VIDEO_SYNC_INTERVAL {
            return Some(self.video_synced + VIDEO_SYNC_INTERVAL);
        }
        self.video_synced = now;

        let mut map = serde_json::Map::new();
        let mut any_active = false;
        for (&flid, (_, player)) in &self.video_players {
            let st = player.status();
            if !st.paused && !st.ended {
                any_active = true;
            }
            map.insert(flid.to_string(), media_status_json(&st));
        }
        if let Some(state) = self.js_state.as_mut() {
            let json = serde_json::Value::Object(map).to_string();
            let _ = state.call_global("__zippVideoSync", &[JsValue::String(json)]);
            state.run_microtasks();
        }
        any_active.then(|| now + VIDEO_SYNC_INTERVAL)
    }
}

impl Drop for JsEventBridge {
    /// The page (or iframe) is going, and its workers/graphics/blob resources with it.
    fn drop(&mut self) {
        self.video_players.clear();
        drop_pending_video_ops_for(self.fetch_scope);
        crate::frame_bus::drop_scope(self.fetch_scope);
        crate::async_fetch::drop_scope(self.fetch_scope);
        crate::audio::drop_scope(self.fetch_scope);
        crate::canvas2d::drop_scope(self.fetch_scope);
        #[cfg(any(windows, target_os = "linux"))]
        {
            crate::webgl::drop_scope(self.fetch_scope);
            crate::webgpu::drop_scope(self.fetch_scope);
        }
        crate::js_sandbox::clear_scope(self.fetch_scope);
        crate::drop_pending_iframes_for_scope(self.fetch_scope);
        crate::drop_blobs_for_scope(self.fetch_scope);
        crate::drop_chosen_files_for_scope(self.fetch_scope);
        if self.is_subdocument {
            crate::worker::terminate_scope(self.fetch_scope);
            crate::canvas::forget_scope(self.fetch_scope);
        } else {
            crate::worker::terminate_page(self.page);
        }
    }
}

impl EventHandler for JsEventBridge {
    /// A frame for a page with pending `requestAnimationFrame` callbacks or
    /// live WebGL contexts. Pages with neither return `false` immediately so
    /// idle pages spend zero CPU.
    fn animation_frame(&mut self, doc: &mut BaseDocument) -> bool {
        if self.vm_sandbox.is_quarantined() {
            self.raf_active = false;
            return false;
        }
        let (more_raf, focus_dirty) = {
            let _layout = LayoutScope::enter(doc, &self.flid_to_dom, &self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            let Some(state) = self.js_state.as_mut() else {
                self.raf_active = false;
                return false;
            };
            let has_raf = VmSlots::read_num(state, self.vm_slots.raf_pending, "__zippHasAnimationFrame")
                .is_some_and(|n| n > 0.0);
            let has_gl = VmSlots::read_num(state, self.vm_slots.canvas_count, "__zippWebGLContexts")
                .is_some_and(|n| n > 0.0);
            if !has_raf && !has_gl {
                self.raf_active = false;
                return false;
            }
            let layout_epoch = doc.layout_epoch();
            self.layout_epoch_told = layout_epoch;
            let now = self.started.elapsed().as_secs_f64() * 1000.0;
            let raf_slot = self.vm_slots.raf_pending;
            let frame_res = self.vm_sandbox.run_slice(
                state,
                crate::js_sandbox::SliceBudget::frame(),
                |vm| {
                    let t_af = Instant::now();
                    let flags = match vm.call_global(
                        "__zippAnimationFrame",
                        &[JsValue::Number(now), JsValue::Number(layout_epoch as f64)],
                    ) {
                        Ok(JsValue::Number(n)) => n as u32,
                        Ok(_) => 0,
                        Err(e) => {
                            crate::blog!("[WEBGL] animation frame failed: {e}");
                            0
                        }
                    };
                    let af_ms = t_af.elapsed().as_millis();
                    let t_mt = Instant::now();
                    if vm.resource_limit_error().is_none() {
                        vm.run_microtasks();
                    }
                    let mt_ms = t_mt.elapsed().as_millis();
                    if af_ms + mt_ms >= 500 {
                        crate::blog!("[PERF] Slow rAF breakdown: af={af_ms}ms microtasks={mt_ms}ms");
                    }
                    print_console(vm);
                    if vm.resource_limit_error().is_some() {
                        return (0, true);
                    }
                    let more_raf = (flags & 1 != 0)
                        || VmSlots::read_num(vm, raf_slot, "__zippHasAnimationFrame")
                            .is_some_and(|n| n > 0.0);
                    if has_gl {
                        let _ = vm.call_global("__zippPresentCanvases", &[]);
                    }
                    (flags, more_raf)
                },
            );
            let (flags, more_raf) = match frame_res {
                crate::js_sandbox::SliceOutcome::Ok(pair) => pair,
                crate::js_sandbox::SliceOutcome::TimedOut { .. } => (0u32, !self.vm_sandbox.is_quarantined()),
                crate::js_sandbox::SliceOutcome::Panicked
                | crate::js_sandbox::SliceOutcome::Quarantined => {
                    if self.vm_sandbox.is_crashed() {
                        self.js_state = None;
                    }
                    self.raf_active = false;
                    return false;
                }
            };
            let focus_dirty = (flags & 4) != 0;
            // The frame (or its microtasks) changed the DOM as well: lay the page out again.
            if (flags & 2 != 0) || self.dom_changed() {
                self.collect_render(false);
            }
            self.note_rendered();
            self.refresh_next_timer();
            (more_raf, focus_dirty)
        };
        self.raf_active = more_raf;
        // Apply new canvas frames to the DOM without calling `request_paint()` on
        // top-level documents: we are already inside `View::redraw()`, which picks
        // up `doc.take_dirty_canvas_nodes()` and takes the fast `pure_canvas_update`
        // damage-rect path when no DOM patches/re-renders occurred. Subdocuments
        // still notify their parent via `request_paint()`.
        if crate::apply_canvas_frames_with_map(doc, self.fetch_scope, &self.flid_to_dom) && self.is_subdocument {
            doc.shell_provider.request_paint();
        }
        {
            let _ctx = PageContextGuard::enter(&self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            if focus_dirty || self.pending_focus.is_some() {
                self.apply_focus_request(doc);
            }
            self.apply_pointer_lock_requests(doc);
            if !self.is_subdocument {
                crate::apply_window_requests(doc);
            }
        }
        more_raf
    }

    fn handle_event(
        &mut self,
        chain: &[usize],
        event: &mut DomEvent,
        _doc: &mut dyn Document,
        event_state: &mut EventState,
    ) {
        // OS-level Pointer Lock release (Escape / window focus loss): inform JS
        // so `document.pointerLockElement` clears and `pointerlockchange` fires.
        if matches!(event.data, DomEventData::PointerLockLost) {
            let _ctx = PageContextGuard::enter(&self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            {
                let _layout = LayoutScope::enter(
                    &_doc.inner(),
                    &self.flid_to_dom,
                    &self.page_url,
                    self.fetch_scope,
                    self.is_subdocument,
                    self.sandbox,
                );
                self.notify_pointer_lock_lost(false);
            }
            let mut inner = _doc.inner_mut();
            self.apply_focus_request(&mut inner);
            self.apply_pointer_lock_requests(&mut inner);
            return;
        }
        // OS window lost focus (Alt-Tab): dispatch a non-bubbling `blur` to
        // `window`/`document` so games release held movement keys.
        if matches!(event.data, DomEventData::WindowBlur) {
            let _ctx = PageContextGuard::enter(&self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            {
                let _layout = LayoutScope::enter(
                    &_doc.inner(),
                    &self.flid_to_dom,
                    &self.page_url,
                    self.fetch_scope,
                    self.is_subdocument,
                    self.sandbox,
                );
                if let Some(state) = self.js_state.as_mut() {
                    let _ = state.call_global("__zippWindowBlur", &[]);
                    state.run_microtasks();
                    print_console(state);
                    if self.dom_changed() {
                        self.collect_render(true);
                        self.note_rendered();
                    }
                    self.refresh_next_timer();
                }
            }
            return;
        }
        let event_name = event.data.name();
        let has_chrome = !self.is_subdocument && crate::chrome_shown();
        let event_in_chrome = has_chrome && in_chrome(_doc, chain);
        // Clicking anywhere on the page moves keyboard focus out of the browser
        // toolbar/console (even if the page calls `preventDefault()` on
        // `pointerdown`, as 3D canvases and games commonly do).
        if has_chrome
            && !event_in_chrome
            && matches!(event.data, DomEventData::PointerDown(_))
        {
            let chrome_focused = {
                let inner = _doc.inner();
                inner
                    .get_focussed_node_id()
                    .is_some_and(|fid| node_in_chrome(&inner, fid))
            };
            if chrome_focused {
                _doc.inner_mut().clear_focus();
            }
        }
        // Only page input reaches here: a page's own dispatchEvent stays in script,
        // and clicking in browser chrome never grants a user gesture to page scripts.
        if !event_in_chrome
            && matches!(
                event.data,
                DomEventData::Click(_)
                    | DomEventData::KeyDown(_)
                    | DomEventData::MouseDown(_)
                    | DomEventData::PointerDown(_)
            )
        {
            crate::note_user_gesture(self.fetch_scope);
        }
        // Bulletproof omnibox Enter submission: navigate directly from `#__zipp_url_input`
        // without relying on HTML `<form>` ownership (immune to pages with unclosed `<form>` tags).
        if event_in_chrome
            && let DomEventData::KeyDown(k) = &event.data
            && k.key == keyboard_types::Key::Enter
            && chain_element_id(_doc, chain, &["__zipp_url_input"]).is_some()
        {
            let typed = _doc
                .inner()
                .get_node(event.target)
                .and_then(|n| n.element_data())
                .and_then(|el| el.text_input_data())
                .map(|ti| ti.editor.raw_text().to_string())
                .unwrap_or_default();
            event_state.prevent_default();
            event_state.stop_propagation();
            let _ = crate::navigate_from_address_bar(&typed);
            return;
        }
        // Desktop <-> Mobile View toggle (toolbar phone icon or Ctrl+Shift+M).
        let mobile_key = has_chrome
            && matches!(
                &event.data,
                DomEventData::KeyDown(k)
                    if k.code == keyboard_types::Code::KeyM
                        && k.modifiers.contains(keyboard_types::Modifiers::SHIFT)
                        && (k.modifiers.contains(keyboard_types::Modifiers::CONTROL)
                            || k.modifiers.contains(keyboard_types::Modifiers::META))
            );
        let mobile_link = event_in_chrome
            && matches!(event.data, DomEventData::Click(_))
            && chain_element_id(_doc, chain, &["__zipp_mobile_button"]).is_some();
        if mobile_key || mobile_link {
            event_state.prevent_default();
            let (now_mobile, (w, h)) = crate::toggle_mobile_view();
            {
                let mut inner = _doc.inner_mut();
                if let Some(style) = find_chrome_element(&inner, "__zipp_chrome_css") {
                    inner.mutate().set_inner_html(
                        style,
                        &crate::chrome_css(console::is_open(), now_mobile),
                    );
                }
                inner.shell_provider.request_redraw();
            }
            let _layout = LayoutScope::enter(&_doc.inner(), &self.flid_to_dom, &self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            if let Some(state) = self.js_state.as_mut() {
                let _ = state.call_global("__zippSetMobileMode", &[JsValue::Bool(now_mobile)]);
                let _ = state.call_global(
                    "__zippViewportResized",
                    &[JsValue::Number(f64::from(w)), JsValue::Number(f64::from(h))],
                );
                self.viewport_told = Some((w, h));
                self.run_due_work();
            }
            return;
        }
        // Chrome-style DevTools / Inspect controls, shortcuts, and Element Picker.
        if has_chrome {
            // Escape cancels active Element Picker mode cleanly.
            if devtools::is_picking()
                && matches!(&event.data, DomEventData::KeyDown(k) if k.code == keyboard_types::Code::Escape)
            {
                event_state.prevent_default();
                event_state.stop_propagation();
                devtools::set_picking(false);
                let mut inner = _doc.inner_mut();
                let cursor = inner.get_cursor().unwrap_or_default();
                inner.shell_provider.set_cursor(cursor);
                self.show_console(&mut inner);
                return;
            }
            // Element Picker mode: show crosshair cursor over page content and inspect on click.
            if devtools::is_picking() && !event_in_chrome {
                if matches!(event.data, DomEventData::PointerMove(_) | DomEventData::MouseMove(_)) {
                    _doc.inner()
                        .shell_provider
                        .set_cursor(zipp_dom::CursorIcon::Crosshair);
                    return;
                }
                if matches!(event.data, DomEventData::MouseDown(_)) {
                    event_state.prevent_default();
                    event_state.stop_propagation();
                    return;
                }
                if matches!(event.data, DomEventData::Click(_)) {
                    event_state.prevent_default();
                    event_state.stop_propagation();
                    let mut inner = _doc.inner_mut();
                    devtools::inspect_node(&inner, event.target);
                    let cursor = inner.get_cursor().unwrap_or_default();
                    inner.shell_provider.set_cursor(cursor);
                    self.show_console(&mut inner);
                    return;
                }
            }

            // DevTools keyboard shortcuts:
            //   F12            -> Toggle DevTools (Console)
            //   Ctrl+Shift+O   -> Toggle Browser Output tab
            //   Ctrl+Shift+I   -> Inspect / Elements tab
            //   Ctrl+Shift+C   -> Toggle Element Picker
            //   Ctrl+U         -> View Page Source tab
            let dt_key_action = if let DomEventData::KeyDown(k) = &event.data {
                let accel = k.modifiers.contains(keyboard_types::Modifiers::CONTROL)
                    || k.modifiers.contains(keyboard_types::Modifiers::META);
                let shift = k.modifiers.contains(keyboard_types::Modifiers::SHIFT);
                if k.code == keyboard_types::Code::F12 {
                    Some("f12")
                } else if accel && shift && k.code == keyboard_types::Code::KeyO {
                    Some("output")
                } else if accel && shift && k.code == keyboard_types::Code::KeyI {
                    Some("inspect")
                } else if accel && shift && k.code == keyboard_types::Code::KeyC {
                    Some("pick")
                } else if accel
                    && !shift
                    && k.code == keyboard_types::Code::KeyU
                    && !is_text_field(_doc, event.target)
                {
                    Some("source")
                } else {
                    None
                }
            } else {
                None
            };

            let static_dt_click = (event_in_chrome && matches!(event.data, DomEventData::Click(_)))
                .then(|| {
                    chain_element_id(
                        _doc,
                        chain,
                        &[
                            "__zipp_inspect_button",
                            "__zipp_console_button",
                            "__zipp_console_close",
                            "__zipp_console_clear",
                            "__zipp_output_clear",
                            "__zipp_console_copy",
                            "__zipp_dt_pick",
                            "__zipp_dt_tab_elements",
                            "__zipp_dt_tab_source",
                            "__zipp_dt_tab_scripts",
                            "__zipp_dt_tab_console",
                            "__zipp_dt_tab_output",
                            "__zipp_dt_src_orig",
                            "__zipp_dt_src_live",
                        ],
                    )
                })
                .flatten();

            let dynamic_script_click = if event_in_chrome
                && static_dt_click.is_none()
                && matches!(event.data, DomEventData::Click(_))
            {
                chain_element_id_with_prefix(_doc, chain, "__zipp_dt_script_")
            } else {
                None
            };
            let dynamic_node_click = if event_in_chrome
                && static_dt_click.is_none()
                && dynamic_script_click.is_none()
                && matches!(event.data, DomEventData::Click(_))
            {
                chain_element_id_with_prefix(_doc, chain, "__zipp_dt_node_")
            } else {
                None
            };

            if dt_key_action.is_some()
                || static_dt_click.is_some()
                || dynamic_script_click.is_some()
                || dynamic_node_click.is_some()
            {
                event_state.prevent_default();
                event_state.stop_propagation();

                if static_dt_click.as_deref() == Some("__zipp_console_copy") {
                    let text = devtools::copy_text();
                    let mut inner = _doc.inner_mut();
                    let _ = inner.shell_provider.set_clipboard_text(text);
                    if let Some(btn) = find_chrome_element(&inner, "__zipp_console_copy") {
                        inner
                            .mutate()
                            .set_inner_html(btn, &crate::console_copy_button_inner(true));
                    }
                    self.console_copied_until =
                        Some(Instant::now() + std::time::Duration::from_millis(1800));
                    inner.shell_provider.request_redraw();
                    return;
                }

                let mut focus_console_input = false;
                if let Some(script_id) = dynamic_script_click {
                    if let Some(rest) = script_id.strip_prefix("__zipp_dt_script_")
                        && let Ok(idx) = rest.parse::<usize>()
                    {
                        devtools::select_script(idx);
                    }
                } else if let Some(node_dom_id) = dynamic_node_click {
                    if let Some(rest) = node_dom_id.strip_prefix("__zipp_dt_node_")
                        && let Ok(nid) = rest.parse::<usize>()
                    {
                        let inner = _doc.inner();
                        devtools::inspect_node(&inner, nid);
                    }
                } else {
                    match dt_key_action
                        .or(static_dt_click.as_deref())
                        .unwrap_or_default()
                    {
                        "f12" => {
                            if console::is_open() {
                                console::set_open(false);
                                devtools::set_picking(false);
                            } else {
                                devtools::set_tab(devtools::Tab::Console);
                                focus_console_input = true;
                            }
                        }
                        "inspect" | "__zipp_inspect_button" => {
                            devtools::toggle_tab(devtools::Tab::Elements);
                        }
                        "pick" | "__zipp_dt_pick" => {
                            devtools::toggle_picking();
                        }
                        "source" | "__zipp_dt_tab_source" => {
                            devtools::set_tab(devtools::Tab::Source);
                        }
                        "__zipp_dt_tab_elements" => {
                            devtools::set_tab(devtools::Tab::Elements);
                        }
                        "__zipp_dt_tab_scripts" => {
                            devtools::set_tab(devtools::Tab::Scripts);
                        }
                        "__zipp_dt_tab_console" => {
                            devtools::set_tab(devtools::Tab::Console);
                            focus_console_input = true;
                        }
                        "__zipp_dt_tab_output" => {
                            devtools::set_tab(devtools::Tab::Output);
                        }
                        "output" => {
                            devtools::toggle_tab(devtools::Tab::Output);
                        }
                        "__zipp_console_button" => {
                            focus_console_input = devtools::toggle_tab(devtools::Tab::Console);
                        }
                        "__zipp_console_close" => {
                            console::set_open(false);
                            devtools::set_picking(false);
                        }
                        "__zipp_console_clear" => {
                            console::clear();
                        }
                        "__zipp_output_clear" => {
                            crate::browser_log::clear();
                        }
                        "__zipp_dt_src_orig" => {
                            devtools::set_source_mode(devtools::SourceMode::Original);
                        }
                        "__zipp_dt_src_live" => {
                            devtools::set_source_mode(devtools::SourceMode::Rendered);
                        }
                        _ => {}
                    }
                }
                let mut inner = _doc.inner_mut();
                self.show_console(&mut inner);
                if focus_console_input
                    && devtools::active_tab() == devtools::Tab::Console
                    && let Some(input) = find_chrome_element(&inner, "__zipp_console_input")
                {
                    inner.set_focus_to(input);
                }
                return;
            }
        }
        // A file dialog closed on a choice: the page gets the files.
        if let DomEventData::Input(input) = &event.data
            && is_file_input(_doc, event.target)
        {
            if let Some(&flid) = self.reverse_flid.get(&event.target) {
                {
                    let _layout = LayoutScope::enter(&_doc.inner(), &self.flid_to_dom, &self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
                    self.files_chosen(flid, &input.value);
                }
                let _ctx = PageContextGuard::enter(&self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
                self.apply_focus_request(&mut _doc.inner_mut());
            }
            return;
        }
        let prev_timer = self.next_timer;
        let ran_listener = {
            let _layout = LayoutScope::enter(&_doc.inner(), &self.flid_to_dom, &self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            self.sync_layout_epoch(&_doc.inner());
            self.refresh_listeners(&_doc.inner());
            // An element or the viewport scrolled: sync scroll positions and
            // re-evaluate IntersectionObservers so scroll-reveal UI (React
            // sections, lazy cards) updates immediately.
            let scrolled = matches!(event.data, DomEventData::Scroll(_));
            let mut viewport_scroll_handled = false;
            let mut ran_listener = false;
            if scrolled {
                let is_vp_scroll = _doc
                    .inner()
                    .try_root_element()
                    .is_some_and(|r| r.id == event.target);
                if is_vp_scroll {
                    if self.sync_viewport_scroll(&_doc.inner()) {
                        ran_listener = true;
                        viewport_scroll_handled = true;
                    }
                } else {
                    self.tell_scroll_metrics(&_doc.inner(), &[event.target]);
                    if let Some(state) = self.js_state.as_mut() {
                        let _ = state.call_global("__zippOnLayoutUpdated", &[]);
                        state.run_microtasks();
                        print_console(state);
                        ran_listener = true;
                    }
                }
            }
            // Sync typed text values and checkbox/radio checked state into the JS DOM
            // BEFORE listeners run, as browsers do prior to `input`/`change`.
            if let DomEventData::Input(input) = &event.data {
                if is_text_field(_doc, event.target) {
                    if let Some(&flid) = self.reverse_flid.get(&event.target) {
                        self.dirty_text_inputs.insert(flid);
                        if let Some(state) = self.js_state.as_mut() {
                            let args = [JsValue::Number(f64::from(flid)), JsValue::String(input.value.clone())];
                            if let Err(e) = state.call_global("__zippSetValue", &args) {
                                crate::blog!("[EVENT] passing on what was typed failed: {e}");
                            }
                        }
                    }
                } else if is_check_input(_doc, event.target)
                    && let (Some(&flid), Some(state)) =
                        (self.reverse_flid.get(&event.target), self.js_state.as_mut())
                {
                    let args = [
                        JsValue::Number(f64::from(flid)),
                        JsValue::Bool(input.value == "true"),
                    ];
                    if let Err(e) = state.call_global("__zippSetChecked", &args) {
                        crate::blog!("[EVENT] syncing checkbox/radio state failed: {e}");
                    }
                }
            }

            // If blurring a text input that was edited while focused, fire `change` first.
            if matches!(event.data, DomEventData::Blur(_))
                && let Some(&flid) = self.reverse_flid.get(&event.target)
                && self.dirty_text_inputs.remove(&flid)
                && let Some(state) = self.js_state.as_mut()
            {
                let change_res = state.call_global(
                    "__zippDispatchFullEvent",
                    &[
                        JsValue::Number(f64::from(flid)),
                        JsValue::String("change".to_string()),
                        JsValue::String("{}".to_string()),
                        JsValue::Bool(true),
                        JsValue::Bool(false),
                    ],
                );
                if let Ok(JsValue::Number(n)) = change_res
                    && (n as u32 & 1) != 0
                {
                    ran_listener = true;
                    state.run_microtasks();
                    print_console(state);
                }
            }

            let target_entry = chain
                .iter()
                .enumerate()
                .find_map(|(idx, id)| self.reverse_flid.get(id).map(|&flid| (idx, flid)));
            let target_flid = target_entry.map(|(_, flid)| flid).unwrap_or(0);

            // Always mirror native focus/blur into `document._activeElement`, even when
            // no JS `focus`/`blur` listener is registered on the page.
            if !event_in_chrome
                && matches!(event_name, "focus" | "blur")
                && let Some(state) = self.js_state.as_mut()
            {
                let _ = state.call_global(
                    "__zippSyncActiveElement",
                    &[JsValue::Number(f64::from(target_flid)), JsValue::Bool(event_name == "focus")],
                );
            }

            let bubbles = event.bubbles && !scrolled;
            // Check ALL ancestors on `chain` even for non-bubbling events (`focus`/`blur`)
            // so capture-phase listeners on ancestors / document / window (e.g. React) run!
            let any_node_handler = chain.iter().any(|node_id| {
                self.handler_map
                    .get(node_id)
                    .is_some_and(|types| types.iter().any(|t| t == event_name))
            });
            let doc_listens = self.live_dom
                && !event_in_chrome
                && self
                    .doc_event_types
                    .as_ref()
                    .is_none_or(|types| types.contains(event_name));

            if !viewport_scroll_handled && ((any_node_handler && target_flid > 0) || doc_listens) {
                static DEBUG_EVENTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                let debug_events = *DEBUG_EVENTS.get_or_init(|| std::env::var_os("ZIPP_DEBUG_EVENTS").is_some());
                let target_origin = _doc
                    .inner()
                    .get_node(event.target)
                    .map(|n| {
                        let p = n.absolute_position(0.0, 0.0);
                        (p.x, p.y)
                    });
                let details = event_details_with_flids(&event.data, &self.reverse_flid, target_origin);
                if !self.vm_sandbox.is_quarantined()
                    && let Some(state) = self.js_state.as_mut()
                {
                    let outcome = self.vm_sandbox.run_slice(
                        state,
                        crate::js_sandbox::SliceBudget::event(),
                        |vm| {
                            let res = vm.call_global(
                                "__zippDispatchFullEvent",
                                &[
                                    JsValue::Number(f64::from(target_flid)),
                                    JsValue::String(event_name.to_string()),
                                    JsValue::String(details),
                                    JsValue::Bool(bubbles),
                                    JsValue::Bool(event.cancelable),
                                ],
                            );
                            if let Ok(JsValue::Number(n)) = res
                                && (n as u32) & 1 != 0
                                && vm.resource_limit_error().is_none()
                            {
                                vm.run_microtasks();
                                print_console(vm);
                            }
                            res
                        },
                    );
                    match outcome {
                        crate::js_sandbox::SliceOutcome::Ok(Ok(JsValue::Number(n))) => {
                            let bits = n as u32;
                            if debug_events && bits != 0 {
                                crate::blog!(
                                    "[EVDBG] {event_name}: target_flid={target_flid} bubbles={bubbles} bits={bits}"
                                );
                            }
                            if bits & 1 != 0 {
                                ran_listener = true;
                            }
                            if bits & 2 != 0 {
                                event_state.prevent_default();
                            }
                            if bits & 4 != 0 {
                                event_state.stop_propagation();
                            }
                        }
                        crate::js_sandbox::SliceOutcome::Ok(Ok(_)) => {}
                        crate::js_sandbox::SliceOutcome::Ok(Err(e)) => {
                            crate::blog!("[EVENT] handler for \"{event_name}\" failed: {e}");
                        }
                        crate::js_sandbox::SliceOutcome::TimedOut { reason, .. } => {
                            crate::blog!("[EVENT] handler for \"{event_name}\" preempted ({reason})");
                        }
                        crate::js_sandbox::SliceOutcome::Panicked
                        | crate::js_sandbox::SliceOutcome::Quarantined => {
                            if self.vm_sandbox.is_crashed() {
                                self.js_state = None;
                            }
                        }
                    }
                }
            }
            if ran_listener
                && matches!(event_name, "click" | "input" | "change" | "submit")
            {
                self.settle_after_click();
            } else if ran_listener && (self.dom_changed() || scrolled) {
                let budget = if scrolled && !crate::js_sandbox::is_headless_mode() {
                    std::time::Duration::from_millis(12)
                } else {
                    std::time::Duration::from_millis(24)
                };
                self.run_due_work_budgeted(budget);
            } else if ran_listener {
                self.refresh_next_timer();
            }
            ran_listener
        };
        if ran_listener {
            let _ctx = PageContextGuard::enter(&self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            let mut doc = _doc.inner_mut();
            self.apply_pending_video_ops(&mut doc);
            self.apply_focus_request(&mut doc);
            self.apply_pointer_lock_requests(&mut doc);
            self.sync_scrolls(&mut doc);
            // If a passive listener (e.g. rAF-coalesced drag/mousemove) drew to a
            // canvas, queued rAF, or scheduled an earlier timer, wake the paint/task loop.
            if crate::apply_canvas_frames_with_map(&mut doc, self.fetch_scope, &self.flid_to_dom) {
                doc.shell_provider.request_paint();
            } else if let Some(state) = self.js_state.as_mut()
                && VmSlots::read_num(state, self.vm_slots.raf_pending, "__zippHasAnimationFrame")
                    .is_some_and(|n| n > 0.0)
            {
                doc.shell_provider.request_paint();
            }
            if self.next_timer != prev_timer && self.next_timer.is_some() {
                crate::worker::wake();
            }
            // A listener asked for full screen (it takes a click). Subdocuments
            // cannot drive top-level OS window requests directly.
            if !self.is_subdocument {
                crate::apply_window_requests(&doc);
            }
        }
    }

    fn run_tasks(&mut self, doc: &mut BaseDocument) -> Option<Instant> {
        let _ctx = PageContextGuard::enter(&self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
        let now = Instant::now();
        let tick_budget = if crate::js_sandbox::is_headless_mode() {
            std::time::Duration::from_millis(250)
        } else {
            std::time::Duration::from_millis(24)
        };
        let progressive_due = if self.progressive.is_some() && !self.vm_sandbox.is_quarantined() {
            self.step_progressive(doc, now)
        } else {
            None
        };
        let mut reset_console_form = false;
        let mut wake_raf_tick = false;
        let mut did_js_work = false;
        let mut more_queued_work = false;
        let quarantined = self.vm_sandbox.is_quarantined();
        if !quarantined {
            let _layout = LayoutScope::enter(doc, &self.flid_to_dom, &self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            let first_layout = self.layout_epoch_told == 0 && doc.layout_epoch() > 0;
            self.sync_layout_epoch(doc);
            self.refresh_listeners(doc);
            // Execute any `javascript:` link payloads queued for this document's own scope.
            if self.sandbox.scripts {
                let js_urls = crate::take_pending_js_urls_for_scope(self.fetch_scope, !self.is_subdocument);
                if !js_urls.is_empty() {
                    if let Some(state) = self.js_state.as_mut() {
                        for code in js_urls {
                            if let crate::js_sandbox::SliceOutcome::Ok(Err(e)) = self.vm_sandbox.run_slice(
                                state,
                                crate::js_sandbox::SliceBudget::event(),
                                |vm| {
                                    let r = vm.run_script(&code);
                                    if vm.resource_limit_error().is_none() {
                                        vm.run_microtasks();
                                    }
                                    r
                                },
                            ) {
                                crate::blog!("[JS] javascript: URL error: {e}");
                                crate::console::push(crate::console::Level::Error, e);
                            }
                            if self.vm_sandbox.is_quarantined() {
                                break;
                            }
                        }
                    }
                    did_js_work = true;
                }
            }
            // Deliver completed background `window.fetch()` responses one per
            // sandbox slice within the shared tick budget so bursts of 20-30
            // responses never pile up into a single multi-second UI stall.
            if !self.vm_sandbox.is_quarantined()
                && let Some(state) = self.js_state.as_mut()
            {
                let rem = tick_budget.saturating_sub(now.elapsed());
                let (fetched, more) = deliver_async_fetches_budgeted(
                    state,
                    &mut self.vm_sandbox,
                    self.fetch_scope,
                    crate::js_sandbox::SliceBudget::task(),
                    rem,
                );
                if fetched > 0 {
                    did_js_work = true;
                }
                if more {
                    more_queued_work = true;
                }
            }
            // Deliver queued `<iframe>` `load` events and cross-document `postMessage`s
            // (parent <-> mounted iframe sub-documents).
            if !self.vm_sandbox.is_quarantined() {
                let iframe_loads = crate::frame_bus::take_iframe_loads(self.fetch_scope);
                let frame_msgs = crate::frame_bus::take_messages(self.fetch_scope);
                if !iframe_loads.is_empty() || !frame_msgs.is_empty() {
                    if let Some(state) = self.js_state.as_mut() {
                        let _ = self.vm_sandbox.run_slice(
                            state,
                            crate::js_sandbox::SliceBudget::task(),
                            |vm| {
                                for flid in iframe_loads {
                                    if vm.resource_limit_error().is_some() {
                                        break;
                                    }
                                    if let Err(e) = vm.call_global(
                                        "__zippDispatchIframeLoad",
                                        &[JsValue::Number(f64::from(flid))],
                                    ) {
                                        crate::blog!("[IFRAME] dispatching load on flid {flid} failed: {e}");
                                    }
                                    if vm.resource_limit_error().is_none() {
                                        vm.run_microtasks();
                                    }
                                }
                                for msg in frame_msgs {
                                    if vm.resource_limit_error().is_some() {
                                        break;
                                    }
                                    let (src_kind, src_flid) = match msg.source {
                                        crate::frame_bus::FrameSource::Child(flid) => ("child", f64::from(flid)),
                                        crate::frame_bus::FrameSource::Parent => ("parent", 0.0),
                                        crate::frame_bus::FrameSource::Unknown => ("unknown", 0.0),
                                    };
                                    let args = [
                                        JsValue::String(src_kind.into()),
                                        JsValue::Number(src_flid),
                                        JsValue::String(msg.sender_origin),
                                        JsValue::String(msg.payload),
                                    ];
                                    if let Err(e) = vm.call_global("__zippFrameDeliver", &args) {
                                        crate::blog!("[IFRAME] postMessage delivery failed: {e}");
                                    }
                                    if vm.resource_limit_error().is_none() {
                                        vm.run_microtasks();
                                    }
                                }
                            },
                        );
                    }
                    did_js_work = true;
                }
            }
            // The viewport changed size (the screen's new mode, a resized
            // window): the script's innerWidth and innerHeight follow, and it
            // hears `resize`.
            let viewport = doc.viewport();
            let size = (
                (viewport.window_size.0 as f32 / viewport.scale()).round() as u32,
                (viewport.window_size.1 as f32 / viewport.scale()).round() as u32,
            );
            if !self.vm_sandbox.is_quarantined()
                && self.js_state.is_some()
                && self.viewport_told != Some(size)
                && size.0 > 0
                && size.1 > 0
            {
                if let Some(state) = self.js_state.as_mut() {
                    let args = [JsValue::Number(size.0 as f64), JsValue::Number(size.1 as f64)];
                    let _ = self.vm_sandbox.run_slice(
                        state,
                        crate::js_sandbox::SliceBudget::task(),
                        |vm| {
                            if let Err(e) = vm.call_global("__zippViewportResized", &args) {
                                crate::blog!("[ZIPP] telling the page its new size failed: {e}");
                            }
                            if vm.resource_limit_error().is_none() {
                                vm.run_microtasks();
                            }
                        },
                    );
                }
                did_js_work = true;
            }
            if self.js_state.is_some() {
                self.viewport_told = Some(size);
            }
            // Catch any viewport scroll offset change (wheel, keyboard, anchor
            // jump, resize clamping) so `IntersectionObserver` and `scroll`
            // listeners always stay in sync with the visible viewport.
            if !self.vm_sandbox.is_quarantined() && self.sync_viewport_scroll(doc) {
                did_js_work = true;
            }
            // Deliver real post-layout boxes to `ResizeObserver` /
            // `IntersectionObserver` immediately once the first layout lands
            // (after viewport size and scroll are synced), even when the OS
            // window matches the default 1280x800 shim dimensions.
            if first_layout
                && !self.vm_sandbox.is_quarantined()
                && let Some(state) = self.js_state.as_mut()
            {
                let _ = self.vm_sandbox.run_slice(
                    state,
                    crate::js_sandbox::SliceBudget::task(),
                    |vm| {
                        let _ = vm.call_global("__zippOnLayoutUpdated", &[]);
                        if vm.resource_limit_error().is_none() {
                            vm.run_microtasks();
                        }
                        print_console(vm);
                    },
                );
                did_js_work = true;
            }
            // What this document's own workers sent (top-level page OR embedded
            // iframe): scoped by `fetch_scope` and delivered one message per
            // slice within the tick budget so worker bursts never freeze the UI.
            if !self.vm_sandbox.is_quarantined()
                && let Some(state) = self.js_state.as_mut()
            {
                let rem = tick_budget.saturating_sub(now.elapsed());
                let (delivered, more) = deliver_worker_messages_budgeted(
                    state,
                    &mut self.vm_sandbox,
                    self.fetch_scope,
                    crate::js_sandbox::SliceBudget::task(),
                    rem,
                );
                if delivered > 0 {
                    did_js_work = true;
                }
                if more {
                    more_queued_work = true;
                }
            }
            if !self.is_subdocument && !self.vm_sandbox.is_quarantined() {
                // What programs on the page's terminals printed, and their ends (pty.rs).
                #[cfg(target_os = "linux")]
                {
                    let events = crate::pty::take_events();
                    if !events.is_empty() {
                        if let Some(state) = self.js_state.as_mut() {
                            let _ = self.vm_sandbox.run_slice(
                                state,
                                crate::js_sandbox::SliceBudget::task(),
                                |vm| {
                                    for (id, kind, data) in events {
                                        let args = [JsValue::Number(id as f64), JsValue::String(kind.into()), JsValue::String(data)];
                                        if let Err(e) = vm.call_global("__zippPtyEvent", &args) {
                                            crate::blog!("[ZIPP] delivering a terminal's output failed: {e}");
                                        }
                                        vm.run_microtasks();
                                    }
                                },
                            );
                        }
                        did_js_work = true;
                    }
                }
                // Linux apps' windows (wayland.rs): what became of them, then their
                // new frames, into the canvases the page shows them in.
                #[cfg(target_os = "linux")]
                {
                    let events = crate::wayland::take_events();
                    if !events.is_empty() {
                        if let Some(state) = self.js_state.as_mut() {
                            let _ = self.vm_sandbox.run_slice(
                                state,
                                crate::js_sandbox::SliceBudget::task(),
                                |vm| {
                                    for (kind, id, json) in events {
                                        let args = [JsValue::String(kind.into()), JsValue::Number(id as f64), JsValue::String(json)];
                                        if let Err(e) = vm.call_global("__zippWaylandEvent", &args) {
                                            crate::blog!("[ZIPP] delivering a Linux app's window failed: {e}");
                                        }
                                        vm.run_microtasks();
                                    }
                                },
                            );
                        }
                        did_js_work = true;
                    }
                    for frame in crate::wayland::take_frames() {
                        crate::canvas::push_frame(frame);
                    }
                }
                // Programs a page ran that finished (system.rs): each settles its promise.
                let done = crate::system::take_completions();
                if !done.is_empty() {
                    if let Some(state) = self.js_state.as_mut() {
                        let _ = self.vm_sandbox.run_slice(
                            state,
                            crate::js_sandbox::SliceBudget::task(),
                            |vm| {
                                for (id, result) in done {
                                    let args = [JsValue::Number(id as f64), JsValue::String(result)];
                                    if let Err(e) = vm.call_global("__zippSystemComplete", &args) {
                                        crate::blog!("[ZIPP] delivering a program's result failed: {e}");
                                    }
                                    vm.run_microtasks();
                                }
                            },
                        );
                    }
                    did_js_work = true;
                }
                // USB transfers that finished (usb.rs): each settles its promise.
                #[cfg(target_os = "linux")]
                {
                    let done = crate::usb::take_completions();
                    if !done.is_empty() {
                        if let Some(state) = self.js_state.as_mut() {
                            let _ = self.vm_sandbox.run_slice(
                                state,
                                crate::js_sandbox::SliceBudget::task(),
                                |vm| {
                                    for (id, result) in done {
                                        let args = [JsValue::Number(id as f64), JsValue::String(result)];
                                        if let Err(e) = vm.call_global("__zippUsbComplete", &args) {
                                            crate::blog!("[USB] delivering a transfer failed: {e}");
                                        }
                                        vm.run_microtasks();
                                    }
                                },
                            );
                        }
                        did_js_work = true;
                    }
                }
                if console::has_submitted() {
                    self.run_console_input();
                    reset_console_form = true;
                }
            }
            if self.vm_sandbox.is_crashed() {
                self.js_state = None;
            }
            // Single shared due-work drain capped by `tick_budget` (instead of
            // stacking 10 separate 250ms drains in one event-loop pass).
            if !self.vm_sandbox.is_quarantined()
                && (did_js_work || self.next_timer.is_some_and(|due| due <= now))
            {
                let rem = tick_budget.saturating_sub(now.elapsed());
                if !rem.is_zero() {
                    self.run_due_work_budgeted(rem);
                } else {
                    self.refresh_next_timer();
                }
            }
            // What canvases (WebGL, WebGPU, or Canvas 2D) drew in that work,
            // shown now: no animation frame may follow a timer/worker paint.
            if !self.vm_sandbox.is_quarantined()
                && let Some(state) = self.js_state.as_mut()
                && VmSlots::read_num(state, self.vm_slots.canvas_count, "__zippWebGLContexts")
                    .is_some_and(|n| n > 0.0)
            {
                let _ = state.call_global("__zippPresentCanvases", &[]);
            }
            // If a timer, async fetch, or worker callback queued `requestAnimationFrame`
            // while the animation loop was idle (not already ticking), wake an animation
            // tick without forcing a full-screen repaint on every background timer (e.g.
            // Web Audio's pump interval).
            if !self.raf_active
                && !self.vm_sandbox.is_quarantined()
                && let Some(state) = self.js_state.as_mut()
                && VmSlots::read_num(state, self.vm_slots.raf_pending, "__zippHasAnimationFrame")
                    .is_some_and(|n| n > 0.0)
            {
                wake_raf_tick = true;
            }
        } else if !self.is_subdocument && console::has_submitted() {
            // Even if page JS is quarantined, drain console submissions cleanly.
            for code in console::take_submitted() {
                console::push(console::Level::Input, code);
                console::push_system(
                    console::Level::Error,
                    "[Sandbox] Scripts on this page are paused. Reload to restart.",
                );
            }
            reset_console_form = true;
        }
        // Prevent 0ms busy-spin starvation of the winit event loop when a page
        // continuously re-schedules zero-delay timers or hits our tick budget.
        let mut scheduled_timer = if self.vm_sandbox.is_quarantined() {
            None
        } else {
            self.next_timer
        };
        if !crate::js_sandbox::is_headless_mode()
            && now.elapsed() >= std::time::Duration::from_millis(12)
            && let Some(t) = scheduled_timer
        {
            let min_yield = Instant::now() + std::time::Duration::from_millis(8);
            if t < min_yield {
                scheduled_timer = Some(min_yield);
            }
        }
        if reset_console_form && let Some(form) = find_chrome_element(doc, "__zipp_console_form") {
            doc.mutate().set_inner_html(form, &crate::console_input());
            if let Some(input) = find_chrome_element(doc, "__zipp_console_input") {
                doc.set_focus_to(input);
            }
        }
        if crate::apply_canvas_frames_with_map(doc, self.fetch_scope, &self.flid_to_dom) {
            doc.shell_provider.request_paint();
        } else if wake_raf_tick {
            doc.shell_provider.request_animation_tick();
        }
        self.apply_pending_video_ops(doc);
        self.apply_focus_request(doc);
        self.apply_pointer_lock_requests(doc);
        self.sync_scrolls(doc);
        self.sync_head_extras(doc);
        self.sync_location_url(doc);
        if !self.iframes_dirty && crate::has_ready_iframes_for(self.fetch_scope) {
            self.iframes_dirty = true;
        }
        if self.iframes_dirty {
            self.iframes_dirty = false;
            crate::sync_iframes_with_sandbox(doc, &self.page_url, self.fetch_scope, self.iframe_depth, self.sandbox);
            self.refresh_iframe_flids(doc);
        }
        let iframe_due = crate::has_inflight_iframes_for(self.fetch_scope)
            .then(|| now + std::time::Duration::from_millis(50));
        let video_due = self.sync_videos(doc, now);
        let fetch_due = (!self.vm_sandbox.is_quarantined()
            && crate::async_fetch::has_pending(self.fetch_scope))
            .then(|| now + std::time::Duration::from_millis(30));
        let queued_work_due = (!self.vm_sandbox.is_quarantined()
            && (more_queued_work || crate::async_fetch::has_completed(self.fetch_scope)))
            .then(|| {
                if crate::js_sandbox::is_headless_mode() {
                    now
                } else {
                    Instant::now() + std::time::Duration::from_millis(8)
                }
            });
        let frame_due = (!self.vm_sandbox.is_quarantined()
            && crate::frame_bus::has_pending(self.fetch_scope))
            .then(|| {
                if crate::js_sandbox::is_headless_mode() {
                    now
                } else {
                    now + std::time::Duration::from_millis(4)
                }
            });
        if self.is_subdocument {
            return [progressive_due, scheduled_timer, video_due, fetch_due, queued_work_due, frame_due, iframe_due]
                .into_iter()
                .flatten()
                .min();
        }
        crate::apply_window_requests(doc);
        self.refresh_tabbar(doc);
        if self.console_copied_until.is_some_and(|until| now >= until) {
            self.console_copied_until = None;
            if let Some(btn) = find_chrome_element(doc, "__zipp_console_copy") {
                doc.mutate()
                    .set_inner_html(btn, &crate::console_copy_button_inner(false));
                doc.shell_provider.request_redraw();
            }
        }
        let console_due = self.refresh_console(doc, now, false);
        [
            progressive_due,
            scheduled_timer,
            console_due,
            video_due,
            fetch_due,
            queued_work_due,
            frame_due,
            iframe_due,
            self.console_copied_until,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn take_pending_rerender(&mut self) -> Option<String> {
        self.pending_rerender.take()
    }

    fn take_pending_patches(&mut self) -> Vec<zipp_dom::DomPatch> {
        let patches = std::mem::take(&mut self.pending_patches);
        if !self.iframes_dirty
            && patches.iter().any(|p| match p {
                zipp_dom::DomPatch::Children { html, .. } => {
                    html.as_bytes()
                        .windows(7)
                        .any(|w| w.eq_ignore_ascii_case(b"<iframe"))
                        || !self.iframe_flids.is_empty()
                }
                zipp_dom::DomPatch::Attributes { flid, attrs } => {
                    self.iframe_flids.contains(flid)
                        || attrs.iter().any(|(k, _)| {
                            k.eq_ignore_ascii_case("src") || k.eq_ignore_ascii_case("srcdoc")
                        })
                }
                zipp_dom::DomPatch::Text { .. } | zipp_dom::DomPatch::RootAttributes { .. } => false,
            })
        {
            self.iframes_dirty = true;
            crate::worker::wake();
        }
        patches
    }

    /// The attributes the page currently has on `<html>`.
    ///
    /// Themes live there and a body-only re-render cannot carry them, so the
    /// document applies these to the real document element separately. `class`
    /// is always included, even when EMPTY: clearing the class is how a page
    /// leaves dark mode, and treating "" as "nothing to say" would make the
    /// theme switchable one way only.
    fn document_element_attributes(&mut self) -> Option<Vec<(String, String)>> {
        let state = self.js_state.as_mut()?;
        match state.call_global("__getHtmlAttrList", &[]) {
            // Records separated by U+001E, name from value by U+001F: control
            // characters no attribute name or theme value contains.
            Ok(JsValue::String(list)) => Some(
                list.split('\u{1e}')
                    .filter_map(|rec| rec.split_once('\u{1f}'))
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// Rebuild the node maps after the body was replaced.
    ///
    /// `set_inner_html` drops and re-parses the entire body, so every blitz-dom
    /// node id in `flid_map`/`reverse_flid`/`handler_map` now refers to a node
    /// that no longer exists. Without this the first click on a page worked and
    /// every later one resolved against dead ids and did nothing — which is why
    /// the hamburger opened but its X would not close it.
    ///
    /// The event map is re-read from the VM at the same time: a re-render can
    /// mount new components, and those register their own listeners.
    fn document_rerendered(&mut self, doc: &mut BaseDocument) {
        let _ctx = PageContextGuard::enter(&self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
        // The script's tree is showing now, whatever it was before.
        self.live_dom = true;
        // Its scroll containers are new nodes: find them again.
        self.scrollers = None;
        self.scroll_metrics_epoch = 0;
        // Build the flid map once and reuse it for canvas restoration and listeners.
        let flid_map = build_flid_map(doc);
        crate::reapply_canvas_frames_with_flids(doc, self.fetch_scope, &flid_map);
        let need_event_map = match self.js_state.as_mut() {
            Some(state) => match state.call_global("__zippListenerVersion", &[]) {
                Ok(JsValue::Number(version)) if version == self.listener_version && self.listener_version >= 0.0 => false,
                Ok(JsValue::Number(version)) => {
                    self.listener_version = version;
                    true
                }
                _ => true,
            },
            None => false,
        };
        if need_event_map {
            let event_map_json = self
                .js_state
                .as_mut()
                .and_then(|state| match state.call_global("__getEventMap", &[]) {
                    Ok(JsValue::String(s)) => Some(s),
                    _ => None,
                })
                .unwrap_or_else(|| "{}".to_string());
            let (flid_event_types, doc_event_types) = parse_flid_event_map(&event_map_json);
            self.flid_event_types = flid_event_types;
            self.doc_event_types = doc_event_types;
        }
        self.handler_map = remap_event_map(&flid_map, &self.flid_event_types);
        self.reverse_flid = flid_map
            .iter()
            .map(|(&flid, &blitz_id)| (blitz_id, flid))
            .collect();
        if let Some(flid) = self.pending_focus.take()
            && let Some(&node) = flid_map.get(&flid)
        {
            doc.set_focus_to(node);
        }
        if let Some(flid) = self.pending_pointer_lock.take()
            && let Some(&node) = flid_map.get(&flid)
        {
            doc.set_pointer_lock(Some(node));
            if doc.get_node(node).is_some_and(|n| n.is_focussable()) {
                doc.set_focus_to(node);
            } else if doc.get_focussed_node_id().is_some() {
                doc.clear_focus();
            }
            if !doc.shell_provider.set_pointer_lock(true) {
                doc.set_pointer_lock(None);
                self.notify_pointer_lock_lost(true);
            }
        }
        self.flid_to_dom = Arc::new(flid_map);
        self.video_nodes = None;
        update_layout_flids(&self.flid_to_dom);
        self.restore_video_players(doc);
        self.apply_pending_video_ops(doc);
        self.sync_head_extras(doc);
        self.sync_location_url(doc);
        self.iframes_dirty = false;
        crate::sync_iframes_with_sandbox(doc, &self.page_url, self.fetch_scope, self.iframe_depth, self.sandbox);
        self.refresh_iframe_flids(doc);
        if let Some(state) = self.js_state.as_mut() {
            let _layout = LayoutScope::enter(doc, &self.flid_to_dom, &self.page_url, self.fetch_scope, self.is_subdocument, self.sandbox);
            let _ = state.call_global("__zippOnLayoutUpdated", &[]);
            state.run_microtasks();
            print_console(state);
        }
    }
}

impl JsEventBridge {
    fn refresh_iframe_flids(&mut self, doc: &BaseDocument) {
        self.iframe_flids.clear();
        if let Ok(ids) = doc.query_selector_all("iframe") {
            for id in ids {
                if let Some(&flid) = self.reverse_flid.get(&id) {
                    self.iframe_flids.insert(flid);
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
enum PendingVideoOp {
    Load,
    Play,
    Pause,
    Seek(f64),
    Mute(bool),
    Volume(f64),
    Rate(f64),
    Loop(bool),
}

thread_local! {
    /// The document, laid out, while the page's script runs on its behalf --
    /// an event, a timer, a frame: what `getBoundingClientRect` reads.
    static LAYOUT_DOC: std::cell::Cell<*const BaseDocument> = const { std::cell::Cell::new(std::ptr::null()) };
    /// O(1) flid -> blitz_dom node ID lookup matching `LAYOUT_DOC`.
    static LAYOUT_FLIDS: std::cell::RefCell<Option<Arc<HashMap<u32, usize>>>> = const { std::cell::RefCell::new(None) };
    /// Queued `<video>` commands requested by JS before the bridge has `&mut BaseDocument`,
    /// scoped by `fetch_scope` so parent and iframes/navigations never steal or wipe each other.
    static PENDING_VIDEO_OPS: std::cell::RefCell<Vec<(u64, u32, PendingVideoOp)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn take_pending_video_ops_for(scope: u64) -> Vec<(u32, PendingVideoOp)> {
    PENDING_VIDEO_OPS.with(|q| {
        let mut ops = q.borrow_mut();
        let mut mine = Vec::new();
        let mut rest = Vec::new();
        for item in ops.drain(..) {
            let matches = if scope == 0 {
                item.0 == 0
            } else {
                item.0 == scope || item.0 == 0
            };
            if matches {
                mine.push((item.1, item.2));
            } else {
                rest.push(item);
            }
        }
        *ops = rest;
        mine
    })
}

fn drop_pending_video_ops_for(scope: u64) {
    if scope == 0 {
        return;
    }
    PENDING_VIDEO_OPS.with(|q| q.borrow_mut().retain(|(s, _, _)| *s != scope));
}

fn media_status_json(st: &zipp_dom::traits_src::media::MediaStatus) -> serde_json::Value {
    let (vw, vh) = st.video_size.unwrap_or((0, 0));
    serde_json::json!({
        "hasPlayer": true,
        "paused": st.paused,
        "ended": st.ended,
        "muted": st.muted,
        "volume": st.volume,
        "playbackRate": st.playback_rate,
        "readyState": st.ready_state,
        "currentTime": st.position,
        "duration": st.duration,
        "videoWidth": vw,
        "videoHeight": vh,
        "error": st.error,
    })
}

/// Host call handler for `__zippHostCall("video", op, flid, [arg])`.
pub(crate) fn video_host_call(args: &[String]) -> Result<String, String> {
    let op = args.first().map(String::as_str).unwrap_or_default();
    let Ok(flid) = args.get(1).map(String::as_str).unwrap_or_default().parse::<u32>() else {
        return Ok(String::new());
    };
    let val = args.get(2).map(String::as_str).unwrap_or_default();

    // Try direct read/control on an already-live player in `LAYOUT_DOC`.
    let existing_player = LAYOUT_DOC.with(|d| {
        let ptr = d.get();
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `LAYOUT_DOC` is valid for the duration of the enclosing `LayoutScope`.
        let doc = unsafe { &*ptr };
        let node_id = lookup_layout_node(doc, flid)?;
        doc.media_player(node_id)
    });

    if op == "status" {
        return Ok(match existing_player {
            Some(player) => media_status_json(&player.status()).to_string(),
            None => r#"{"hasPlayer":false}"#.to_string(),
        });
    }

    let queued = match op {
        "load" => Some(PendingVideoOp::Load),
        "play" => {
            if let Some(player) = existing_player {
                player.play();
                None
            } else {
                Some(PendingVideoOp::Play)
            }
        }
        "pause" => {
            if let Some(player) = existing_player {
                player.pause();
                None
            } else {
                Some(PendingVideoOp::Pause)
            }
        }
        "seek" => {
            let secs = val.parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0);
            if let Some(player) = existing_player {
                player.seek(secs);
                None
            } else {
                Some(PendingVideoOp::Seek(secs))
            }
        }
        "mute" => {
            let m = val == "1" || val == "true";
            if let Some(player) = existing_player {
                player.set_muted(m);
                None
            } else {
                Some(PendingVideoOp::Mute(m))
            }
        }
        "volume" => {
            let v = val.parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0);
            if let Some(player) = existing_player {
                player.set_volume(v);
                None
            } else {
                Some(PendingVideoOp::Volume(v))
            }
        }
        "rate" => {
            let r = val.parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.25, 4.0);
            if let Some(player) = existing_player {
                player.set_playback_rate(r);
                None
            } else {
                Some(PendingVideoOp::Rate(r))
            }
        }
        "loop" => {
            let l = val == "1" || val == "true";
            if let Some(player) = existing_player {
                player.set_loop(l);
                None
            } else {
                Some(PendingVideoOp::Loop(l))
            }
        }
        _ => None,
    };
    if let Some(pending) = queued {
        let scope = crate::async_fetch::current_scope();
        PENDING_VIDEO_OPS.with(|q| q.borrow_mut().push((scope, flid, pending)));
    }
    Ok(String::new())
}

fn update_layout_flids(map: &Arc<HashMap<u32, usize>>) {
    LAYOUT_FLIDS.with(|f| {
        let mut slot = f.borrow_mut();
        if slot.is_some() {
            *slot = Some(Arc::clone(map));
        }
    });
}

/// Sets the active document URL, fetch scope, and subdocument flag without
/// exposing `LAYOUT_DOC`, safe to hold while mutating `&mut BaseDocument`.
struct PageContextGuard {
    _page_guard: crate::ThreadPageGuard,
    _fetch_guard: crate::async_fetch::ScopeGuard,
    _subdoc_guard: crate::SubdocumentGuard,
    _sandbox_guard: crate::SandboxGuard,
}

impl PageContextGuard {
    fn enter(page_url: &str, fetch_scope: u64, is_subdocument: bool, sandbox: crate::SandboxFlags) -> Self {
        Self {
            _page_guard: crate::ThreadPageGuard::enter(page_url),
            _fetch_guard: crate::async_fetch::ScopeGuard::enter(fetch_scope),
            _subdoc_guard: crate::SubdocumentGuard::enter(is_subdocument),
            _sandbox_guard: crate::SandboxGuard::enter(sandbox),
        }
    }
}

/// While alive, the page's script can read the document's layout and its host
/// calls (`fetch`, cookies, `Origin`) resolve against `page_url`.
struct LayoutScope {
    prev_doc: *const BaseDocument,
    prev_flids: Option<Arc<HashMap<u32, usize>>>,
    _page_guard: crate::ThreadPageGuard,
    _fetch_guard: crate::async_fetch::ScopeGuard,
    _subdoc_guard: crate::SubdocumentGuard,
    _sandbox_guard: crate::SandboxGuard,
}

impl LayoutScope {
    fn enter(
        doc: &BaseDocument,
        flids: &Arc<HashMap<u32, usize>>,
        page_url: &str,
        fetch_scope: u64,
        is_subdocument: bool,
        sandbox: crate::SandboxFlags,
    ) -> Self {
        let prev_doc = LAYOUT_DOC.with(|d| d.replace(doc));
        let prev_flids = LAYOUT_FLIDS.with(|f| f.borrow_mut().replace(Arc::clone(flids)));
        let _page_guard = crate::ThreadPageGuard::enter(page_url);
        let _fetch_guard = crate::async_fetch::ScopeGuard::enter(fetch_scope);
        let _subdoc_guard = crate::SubdocumentGuard::enter(is_subdocument);
        let _sandbox_guard = crate::SandboxGuard::enter(sandbox);
        LayoutScope { prev_doc, prev_flids, _page_guard, _fetch_guard, _subdoc_guard, _sandbox_guard }
    }
}

impl Drop for LayoutScope {
    fn drop(&mut self) {
        LAYOUT_DOC.with(|d| d.set(self.prev_doc));
        LAYOUT_FLIDS.with(|f| *f.borrow_mut() = self.prev_flids.take());
    }
}

/// Look up a script node `nid` in `doc` in O(1) via `LAYOUT_FLIDS`.
/// `LAYOUT_FLIDS` is authoritative whenever a `LayoutScope` is active (rebuilt on
/// every `document_rerendered` / `refresh_listeners`), so a miss means the node is
/// not mounted in `doc` — avoid an O(N) full-DOM selector scan on detached nodes.
fn lookup_layout_node(doc: &BaseDocument, nid: u32) -> Option<usize> {
    let lookup = LAYOUT_FLIDS.with(|f| f.borrow().as_ref().map(|m| m.get(&nid).copied()));
    match lookup {
        Some(found) => found,
        None => doc.query_selector(&format!("[data-flid=\"{nid}\"]")).ok().flatten(),
    }
}

/// The border box of the script's node `nid` in the viewport, as JSON
/// `[x, y, width, height]`; "" when there is no layout to read. Before, every
/// box was all zeros, and a page mapping a click onto its canvas divided by a
/// width of 0: a game's buttons, drawn on the canvas, could not be pressed.
/// Whether `node` has been through a layout. A re-render builds the body's
/// nodes afresh, and until the next one styles and lays them out their boxes
/// read as 0 by 0: a page's script running in between saw its elements
/// shrink to nothing and grow back, and a WebGL app sizing its canvas to them
/// reallocated it at 1 by 1 and back, frame after frame.
fn laid_out(node: &zipp_dom::Node) -> bool {
    node.primary_styles().is_some()
}

pub(crate) fn layout_rect(nid: &str) -> String {
    let Ok(nid) = nid.parse::<u32>() else {
        return String::new();
    };
    LAYOUT_DOC.with(|d| {
        let ptr = d.get();
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: set only while a bridge method that has the document runs
        // the page's script, which reads the layout and cannot change it.
        let doc = unsafe { &*ptr };
        let Some(id) = lookup_layout_node(doc, nid) else {
            return String::new();
        };
        let Some(node) = doc.get_node(id).filter(|n| laid_out(n)) else {
            return String::new();
        };
        let (x, y, w, h) = node.transformed_border_rect();
        let scroll = doc.viewport_scroll();
        let root_id = doc.try_root_element().map(|r| r.id);
        let vp_size = doc.viewport();
        let vp_dims = (
            vp_size.window_size.0 as f64 / vp_size.scale_f64(),
            vp_size.window_size.1 as f64 / vp_size.scale_f64(),
        );
        let mut is_fixed = false;
        let mut sticky_dx = 0.0;
        let mut sticky_dy = 0.0;
        let mut cur = Some(node);
        while let Some(n) = cur {
            if root_id.is_some_and(|rid| n.is_viewport_fixed(rid)) {
                is_fixed = true;
            }
            let (sdx, sdy) = n.sticky_offset(scroll, vp_dims);
            sticky_dx += sdx;
            sticky_dy += sdy;
            cur = n.layout_parent.get().and_then(|pid| doc.get_node(pid));
        }
        let sx = if is_fixed { 0.0 } else { scroll.x };
        let sy = if is_fixed { 0.0 } else { scroll.y };
        format!("[{},{},{},{}]", x + sticky_dx - sx, y + sticky_dy - sy, w, h)
    })
}

/// The script's node at (`x`, `y`) in the viewport, from the last layout: the
/// innermost element there with a `data-flid`, as `document.elementFromPoint`
/// finds it; "" when there is none or no layout to read.
pub(crate) fn layout_hit(x: &str, y: &str) -> String {
    let (Ok(x), Ok(y)) = (x.parse::<f32>(), y.parse::<f32>()) else {
        return String::new();
    };
    LAYOUT_DOC.with(|d| {
        let ptr = d.get();
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: as in `layout_rect`.
        let doc = unsafe { &*ptr };
        let scroll = doc.viewport_scroll();
        let flid = LocalName::from("data-flid");
        let mut at = doc
            .hit(x + scroll.x as f32, y + scroll.y as f32)
            .map(|hit| hit.node_id);
        while let Some(node) = at.and_then(|id| doc.get_node(id)) {
            if let Some(val) = node.attr(flid.clone()) {
                return val.to_string();
            }
            at = node.parent;
        }
        String::new()
    })
}

/// The boxes of the script's node `nid` from the last layout, as JSON
/// `[borderW, borderH, clientW, clientH, contentW, contentH]` -- what
/// `offsetWidth`, `clientWidth` and a ResizeObserver's content box read; ""
/// when there is no layout to read.
pub(crate) fn layout_box(nid: &str) -> String {
    let Ok(nid) = nid.parse::<u32>() else {
        return String::new();
    };
    LAYOUT_DOC.with(|d| {
        let ptr = d.get();
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: as in `layout_rect`.
        let doc = unsafe { &*ptr };
        let Some(id) = lookup_layout_node(doc, nid) else {
            return String::new();
        };
        let Some(node) = doc.get_node(id).filter(|n| laid_out(n)) else {
            return String::new();
        };
        let l = &node.final_layout;
        let client_w = (l.size.width - l.border.left - l.border.right - l.scrollbar_size.width).max(0.0);
        let client_h = (l.size.height - l.border.top - l.border.bottom - l.scrollbar_size.height).max(0.0);
        let content_w = (client_w - l.padding.left - l.padding.right).max(0.0);
        let content_h = (client_h - l.padding.top - l.padding.bottom).max(0.0);
        format!("[{},{},{client_w},{client_h},{content_w},{content_h}]", l.size.width, l.size.height)
    })
}

/// The computed value of CSS property `name` on the script's node `nid`, from
/// the last layout, as `getComputedStyle` reads it; "" when there is no
/// layout to read or no such longhand.
pub(crate) fn layout_style(nid: &str, name: &str) -> String {
    let Ok(nid) = nid.parse::<u32>() else {
        return String::new();
    };
    LAYOUT_DOC.with(|d| {
        let ptr = d.get();
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: as in `layout_rect`.
        let doc = unsafe { &*ptr };
        let Some(id) = lookup_layout_node(doc, nid) else {
            return String::new();
        };
        doc.get_node(id).and_then(|node| node.computed_style_value(name)).unwrap_or_default()
    })
}

/// Whether `node` is a field text is typed into: an `<input>` or `<textarea>`.
fn is_text_field(doc: &dyn Document, node: usize) -> bool {
    doc.inner()
        .get_node(node)
        .and_then(|n| n.element_data())
        .is_some_and(|el| el.text_input_data().is_some())
}

/// Whether `node` is an `<input type=checkbox>` or `<input type=radio>`.
fn is_check_input(doc: &dyn Document, node: usize) -> bool {
    doc.inner()
        .get_node(node)
        .and_then(|n| n.element_data())
        .is_some_and(|el| {
            &*el.name.local == "input"
                && el.attr(LocalName::from("type")).is_some_and(|t| {
                    t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")
                })
        })
}

/// Whether `node` is an `<input type=file>`.
fn is_file_input(doc: &dyn Document, node: usize) -> bool {
    doc.inner()
        .get_node(node)
        .and_then(|n| n.element_data())
        .is_some_and(|el| {
            &*el.name.local == "input"
                && el.attr(LocalName::from("type")).is_some_and(|t| t.eq_ignore_ascii_case("file"))
        })
}

/// Find the real browser chrome or DevTools root element mounted directly under `<html>`.
fn mounted_chrome_node(doc: &BaseDocument, want_id: &str) -> Option<usize> {
    let root = doc.root_element();
    root.children.iter().rev().copied().find(|&cid| {
        doc.get_node(cid)
            .and_then(|n| n.element_data())
            .and_then(|el| el.id.as_ref())
            .is_some_and(|id| &**id == want_id)
    })
}

fn find_id_in_subtree(doc: &BaseDocument, node_id: usize, want_id: &str, depth: usize) -> Option<usize> {
    if depth > 64 {
        return None;
    }
    let node = doc.get_node(node_id)?;
    if node
        .element_data()
        .and_then(|el| el.id.as_ref())
        .is_some_and(|id| &**id == want_id)
    {
        return Some(node_id);
    }
    for &child in &node.children {
        if let Some(found) = find_id_in_subtree(doc, child, want_id, depth + 1) {
            return Some(found);
        }
    }
    None
}

/// Look up a browser-chrome or DevTools element strictly inside the mounted
/// `#__zipp_chrome` / `#__zipp_console` subtrees (never page-authored DOM).
fn find_chrome_element(doc: &BaseDocument, want_id: &str) -> Option<usize> {
    for root_id in ["__zipp_chrome", "__zipp_console"] {
        if let Some(root) = mounted_chrome_node(doc, root_id)
            && let Some(found) = find_id_in_subtree(doc, root, want_id, 0)
        {
            return Some(found);
        }
    }
    None
}

/// Whether `node_id` sits inside the browser's mounted toolbar or console rather than the page.
fn node_in_chrome(doc: &BaseDocument, node_id: usize) -> bool {
    let chrome = mounted_chrome_node(doc, "__zipp_chrome");
    let console = mounted_chrome_node(doc, "__zipp_console");
    if chrome.is_none() && console.is_none() {
        return false;
    }
    doc.node_chain(node_id)
        .iter()
        .any(|&id| Some(id) == chrome || Some(id) == console)
}

/// Whether an event happened in the browser's mounted toolbar or console rather than the page.
fn in_chrome(doc: &dyn Document, chain: &[usize]) -> bool {
    let doc = doc.inner();
    let chrome = mounted_chrome_node(&doc, "__zipp_chrome");
    let console = mounted_chrome_node(&doc, "__zipp_console");
    chain.iter().any(|&id| Some(id) == chrome || Some(id) == console)
}

#[inline]
fn finite_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

#[inline]
fn finite_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// What a listener reads off an event besides its type and target, as a JSON
/// object for `__zippDispatchFullEvent`: where the pointer is, its buttons, the
/// modifier keys, how far the wheel turned, which key, or form submitter flid.
fn event_details_with_flids(
    data: &DomEventData,
    reverse_flid: &HashMap<usize, u32>,
    target_origin: Option<(f32, f32)>,
) -> String {
    use keyboard_types::{Location, Modifiers};
    use std::fmt::Write;
    let mut out = String::from("{");
    let coords = |out: &mut String, c: &PointerCoords| {
        let cx = finite_f32(c.client_x);
        let cy = finite_f32(c.client_y);
        let px = finite_f32(c.page_x);
        let py = finite_f32(c.page_y);
        let sx = finite_f32(c.screen_x);
        let sy = finite_f32(c.screen_y);
        let (ox, oy) = match target_origin {
            Some((tx, ty)) => (finite_f32(px - tx), finite_f32(py - ty)),
            None => (cx, cy),
        };
        let _ = write!(
            out,
            "\"clientX\":{cx},\"clientY\":{cy},\"x\":{cx},\"y\":{cy},\"pageX\":{px},\"pageY\":{py},\"screenX\":{sx},\"screenY\":{sy},\"offsetX\":{ox},\"offsetY\":{oy},"
        );
    };
    let mods = |out: &mut String, m: &Modifiers| {
        let _ = write!(
            out,
            "\"altKey\":{},\"ctrlKey\":{},\"shiftKey\":{},\"metaKey\":{},",
            m.contains(Modifiers::ALT),
            m.contains(Modifiers::CONTROL),
            m.contains(Modifiers::SHIFT),
            m.contains(Modifiers::META)
        );
    };
    match data {
        DomEventData::PointerMove(p)
        | DomEventData::PointerDown(p)
        | DomEventData::PointerUp(p)
        | DomEventData::PointerEnter(p)
        | DomEventData::PointerLeave(p)
        | DomEventData::PointerOver(p)
        | DomEventData::PointerOut(p)
        | DomEventData::MouseMove(p)
        | DomEventData::MouseDown(p)
        | DomEventData::MouseUp(p)
        | DomEventData::MouseEnter(p)
        | DomEventData::MouseLeave(p)
        | DomEventData::MouseOver(p)
        | DomEventData::MouseOut(p)
        | DomEventData::Click(p)
        | DomEventData::ContextMenu(p)
        | DomEventData::DoubleClick(p) => {
            coords(&mut out, &p.coords);
            mods(&mut out, &p.mods);
            let (id, kind) = match p.id {
                PointerId::Mouse => (1, "mouse"),
                PointerId::Pen => (2, "pen"),
                PointerId::Finger(n) => (n.saturating_add(3), "touch"),
            };
            let mx = finite_f32(p.movement_x);
            let my = finite_f32(p.movement_y);
            let _ = write!(
                out,
                "\"movementX\":{mx},\"movementY\":{my},\"button\":{},\"buttons\":{},\"pointerId\":{id},\"pointerType\":\"{kind}\",\"isPrimary\":{},\"pressure\":{}",
                p.button as u8,
                p.buttons.bits(),
                p.is_primary,
                finite_f64(p.details.pressure)
            );
        }
        DomEventData::Wheel(w) => {
            coords(&mut out, &w.coords);
            mods(&mut out, &w.mods);
            let (dx, dy) = match w.delta {
                WheelDelta::Lines(x, y) => (finite_f64(-x * 100.0), finite_f64(-y * 100.0)),
                WheelDelta::Pixels(x, y) => (finite_f64(-x), finite_f64(-y)),
            };
            let _ = write!(out, "\"deltaX\":{dx},\"deltaY\":{dy},\"deltaZ\":0,\"deltaMode\":0,\"buttons\":{}", w.buttons.bits());
        }
        DomEventData::KeyDown(k) | DomEventData::KeyUp(k) | DomEventData::KeyPress(k) => {
            mods(&mut out, &k.modifiers);
            let location = match k.location {
                Location::Standard => 0,
                Location::Left => 1,
                Location::Right => 2,
                Location::Numpad => 3,
            };
            let key = serde_json::Value::String(k.key.to_string());
            let code = serde_json::Value::String(k.code.to_string());
            let kc = legacy_key_code(k.code, &k.key);
            let _ = write!(
                out,
                "\"key\":{key},\"code\":{code},\"keyCode\":{kc},\"which\":{kc},\"location\":{location},\"repeat\":{},\"isComposing\":{}",
                k.is_auto_repeating, k.is_composing
            );
        }
        DomEventData::Submit(s) => {
            if let Some(sub_id) = s.submitter
                && let Some(&sub_flid) = reverse_flid.get(&sub_id)
            {
                let _ = write!(out, "\"submitterFlid\":{sub_flid}");
            }
        }
        _ => {}
    }
    if out.ends_with(',') {
        out.pop();
    }
    out.push('}');
    out
}

/// Standard legacy `KeyboardEvent.keyCode` / `which` mapping for browser games
/// and libraries that still check numeric key codes alongside `key` / `code`.
fn legacy_key_code(code: keyboard_types::Code, key: &keyboard_types::Key) -> u32 {
    use keyboard_types::{Code, Key};
    match code {
        Code::Backspace => 8,
        Code::Tab => 9,
        Code::Enter | Code::NumpadEnter => 13,
        Code::ShiftLeft | Code::ShiftRight => 16,
        Code::ControlLeft | Code::ControlRight => 17,
        Code::AltLeft | Code::AltRight => 18,
        Code::Pause => 19,
        Code::CapsLock => 20,
        Code::Escape => 27,
        Code::Space => 32,
        Code::PageUp => 33,
        Code::PageDown => 34,
        Code::End => 35,
        Code::Home => 36,
        Code::ArrowLeft => 37,
        Code::ArrowUp => 38,
        Code::ArrowRight => 39,
        Code::ArrowDown => 40,
        Code::Insert => 45,
        Code::Delete => 46,
        Code::Digit0 => 48,
        Code::Digit1 => 49,
        Code::Digit2 => 50,
        Code::Digit3 => 51,
        Code::Digit4 => 52,
        Code::Digit5 => 53,
        Code::Digit6 => 54,
        Code::Digit7 => 55,
        Code::Digit8 => 56,
        Code::Digit9 => 57,
        Code::KeyA => 65,
        Code::KeyB => 66,
        Code::KeyC => 67,
        Code::KeyD => 68,
        Code::KeyE => 69,
        Code::KeyF => 70,
        Code::KeyG => 71,
        Code::KeyH => 72,
        Code::KeyI => 73,
        Code::KeyJ => 74,
        Code::KeyK => 75,
        Code::KeyL => 76,
        Code::KeyM => 77,
        Code::KeyN => 78,
        Code::KeyO => 79,
        Code::KeyP => 80,
        Code::KeyQ => 81,
        Code::KeyR => 82,
        Code::KeyS => 83,
        Code::KeyT => 84,
        Code::KeyU => 85,
        Code::KeyV => 86,
        Code::KeyW => 87,
        Code::KeyX => 88,
        Code::KeyY => 89,
        Code::KeyZ => 90,
        Code::MetaLeft => 91,
        Code::MetaRight => 92,
        Code::ContextMenu => 93,
        Code::Numpad0 => 96,
        Code::Numpad1 => 97,
        Code::Numpad2 => 98,
        Code::Numpad3 => 99,
        Code::Numpad4 => 100,
        Code::Numpad5 => 101,
        Code::Numpad6 => 102,
        Code::Numpad7 => 103,
        Code::Numpad8 => 104,
        Code::Numpad9 => 105,
        Code::NumpadMultiply => 106,
        Code::NumpadAdd => 107,
        Code::NumpadSubtract => 109,
        Code::NumpadDecimal => 110,
        Code::NumpadDivide => 111,
        Code::F1 => 112,
        Code::F2 => 113,
        Code::F3 => 114,
        Code::F4 => 115,
        Code::F5 => 116,
        Code::F6 => 117,
        Code::F7 => 118,
        Code::F8 => 119,
        Code::F9 => 120,
        Code::F10 => 121,
        Code::F11 => 122,
        Code::F12 => 123,
        Code::Semicolon => 186,
        Code::Equal => 187,
        Code::Comma => 188,
        Code::Minus => 189,
        Code::Period => 190,
        Code::Slash => 191,
        Code::Backquote => 192,
        Code::BracketLeft => 219,
        Code::Backslash => 220,
        Code::BracketRight => 221,
        Code::Quote => 222,
        _ => match key {
            Key::Character(s) => s
                .chars()
                .next()
                .filter(|c| c.is_ascii())
                .map_or(0, |c| c.to_ascii_uppercase() as u32),
            Key::Enter => 13,
            Key::Escape => 27,
            Key::Tab => 9,
            Key::Backspace => 8,
            _ => 0,
        },
    }
}

// ---------------------------------------------------------------------------
// JSON parsing (minimal, no serde dependency)
// ---------------------------------------------------------------------------

/// Parse the event map JSON and combine it with the flid map to produce a
/// `blitz_node_id -> [event_type]` lookup.
///
/// The JSON format is: `{"42": ["click","mousedown"], "99": ["click"]}`
/// We do minimal hand-parsing to avoid pulling in serde_json.
/// What the page logged since the last call (its `console`, the shim's
/// reports of callbacks that threw). The first render prints its own; this is
/// everything after, which would otherwise pile up unseen.
fn print_console(state: &mut ScriptState) {
    for line in state.take_output() {
        crate::blog!("[JS] {line}");
        console::push(console::Level::Log, line);
    }
    for line in state.take_errput() {
        crate::blog!("[JS] {line}");
        if !crate::js_sandbox::is_host_limit_message(&line) {
            console::push(console::Level::Error, line);
        }
    }
}

/// The first of `ids` that an element on the event's path has.
fn chain_element_id(doc: &dyn Document, chain: &[usize], ids: &[&str]) -> Option<String> {
    let doc = doc.inner();
    chain.iter().find_map(|&id| {
        let el = doc.get_node(id)?.element_data()?;
        let found = el.id.as_ref()?;
        ids.iter().find(|&&want| &**found == want).map(|s| s.to_string())
    })
}

/// The first element id on the event's path starting with `prefix`.
fn chain_element_id_with_prefix(doc: &dyn Document, chain: &[usize], prefix: &str) -> Option<String> {
    let doc = doc.inner();
    chain.iter().find_map(|&id| {
        let el = doc.get_node(id)?.element_data()?;
        let found = el.id.as_ref()?;
        found.starts_with(prefix).then(|| found.to_string())
    })
}

fn parse_flid_event_map(
    json: &str,
) -> (HashMap<u32, Vec<String>>, Option<HashSet<String>>) {
    let mut flid_types: HashMap<u32, Vec<String>> = HashMap::new();
    let mut doc_types: Option<HashSet<String>> = None;
    let Ok(parsed) = serde_json::from_str::<HashMap<String, Vec<String>>>(json) else {
        return (flid_types, None);
    };
    for (key, types) in parsed {
        if key == "doc" {
            doc_types = Some(types.into_iter().collect());
            continue;
        }
        if types.is_empty() {
            continue;
        }
        let Ok(js_nid) = key.parse::<u32>() else {
            continue;
        };
        flid_types.entry(js_nid).or_default().extend(types);
    }
    (flid_types, doc_types)
}

fn remap_event_map(
    flid_map: &HashMap<u32, usize>,
    flid_types: &HashMap<u32, Vec<String>>,
) -> HashMap<usize, Vec<String>> {
    let mut result: HashMap<usize, Vec<String>> = HashMap::with_capacity(flid_types.len());
    for (&js_nid, types) in flid_types {
        if let Some(&bid) = flid_map.get(&js_nid) {
            result.entry(bid).or_default().extend(types.iter().cloned());
        }
    }
    result
}

#[cfg(test)]
fn parse_event_map_with_doc(
    flid_map: &HashMap<u32, usize>,
    json: &str,
) -> (HashMap<usize, Vec<String>>, Option<HashSet<String>>) {
    let (flid_types, doc_types) = parse_flid_event_map(json);
    (remap_event_map(flid_map, &flid_types), doc_types)
}

#[cfg(test)]
fn parse_event_map(
    flid_map: &HashMap<u32, usize>,
    json: &str,
) -> HashMap<usize, Vec<String>> {
    parse_event_map_with_doc(flid_map, json).0
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_event_map() {
        let flid_map = HashMap::new();
        let result = parse_event_map(&flid_map, "{}");
        assert!(result.is_empty());
    }

    #[test]
    fn parse_event_map_basic() {
        let mut flid_map = HashMap::new();
        flid_map.insert(42, 100); // JS nid 42 -> blitz node 100
        flid_map.insert(99, 200); // JS nid 99 -> blitz node 200

        let json = r#"{"42":["click","mousedown"],"99":["click"]}"#;
        let result = parse_event_map(&flid_map, json);

        assert_eq!(result.len(), 2);
        assert_eq!(result[&100], vec!["click", "mousedown"]);
        assert_eq!(result[&200], vec!["click"]);
    }

    #[test]
    fn parse_event_map_missing_flid() {
        let mut flid_map = HashMap::new();
        flid_map.insert(42, 100);
        // nid 99 is NOT in the flid_map

        let json = r#"{"42":["click"],"99":["mousedown"]}"#;
        let result = parse_event_map(&flid_map, json);

        assert_eq!(result.len(), 1);
        assert_eq!(result[&100], vec!["click"]);
    }

    #[test]
    fn bridge_handler_count() {
        let mut flid_map = HashMap::new();
        flid_map.insert(10, 50);
        flid_map.insert(20, 60);

        let json = r#"{"10":["click"],"20":["mousedown","click"]}"#;
        let bridge = JsEventBridge::new(flid_map, json, None, "http://example.com/");

        assert_eq!(bridge.handler_count(), 2);
        assert!(!bridge.has_js_state());
        assert_eq!(bridge.event_types_for(50), Some(vec!["click".to_string()].as_slice()));
        assert_eq!(bridge.event_types_for(999), None);
    }

    #[test]
    fn unfocused_keyboard_and_pointer_lock_dispatch_end_to_end() {
        use keyboard_types::{Code, Key, Location, Modifiers};
        use zipp_dom::Document;
        use zipp_dom::traits_src::events::{
            KeyEvent, KeyState, MouseEventButton, MouseEventButtons, PointerCoords,
            PointerDetails, PointerEvent, PointerId, UiEvent,
        };

        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #game { display: block; width: 400px; height: 300px; }
        </style></head><body>
            <canvas id="game" width="400" height="300"></canvas>
            <div id="out"></div>
            <script>
                var log = [];
                function push(s) {
                    log.push(s);
                    document.getElementById("out").textContent = log.join("|");
                }
                window.addEventListener("keydown", function (e) {
                    push("kd:" + e.key + ":" + e.code);
                });
                window.addEventListener("keyup", function (e) {
                    push("ku:" + e.key);
                });
                window.addEventListener("blur", function () {
                    push("blur");
                });
                document.addEventListener("pointerlockchange", function () {
                    push("plc:" + (document.pointerLockElement ? document.pointerLockElement.id : "null"));
                });
                document.addEventListener("mousemove", function (e) {
                    if (e.movementX || e.movementY) {
                        push("mm:" + e.movementX + "," + e.movementY);
                    }
                });
                var c = document.getElementById("game");
                c.addEventListener("pointerdown", function (e) {
                    e.preventDefault();
                    c.requestPointerLock();
                });
            </script>
        </body></html>"#;

        let (rendered, event_map, js_state) =
            crate::render_page("https://game.example/", html, (800, 600), None);
        let event_map = event_map.unwrap_or_default();
        let mut doc = crate::build_document(
            &rendered,
            zipp_dom::DocumentConfig {
                html_parser_provider: Some(Arc::new(crate::HtmlProvider) as _),
                viewport: Some(zipp_dom::traits_src::shell::Viewport::new(
                    800,
                    600,
                    1.0,
                    zipp_dom::traits_src::shell::ColorScheme::Dark,
                )),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let flid_map = build_flid_map(doc.as_ref());
        let bridge = JsEventBridge::new(flid_map, &event_map, js_state, "https://game.example/");
        doc.set_event_handler(Box::new(bridge));
        doc.as_mut().clear_focus();

        // 1. KeyDown/KeyUp while NOTHING is focused (`target` falls back to `<html>` with flid 0)
        // must still reach `window.addEventListener("keydown"/"keyup")`!
        doc.handle_ui_event(UiEvent::KeyDown(KeyEvent {
            key: Key::Character("w".into()),
            code: Code::KeyW,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: Some("w".into()),
        }));
        doc.handle_ui_event(UiEvent::KeyUp(KeyEvent {
            key: Key::Character("w".into()),
            code: Code::KeyW,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Released,
            text: None,
        }));

        // 2. Focus browser chrome first (if mounted), then click `#game` whose
        // `pointerdown` calls `e.preventDefault()` and `requestPointerLock()`.
        // Chrome focus must be cleared and `#game` must enter pointer lock.
        let addr_id = doc.as_ref().query_selector("#__zipp_url_input").ok().flatten();
        if let Some(addr) = addr_id {
            doc.as_mut().set_focus_to(addr);
            assert_eq!(doc.as_ref().get_focussed_node_id(), Some(addr));
        }
        let canvas_id = doc.as_ref().query_selector("#game").unwrap().unwrap();
        let canvas_pos = doc.as_ref().get_node(canvas_id).unwrap().absolute_position(0.0, 0.0);
        let cx = canvas_pos.x + 100.0;
        let cy = canvas_pos.y + 100.0;
        let mk_ptr = |x: f32, y: f32, mx: f32, my: f32| PointerEvent {
            id: PointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: x,
                page_y: y,
                screen_x: x,
                screen_y: y,
                client_x: x,
                client_y: y,
            },
            button: MouseEventButton::Main,
            buttons: MouseEventButtons::Primary,
            mods: Modifiers::empty(),
            details: PointerDetails::default(),
            movement_x: mx,
            movement_y: my,
        };
        doc.handle_ui_event(UiEvent::PointerMove(mk_ptr(cx, cy, 0.0, 0.0)));
        doc.handle_ui_event(UiEvent::PointerDown(mk_ptr(cx, cy, 0.0, 0.0)));
        doc.handle_ui_event(UiEvent::PointerUp(mk_ptr(cx, cy, 0.0, 0.0)));
        if let Some(addr) = addr_id {
            assert_ne!(
                doc.as_ref().get_focussed_node_id(),
                Some(addr),
                "clicking #game must blur browser address bar even when pointerdown calls preventDefault()"
            );
        }
        let canvas_id = doc.as_ref().query_selector("#game").unwrap().unwrap();
        assert_eq!(
            doc.as_ref().pointer_lock_node_id(),
            Some(canvas_id),
            "requestPointerLock inside pointerdown must lock #game on BaseDocument"
        );

        // 3. Raw relative mouse motion delivers real `movementX`/`movementY` to JS,
        // and keyboard movement keys continue reaching JS while pointer-locked.
        doc.handle_ui_event(UiEvent::PointerMove(mk_ptr(cx, cy, 18.5, -7.25)));
        doc.handle_ui_event(UiEvent::KeyDown(KeyEvent {
            key: Key::Character("d".into()),
            code: Code::KeyD,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: Some("d".into()),
        }));

        // 4. Escape (`PointerLockLost`) + Alt-Tab (`WindowBlur`) unlock and clear keys.
        doc.handle_ui_event(UiEvent::PointerLockLost);
        assert_eq!(doc.as_ref().pointer_lock_node_id(), None);
        doc.handle_ui_event(UiEvent::WindowBlur);

        let out_id = doc.as_ref().query_selector("#out").unwrap().unwrap();
        let text = doc.as_ref().get_node(out_id).unwrap().text_content();
        assert_eq!(
            text,
            "kd:w:KeyW|ku:w|plc:game|mm:18.5,-7.25|kd:d:KeyD|plc:null|blur",
            "expected all unfocused keys, pointer lock changes, movementX/Y, and blur to reach JS"
        );
    }

    #[test]
    fn viewport_scroll_triggers_intersection_observer_and_react_commit() {
        use zipp_dom::{
            Document,
            traits_src::{
                events::{MouseEventButtons, PointerCoords, UiEvent, WheelDelta, WheelEvent},
                shell::{ColorScheme, Viewport},
            },
        };

        let html = r#"<!doctype html><html><head><style>
            html, body { margin: 0; padding: 0; }
            #hero { height: 1800px; }
            #below { height: 400px; opacity: 0; }
            #below.is-visible { opacity: 1; }
        </style></head><body>
            <div id="root"></div>
            <script>
                var root = document.getElementById("root");
                var hero = document.createElement("div");
                hero.id = "hero";
                hero.textContent = "Top";
                var below = document.createElement("section");
                below.id = "below";
                below.className = "reveal";
                below.textContent = "Below fold";
                var status = document.createElement("div");
                status.id = "status";
                root.appendChild(hero);
                root.appendChild(below);
                root.appendChild(status);
                var scrollHits = [];
                window.addEventListener("scroll", function () {
                    scrollHits.push(Math.round(window.scrollY));
                    status.textContent = "sy:" + scrollHits.join(",");
                });
                // Simulate React 18's MessageChannel commit triggered from IntersectionObserver
                // after the page has already been laid out (just like progressive load).
                window.__startObserver = function () {
                    var mc = new MessageChannel();
                    var pendingReveal = false;
                    mc.port1.onmessage = function () {
                        if (pendingReveal) {
                            pendingReveal = false;
                            below.classList.add("is-visible");
                        }
                    };
                    var io = new IntersectionObserver(function (entries) {
                        for (var i = 0; i < entries.length; i++) {
                            if (entries[i].isIntersecting) {
                                pendingReveal = true;
                                mc.port2.postMessage(null);
                            }
                        }
                    }, { threshold: 0.1 });
                    io.observe(below);
                };
            </script>
        </body></html>"#;

        let url = "https://example.test/scroll-reveal";
        let (rendered, event_map, js_state) = crate::render_page(url, html, (1280, 800), None);
        let event_map = event_map.unwrap_or_default();
        let mut doc = crate::build_document(
            &rendered,
            zipp_dom::DocumentConfig {
                html_parser_provider: Some(Arc::new(crate::HtmlProvider) as _),
                viewport: Some(Viewport::new(1280, 800, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let flid_map = build_flid_map(doc.as_ref());
        let mut bridge = JsEventBridge::new(flid_map, &event_map, js_state, url);
        // Register the IntersectionObserver AFTER initial layout (matching
        // progressive load on React SPAs like lance.name and softn.com).
        {
            let _layout = LayoutScope::enter(
                doc.as_ref(),
                &bridge.flid_to_dom,
                &bridge.page_url,
                bridge.fetch_scope,
                bridge.is_subdocument,
                bridge.sandbox,
            );
            if let Some(st) = bridge.js_state.as_mut() {
                let _ = st.call_global("__startObserver", &[]);
                st.run_microtasks();
            }
        }
        doc.set_event_handler(Box::new(bridge));
        doc.run_tasks();
        doc.resolve(0.0);

        // Before scrolling: #below sits at y=1800 in an 800px viewport -> NOT visible yet.
        let below_id = doc.as_ref().query_selector("#below").unwrap().unwrap();
        let cls_before = doc
            .as_ref()
            .get_node(below_id)
            .and_then(|n| n.attr(LocalName::from("class")))
            .unwrap_or("")
            .to_string();
        assert!(
            !cls_before.contains("is-visible"),
            "#below should start hidden before scrolling, got class={cls_before:?}"
        );

        // Mouse wheel scroll down 1300px brings #below (y=1800..2200 -> 500..900) into view.
        doc.handle_ui_event(UiEvent::Wheel(WheelEvent {
            delta: WheelDelta::Pixels(0.0, -1300.0),
            coords: PointerCoords {
                page_x: 400.0,
                page_y: 400.0,
                screen_x: 400.0,
                screen_y: 400.0,
                client_x: 400.0,
                client_y: 400.0,
            },
            buttons: MouseEventButtons::None,
            mods: Default::default(),
        }));
        doc.run_tasks();
        doc.resolve(0.0);

        assert!(
            (doc.as_ref().viewport_scroll().y - 1300.0).abs() < 1.0,
            "viewport should scroll to 1300px, got {}",
            doc.as_ref().viewport_scroll().y
        );
        let below_id = doc.as_ref().query_selector("#below").unwrap().unwrap();
        let cls_after = doc
            .as_ref()
            .get_node(below_id)
            .and_then(|n| n.attr(LocalName::from("class")))
            .unwrap_or("")
            .to_string();
        assert!(
            cls_after.contains("is-visible"),
            "scrolling down must trigger IntersectionObserver + React MessageChannel commit to add is-visible, got class={cls_after:?}"
        );
        let status_id = doc.as_ref().query_selector("#status").unwrap().unwrap();
        let status_text = doc.as_ref().get_node(status_id).unwrap().text_content();
        assert_eq!(
            status_text, "sy:1300",
            "window scroll event must fire with updated window.scrollY=1300"
        );
    }
}
