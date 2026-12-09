//! Sandboxed JavaScript execution guardrails: per-VM step/heap/output/eval
//! ceilings, a shared zero-contention background watchdog thread that flips
//! `zipp-vm`'s cooperative abort flag (preempting bytecode, x86-64 JIT loops,
//! and Wasmtime loops), `catch_unwind` panic containment, and a per-scope
//! error-storm / hang circuit breaker so broken scripts can never freeze or
//! crash the main browser UI.

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use zipp_vm::embed::ScriptState;

/// Resident JS heap cap for top-level pages (2 GiB: `zipp-vm`'s x86-64 JIT
/// reserves up to 256 MiB of virtual register-file capacity on `run_init`, so
/// this leaves ~1.75 GiB of actual JS heap for heavy portals like MSN/YouTube/
/// Three.js while stopping memory bombs well before OS swap/OOM).
pub(crate) const TOP_HEAP_LIMIT: usize = 2 * 1024 * 1024 * 1024;
/// Resident JS heap cap for embedded `<iframe>` sub-documents (768 MiB:
/// 256 MiB JIT register-file reserve + ~512 MiB actual JS heap).
pub(crate) const IFRAME_HEAP_LIMIT: usize = 768 * 1024 * 1024;
/// Resident JS heap cap for Web Workers (1 GiB:
/// 256 MiB JIT register-file reserve + ~768 MiB actual JS heap).
pub(crate) const WORKER_HEAP_LIMIT: usize = 1024 * 1024 * 1024;
/// Maximum buffered VM console bytes per VM (4 MiB).
pub(crate) const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
/// Dynamic code (`eval` / `new Function`) limits per VM.
const DYN_PER_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const DYN_LIFETIME_SOURCE_BYTES: usize = 128 * 1024 * 1024;
const DYN_CALLS: usize = 20_000;
const DYN_FUNCTIONS: usize = 200_000;
const DYN_CLASSES: usize = 20_000;

/// Consecutive timeout/limit strikes before a page's background JS loops
/// (`rAF` / timers) are automatically quarantined until reload.
const MAX_HANG_STRIKES: u32 = 3;
/// Uncaught errors within a 1-second sliding window before console output is
/// rate-limited and counted as an error storm burst.
const ERROR_STORM_PER_SEC: u32 = 60;
/// Sustained error-storm bursts before the scope is quarantined.
const MAX_ERROR_STORMS: u32 = 3;

/// Whether a VM error/errput line is a host sandbox resource-limit abort
/// (already reported once by `SandboxContext::run_slice` and tracked via
/// `hang_strikes`, so it must not spam the console or self-trip error-storm
/// throttling).
pub(crate) fn is_host_limit_message(text: &str) -> bool {
    text.contains("script execution was aborted by the host")
        || text.contains("exceeded its instruction budget")
        || text.contains("exceeded its memory budget")
        || text.contains("exceeded its output budget")
}

/// True during `--screenshot`, `--test-js`, `--test-compat`, `--test-vm` so
/// headless runs use generous wall-clock ceilings while interactive browsing
/// strictly protects UI responsiveness.
static HEADLESS_MODE: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_headless_mode(headless: bool) {
    HEADLESS_MODE.store(headless, Ordering::Relaxed);
}

pub(crate) fn is_headless_mode() -> bool {
    HEADLESS_MODE.load(Ordering::Relaxed)
}

/// Step & wall-clock allowance for one JS re-entry slice.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SliceBudget {
    pub max_steps: u64,
    pub timeout_ms: u64,
}

impl SliceBudget {
    /// Initial `<script>` / module evaluation slice.
    /// Cooperative yielding between scripts (`step_progressive`) and between tasks
    /// (`run_due_work_budgeted`) keeps the UI responsive without throwing; these
    /// timeouts are the hard kill-switch for single callbacks that actually hang
    /// (infinite loops, stuck Wasm), calibrated so heavy SPAs like MSN, Yahoo,
    /// and Three.js hydrate cleanly without false aborts.
    pub(crate) fn init() -> Self {
        if is_headless_mode() {
            Self { max_steps: 6_000_000_000, timeout_ms: 10_000 }
        } else {
            Self { max_steps: 5_000_000_000, timeout_ms: 5_000 }
        }
    }

    /// Interactive user input event (`click`, `keydown`, `input`, etc.).
    pub(crate) fn event() -> Self {
        if is_headless_mode() {
            Self { max_steps: 4_000_000_000, timeout_ms: 5_000 }
        } else {
            Self { max_steps: 2_500_000_000, timeout_ms: 2_500 }
        }
    }

    /// One `requestAnimationFrame` callback pass.
    pub(crate) fn frame() -> Self {
        if is_headless_mode() {
            Self { max_steps: 4_000_000_000, timeout_ms: 5_000 }
        } else {
            Self { max_steps: 3_500_000_000, timeout_ms: 4_000 }
        }
    }

    /// One background timer / microtask / message delivery slice.
    pub(crate) fn task() -> Self {
        if is_headless_mode() {
            Self { max_steps: 4_000_000_000, timeout_ms: 6_000 }
        } else {
            Self { max_steps: 3_500_000_000, timeout_ms: 4_000 }
        }
    }

    /// Explicit code entered by the user in the DevTools Console.
    pub(crate) fn console_eval() -> Self {
        Self { max_steps: 3_000_000_000, timeout_ms: 3_000 }
    }

    /// One-off Web Worker script/message slice (off the UI thread).
    pub(crate) fn worker_step() -> Self {
        Self { max_steps: 8_000_000_000, timeout_ms: 15_000 }
    }

    /// Custom budget (useful for unit tests and specialized callers).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn custom(max_steps: u64, timeout_ms: u64) -> Self {
        Self { max_steps, timeout_ms }
    }
}

// ---------------------------------------------------------------------------
// Shared Watchdog Thread (zero-mutex hot path via per-VM AtomicU64 slot)
// ---------------------------------------------------------------------------

static WATCHDOG_EPOCH: OnceLock<Instant> = OnceLock::new();

#[inline]
fn now_ms() -> u64 {
    let start = WATCHDOG_EPOCH.get_or_init(Instant::now);
    // Never return 0 (0 is the disarmed sentinel).
    (start.elapsed().as_millis() as u64).saturating_add(1)
}

pub(crate) struct WatchdogSlot {
    /// 0 when disarmed; otherwise monotonic `now_ms()` deadline.
    deadline_ms: AtomicU64,
    /// Cooperative abort flag passed to `ScriptState::set_limits`.
    pub(crate) abort: Arc<AtomicBool>,
}

impl WatchdogSlot {
    pub(crate) fn new() -> Arc<Self> {
        let slot = Arc::new(Self {
            deadline_ms: AtomicU64::new(0),
            abort: Arc::new(AtomicBool::new(false)),
        });
        register_watchdog_slot(&slot);
        slot
    }

    /// Immediately signal cooperative abort (e.g. tab close, navigation, Stop,
    /// or `worker.terminate()`).
    pub(crate) fn trigger_abort(&self) {
        self.abort.store(true, Ordering::Release);
    }
}

struct WatchdogState {
    slots: Mutex<Vec<Weak<WatchdogSlot>>>,
    wake_mu: Mutex<bool>,
    wake_cv: Condvar,
    parked: AtomicBool,
}

static WATCHDOG: OnceLock<Arc<WatchdogState>> = OnceLock::new();

fn watchdog() -> &'static Arc<WatchdogState> {
    WATCHDOG.get_or_init(|| {
        let state = Arc::new(WatchdogState {
            slots: Mutex::new(Vec::new()),
            wake_mu: Mutex::new(false),
            wake_cv: Condvar::new(),
            parked: AtomicBool::new(false),
        });
        let bg = Arc::clone(&state);
        let _ = std::thread::Builder::new()
            .name("zipp-js-watchdog".into())
            .spawn(move || watchdog_loop(bg));
        state
    })
}

fn register_watchdog_slot(slot: &Arc<WatchdogSlot>) {
    let wd = watchdog();
    let mut list = wd.slots.lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|w| w.strong_count() > 0);
    list.push(Arc::downgrade(slot));
}

#[inline]
fn wake_watchdog_if_parked() {
    let wd = watchdog();
    if wd.parked.load(Ordering::Acquire) {
        let mut flag = wd.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
        *flag = true;
        wd.parked.store(false, Ordering::Release);
        wd.wake_cv.notify_one();
    }
}

fn watchdog_loop(wd: Arc<WatchdogState>) {
    let mut idle_ticks = 0u32;
    loop {
        let now = now_ms();
        let mut any_armed = false;
        {
            let mut list = wd.slots.lock().unwrap_or_else(|e| e.into_inner());
            list.retain(|weak| {
                let Some(slot) = weak.upgrade() else {
                    return false;
                };
                let dl = slot.deadline_ms.load(Ordering::Acquire);
                if dl != 0 {
                    any_armed = true;
                    if now >= dl && slot.deadline_ms.load(Ordering::Acquire) == dl {
                        slot.abort.store(true, Ordering::Release);
                    }
                }
                true
            });
        }
        if any_armed {
            idle_ticks = 0;
            std::thread::sleep(Duration::from_millis(5));
        } else {
            idle_ticks += 1;
            if idle_ticks < 10 {
                std::thread::sleep(Duration::from_millis(5));
            } else {
                let mut flag = wd.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
                wd.parked.store(true, Ordering::Release);
                // Re-check once after setting `parked` to close the lost-wakeup window.
                let still_idle = {
                    let list = wd.slots.lock().unwrap_or_else(|e| e.into_inner());
                    list.iter().all(|w| {
                        w.upgrade()
                            .is_none_or(|s| s.deadline_ms.load(Ordering::Acquire) == 0)
                    })
                };
                if still_idle && !*flag {
                    let (mut guard, _) = wd
                        .wake_cv
                        .wait_timeout(flag, Duration::from_secs(5))
                        .unwrap_or_else(|e| e.into_inner());
                    *guard = false;
                } else {
                    *flag = false;
                }
                wd.parked.store(false, Ordering::Release);
                idle_ticks = 0;
            }
        }
    }
}

thread_local! {
    /// Stack of watchdog slots currently executing JS on this thread (top-level
    /// page, iframe, or Web Worker). Enables zero-lock pausing during blocking
    /// host network/I/O calls without touching another thread's or scope's slot.
    static ACTIVE_WATCHDOG_SLOTS: RefCell<Vec<Arc<WatchdogSlot>>> = const { RefCell::new(Vec::new()) };
}

/// RAII guard that arms a `WatchdogSlot` for the duration of a single JS call
/// and restores its previous deadline on exit (including unwind).
pub(crate) struct SliceGuard<'a> {
    slot: &'a Arc<WatchdogSlot>,
    prev_deadline: u64,
}

impl<'a> SliceGuard<'a> {
    #[inline]
    pub(crate) fn arm(slot: &'a Arc<WatchdogSlot>, timeout_ms: u64) -> Self {
        let new_dl = now_ms().saturating_add(timeout_ms.max(1));
        let prev = slot.deadline_ms.load(Ordering::Relaxed);
        // If nested inside an outer tighter deadline, keep the tighter one.
        let effective = if prev != 0 && prev < new_dl { prev } else { new_dl };
        slot.deadline_ms.store(effective, Ordering::Release);
        ACTIVE_WATCHDOG_SLOTS.with(|s| s.borrow_mut().push(Arc::clone(slot)));
        wake_watchdog_if_parked();
        Self { slot, prev_deadline: prev }
    }
}

impl Drop for SliceGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        self.slot.deadline_ms.store(self.prev_deadline, Ordering::Release);
        ACTIVE_WATCHDOG_SLOTS.with(|s| {
            s.borrow_mut().pop();
        });
    }
}

/// RAII guard that temporarily suspends the active thread's JS watchdog deadline
/// during a blocking host network call (`http`, `http_bytes`, `esm_link`,
/// `image_info`), so network latency (which has its own HTTP timeouts) is never
/// miscounted as JS CPU hang time. Preserves remaining budget upon return.
pub(crate) struct HostCallPauseGuard {
    slot: Option<Arc<WatchdogSlot>>,
    remaining_ms: u64,
}

pub(crate) fn pause_watchdog() -> HostCallPauseGuard {
    let slot = ACTIVE_WATCHDOG_SLOTS.with(|s| s.borrow().last().cloned());
    let Some(slot) = slot else {
        return HostCallPauseGuard { slot: None, remaining_ms: 0 };
    };
    let prev = slot.deadline_ms.swap(0, Ordering::AcqRel);
    if prev == 0 {
        return HostCallPauseGuard { slot: None, remaining_ms: 0 };
    }
    let now = now_ms();
    let remaining_ms = prev.saturating_sub(now).max(250);
    HostCallPauseGuard {
        slot: Some(slot),
        remaining_ms,
    }
}

impl Drop for HostCallPauseGuard {
    fn drop(&mut self) {
        if let Some(ref slot) = self.slot {
            slot.deadline_ms
                .store(now_ms().saturating_add(self.remaining_ms), Ordering::Release);
            wake_watchdog_if_parked();
        }
    }
}

// ---------------------------------------------------------------------------
// Per-Scope Error-Storm & Hang Circuit Breaker
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ErrorAction {
    /// Record normally in the console.
    Allow,
    /// Log a single throttling warning and suppress further spam in this window.
    WarnRateLimited,
    /// Drop silently (already warned in this burst window).
    Drop,
    /// Scope was just quarantined due to repeated sustained error storms.
    Quarantined,
}

struct ScopeHealth {
    window_start: Instant,
    errors_in_window: u32,
    warned_this_window: bool,
    storm_bursts: u32,
    hang_strikes: u32,
    quarantined: bool,
}

impl ScopeHealth {
    fn new(now: Instant) -> Self {
        Self {
            window_start: now,
            errors_in_window: 0,
            warned_this_window: false,
            storm_bursts: 0,
            hang_strikes: 0,
            quarantined: false,
        }
    }
}

static SCOPE_HEALTH: OnceLock<Mutex<HashMap<u64, ScopeHealth>>> = OnceLock::new();
type ScopeSlotMap = HashMap<u64, (Arc<WatchdogSlot>, bool)>;
static SCOPE_SLOTS: OnceLock<Mutex<ScopeSlotMap>> = OnceLock::new();

fn health_map() -> &'static Mutex<HashMap<u64, ScopeHealth>> {
    SCOPE_HEALTH.get_or_init(|| Mutex::new(HashMap::new()))
}

fn slot_map() -> &'static Mutex<HashMap<u64, (Arc<WatchdogSlot>, bool)>> {
    SCOPE_SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Called whenever a page scope logs a console error (uncaught exception,
/// timer/rAF throw, unhandled rejection). Enforces rate-limiting during error
/// storms and trips the circuit breaker after sustained storms.
pub(crate) fn record_scope_error(scope: u64) -> ErrorAction {
    if scope == 0 || is_headless_mode() {
        return ErrorAction::Allow;
    }
    let now = Instant::now();
    let mut map = health_map().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(scope).or_insert_with(|| ScopeHealth::new(now));
    if entry.quarantined {
        return ErrorAction::Drop;
    }
    if now.saturating_duration_since(entry.window_start) >= Duration::from_secs(1) {
        entry.window_start = now;
        entry.errors_in_window = 0;
        entry.warned_this_window = false;
    }
    entry.errors_in_window = entry.errors_in_window.saturating_add(1);
    if entry.errors_in_window <= ERROR_STORM_PER_SEC {
        return ErrorAction::Allow;
    }
    if !entry.warned_this_window {
        entry.warned_this_window = true;
        entry.storm_bursts = entry.storm_bursts.saturating_add(1);
        if entry.storm_bursts >= MAX_ERROR_STORMS {
            entry.quarantined = true;
            return ErrorAction::Quarantined;
        }
        return ErrorAction::WarnRateLimited;
    }
    ErrorAction::Drop
}

pub(crate) fn is_scope_quarantined(scope: u64) -> bool {
    if scope == 0 {
        return false;
    }
    health_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&scope)
        .is_some_and(|h| h.quarantined)
}

pub(crate) fn quarantine_scope(scope: u64, reason: &str) {
    if scope == 0 {
        return;
    }
    let newly = {
        let mut map = health_map().lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(scope).or_insert_with(|| ScopeHealth::new(Instant::now()));
        let was = entry.quarantined;
        entry.quarantined = true;
        !was
    };
    if newly {
        crate::blog!("[SANDBOX] Quarantined scope {scope}: {reason}");
        crate::console::push_system(
            crate::console::Level::Error,
            format!("[Sandbox] {reason} Reload the page to restart scripts."),
        );
    }
}

pub(crate) fn clear_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    health_map().lock().unwrap_or_else(|e| e.into_inner()).remove(&scope);
    if let Some((slot, _)) = slot_map().lock().unwrap_or_else(|e| e.into_inner()).remove(&scope) {
        slot.trigger_abort();
    }
}

/// Immediately signal cooperative abort for a live document scope (e.g. Stop
/// button, navigation, or tab close).
pub(crate) fn abort_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    if let Some((slot, _)) = slot_map().lock().unwrap_or_else(|e| e.into_inner()).get(&scope) {
        slot.trigger_abort();
    }
}

// ---------------------------------------------------------------------------
// Per-VM Sandbox Handle
// ---------------------------------------------------------------------------

pub(crate) enum SliceOutcome<T> {
    /// Completed normally within step & wall-clock limits.
    Ok(T),
    /// Preempted by watchdog timeout or VM step/heap/output ceiling.
    TimedOut { reason: &'static str },
    /// Contained a Rust panic inside the VM/compiler; VM is now disabled.
    Panicked,
    /// Scope was already quarantined; call was skipped.
    Quarantined,
}

pub(crate) struct SandboxContext {
    scope: u64,
    heap_limit: usize,
    pub(crate) slot: Arc<WatchdogSlot>,
    attached: bool,
    hang_strikes: u32,
    quarantined: bool,
    crashed: bool,
}

impl SandboxContext {
    pub(crate) fn new(scope: u64, is_subdocument: bool) -> Self {
        let (slot, attached) = if scope != 0 {
            let mut map = slot_map().lock().unwrap_or_else(|e| e.into_inner());
            if let Some((existing, was_attached)) = map.get(&scope) {
                (Arc::clone(existing), *was_attached)
            } else {
                let s = WatchdogSlot::new();
                map.insert(scope, (Arc::clone(&s), false));
                (s, false)
            }
        } else {
            (WatchdogSlot::new(), false)
        };
        Self {
            scope,
            heap_limit: if is_subdocument { IFRAME_HEAP_LIMIT } else { TOP_HEAP_LIMIT },
            slot,
            attached,
            hang_strikes: 0,
            quarantined: false,
            crashed: false,
        }
    }

    pub(crate) fn new_worker(scope: u64) -> Self {
        Self {
            scope,
            heap_limit: WORKER_HEAP_LIMIT,
            slot: WatchdogSlot::new(),
            attached: false,
            hang_strikes: 0,
            quarantined: false,
            crashed: false,
        }
    }

    /// Attach VM resource ceilings & cooperative abort flag. Call once after
    /// creating `ScriptState` and before `run_init()`.
    pub(crate) fn attach(&mut self, state: &mut ScriptState, initial_steps: u64) {
        self.slot.abort.store(false, Ordering::Release);
        state.set_limits(initial_steps, Some(Arc::clone(&self.slot.abort)));
        state.set_heap_limit(self.heap_limit);
        state.set_output_limit(OUTPUT_LIMIT);
        state.set_dynamic_code_limits(
            DYN_PER_SOURCE_BYTES,
            DYN_LIFETIME_SOURCE_BYTES,
            DYN_CALLS,
            DYN_FUNCTIONS,
            DYN_CLASSES,
        );
        self.attached = true;
        if self.scope != 0 {
            let mut map = slot_map().lock().unwrap_or_else(|e| e.into_inner());
            map.insert(self.scope, (Arc::clone(&self.slot), true));
        }
    }

    /// Re-install limits after a sticky exhaustion so non-quarantined pages can
    /// recover from an isolated slow handler.
    fn rearm_after_exhaustion(&self, state: &mut ScriptState, steps: u64) {
        self.slot.abort.store(false, Ordering::Release);
        state.set_limits(steps, Some(Arc::clone(&self.slot.abort)));
        state.set_heap_limit(self.heap_limit);
        state.set_output_limit(OUTPUT_LIMIT);
        state.set_dynamic_code_limits(
            DYN_PER_SOURCE_BYTES,
            DYN_LIFETIME_SOURCE_BYTES,
            DYN_CALLS,
            DYN_FUNCTIONS,
            DYN_CLASSES,
        );
    }

    pub(crate) fn is_quarantined(&self) -> bool {
        self.quarantined || self.crashed || is_scope_quarantined(self.scope)
    }

    pub(crate) fn is_crashed(&self) -> bool {
        self.crashed
    }

    /// Execute one bounded, watchdog-guarded, panic-contained JS slice.
    pub(crate) fn run_slice<T>(
        &mut self,
        state: &mut ScriptState,
        budget: SliceBudget,
        f: impl FnOnce(&mut ScriptState) -> T,
    ) -> SliceOutcome<T> {
        if self.is_quarantined() {
            return SliceOutcome::Quarantined;
        }
        if !self.attached {
            self.attach(state, budget.max_steps);
        } else if !state.renew_step_budget(budget.max_steps) {
            self.rearm_after_exhaustion(state, budget.max_steps);
        }
        let started = Instant::now();
        let guard = SliceGuard::arm(&self.slot, budget.timeout_ms);
        // Clear any stale abort flag AFTER arming the new future deadline so a
        // late watchdog store from a prior slice can never poison this slice.
        self.slot.abort.store(false, Ordering::Release);
        let res = std::panic::catch_unwind(AssertUnwindSafe(|| f(state)));
        drop(guard);

        match res {
            Err(payload) => {
                self.crashed = true;
                self.quarantined = true;
                let msg = panic_message(&*payload);
                crate::blog!("[SANDBOX] Caught panic in JS runtime (scope {}): {msg}", self.scope);
                quarantine_scope(
                    self.scope,
                    "Script runtime recovered from an internal error — page UI kept responsive.",
                );
                SliceOutcome::Panicked
            }
            Ok(value) => {
                let _ = self.slot.abort.swap(false, Ordering::AcqRel);
                let limit_err = state.resource_limit_error();
                if let Some(reason) = limit_err {
                    self.hang_strikes = self.hang_strikes.saturating_add(1);
                    if self.scope != 0 {
                        let mut map = health_map().lock().unwrap_or_else(|e| e.into_inner());
                        let entry = map
                            .entry(self.scope)
                            .or_insert_with(|| ScopeHealth::new(Instant::now()));
                        entry.hang_strikes = entry.hang_strikes.saturating_add(1);
                    }
                    if self.hang_strikes >= MAX_HANG_STRIKES && !is_headless_mode() {
                        self.quarantined = true;
                        quarantine_scope(
                            self.scope,
                            "Paused unresponsive script to keep the browser responsive.",
                        );
                    } else {
                        crate::blog!(
                            "[SANDBOX] Interrupted slow script in scope {} ({reason}, strike {}/{})",
                            self.scope,
                            self.hang_strikes,
                            MAX_HANG_STRIKES
                        );
                        crate::console::push_system(
                            crate::console::Level::Warn,
                            format!(
                                "[Sandbox] Interrupted slow script ({reason}) after {}ms to keep UI responsive.",
                                started.elapsed().as_millis()
                            ),
                        );
                        // Re-arm so isolated single hangs don't kill the whole page.
                        self.rearm_after_exhaustion(state, budget.max_steps);
                    }
                    SliceOutcome::TimedOut { reason }
                } else {
                    self.hang_strikes = 0;
                    let elapsed_ms = started.elapsed().as_millis();
                    if elapsed_ms >= 500 {
                        crate::blog!(
                            "[PERF] Slow JS slice completed in {elapsed_ms}ms (scope {}, budget {}ms)",
                            self.scope,
                            budget.timeout_ms
                        );
                    }
                    SliceOutcome::Ok(value)
                }
            }
        }
    }
}

/// Panic-safe wrapper around script compilation / `js_opt` preprocessing.
pub(crate) fn guarded_compile<T>(
    label: &str,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(payload) => {
            let msg = panic_message(&*payload);
            crate::blog!("[SANDBOX] Caught compiler panic ({label}): {msg}");
            Err(format!("SandboxError: compiler recovered from internal panic ({label})"))
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zipp_vm::embed::compile_script;

    #[test]
    fn watchdog_aborts_uncatchable_infinite_loop_quickly() {
        let mut st = compile_script("function spin() { try { while (true) {} } catch (e) { while (true) {} } }")
            .expect("compile");
        let mut sb = SandboxContext::new(900_001, false);
        sb.attach(&mut st, 50_000_000);
        st.run_init().expect("init");

        let t0 = Instant::now();
        let outcome = sb.run_slice(&mut st, SliceBudget::custom(500_000_000, 40), |vm| {
            vm.call_global("spin", &[])
        });
        let elapsed = t0.elapsed();
        assert!(
            matches!(outcome, SliceOutcome::TimedOut { .. }),
            "infinite loop must be preempted even inside try/catch"
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "watchdog must preempt quickly (took {elapsed:?})"
        );
        // After 1 strike (< MAX_HANG_STRIKES), VM re-arms and normal code runs cleanly.
        let ok = sb.run_slice(&mut st, SliceBudget::custom(1_000_000, 100), |vm| {
            vm.eval_in_context("1 + 2")
        });
        assert!(matches!(ok, SliceOutcome::Ok(Ok(zipp_vm::embed::JsValue::Number(n))) if n == 3.0));
        clear_scope(900_001);
    }

    #[test]
    fn repeated_hangs_and_error_storms_trip_circuit_breaker() {
        let prev_headless = is_headless_mode();
        set_headless_mode(false);

        let scope = 900_002;
        clear_scope(scope);
        let mut st = compile_script("function spin() { while (true) {} }").expect("compile");
        let mut sb = SandboxContext::new(scope, true);
        sb.attach(&mut st, 10_000_000);
        st.run_init().expect("init");

        for _ in 0..MAX_HANG_STRIKES {
            let _ = sb.run_slice(&mut st, SliceBudget::custom(200_000, 25), |vm| {
                vm.call_global("spin", &[])
            });
        }
        assert!(sb.is_quarantined(), "3 consecutive hangs must quarantine the scope");
        let skipped = sb.run_slice(&mut st, SliceBudget::custom(1_000_000, 100), |vm| {
            vm.eval_in_context("42")
        });
        assert!(matches!(skipped, SliceOutcome::Quarantined));
        clear_scope(scope);

        // Panic containment keeps the caller alive and quarantines the scope.
        let p_scope = 900_003;
        clear_scope(p_scope);
        let mut sb2 = SandboxContext::new(p_scope, false);
        let res = sb2.run_slice(&mut st, SliceBudget::custom(1_000_000, 100), |_| -> () {
            panic!("simulated internal vm panic");
        });
        assert!(matches!(res, SliceOutcome::Panicked));
        assert!(sb2.is_quarantined());
        clear_scope(p_scope);

        set_headless_mode(prev_headless);
    }

    #[test]
    fn pause_watchdog_suspends_timeout_during_blocking_host_call() {
        let mut st = compile_script("1 + 1").expect("compile");
        let mut sb = SandboxContext::new(900_004, false);
        sb.attach(&mut st, 10_000_000);
        st.run_init().expect("init");

        // Tight 30ms JS timeout, but a 90ms blocking host call wrapped in
        // `pause_watchdog()` must not trip the abort flag.
        let outcome = sb.run_slice(&mut st, SliceBudget::custom(1_000_000, 30), |vm| {
            {
                let _pause = pause_watchdog();
                std::thread::sleep(Duration::from_millis(90));
            }
            vm.eval_in_context("21 + 21")
        });
        assert!(
            matches!(outcome, SliceOutcome::Ok(Ok(zipp_vm::embed::JsValue::Number(n))) if n == 42.0),
            "blocking host call paused via pause_watchdog() must not falsely abort JS"
        );
        clear_scope(900_004);
    }
}
