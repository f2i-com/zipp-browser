//! The browser's cookies: one RFC 6265bis cookie jar for everything it fetches
//! (top-level navigations, subresources, iframes, `fetch`/`XHR`, and
//! `document.cookie`), persisted atomically in the profile so logins outlive
//! browser restarts while session cookies stay strictly in memory.
//!
//! Enforces:
//! - Built-in Public Suffix List (blocks supercookies like `Domain=com`, `co.uk`, `github.io`)
//! - Schemeful `SameSite` (`Lax` default, `Strict`, `None` requiring `Secure`)
//! - W3C Secure Context / RFC 6265bis trustworthy origins (`https://`, `localhost`, loopback)
//! - `__Secure-` and `__Host-` prefixes + non-secure shadowing protection
//! - `HttpOnly` isolation from `document.cookie` reads and overwrites
//! - RFC 6265 §5.1.1 token-based `Expires` parsing (`UTC`, 1-digit days, RFC 850, asctime)
//!   and strict `Max-Age` validation
//! - UTF-8 cookie values, deterministic RFC 6265 §5.4 ordering, per-domain & global LRU eviction

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cookie_store::{Cookie as StoredCookie, CookieDomain, CookieExpiration, CookieStore, RawCookie};
use reqwest::header::{HeaderMap, HeaderValue, SET_COOKIE};
use url::Url;

/// Maximum serialized cookie name+value length per RFC 6265 §6.1.
const MAX_COOKIE_BYTES: usize = 4096;
/// Maximum raw Set-Cookie / document.cookie header string length accepted.
const MAX_RAW_COOKIE_LEN: usize = 8192;
/// Maximum total cookies held in the jar (RFC 6265 §6.1 recommends >= 3000).
const MAX_TOTAL_COOKIES: usize = 3000;
/// Maximum cookies stored per domain before evicting expired / oldest-accessed entries.
const MAX_COOKIES_PER_DOMAIN: usize = 180;
/// Maximum cookie lifetime per RFC 6265bis (400 days in seconds).
const MAX_COOKIE_AGE_SECS: i64 = 400 * 86_400;
/// Unique counter for atomic temp filenames during `save()`.
static SAVE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Effective `SameSite` policy for a stored cookie (omitted defaults to `Lax` per RFC 6265bis).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSitePolicy {
    Strict,
    Lax,
    None,
}

/// Request context used to enforce Schemeful `SameSite` cookie attachment rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieRequestContext {
    /// Top-level document navigation (address bar, link click, form submission, redirect).
    TopLevelNavigation {
        /// Safe HTTP methods (`GET`, `HEAD`, `OPTIONS`, `TRACE`) receive `SameSite=Lax` cross-site.
        is_safe_method: bool,
        /// Whether the initiator site matches the target site (schemeful same-site).
        is_same_site: bool,
    },
    /// Subresource, `<iframe>`, `fetch()`, or `XMLHttpRequest`.
    Subresource {
        /// Whether the document site matches the target site (schemeful same-site).
        is_same_site: bool,
    },
    /// Fallback for third-party callers via `reqwest::cookie::CookieStore` trait where
    /// initiator context is unavailable: sends matching cookies as same-site subresource.
    SameSiteDefault,
}

impl CookieRequestContext {
    #[inline]
    fn allows(self, policy: SameSitePolicy) -> bool {
        match self {
            Self::TopLevelNavigation {
                is_safe_method,
                is_same_site,
            } => match policy {
                SameSitePolicy::Strict => is_same_site,
                SameSitePolicy::Lax => is_same_site || is_safe_method,
                SameSitePolicy::None => true,
            },
            Self::Subresource { is_same_site } => match policy {
                SameSitePolicy::Strict | SameSitePolicy::Lax => is_same_site,
                SameSitePolicy::None => true,
            },
            Self::SameSiteDefault => true,
        }
    }
}

/// Returns `true` if `host` (with or without IPv6 `[...]` brackets) is an IP literal.
pub fn is_ip_host(host: &str) -> bool {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    trimmed.parse::<IpAddr>().is_ok()
}

/// Returns `true` if `url` is a potentially trustworthy (secure) origin per W3C Secure
/// Contexts & RFC 6265bis (`https://`, `http://localhost`, `http://*.localhost`,
/// `http://127.0.0.0/8`, `http://[::1]`).
pub fn is_trustworthy_origin(url: &Url) -> bool {
    if url.scheme().eq_ignore_ascii_case("https") {
        return true;
    }
    if !url.scheme().eq_ignore_ascii_case("http") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    let stripped = lower.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = stripped.parse::<Ipv4Addr>() {
        return ip.is_loopback();
    }
    if let Ok(ip) = stripped.parse::<Ipv6Addr>() {
        return ip.is_loopback();
    }
    false
}

/// Well-known multi-label public suffixes (ccTLD second-level zones + major multi-tenant
/// hosting suffixes from the Mozilla Public Suffix List) to prevent supercookie injection
/// and compute accurate eTLD+1 registrable domains for Schemeful `SameSite` & `Sec-Fetch-Site`.
const MULTI_LABEL_PUBLIC_SUFFIXES: &[&str] = &[
    // United Kingdom
    "ac.uk", "co.uk", "gov.uk", "ltd.uk", "me.uk", "net.uk", "nhs.uk", "org.uk", "plc.uk", "police.uk", "sch.uk",
    // Australia
    "asn.au", "com.au", "edu.au", "gov.au", "id.au", "net.au", "org.au",
    // New Zealand
    "ac.nz", "co.nz", "geek.nz", "gen.nz", "govt.nz", "iwi.nz", "kiwi.nz", "maori.nz", "net.nz", "org.nz", "school.nz",
    // Japan
    "ac.jp", "ad.jp", "co.jp", "ed.jp", "go.jp", "gr.jp", "lg.jp", "ne.jp", "or.jp",
    // Brazil
    "app.br", "art.br", "blog.br", "com.br", "dev.br", "edu.br", "gov.br", "ind.br", "inf.br", "net.br", "org.br",
    // China / Taiwan / Hong Kong / Singapore / South Korea / India
    "ac.cn", "com.cn", "edu.cn", "gov.cn", "net.cn", "org.cn",
    "com.tw", "edu.tw", "gov.tw", "idv.tw", "net.tw", "org.tw",
    "com.hk", "edu.hk", "gov.hk", "idv.hk", "net.hk", "org.hk",
    "com.sg", "edu.sg", "gov.sg", "net.sg", "org.sg", "per.sg",
    "ac.kr", "co.kr", "go.kr", "ne.kr", "or.kr", "re.kr",
    "ac.in", "co.in", "edu.in", "firm.in", "gen.in", "gov.in", "ind.in", "net.in", "nic.in", "org.in", "res.in",
    // South Africa / Israel / Mexico / Argentina / Turkey / Poland / Ukraine / Russia
    "ac.za", "co.za", "edu.za", "gov.za", "law.za", "net.za", "nom.za", "org.za", "web.za",
    "ac.il", "co.il", "gov.il", "idf.il", "muni.il", "net.il", "org.il",
    "com.mx", "edu.mx", "gob.mx", "net.mx", "org.mx",
    "com.ar", "edu.ar", "gob.ar", "gov.ar", "net.ar", "org.ar",
    "av.tr", "bbs.tr", "bel.tr", "biz.tr", "com.tr", "edu.tr", "gen.tr", "gov.tr", "info.tr", "k12.tr", "name.tr", "net.tr", "org.tr", "pol.tr", "tel.tr", "web.tr",
    "biz.pl", "com.pl", "edu.pl", "gov.pl", "info.pl", "net.pl", "org.pl",
    "com.ua", "edu.ua", "gov.ua", "in.ua", "kiev.ua", "net.ua", "org.ua",
    "com.ru", "net.ru", "org.ru", "pp.ru",
    // Europe / Americas / Asia-Pacific ccTLDs
    "com.es", "edu.es", "gob.es", "nom.es", "org.es",
    "asso.fr", "com.fr", "gouv.fr", "nom.fr", "prd.fr", "tm.fr",
    "co.id", "ac.id", "go.id", "net.id", "or.id", "web.id",
    "com.my", "edu.my", "gov.my", "net.my", "org.my",
    "com.ph", "edu.ph", "gov.ph", "net.ph", "org.ph",
    "com.vn", "edu.vn", "gov.vn", "net.vn", "org.vn",
    "com.pk", "edu.pk", "gov.pk", "net.pk", "org.pk",
    "ac.th", "co.th", "go.th", "in.th", "mi.th", "net.th", "or.th",
    "com.sa", "edu.sa", "gov.sa", "med.sa", "net.sa", "org.sa", "pub.sa", "sch.sa",
    "com.eg", "edu.eg", "eun.eg", "gov.eg", "mil.eg", "name.eg", "net.eg", "org.eg", "sci.eg",
    "com.ng", "edu.ng", "gov.ng", "name.ng", "net.ng", "org.ng",
    "ac.ke", "co.ke", "go.ke", "info.ke", "me.ke", "mobi.ke", "ne.ke", "or.ke", "sc.ke",
    "com.co", "edu.co", "gov.co", "net.co", "nom.co", "org.co",
    "com.pe", "edu.pe", "gob.pe", "mil.pe", "net.pe", "nom.pe", "org.pe",
    "com.ve", "edu.ve", "gob.ve", "net.ve", "org.ve",
    "com.uy", "edu.uy", "gub.uy", "net.uy", "org.uy",
    "com.bd", "edu.bd", "gov.bd", "net.bd", "org.bd",
    "co.at", "or.at", "priv.at",
    "co.hu", "org.hu", "priv.hu",
    "co.it", "edu.it", "gov.it",
    "com.gr", "edu.gr", "gov.gr", "net.gr", "org.gr",
    "com.pt", "edu.pt", "gov.pt", "net.pt", "nome.pt", "org.pt", "publ.pt",
    "com.ro", "firm.ro", "info.ro", "nom.ro", "nt.ro", "org.ro", "rec.ro", "store.ro", "tm.ro", "www.ro",
    "eu.org", "fed.us", "isa.us", "nsn.us",
    // Multi-tenant hosting / cloud private PSL entries (blocks cross-tenant supercookies)
    "akamaiedge.net", "amazonaws.com", "appspot.com", "azureedge.net", "azurewebsites.net",
    "b-cdn.net", "blob.core.windows.net", "blogspot.com", "cloudfront.net",
    "compute.amazonaws.com", "ddns.net", "deno.dev", "duckdns.org", "fastly.net",
    "firebaseapp.com", "fly.dev", "github.io", "gitlab.io", "glitch.me",
    "herokuapp.com", "hf.space", "netlify.app", "ngrok-free.app", "ngrok.io",
    "onrender.com", "pages.dev", "r2.dev", "railway.app", "repl.co", "replit.dev",
    "s3.amazonaws.com", "storage.googleapis.com", "supabase.co", "surge.sh",
    "trycloudflare.com", "vercel.app", "web.app", "workers.dev",
];

/// Returns `true` if `domain` is a public suffix (single-label TLD or known multi-label
/// public suffix) that cannot be used as a cross-site `Domain=` cookie scope.
pub fn is_public_suffix(domain: &str) -> bool {
    let norm = domain.trim().trim_matches('.').to_ascii_lowercase();
    if norm.is_empty() || is_ip_host(&norm) {
        return false;
    }
    if !norm.contains('.') {
        // Every single-label name (e.g. `com`, `org`, `localhost`) is a public suffix
        // for Domain-cookie scoping (host-only cookies still work on `localhost`).
        return true;
    }
    MULTI_LABEL_PUBLIC_SUFFIXES.contains(&norm.as_str())
}

/// Compute the registrable domain (eTLD+1) for `host`, or the normalized host for
/// IP literals and `localhost`. Returns `None` if `host` is empty or itself a public suffix.
pub fn registrable_domain(host: &str) -> Option<String> {
    let norm = host.trim().trim_matches('.').to_ascii_lowercase();
    if norm.is_empty() {
        return None;
    }
    if is_ip_host(&norm) || norm == "localhost" {
        return Some(norm);
    }
    if norm.ends_with(".localhost") {
        return Some("localhost".to_string());
    }
    let labels: Vec<&str> = norm.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    // Check 3-label suffix first (e.g. `blob.core.windows.net`), then 2-label suffix (`co.uk`, `github.io`).
    for suffix_len in [3usize, 2usize] {
        if labels.len() >= suffix_len {
            let suffix = labels[labels.len() - suffix_len..].join(".");
            if MULTI_LABEL_PUBLIC_SUFFIXES.contains(&suffix.as_str()) {
                if labels.len() == suffix_len {
                    return None; // Host itself is a public suffix
                }
                return Some(labels[labels.len() - suffix_len - 1..].join("."));
            }
        }
    }
    // Default single-label TLD -> eTLD+1 is last two labels.
    Some(labels[labels.len() - 2..].join("."))
}

/// Whether `a` and `b` are same-origin (ignoring opaque schemes like `file:`, `data:`, `about:`).
pub fn is_same_origin(a: &Url, b: &Url) -> bool {
    if !matches!(a.scheme(), "http" | "https") || !matches!(b.scheme(), "http" | "https") {
        return false;
    }
    a.origin() == b.origin()
}

/// Schemeful Same-Site comparison per RFC 6265bis (same scheme + same registrable domain).
pub fn is_same_site(a: &Url, b: &Url) -> bool {
    if !matches!(a.scheme(), "http" | "https") || !matches!(b.scheme(), "http" | "https") {
        return false;
    }
    if !a.scheme().eq_ignore_ascii_case(b.scheme()) {
        return false;
    }
    let (Some(ha), Some(hb)) = (a.host_str(), b.host_str()) else {
        return false;
    };
    match (registrable_domain(ha), registrable_domain(hb)) {
        (Some(ra), Some(rb)) => ra == rb,
        _ => ha.eq_ignore_ascii_case(hb),
    }
}

/// Compute standard `Sec-Fetch-Site` value (`"none"`, `"same-origin"`, `"same-site"`, or `"cross-site"`).
pub fn sec_fetch_site(initiator: Option<&Url>, target: &Url) -> &'static str {
    let Some(init) = initiator else {
        return "none";
    };
    if is_same_origin(init, target) {
        "same-origin"
    } else if is_same_site(init, target) {
        "same-site"
    } else {
        "cross-site"
    }
}

fn is_valid_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b > 0x20
                && b < 0x7F
                && !matches!(
                    b,
                    b'(' | b')'
                        | b'<'
                        | b'>'
                        | b'@'
                        | b','
                        | b';'
                        | b':'
                        | b'\\'
                        | b'"'
                        | b'/'
                        | b'['
                        | b']'
                        | b'?'
                        | b'='
                        | b'{'
                        | b'}'
                )
        })
}

/// RFC 6265bis cookie value validation: allows UTF-8 bytes >= 0x80 and printable ASCII + TAB,
/// forbidding CTLs (`0x00..=0x1F` except `\t`, and `0x7F`) and `;`.
fn is_valid_cookie_value(val: &str) -> bool {
    val.bytes()
        .all(|b| b != b';' && b != 0x7F && (b >= 0x20 || b == b'\t'))
}

fn has_prefix_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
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

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn format_imf_fixdate(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400) as u32;
    let h = secs_of_day / 3600;
    let m = (secs_of_day % 3600) / 60;
    let s = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    // 1970-01-01 was Thursday (index 4 where Sun=0..Sat=6).
    let wday = (days + 4).rem_euclid(7) as usize;
    const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mon = MONTHS.get((month as usize).saturating_sub(1)).copied().unwrap_or("Jan");
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        WDAYS[wday], day, mon, year, h, m, s
    )
}

fn is_rfc6265_delimiter(b: u8) -> bool {
    b == 0x09
        || (0x20..=0x2F).contains(&b)
        || (0x3B..=0x40).contains(&b)
        || (0x5B..=0x60).contains(&b)
        || (0x7B..=0x7E).contains(&b)
}

fn parse_rfc6265_month(tok: &str) -> Option<u32> {
    if tok.len() < 3 || !tok.is_char_boundary(3) {
        return None;
    }
    match tok[..3].to_ascii_lowercase().as_str() {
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

fn parse_rfc6265_time(tok: &str) -> Option<(u32, u32, u32)> {
    let bytes = tok.as_bytes();
    let mut parts = tok.split(':');
    let h_str = parts.next()?;
    let m_str = parts.next()?;
    let s_rest = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !(1..=2).contains(&h_str.len()) || !(1..=2).contains(&m_str.len()) {
        return None;
    }
    let s_digits_len = s_rest.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=2).contains(&s_digits_len) {
        return None;
    }
    if !h_str.bytes().all(|b| b.is_ascii_digit()) || !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if bytes.is_empty() {
        return None;
    }
    let h: u32 = h_str.parse().ok()?;
    let m: u32 = m_str.parse().ok()?;
    let s: u32 = s_rest[..s_digits_len].parse().ok()?;
    Some((h, m, s))
}

fn parse_leading_digits(tok: &str, min_len: usize, max_len: usize) -> Option<i64> {
    let n = tok.bytes().take_while(u8::is_ascii_digit).count();
    if n < min_len || n > max_len {
        return None;
    }
    // RFC 6265 §5.1.1: if followed by non-digit, that's allowed for day/year tokens.
    tok[..n].parse::<i64>().ok()
}

/// Full RFC 6265 §5.1.1 token-based cookie `Expires` date parser.
/// Handles `GMT`, `UTC`, `+0000`, 1-digit days, RFC 850, asctime, and arbitrary case.
fn parse_cookie_expires(raw: &str) -> Option<i64> {
    let mut time_hms: Option<(u32, u32, u32)> = None;
    let mut day_of_month: Option<u32> = None;
    let mut month: Option<u32> = None;
    let mut year: Option<i64> = None;

    for tok in raw.split(|c: char| c.is_ascii() && is_rfc6265_delimiter(c as u8)) {
        if tok.is_empty() {
            continue;
        }
        if time_hms.is_none()
            && let Some(hms) = parse_rfc6265_time(tok)
        {
            time_hms = Some(hms);
            continue;
        }
        if day_of_month.is_none()
            && let Some(d) = parse_leading_digits(tok, 1, 2)
        {
            day_of_month = Some(d as u32);
            continue;
        }
        if month.is_none()
            && let Some(m) = parse_rfc6265_month(tok)
        {
            month = Some(m);
            continue;
        }
        if year.is_none()
            && let Some(y) = parse_leading_digits(tok, 2, 4)
        {
            year = Some(y);
        }
    }

    let (h, m, s) = time_hms?;
    let day = day_of_month?;
    let mon = month?;
    let mut yr = year?;

    if (70..=99).contains(&yr) {
        yr += 1900;
    } else if (0..=69).contains(&yr) {
        yr += 2000;
    }

    if yr < 1601 || day < 1 || day > days_in_month(yr, mon) || h > 23 || m > 59 || s > 59 {
        return None;
    }

    let days = days_from_civil(yr, mon, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(h) * 3600 + i64::from(m) * 60 + i64::from(s))?;
    Some(secs)
}

/// Strict RFC 6265 §5.2.2 `Max-Age` parser (`-?[0-9]+` with at least one ASCII digit).
fn parse_cookie_max_age(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.starts_with('-') {
        Some(0)
    } else {
        Some(s.parse::<i64>().unwrap_or(MAX_COOKIE_AGE_SECS).min(MAX_COOKIE_AGE_SECS))
    }
}

struct ParsedSetCookie {
    raw: RawCookie<'static>,
    same_site: SameSitePolicy,
    explicit_domain: Option<String>,
    explicit_path: Option<String>,
    is_secure: bool,
    is_http_only: bool,
    is_persistent: bool,
}

/// Parse a raw `Set-Cookie` or `document.cookie` string with full RFC 6265bis attribute
/// handling, producing a canonical `RawCookie` plus parsed `SameSite` metadata.
fn parse_set_cookie_line(raw_str: &str) -> Option<ParsedSetCookie> {
    if raw_str.len() > MAX_RAW_COOKIE_LEN {
        return None;
    }
    let mut parts = raw_str.split(';');
    let first = parts.next()?.trim();
    let (name_raw, val_raw) = first.split_once('=')?;
    let name = name_raw.trim();
    let value = val_raw.trim();
    if name.len() + value.len() > MAX_COOKIE_BYTES
        || !is_valid_cookie_name(name)
        || !is_valid_cookie_value(value)
    {
        return None;
    }

    let mut max_age: Option<i64> = None;
    let mut expires_ts: Option<i64> = None;
    let mut domain: Option<String> = None;
    let mut path: Option<String> = None;
    let mut is_secure = false;
    let mut is_http_only = false;
    let mut explicit_same_site: Option<SameSitePolicy> = None;

    for attr in parts {
        let attr = attr.trim();
        if attr.is_empty() {
            continue;
        }
        let (k, v) = match attr.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (attr, None),
        };
        if k.eq_ignore_ascii_case("secure") {
            is_secure = true;
        } else if k.eq_ignore_ascii_case("httponly") {
            is_http_only = true;
        } else if k.eq_ignore_ascii_case("max-age") {
            if let Some(v) = v
                && let Some(secs) = parse_cookie_max_age(v)
            {
                max_age = Some(secs);
            }
        } else if k.eq_ignore_ascii_case("expires") {
            if let Some(v) = v
                && let Some(ts) = parse_cookie_expires(v)
            {
                expires_ts = Some(ts);
            }
        } else if k.eq_ignore_ascii_case("domain") {
            if let Some(v) = v {
                let d = v.trim_start_matches('.').trim().to_ascii_lowercase();
                if !d.is_empty() {
                    domain = Some(d);
                }
            }
        } else if k.eq_ignore_ascii_case("path") {
            if let Some(v) = v
                && v.starts_with('/')
            {
                path = Some(v.to_string());
            }
        } else if k.eq_ignore_ascii_case("samesite")
            && let Some(v) = v
        {
            if v.eq_ignore_ascii_case("strict") {
                explicit_same_site = Some(SameSitePolicy::Strict);
            } else if v.eq_ignore_ascii_case("lax") {
                explicit_same_site = Some(SameSitePolicy::Lax);
            } else if v.eq_ignore_ascii_case("none") {
                explicit_same_site = Some(SameSitePolicy::None);
            }
        }
    }

    // RFC 6265bis: `SameSite=None` MUST be rejected unless `Secure` is also set.
    if explicit_same_site == Some(SameSitePolicy::None) && !is_secure {
        return None;
    }
    let same_site = explicit_same_site.unwrap_or(SameSitePolicy::Lax);

    // Reconstruct a canonical Set-Cookie line so `cookie::Cookie::parse` handles
    // every valid date/max-age/attribute deterministically.
    let mut canonical = String::with_capacity(name.len() + value.len() + 96);
    canonical.push_str(name);
    canonical.push('=');
    canonical.push_str(value);

    let now = unix_now_secs();
    let is_persistent = if let Some(secs) = max_age {
        canonical.push_str("; Max-Age=");
        canonical.push_str(&secs.to_string());
        true
    } else if let Some(ts) = expires_ts {
        if ts <= now {
            canonical.push_str("; Max-Age=0");
        } else {
            let clamped = ts.min(now.saturating_add(MAX_COOKIE_AGE_SECS));
            canonical.push_str("; Expires=");
            canonical.push_str(&format_imf_fixdate(clamped));
        }
        true
    } else {
        false
    };

    if let Some(ref d) = domain {
        canonical.push_str("; Domain=");
        canonical.push_str(d);
    }
    if let Some(ref p) = path {
        canonical.push_str("; Path=");
        canonical.push_str(p);
    }
    if is_secure {
        canonical.push_str("; Secure");
    }
    if is_http_only {
        canonical.push_str("; HttpOnly");
    }
    match same_site {
        SameSitePolicy::Strict => canonical.push_str("; SameSite=Strict"),
        SameSitePolicy::Lax => canonical.push_str("; SameSite=Lax"),
        SameSitePolicy::None => canonical.push_str("; SameSite=None"),
    }

    let raw = RawCookie::parse(canonical).ok()?;
    Some(ParsedSetCookie {
        raw,
        same_site,
        explicit_domain: domain,
        explicit_path: path,
        is_secure,
        is_http_only,
        is_persistent,
    })
}

#[derive(Clone, Copy, Debug)]
struct CookieMeta {
    same_site: SameSitePolicy,
    created_seq: u64,
    last_access_seq: u64,
}

struct JarState {
    store: CookieStore,
    meta: HashMap<(String, String, String), CookieMeta>,
    seq: u64,
}

fn cookie_site_key(domain: &str) -> String {
    let cleaned = domain.trim_end_matches('.');
    registrable_domain(cleaned)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cleaned.to_ascii_lowercase())
}

/// Active top-level document URL used to enforce schemeful `SameSite` on any
/// implicit `reqwest::cookie::CookieStore` or subresource fetch.
static ACTIVE_DOCUMENT_URL: std::sync::LazyLock<std::sync::RwLock<Option<Url>>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(None));

/// Record the current top-level document URL so subresource fetches and
/// preloads enforce schemeful `SameSite` automatically.
pub fn set_active_document_url(url: Option<&str>) {
    let parsed = url.and_then(|u| Url::parse(u).ok());
    if let Ok(mut guard) = ACTIVE_DOCUMENT_URL.write() {
        *guard = parsed;
    }
}

/// Snapshot of the active top-level document URL, if any.
pub fn active_document_url() -> Option<Url> {
    ACTIVE_DOCUMENT_URL
        .read()
        .ok()
        .and_then(|g| g.clone())
}

impl JarState {
    fn from_store(store: CookieStore) -> Self {
        let mut meta = HashMap::new();
        let mut seq = 0u64;
        for c in store.iter_any() {
            if let Some(domain) = c.domain.as_cow() {
                seq += 1;
                let ss = match c.same_site() {
                    Some(s) if format!("{s:?}").eq_ignore_ascii_case("strict") => SameSitePolicy::Strict,
                    Some(s) if format!("{s:?}").eq_ignore_ascii_case("none") => SameSitePolicy::None,
                    _ => SameSitePolicy::Lax,
                };
                meta.insert(
                    (domain.into_owned(), c.path.as_ref().to_string(), c.name().to_string()),
                    CookieMeta {
                        same_site: ss,
                        created_seq: seq,
                        last_access_seq: seq,
                    },
                );
            }
        }
        Self { store, meta, seq }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1).max(1);
        self.seq
    }

    fn prune_expired(&mut self) {
        let expired: Vec<(String, String, String)> = self
            .store
            .iter_any()
            .filter(|c| c.is_expired())
            .filter_map(|c| {
                let d = c.domain.as_cow()?.into_owned();
                let p: &str = &c.path;
                Some((d, p.to_string(), c.name().to_string()))
            })
            .collect();
        for (d, p, n) in expired {
            self.store.remove(&d, &p, &n);
            self.meta.remove(&(d, p, n));
        }
    }

    fn evict_one_for_site(&mut self, target_site: &str, allow_evict_secure: bool) -> bool {
        let mut candidate: Option<((String, String, String), bool, u64)> = None;
        for c in self.store.iter_any() {
            let Some(d) = c.domain.as_cow() else { continue };
            if cookie_site_key(&d) != target_site {
                continue;
            }
            let is_sec = c.secure().unwrap_or(false);
            if is_sec && !allow_evict_secure {
                continue;
            }
            let key = (d.into_owned(), c.path.as_ref().to_string(), c.name().to_string());
            let access = self.meta.get(&key).map_or(0, |m| m.last_access_seq);
            let better = match &candidate {
                None => true,
                Some((_, best_sec, best_access)) => (!is_sec && *best_sec) || (is_sec == *best_sec && access < *best_access),
            };
            if better {
                candidate = Some((key, is_sec, access));
            }
        }
        if let Some(((d, p, n), _, _)) = candidate {
            self.store.remove(&d, &p, &n);
            self.meta.remove(&(d, p, n));
            true
        } else {
            false
        }
    }

    fn evict_one_global(&mut self, allow_evict_secure: bool) -> bool {
        let mut candidate: Option<((String, String, String), bool, u64)> = None;
        for c in self.store.iter_any() {
            let Some(d) = c.domain.as_cow() else { continue };
            let is_sec = c.secure().unwrap_or(false);
            if is_sec && !allow_evict_secure {
                continue;
            }
            let key = (d.into_owned(), c.path.as_ref().to_string(), c.name().to_string());
            let access = self.meta.get(&key).map_or(0, |m| m.last_access_seq);
            let better = match &candidate {
                None => true,
                Some((_, best_sec, best_access)) => (!is_sec && *best_sec) || (is_sec == *best_sec && access < *best_access),
            };
            if better {
                candidate = Some((key, is_sec, access));
            }
        }
        if let Some(((d, p, n), _, _)) = candidate {
            self.store.remove(&d, &p, &n);
            self.meta.remove(&(d, p, n));
            true
        } else {
            false
        }
    }
}

fn domain_matches_host(cookie_domain: &CookieDomain, host: &str) -> bool {
    let host = host.trim_end_matches('.');
    match cookie_domain {
        CookieDomain::HostOnly(d) => d.eq_ignore_ascii_case(host),
        CookieDomain::Suffix(d) => {
            if host.eq_ignore_ascii_case(d) {
                return true;
            }
            let hlen = host.len();
            let dlen = d.len();
            hlen > dlen
                && host.as_bytes()[hlen - dlen - 1] == b'.'
                && host[hlen - dlen..].eq_ignore_ascii_case(d)
        }
        CookieDomain::NotPresent | CookieDomain::Empty => false,
    }
}

fn path_matches_str(cookie_path: &str, request_path: &str) -> bool {
    if cookie_path == request_path {
        return true;
    }
    if request_path.starts_with(cookie_path) {
        if cookie_path.ends_with('/') {
            return true;
        }
        if request_path.as_bytes().get(cookie_path.len()) == Some(&b'/') {
            return true;
        }
    }
    false
}

/// Returns `(changed, persistent_changed)`.
fn validate_and_insert_cookie(
    state: &mut JarState,
    raw_str: &str,
    url: &Url,
    from_http: bool,
) -> (bool, bool) {
    let Some(parsed) = parse_set_cookie_line(raw_str) else {
        return (false, false);
    };
    let name_str = parsed.raw.name().to_string();
    if !from_http && parsed.is_http_only {
        return (false, false);
    }

    let is_secure_origin = is_trustworthy_origin(url);
    // RFC 6265bis: non-secure origins cannot set `Secure` cookies.
    if parsed.is_secure && !is_secure_origin {
        return (false, false);
    }
    // Cookie prefix rules (`__Secure-` and `__Host-`, case-insensitive per RFC 6265bis).
    if has_prefix_ignore_ascii_case(&name_str, "__secure-") && (!is_secure_origin || !parsed.is_secure) {
        return (false, false);
    }
    if has_prefix_ignore_ascii_case(&name_str, "__host-")
        && (!is_secure_origin
            || !parsed.is_secure
            || parsed.explicit_domain.is_some()
            || parsed.explicit_path.as_deref() != Some("/"))
    {
        return (false, false);
    }

    let req_host = url.host_str().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
    if req_host.is_empty() {
        return (false, false);
    }

    // Public Suffix & IP literal domain enforcement (RFC 6265 §5.3 step 5).
    let mut raw_cookie = parsed.raw;
    if let Some(ref dom) = parsed.explicit_domain {
        if is_ip_host(&req_host) || is_ip_host(dom) {
            if !dom.eq_ignore_ascii_case(&req_host) {
                return (false, false);
            }
            // IP addresses only accept host-only cookies; clear Domain attribute.
            raw_cookie.unset_domain();
        } else if is_public_suffix(dom) {
            if !dom.eq_ignore_ascii_case(&req_host) {
                return (false, false);
            }
            raw_cookie.unset_domain();
        }
    }

    let Ok(resolved) = StoredCookie::try_from_raw_cookie(&raw_cookie, url) else {
        return (false, false);
    };
    let domain_cow = resolved.domain.as_cow();
    let domain = domain_cow
        .as_deref()
        .or_else(|| url.host_str())
        .unwrap_or("")
        .to_string();
    let path: String = resolved.path.as_ref().to_string();
    let key = (domain.clone(), path.clone(), name_str.clone());

    // RFC 6265bis §5.4 step 12: non-secure origins cannot shadow an existing Secure cookie
    // whose domain & path overlap the incoming cookie.
    if !is_secure_origin {
        let shadows_secure = state.store.iter_unexpired().any(|old| {
            if !old.secure().unwrap_or(false) || old.name() != name_str {
                return false;
            }
            let domain_overlap = domain_matches_host(&old.domain, &req_host)
                || old
                    .domain
                    .as_cow()
                    .is_some_and(|od| domain_matches_host(&resolved.domain, &od));
            let old_path: &str = &old.path;
            let path_overlap = path_matches_str(old_path, &path) || path_matches_str(&path, old_path);
            domain_overlap && path_overlap
        });
        if shadows_secure {
            return (false, false);
        }
    }

    let mut old_was_persistent = false;
    let mut existing_created_seq = None;
    if let Some(old) = state.store.get(&domain, &path, &name_str) {
        // RFC 6265 §5.3: non-HTTP APIs must not overwrite or delete an HttpOnly cookie.
        if !from_http && old.http_only().unwrap_or(false) {
            return (false, false);
        }
        // RFC 6265bis: non-secure origin must not overwrite an existing Secure cookie.
        if !is_secure_origin && old.secure().unwrap_or(false) {
            return (false, false);
        }
        old_was_persistent = matches!(old.expires, CookieExpiration::AtUtc(_));
        existing_created_seq = state.meta.get(&key).map(|m| m.created_seq);
    } else {
        // Enforce per-site (eTLD+1) cap (180) and global cap (3000) via expired-first
        // LRU eviction. Plain HTTP origins are never permitted to evict `Secure` cookies.
        let target_site = cookie_site_key(&domain);
        let site_count = state
            .store
            .iter_any()
            .filter(|c| c.domain.as_cow().is_some_and(|d| cookie_site_key(&d) == target_site))
            .count();
        if site_count >= MAX_COOKIES_PER_DOMAIN {
            state.prune_expired();
            let site_count2 = state
                .store
                .iter_any()
                .filter(|c| c.domain.as_cow().is_some_and(|d| cookie_site_key(&d) == target_site))
                .count();
            if site_count2 >= MAX_COOKIES_PER_DOMAIN
                && !state.evict_one_for_site(&target_site, is_secure_origin)
            {
                return (false, false);
            }
        }
        if state.store.iter_any().count() >= MAX_TOTAL_COOKIES {
            state.prune_expired();
            if state.store.iter_any().count() >= MAX_TOTAL_COOKIES
                && !state.evict_one_global(is_secure_origin)
            {
                return (false, false);
            }
        }
    }

    if state.store.insert_raw(&raw_cookie, url).is_err() {
        return (false, false);
    }

    let now_seq = state.next_seq();
    if state.store.get(&domain, &path, &name_str).is_some() {
        state.meta.insert(
            key,
            CookieMeta {
                same_site: parsed.same_site,
                created_seq: existing_created_seq.unwrap_or(now_seq),
                last_access_seq: now_seq,
            },
        );
    } else {
        // Cookie expired/removed immediately (e.g. Max-Age=0 or past Expires).
        state.meta.remove(&key);
    }

    let persistent_changed = parsed.is_persistent || old_was_persistent;
    (true, persistent_changed)
}

/// Resiliently load `cookies.json`, falling back to line-by-line JSON recovery if
/// a single line was corrupted so valid logins are never wiped.
fn load_store_resilient(path: &std::path::Path) -> CookieStore {
    let Ok(file) = std::fs::File::open(path) else {
        return CookieStore::default();
    };
    if let Ok(store) = cookie_store::serde::json::load(BufReader::new(file)) {
        return store;
    }
    // Fallback: parse each JSON line individually and keep all valid entries.
    let Ok(file) = std::fs::File::open(path) else {
        return CookieStore::default();
    };
    let mut recovered = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(one) = cookie_store::serde::json::load(trimmed.as_bytes()) {
            for c in one.iter_unexpired() {
                recovered.push(c.clone());
            }
        }
    }
    CookieStore::from_cookies(recovered.into_iter().map(Ok::<_, cookie_store::Error>), false)
        .unwrap_or_default()
}

/// A cookie jar, saved to the profile when persistent cookies change.
pub struct Jar {
    state: Mutex<JarState>,
    path: Option<PathBuf>,
    /// Changed since it was last saved; the saver waits on `changed`.
    dirty: Mutex<bool>,
    changed: Condvar,
    /// Held while the file is written, so that `flush` waits for a save
    /// already under way rather than letting the process end in the middle.
    saving: Mutex<()>,
    /// Monotonic counter incremented on every cookie mutation, so page and HTTP
    /// caches can detect login/logout state transitions immediately.
    generation: AtomicU64,
}

static JAR: OnceLock<Arc<Jar>> = OnceLock::new();

/// The browser's jar, read from the profile on first use.
pub fn jar() -> Arc<Jar> {
    JAR.get_or_init(|| {
        let path = crate::profile::dir().map(|dir| dir.join("cookies.json"));
        let store = path
            .as_deref()
            .map(load_store_resilient)
            .unwrap_or_default();
        let initial_gen = u64::from(store.iter_unexpired().next().is_some());
        let jar = Arc::new(Jar {
            state: Mutex::new(JarState::from_store(store)),
            path,
            dirty: Mutex::new(false),
            changed: Condvar::new(),
            saving: Mutex::new(()),
            generation: AtomicU64::new(initial_gen),
        });
        if jar.path.is_some() {
            let saver = jar.clone();
            let _ = std::thread::Builder::new().name("zipp-cookies".into()).spawn(move || loop {
                {
                    let mut dirty = saver.dirty.lock().unwrap_or_else(|e| e.into_inner());
                    while !*dirty {
                        dirty = saver.changed.wait(dirty).unwrap_or_else(|e| e.into_inner());
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
                saver.flush();
            });
        }
        jar
    })
    .clone()
}

impl Jar {
    fn lock(&self) -> MutexGuard<'_, JarState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mark_changed(&self, persistent_changed: bool) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        if persistent_changed {
            *self.dirty.lock().unwrap_or_else(|e| e.into_inner()) = true;
            self.changed.notify_one();
        }
    }

    /// Monotonic counter incremented on every cookie insert/delete/clear.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Number of unexpired cookies currently held in the jar.
    pub fn count(&self) -> usize {
        self.lock().store.iter_unexpired().count()
    }

    /// Remove every cookie from memory and delete the persisted `cookies.json`.
    pub fn clear_all(&self) -> usize {
        let _saving = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        *self.dirty.lock().unwrap_or_else(|e| e.into_inner()) = false;
        let removed = {
            let mut state = self.lock();
            let count = state.store.iter_any().count();
            state.store.clear();
            state.meta.clear();
            count
        };
        self.generation.fetch_add(1, Ordering::Relaxed);
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
        removed
    }

    /// Save now if persistent cookies changed since the last save.
    fn flush(&self) {
        let _saving = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::take(&mut *self.dirty.lock().unwrap_or_else(|e| e.into_inner())) {
            self.save();
        }
    }

    /// Store all `Set-Cookie` headers from an HTTP response for `url`.
    pub fn set_cookies_from_headers(&self, headers: &HeaderMap, url: &Url) {
        let mut iter = headers.get_all(SET_COOKIE).iter();
        reqwest::cookie::CookieStore::set_cookies(self, &mut iter, url);
    }

    /// Build the `Cookie` request header for `url` enforcing Schemeful `SameSite` rules,
    /// deterministic RFC 6265 §5.4 ordering, and UTF-8 cookie values.
    pub fn cookies_for_context(&self, url: &Url, ctx: CookieRequestContext) -> Option<HeaderValue> {
        let mut state = self.lock();
        let now_seq = state.next_seq();
        let is_secure_req = is_trustworthy_origin(url);
        let req_host = url.host_str().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
        let req_path = url.path();

        struct MatchedCookie {
            name: String,
            value: String,
            path_len: usize,
            created_seq: u64,
            key: (String, String, String),
        }
        let mut matched: Vec<MatchedCookie> = Vec::new();
        for c in state.store.iter_unexpired() {
            if c.secure().unwrap_or(false) && !is_secure_req {
                continue;
            }
            if !domain_matches_host(&c.domain, &req_host) {
                continue;
            }
            let c_path: &str = &c.path;
            if !path_matches_str(c_path, req_path) {
                continue;
            }
            let domain = c.domain.as_cow().map(|d| d.into_owned()).unwrap_or_default();
            let key = (domain, c_path.to_string(), c.name().to_string());
            let (ss, created_seq) = state
                .meta
                .get(&key)
                .map_or((SameSitePolicy::Lax, 0), |m| (m.same_site, m.created_seq));
            if !ctx.allows(ss) {
                continue;
            }
            matched.push(MatchedCookie {
                name: c.name().to_string(),
                value: c.value().to_string(),
                path_len: c_path.len(),
                created_seq,
                key,
            });
        }

        if matched.is_empty() {
            return None;
        }

        // RFC 6265 §5.4 step 2: longer paths first, then earlier creation time first.
        matched.sort_by(|a, b| b.path_len.cmp(&a.path_len).then_with(|| a.created_seq.cmp(&b.created_seq)));

        let mut pairs = Vec::with_capacity(matched.len());
        for m in matched {
            if let Some(meta) = state.meta.get_mut(&m.key) {
                meta.last_access_seq = now_seq;
            }
            let pair = format!("{}={}", m.name, m.value);
            if HeaderValue::from_bytes(pair.as_bytes()).is_ok() {
                pairs.push(pair);
            }
        }
        if pairs.is_empty() {
            None
        } else {
            HeaderValue::from_bytes(pairs.join("; ").as_bytes()).ok()
        }
    }

    /// What `document.cookie` reads on a page at `url`: `name=value; ...`,
    /// omitting `HttpOnly` cookies and ordered per RFC 6265 §5.4.
    pub fn document_cookie(&self, url: &Url) -> String {
        let state = self.lock();
        let is_secure_req = is_trustworthy_origin(url);
        let req_host = url.host_str().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
        let req_path = url.path();

        let mut matched: Vec<(String, String, usize, u64)> = Vec::new();
        for c in state.store.iter_unexpired() {
            if c.http_only().unwrap_or(false) {
                continue;
            }
            if c.secure().unwrap_or(false) && !is_secure_req {
                continue;
            }
            if !domain_matches_host(&c.domain, &req_host) {
                continue;
            }
            let c_path: &str = &c.path;
            if !path_matches_str(c_path, req_path) {
                continue;
            }
            let domain = c.domain.as_cow().map(|d| d.into_owned()).unwrap_or_default();
            let key = (domain, c_path.to_string(), c.name().to_string());
            let created_seq = state.meta.get(&key).map_or(0, |m| m.created_seq);
            matched.push((c.name().to_string(), c.value().to_string(), c_path.len(), created_seq));
        }

        matched.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.3.cmp(&b.3)));
        matched
            .into_iter()
            .map(|(n, v, _, _)| format!("{n}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// `document.cookie = value` on a page at `url`: one cookie and its
    /// attributes. A script cannot set or overwrite an `HttpOnly` cookie.
    pub fn set_document_cookie(&self, url: &Url, value: &str) {
        let mut state = self.lock();
        let (changed, persistent) = validate_and_insert_cookie(&mut state, value, url, false);
        drop(state);
        if changed {
            self.mark_changed(persistent);
        }
    }

    /// Write persistent cookies atomically to the profile; session cookies stay in memory only.
    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let mut out = Vec::new();
        if cookie_store::serde::json::save(&self.lock().store, &mut out).is_ok() {
            let seq = SAVE_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp = path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
            if write_private_file(&tmp, &out).is_ok() {
                if std::fs::rename(&tmp, path).is_err() {
                    // Brief retry for transient Windows AV lock; never delete existing cookies.json first.
                    std::thread::sleep(Duration::from_millis(20));
                    if std::fs::rename(&tmp, path).is_err() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

fn write_private_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_all()
    }
    #[cfg(not(unix))]
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_all()
    }
}

/// Current cookie jar generation counter (0 if jar not yet initialized).
pub fn generation() -> u64 {
    JAR.get().map_or(0, |j| j.generation())
}

/// Remove every cookie in the browser's jar and delete `cookies.json` on disk.
pub fn clear_all() -> usize {
    if let Some(jar) = JAR.get() {
        return jar.clear_all();
    }
    if let Some(path) = crate::profile::dir().map(|d| d.join("cookies.json")) {
        let _ = std::fs::remove_file(path);
    }
    0
}

/// Save the jar before the browser exits: changes from the last half second
/// are otherwise lost with the process.
pub fn flush() {
    if let Some(jar) = JAR.get() {
        jar.flush();
    }
}

/// Number of cookies currently stored in the active cookie jar.
pub fn count() -> usize {
    jar().count()
}

impl reqwest::cookie::CookieStore for Jar {
    fn set_cookies(&self, headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        let mut state = self.lock();
        let mut changed = false;
        let mut persistent = false;
        for header in headers {
            if let Ok(raw_str) = std::str::from_utf8(header.as_bytes()) {
                let (c, p) = validate_and_insert_cookie(&mut state, raw_str, url, true);
                changed |= c;
                persistent |= p;
            }
        }
        drop(state);
        if changed {
            self.mark_changed(persistent);
        }
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        let ctx = match active_document_url() {
            Some(ref doc_url) => CookieRequestContext::Subresource {
                is_same_site: is_same_site(doc_url, url),
            },
            None => CookieRequestContext::SameSiteDefault,
        };
        self.cookies_for_context(url, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::cookie::CookieStore as _;

    fn test_jar(path: Option<PathBuf>) -> Jar {
        let store = path
            .as_deref()
            .map(load_store_resilient)
            .unwrap_or_default();
        Jar {
            state: Mutex::new(JarState::from_store(store)),
            path,
            dirty: Mutex::new(false),
            changed: Condvar::new(),
            saving: Mutex::new(()),
            generation: AtomicU64::new(0),
        }
    }

    #[test]
    fn session_and_persistent_cookies_and_httponly_protection() {
        let path = std::env::temp_dir().join(format!("zipp-cookies-test-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let url = Url::parse("http://127.0.0.1:8080/app/dashboard").unwrap();

        let jar = test_jar(Some(path.clone()));
        let h1 = HeaderValue::from_static("sid=secret123; Path=/; HttpOnly");
        let h2 = HeaderValue::from_static("theme=dark; Path=/; Max-Age=3600");
        jar.set_cookies(&mut [&h1, &h2].into_iter(), &url);

        let req_hdr = jar.cookies(&url).unwrap();
        let req_str = req_hdr.to_str().unwrap();
        assert!(req_str.contains("sid=secret123"), "{req_str}");
        assert!(req_str.contains("theme=dark"), "{req_str}");

        let doc_str = jar.document_cookie(&url);
        assert!(!doc_str.contains("sid="), "{doc_str}");
        assert!(doc_str.contains("theme=dark"), "{doc_str}");

        jar.set_document_cookie(&url, "sid=hijacked; Path=/");
        assert!(jar.cookies(&url).unwrap().to_str().unwrap().contains("sid=secret123"));

        jar.set_document_cookie(&url, "prefs=compact; Path=/");
        assert!(jar.document_cookie(&url).contains("prefs=compact"));
        assert!(jar.cookies(&url).unwrap().to_str().unwrap().contains("prefs=compact"));
        jar.set_document_cookie(&url, "prefs=; Path=/; Max-Age=0");
        assert!(!jar.document_cookie(&url).contains("prefs="));

        jar.flush();
        let jar2 = test_jar(Some(path.clone()));
        let persisted = jar2.cookies(&url).unwrap();
        let persisted_str = persisted.to_str().unwrap();
        assert!(persisted_str.contains("theme=dark"), "{persisted_str}");
        assert!(!persisted_str.contains("sid=secret123"), "session cookie must not persist: {persisted_str}");

        assert!(jar2.clear_all() >= 1);
        assert!(jar2.cookies(&url).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn expires_utc_and_single_digit_day_and_max_age_edge_cases() {
        let url = Url::parse("https://auth.example.com/").unwrap();
        let jar = test_jar(None);

        // Set a persistent session cookie with 1-digit day and UTC timezone.
        let h = HeaderValue::from_static("session=abc; Path=/; Expires=Wed, 9 Jun 2027 10:18:14 UTC");
        jar.set_cookies(&mut [&h].into_iter(), &url);
        assert!(jar.cookies(&url).unwrap().to_str().unwrap().contains("session=abc"));

        // Logout with `Expires=Thu, 01 Jan 1970 00:00:00 UTC` MUST delete the cookie!
        let logout = HeaderValue::from_static("session=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 UTC");
        jar.set_cookies(&mut [&logout].into_iter(), &url);
        assert!(jar.cookies(&url).is_none(), "UTC epoch Expires must delete cookie");

        // Empty `Max-Age=` must be ignored (treated as session cookie, NOT 292B years);
        // `Max-Age=-` (no digits) must also be ignored rather than deleting immediately.
        let h_empty = HeaderValue::from_static("a=1; Path=/; Max-Age=");
        let h_dash = HeaderValue::from_static("b=2; Path=/; Max-Age=-");
        jar.set_cookies(&mut [&h_empty, &h_dash].into_iter(), &url);
        let got = jar.cookies(&url).unwrap().to_str().unwrap().to_string();
        assert!(got.contains("a=1"), "{got}");
        assert!(got.contains("b=2"), "{got}");
    }

    #[test]
    fn public_suffix_blocks_supercookies_and_samesite_enforced() {
        let jar = test_jar(None);
        let evil = Url::parse("https://evil.github.io/").unwrap();
        let victim = Url::parse("https://victim.github.io/").unwrap();

        // Supercookie attempts on public suffixes MUST be rejected.
        let h1 = HeaderValue::from_static("pwn=1; Domain=github.io; Path=/");
        let h2 = HeaderValue::from_static("pwn2=1; Domain=io; Path=/");
        let h3 = HeaderValue::from_static("pwn3=1; Domain=co.uk; Path=/");
        jar.set_cookies(&mut [&h1, &h2, &h3].into_iter(), &evil);
        assert!(jar.cookies(&victim).is_none());

        // SameSite=None without Secure MUST be rejected.
        let bad_none = HeaderValue::from_static("x=1; Path=/; SameSite=None");
        jar.set_cookies(&mut [&bad_none].into_iter(), &victim);
        assert!(jar.cookies(&victim).is_none());

        // Default Lax, Strict, and None;Secure behavior across contexts.
        let c_default = HeaderValue::from_static("def=1; Path=/");
        let c_strict = HeaderValue::from_static("str=2; Path=/; SameSite=Strict");
        let c_none = HeaderValue::from_static("non=3; Path=/; SameSite=None; Secure");
        jar.set_cookies(&mut [&c_default, &c_strict, &c_none].into_iter(), &victim);

        // Same-site subresource gets all three.
        let ss = jar
            .cookies_for_context(&victim, CookieRequestContext::Subresource { is_same_site: true })
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(ss.contains("def=1") && ss.contains("str=2") && ss.contains("non=3"), "{ss}");

        // Cross-site top-level safe GET navigation gets Lax + None, NOT Strict.
        let top_get = jar
            .cookies_for_context(
                &victim,
                CookieRequestContext::TopLevelNavigation {
                    is_safe_method: true,
                    is_same_site: false,
                },
            )
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(top_get.contains("def=1") && !top_get.contains("str=2") && top_get.contains("non=3"), "{top_get}");

        // Cross-site POST or subresource gets ONLY SameSite=None; Secure.
        let cross_sub = jar
            .cookies_for_context(&victim, CookieRequestContext::Subresource { is_same_site: false })
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(!cross_sub.contains("def=1") && !cross_sub.contains("str=2") && cross_sub.contains("non=3"), "{cross_sub}");
    }

    #[test]
    fn localhost_trustworthy_secure_and_non_secure_shadowing_blocked() {
        let jar = test_jar(None);
        let local = Url::parse("http://localhost:3000/login").unwrap();
        let h_host = HeaderValue::from_static("__Host-csrf=tok123; Path=/; Secure; HttpOnly");
        jar.set_cookies(&mut [&h_host].into_iter(), &local);
        assert!(jar.cookies(&local).unwrap().to_str().unwrap().contains("__Host-csrf=tok123"));

        // Non-secure remote HTTP cannot set Secure cookies.
        let plain = Url::parse("http://example.com/").unwrap();
        let bad_sec = HeaderValue::from_static("s=1; Path=/; Secure");
        jar.set_cookies(&mut [&bad_sec].into_iter(), &plain);
        assert!(jar.cookies(&plain).is_none());

        // Non-secure subdomain cannot shadow a Secure parent-domain cookie.
        let https_root = Url::parse("https://example.com/").unwrap();
        let real = HeaderValue::from_static("sid=real; Domain=example.com; Path=/; Secure");
        jar.set_cookies(&mut [&real].into_iter(), &https_root);
        let http_sub = Url::parse("http://sub.example.com/").unwrap();
        let spoof = HeaderValue::from_static("sid=evil; Path=/");
        jar.set_cookies(&mut [&spoof].into_iter(), &http_sub);
        let https_sub = Url::parse("https://sub.example.com/").unwrap();
        let sent = jar.cookies(&https_sub).unwrap().to_str().unwrap().to_string();
        assert_eq!(sent, "sid=real");
    }

    #[test]
    fn utf8_cookie_values_and_deterministic_ordering() {
        let jar = test_jar(None);
        let url = Url::parse("https://example.com/a/b").unwrap();
        let h1 = HeaderValue::from_bytes("first=héllo; Path=/a".as_bytes()).unwrap();
        let h2 = HeaderValue::from_bytes("second=world; Path=/a".as_bytes()).unwrap();
        let h3 = HeaderValue::from_bytes("deep=yes; Path=/a/b".as_bytes()).unwrap();
        jar.set_cookies(&mut [&h1, &h2, &h3].into_iter(), &url);
        let got = std::str::from_utf8(jar.cookies(&url).unwrap().as_bytes()).unwrap().to_string();
        assert_eq!(got, "deep=yes; first=héllo; second=world");
    }

    #[test]
    fn schemeful_same_site_and_sec_fetch_site() {
        let app = Url::parse("https://app.example.co.uk/").unwrap();
        let api = Url::parse("https://api.example.co.uk/v1").unwrap();
        let http_api = Url::parse("http://api.example.co.uk/v1").unwrap();
        let other = Url::parse("https://other.co.uk/").unwrap();
        assert!(is_same_site(&app, &api));
        assert!(!is_same_site(&app, &http_api));
        assert!(!is_same_site(&app, &other));
        assert_eq!(sec_fetch_site(Some(&app), &app), "same-origin");
        assert_eq!(sec_fetch_site(Some(&app), &api), "same-site");
        assert_eq!(sec_fetch_site(Some(&app), &other), "cross-site");
        assert_eq!(sec_fetch_site(None, &app), "none");
    }

    #[test]
    fn etld_plus_one_quota_and_http_cannot_evict_secure_cookies() {
        let jar = test_jar(None);
        let https_root = Url::parse("https://app.example.com/").unwrap();
        for i in 0..MAX_COOKIES_PER_DOMAIN {
            let h = HeaderValue::from_str(&format!("sec{i}=v{i}; Path=/; Secure")).unwrap();
            jar.set_cookies(&mut [&h].into_iter(), &https_root);
        }
        assert_eq!(jar.count(), MAX_COOKIES_PER_DOMAIN);

        // Plain HTTP subdomain on the same eTLD+1 MUST NOT evict any Secure cookie.
        let http_sub = Url::parse("http://evil-sub.example.com/").unwrap();
        let flood = HeaderValue::from_static("flood=1; Path=/");
        jar.set_cookies(&mut [&flood].into_iter(), &http_sub);
        assert_eq!(jar.count(), MAX_COOKIES_PER_DOMAIN);
        let sent = jar
            .cookies_for_context(&https_root, CookieRequestContext::Subresource { is_same_site: true })
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(sent.contains("sec0=v0"), "plain HTTP must not evict oldest Secure cookie");
        assert!(!sent.contains("flood=1"), "plain HTTP cookie should be rejected when site is full of Secure cookies");
    }
}
