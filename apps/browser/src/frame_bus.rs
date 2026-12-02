//! Cross-document `postMessage` router and `<iframe>` load-event queue.
//!
//! Each top-level document and mounted `<iframe>` sub-document executes inside
//! its own isolated `zipp-vm` `ScriptState`, identified by its unique
//! `fetch_scope: u64`. This module tracks the parent/child browsing-context
//! tree, validates `targetOrigin` using trusted Rust-side document origins,
//! routes structured-cloned payloads between parent and child documents, and
//! queues `load` events for parent `<iframe>` elements once their sub-documents
//! finish mounting.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

const MAX_PENDING_MESSAGES_PER_SCOPE: usize = 512;
const MAX_PENDING_UNMOUNTED_PER_IFRAME: usize = 64;
const MAX_PENDING_LOADS_PER_SCOPE: usize = 256;

/// Which window proxy should appear as `MessageEvent.source` on the receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameSource {
    /// Delivered to a parent from its direct child `<iframe data-flid="...">`.
    Child(u32),
    /// Delivered to a child from its direct `window.parent`.
    Parent,
    /// Fallback when the sender has no direct proxy in the receiver (e.g. a
    /// depth-2 descendant posting directly to `window.top`).
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameMessage {
    pub source: FrameSource,
    pub sender_origin: String,
    pub payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameRelation {
    pub has_parent: bool,
    pub parent_is_top: bool,
    pub referrer: String,
}

#[derive(Debug, Clone)]
struct ParentLink {
    parent_scope: u64,
    iframe_flid: u32,
}

#[derive(Debug, Clone)]
struct ScopeInfo {
    origin: String,
    referrer: String,
    parent: Option<ParentLink>,
    top_scope: u64,
}

#[derive(Debug, Clone)]
struct BufferedChildMessage {
    sender_origin: String,
    target_origin: String,
    payload: String,
}

#[derive(Default)]
struct FrameBusState {
    scopes: HashMap<u64, ScopeInfo>,
    /// `(parent_scope, iframe_flid) -> child_scope`
    children: HashMap<(u64, u32), u64>,
    pending_messages: HashMap<u64, VecDeque<FrameMessage>>,
    pending_loads: HashMap<u64, VecDeque<u32>>,
    /// Messages posted by a parent to `iframe.contentWindow` before `sync_iframes`
    /// finished mounting that iframe's sub-document.
    pending_unmounted: HashMap<(u64, u32), VecDeque<BufferedChildMessage>>,
}

static BUS: LazyLock<Mutex<FrameBusState>> = LazyLock::new(|| Mutex::new(FrameBusState::default()));

/// Compute the WHATWG serialized origin for `url` (`scheme://host[:port]` or `"null"`).
pub(crate) fn origin_of(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return "null".to_string();
    };
    let s = parsed.origin().ascii_serialization();
    if s.is_empty() {
        "null".to_string()
    } else {
        s
    }
}

/// Check WHATWG `postMessage` `targetOrigin` matching against trusted origins.
pub(crate) fn target_origin_matches(
    target_origin: &str,
    sender_origin: &str,
    receiver_origin: &str,
) -> bool {
    let t = target_origin.trim();
    if t == "*" {
        return true;
    }
    if t == "/" {
        return sender_origin != "null" && sender_origin == receiver_origin;
    }
    if receiver_origin == "null" {
        return false;
    }
    let parsed_origin = origin_of(t);
    parsed_origin != "null" && parsed_origin == receiver_origin
}

/// Register (or refresh) a top-level document scope.
pub(crate) fn register_top(scope: u64, url: &str) {
    if scope == 0 {
        return;
    }
    let origin = origin_of(url);
    let mut state = BUS.lock().unwrap_or_else(|e| e.into_inner());
    state.scopes.insert(
        scope,
        ScopeInfo {
            origin,
            referrer: String::new(),
            parent: None,
            top_scope: scope,
        },
    );
}

/// Register a child `<iframe>` sub-document scope under `(parent_scope, iframe_flid)`.
///
/// Any messages buffered for `(parent_scope, iframe_flid)` before the iframe
/// finished mounting are validated against `origin_url` and promoted into the
/// child's inbox immediately.
pub(crate) fn register_child(
    parent_scope: u64,
    iframe_flid: u32,
    child_scope: u64,
    origin_url: &str,
    referrer: String,
) {
    if child_scope == 0 {
        return;
    }
    let child_origin = origin_of(origin_url);
    let mut wake = false;
    {
        let mut state = BUS.lock().unwrap_or_else(|e| e.into_inner());
        let top_scope = state
            .scopes
            .get(&parent_scope)
            .map(|p| p.top_scope)
            .unwrap_or(if parent_scope != 0 { parent_scope } else { child_scope });
        let parent = (parent_scope != 0).then_some(ParentLink {
            parent_scope,
            iframe_flid,
        });
        state.scopes.insert(
            child_scope,
            ScopeInfo {
                origin: child_origin.clone(),
                referrer,
                parent,
                top_scope,
            },
        );
        if parent_scope != 0 && iframe_flid != 0 {
            state.children.insert((parent_scope, iframe_flid), child_scope);
            if let Some(buffered) = state.pending_unmounted.remove(&(parent_scope, iframe_flid)) {
                let inbox = state.pending_messages.entry(child_scope).or_default();
                for msg in buffered {
                    if target_origin_matches(&msg.target_origin, &msg.sender_origin, &child_origin)
                        && inbox.len() < MAX_PENDING_MESSAGES_PER_SCOPE
                    {
                        inbox.push_back(FrameMessage {
                            source: FrameSource::Parent,
                            sender_origin: msg.sender_origin,
                            payload: msg.payload,
                        });
                        wake = true;
                    }
                }
            }
        }
    }
    if wake {
        crate::worker::wake();
    }
}

/// Query whether `scope` is an embedded sub-document, whether its parent is `top`,
/// and the spec-filtered `document.referrer` passed from its parent.
pub(crate) fn frame_relation(scope: u64) -> FrameRelation {
    if scope == 0 {
        return FrameRelation {
            has_parent: false,
            parent_is_top: false,
            referrer: String::new(),
        };
    }
    let state = BUS.lock().unwrap_or_else(|e| e.into_inner());
    match state.scopes.get(&scope) {
        Some(info) => match &info.parent {
            Some(p) => FrameRelation {
                has_parent: true,
                parent_is_top: p.parent_scope == info.top_scope,
                referrer: info.referrer.clone(),
            },
            None => FrameRelation {
                has_parent: false,
                parent_is_top: false,
                referrer: info.referrer.clone(),
            },
        },
        None => FrameRelation {
            has_parent: false,
            parent_is_top: false,
            referrer: String::new(),
        },
    }
}

/// Queue a non-bubbling `load` event on the parent document's `<iframe data-flid="...">`.
pub(crate) fn queue_iframe_load(parent_scope: u64, iframe_flid: u32) {
    if parent_scope == 0 || iframe_flid == 0 {
        return;
    }
    {
        let mut state = BUS.lock().unwrap_or_else(|e| e.into_inner());
        let q = state.pending_loads.entry(parent_scope).or_default();
        if q.len() < MAX_PENDING_LOADS_PER_SCOPE {
            q.push_back(iframe_flid);
        }
    }
    crate::worker::wake();
}

/// Drain queued `<iframe>` `load` events for `scope`.
pub(crate) fn take_iframe_loads(scope: u64) -> Vec<u32> {
    if scope == 0 {
        return Vec::new();
    }
    let mut state = BUS.lock().unwrap_or_else(|e| e.into_inner());
    state
        .pending_loads
        .remove(&scope)
        .map(|q| q.into_iter().collect())
        .unwrap_or_default()
}

/// Route a `postMessage` call from `sender_scope` to `"parent"`, `"top"`, or `"child:<flid>"`.
///
/// Returns `true` if handled by the frame bus (including messages silently dropped
/// due to `targetOrigin` mismatch per spec, or buffered awaiting sub-document mount),
/// or `false` if the target is not a live/expected sub-document (e.g. a local
/// `about:blank` iframe handled inside the same JS VM).
pub(crate) fn post_message(
    sender_scope: u64,
    target: &str,
    target_origin: &str,
    payload: String,
    expect_subdoc: bool,
) -> bool {
    if sender_scope == 0 {
        return false;
    }
    let mut wake = false;
    let handled = {
        let mut state = BUS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sender_info) = state.scopes.get(&sender_scope).cloned() else {
            return false;
        };

        if target == "parent" {
            let Some(parent_link) = sender_info.parent else {
                return false;
            };
            let Some(parent_info) = state.scopes.get(&parent_link.parent_scope).cloned() else {
                return true;
            };
            if target_origin_matches(target_origin, &sender_info.origin, &parent_info.origin) {
                let inbox = state
                    .pending_messages
                    .entry(parent_link.parent_scope)
                    .or_default();
                if inbox.len() < MAX_PENDING_MESSAGES_PER_SCOPE {
                    inbox.push_back(FrameMessage {
                        source: if parent_link.iframe_flid != 0 {
                            FrameSource::Child(parent_link.iframe_flid)
                        } else {
                            FrameSource::Unknown
                        },
                        sender_origin: sender_info.origin,
                        payload,
                    });
                    wake = true;
                }
            }
            true
        } else if target == "top" {
            if sender_info.top_scope == sender_scope {
                return false;
            }
            let Some(top_info) = state.scopes.get(&sender_info.top_scope).cloned() else {
                return true;
            };
            if target_origin_matches(target_origin, &sender_info.origin, &top_info.origin) {
                let source = match &sender_info.parent {
                    Some(p) if p.parent_scope == sender_info.top_scope && p.iframe_flid != 0 => {
                        FrameSource::Child(p.iframe_flid)
                    }
                    _ => FrameSource::Unknown,
                };
                let inbox = state
                    .pending_messages
                    .entry(sender_info.top_scope)
                    .or_default();
                if inbox.len() < MAX_PENDING_MESSAGES_PER_SCOPE {
                    inbox.push_back(FrameMessage {
                        source,
                        sender_origin: sender_info.origin,
                        payload,
                    });
                    wake = true;
                }
            }
            true
        } else if let Some(flid_str) = target.strip_prefix("child:") {
            let Ok(iframe_flid) = flid_str.parse::<u32>() else {
                return false;
            };
            if iframe_flid == 0 {
                return false;
            }
            if let Some(&child_scope) = state.children.get(&(sender_scope, iframe_flid)) {
                if let Some(child_info) = state.scopes.get(&child_scope).cloned()
                    && target_origin_matches(target_origin, &sender_info.origin, &child_info.origin)
                {
                    let inbox = state.pending_messages.entry(child_scope).or_default();
                    if inbox.len() < MAX_PENDING_MESSAGES_PER_SCOPE {
                        inbox.push_back(FrameMessage {
                            source: FrameSource::Parent,
                            sender_origin: sender_info.origin,
                            payload,
                        });
                        wake = true;
                    }
                }
                true
            } else if expect_subdoc {
                let q = state
                    .pending_unmounted
                    .entry((sender_scope, iframe_flid))
                    .or_default();
                if q.len() < MAX_PENDING_UNMOUNTED_PER_IFRAME {
                    q.push_back(BufferedChildMessage {
                        sender_origin: sender_info.origin,
                        target_origin: target_origin.to_string(),
                        payload,
                    });
                }
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if wake {
        crate::worker::wake();
    }
    handled
}

/// Drain all queued cross-document `MessageEvent`s waiting for `scope`.
pub(crate) fn take_messages(scope: u64) -> Vec<FrameMessage> {
    if scope == 0 {
        return Vec::new();
    }
    let mut state = BUS.lock().unwrap_or_else(|e| e.into_inner());
    state
        .pending_messages
        .remove(&scope)
        .map(|q| q.into_iter().collect())
        .unwrap_or_default()
}

/// Whether `scope` has pending cross-document messages or iframe `load` events.
pub(crate) fn has_pending(scope: u64) -> bool {
    if scope == 0 {
        return false;
    }
    let state = BUS.lock().unwrap_or_else(|e| e.into_inner());
    state
        .pending_messages
        .get(&scope)
        .is_some_and(|q| !q.is_empty())
        || state
            .pending_loads
            .get(&scope)
            .is_some_and(|q| !q.is_empty())
}

/// Whether any document currently has pending cross-document messages or iframe loads.
pub(crate) fn has_any_pending() -> bool {
    let state = BUS.lock().unwrap_or_else(|e| e.into_inner());
    state.pending_messages.values().any(|q| !q.is_empty())
        || state.pending_loads.values().any(|q| !q.is_empty())
}

/// Tear down routing state for a dropped document scope without clobbering any
/// newer child scope that already replaced the same `(parent_scope, iframe_flid)`.
pub(crate) fn drop_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    let mut state = BUS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(info) = state.scopes.remove(&scope)
        && let Some(parent) = info.parent
        && state.children.get(&(parent.parent_scope, parent.iframe_flid)) == Some(&scope)
    {
        state.children.remove(&(parent.parent_scope, parent.iframe_flid));
    }
    state.pending_messages.remove(&scope);
    state.pending_loads.remove(&scope);
    state.children.retain(|&(parent_scope, _), &mut child_scope| {
        parent_scope != scope && child_scope != scope
    });
    state
        .pending_unmounted
        .retain(|&(parent_scope, _), _| parent_scope != scope);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_and_target_origin_validation() {
        assert_eq!(
            origin_of("https://www.yahoo.com/games/play/solitaire/?a=1"),
            "https://www.yahoo.com"
        );
        assert_eq!(
            origin_of("https://s.yimg.com:443/pv/games/klondike/index.html"),
            "https://s.yimg.com"
        );
        assert_eq!(origin_of("about:blank"), "null");
        assert_eq!(origin_of("file:///C:/test.html"), "null");

        assert!(target_origin_matches("*", "https://s.yimg.com", "https://www.yahoo.com"));
        assert!(target_origin_matches(
            "https://www.yahoo.com",
            "https://s.yimg.com",
            "https://www.yahoo.com"
        ));
        assert!(target_origin_matches(
            "https://www.yahoo.com/games",
            "https://s.yimg.com",
            "https://www.yahoo.com"
        ));
        assert!(!target_origin_matches(
            "https://evil.example",
            "https://s.yimg.com",
            "https://www.yahoo.com"
        ));
        assert!(target_origin_matches(
            "/",
            "https://www.yahoo.com",
            "https://www.yahoo.com"
        ));
        assert!(!target_origin_matches(
            "/",
            "https://s.yimg.com",
            "https://www.yahoo.com"
        ));
        assert!(!target_origin_matches("https://www.yahoo.com", "https://s.yimg.com", "null"));
        assert!(target_origin_matches("*", "https://www.yahoo.com", "null"));
    }

    #[test]
    fn bidirectional_parent_child_and_unmounted_buffering() {
        let parent = 910_001;
        let child = 910_002;
        let child_v2 = 910_003;
        let flid = 42;

        register_top(parent, "https://www.yahoo.com/games/play/solitaire/");
        assert!(!frame_relation(parent).has_parent);

        // Parent posts before child mounts (expect_subdoc = true -> buffered).
        assert!(post_message(
            parent,
            "child:42",
            "https://s.yimg.com",
            "\"early\"".to_string(),
            true
        ));
        // Blank iframe without subdoc returns false so JS handles it locally.
        assert!(!post_message(
            parent,
            "child:99",
            "*",
            "\"blank\"".to_string(),
            false
        ));

        register_child(
            parent,
            flid,
            child,
            "https://s.yimg.com/pv/games/klondike/index.html",
            "https://www.yahoo.com/".to_string(),
        );
        let rel = frame_relation(child);
        assert!(rel.has_parent && rel.parent_is_top);
        assert_eq!(rel.referrer, "https://www.yahoo.com/");

        // Early buffered message was validated and promoted into child's inbox.
        let child_msgs = take_messages(child);
        assert_eq!(child_msgs.len(), 1);
        assert_eq!(child_msgs[0].source, FrameSource::Parent);
        assert_eq!(child_msgs[0].sender_origin, "https://www.yahoo.com");
        assert_eq!(child_msgs[0].payload, "\"early\"");

        // Child posts config request to parent.
        assert!(post_message(
            child,
            "parent",
            "*",
            "{\"type\":\"get-config\"}".to_string(),
            false
        ));
        let parent_msgs = take_messages(parent);
        assert_eq!(parent_msgs.len(), 1);
        assert_eq!(parent_msgs[0].source, FrameSource::Child(flid));
        assert_eq!(parent_msgs[0].sender_origin, "https://s.yimg.com");

        // Mismatched targetOrigin is silently dropped (still returns true).
        assert!(post_message(
            parent,
            "child:42",
            "https://wrong.example",
            "\"secret\"".to_string(),
            true
        ));
        assert!(take_messages(child).is_empty());

        // Iframe load queue.
        queue_iframe_load(parent, flid);
        assert_eq!(take_iframe_loads(parent), vec![flid]);
        assert!(take_iframe_loads(parent).is_empty());

        // Re-navigating the same iframe flid then dropping the old child scope
        // must keep the new child mapping intact.
        register_child(parent, flid, child_v2, "https://s.yimg.com/other", String::new());
        drop_scope(child);
        assert!(post_message(
            parent,
            "child:42",
            "https://s.yimg.com",
            "\"v2\"".to_string(),
            true
        ));
        let v2_msgs = take_messages(child_v2);
        assert_eq!(v2_msgs.len(), 1);
        assert_eq!(v2_msgs[0].payload, "\"v2\"");

        drop_scope(child_v2);
        drop_scope(parent);
    }
}
