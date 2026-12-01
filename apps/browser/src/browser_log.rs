//! Embedded browser output log (formerly written to the Windows command prompt).
//!
//! When Zipp Browser runs on Windows with `windows_subsystem = "windows"`, no
//! separate console window pops up behind the browser. Instead, all browser and
//! engine diagnostic messages (`[BROWSER]`, `[PERF]`, `[NET]`, `[ESM]`, `[JS]`,
//! `[NAV]`, `[WORKER]`, `[WEBGL]`, `[CACHE]`, etc.) are captured here into a
//! bounded ring buffer and rendered inside the DevTools **Output** tab
//! (`F12` -> **Output**, or `Ctrl+Shift+O`), where they can be inspected,
//! copied, and cleared at any time.
//!
//! When invoked from a terminal or pipe (e.g. `--help`, `--version`,
//! `--screenshot`, `--test-js`, CI), output is also mirrored to `stderr`.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const LIMIT: usize = 2000;
const MAX_LINE_BYTES: usize = 8192;

struct Entry {
    elapsed_ms: u64,
    text: String,
    repeats: u32,
}

struct LogState {
    entries: VecDeque<Entry>,
    total_lines: usize,
    generation: u64,
}

static STATE: Mutex<LogState> = Mutex::new(LogState {
    entries: VecDeque::new(),
    total_lines: 0,
    generation: 0,
});

/// Whether `push()` should also mirror lines to process `stderr`
/// (true on non-Windows, or on Windows when stdout/stderr is piped or attached to a terminal).
static EMIT_STDERR: AtomicBool = AtomicBool::new(true);

fn started_at() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Configure whether browser log lines are mirrored to `stderr`.
pub(crate) fn set_stderr_enabled(enabled: bool) {
    EMIT_STDERR.store(enabled, Ordering::Relaxed);
}

/// Record a diagnostic line into the embedded Output buffer (and mirror to `stderr` if enabled).
pub(crate) fn push(line: impl Into<String>) {
    let mut text = line.into();
    if EMIT_STDERR.load(Ordering::Relaxed) {
        eprintln!("{text}");
    }
    if text.len() > MAX_LINE_BYTES {
        let mut end = MAX_LINE_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    let elapsed_ms = started_at().elapsed().as_millis() as u64;
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.generation = st.generation.wrapping_add(1);
    st.total_lines = st.total_lines.saturating_add(1);
    if let Some(last) = st.entries.back_mut()
        && last.text == text
    {
        last.repeats = last.repeats.saturating_add(1);
        last.elapsed_ms = elapsed_ms;
        return;
    }
    if st.entries.len() == LIMIT {
        st.entries.pop_front();
    }
    st.entries.push_back(Entry {
        elapsed_ms,
        text,
        repeats: 1,
    });
}

/// Callback compatible with `zipp_shell::set_log_sink`.
pub(crate) fn sink(line: &str) {
    push(line);
}

/// Clear all recorded browser output lines.
pub(crate) fn clear() {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.entries.clear();
    st.total_lines = 0;
    st.generation = st.generation.wrapping_add(1);
}

/// Total number of recorded lines currently represented in the Output buffer.
pub(crate) fn count() -> usize {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).entries.len()
}

/// Monotonic revision counter bumped on every append or clear.
pub(crate) fn generation() -> u64 {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).generation
}

fn format_elapsed(ms: u64, out: &mut String) {
    let secs = ms / 1000;
    let mins = (secs / 60) % 60;
    let rem_s = secs % 60;
    let rem_ms = ms % 1000;
    let _ = write!(out, "{mins:02}:{rem_s:02}.{rem_ms:03}");
}

fn escape_html(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

fn style_for_line(text: &str) -> (&'static str, &'static str) {
    if text.contains("error")
        || text.contains("Error")
        || text.contains("FAILED")
        || text.contains("failed")
        || text.contains("Uncaught")
        || text.contains("refused")
        || text.contains("blocked")
    {
        return ("#fca5a5", "rgba(239,68,68,0.12)");
    }
    if text.starts_with("[PERF]") {
        ("#34d399", "rgba(16,185,129,0.08)")
    } else if text.starts_with("[NET]") || text.starts_with("[CACHE]") {
        ("#38bdf8", "transparent")
    } else if text.starts_with("[NAV]") || text.starts_with("[BROWSER]") {
        ("#60a5fa", "transparent")
    } else if text.starts_with("[ESM]") || text.starts_with("[JS") {
        ("#c7d2fe", "transparent")
    } else if text.starts_with("[WORKER]")
        || text.starts_with("[WEBGL]")
        || text.starts_with("[WEBGPU]")
        || text.starts_with("[AUDIO]")
        || text.starts_with("[MEDIA]")
    {
        ("#c4b5fd", "transparent")
    } else {
        ("#e2e8f0", "transparent")
    }
}

/// Render the embedded Output log lines (newest first) as HTML for the DevTools drawer.
pub(crate) fn lines_html() -> String {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if st.entries.is_empty() {
        return r#"<div style="padding:12px 14px;color:#64748b;font-family:'Segoe UI',Arial,sans-serif">Output is empty. Browser activity, network fetches, and timing logs will appear here.</div>"#.into();
    }
    let mut out = String::with_capacity(st.entries.len().min(400) * 120);
    // Cap rendered DOM rows to the 400 most recent lines so huge logs keep DevTools snappy.
    for entry in st.entries.iter().rev().take(400) {
        let (color, bg) = style_for_line(&entry.text);
        let _ = write!(
            out,
            r#"<div style="display:flex;gap:8px;padding:3px 10px;border-bottom:1px solid #1e293b;color:{color};background:{bg};white-space:pre-wrap;word-break:break-word"><span style="flex-shrink:0;color:#64748b;font-size:11px">"#
        );
        format_elapsed(entry.elapsed_ms, &mut out);
        out.push_str(r#"</span><span style="flex:1">"#);
        escape_html(&entry.text, &mut out);
        out.push_str("</span>");
        if entry.repeats > 1 {
            let _ = write!(
                out,
                r#"<span style="flex-shrink:0;padding:0 6px;border-radius:999px;background:#1e293b;color:#cbd5e1;font-size:11px">{}</span>"#,
                entry.repeats
            );
        }
        out.push_str("</div>");
    }
    if st.entries.len() > 400 {
        let _ = write!(
            out,
            r#"<div style="padding:6px 12px;color:#64748b;font-size:11px;font-family:'Segoe UI',Arial,sans-serif">Showing latest 400 of {} entries (Copy copies all entries).</div>"#,
            st.entries.len()
        );
    }
    out
}

/// Format all recorded output entries as plain text (oldest first) for clipboard copy.
pub(crate) fn plain_text() -> String {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if st.entries.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(st.entries.len() * 64);
    for (i, entry) in st.entries.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push('[');
        format_elapsed(entry.elapsed_ms, &mut out);
        out.push_str("] ");
        out.push_str(&entry.text);
        if entry.repeats > 1 {
            let _ = write!(out, " (x{})", entry.repeats);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_collapses_escapes_and_clears() {
        set_stderr_enabled(false);
        clear();
        assert_eq!(count(), 0);
        assert!(lines_html().contains("Output is empty"));

        push("[PERF] Page: fetch=12ms <fast>");
        push("[NET] Fetched https://example.com/a.js");
        push("[NET] Fetched https://example.com/a.js");

        assert_eq!(count(), 2);
        let html = lines_html();
        assert!(html.contains("&lt;fast&gt;"), "{html}");
        assert!(html.contains("#34d399"), "perf tag should be emerald: {html}");
        assert!(html.contains(">2</span>"), "duplicate should collapse: {html}");
        let plain = plain_text();
        assert!(plain.contains("[PERF] Page: fetch=12ms <fast>"));
        assert!(plain.contains("[NET] Fetched https://example.com/a.js (x2)"));

        clear();
        assert_eq!(count(), 0);
        assert!(plain_text().is_empty());
        assert!(lines_html().contains("Output is empty"));
    }
}
