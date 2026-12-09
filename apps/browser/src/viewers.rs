//! What a navigation can load besides HTML.
//!
//! Every top-level load used to be decoded as text and handed to the HTML
//! parser, so a PDF, an image or a zip rendered as a screen of mojibake. Here a
//! load is classified by its `Content-Type` (falling back to the file
//! extension and the leading bytes), and anything that is not HTML becomes an
//! ordinary HTML page -- a PDF viewer, an image viewer, a text viewer, or a
//! note that the file was saved to Downloads -- so the toolbar, layout, paint
//! and scrolling treat it like any other page.
//!
//! PDFs are rasterised with hayro (pure Rust), one PNG per page.

use std::path::{Path, PathBuf};

use base64::Engine as _;

/// Pages rendered for one PDF. Past this the viewer says how many it left out
/// rather than building a document of unbounded size.
const MAX_PDF_PAGES: usize = 200;

/// PDF points are 1/72 inch and CSS pixels 1/96: a page is rendered at exactly
/// the size it is shown, so it is sharp at the default zoom.
const PDF_SCALE: f32 = 96.0 / 72.0;

/// What Chrome accepts when it navigates to a page.
const NAVIGATION_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8";

const MAX_DOC_BYTES: usize = 128 * 1024 * 1024;

/// A fetched top-level document and its final resolved URL after redirects.
pub(crate) struct FetchedDocument {
    pub html: String,
    pub final_url: String,
    /// True on HTTP 204 No Content / 205 Reset Content (caller keeps current page).
    pub no_content: bool,
    /// True only when HTTP response headers permit caching in `PAGE_CACHE`
    /// (2xx, no redirect mismatch, no `Set-Cookie`, no `no-store`/`no-cache`/`max-age=0`, safe `Vary`).
    pub cacheable: bool,
}

/// Extract a `charset=...` parameter from an HTTP `Content-Type` header value.
fn extract_content_type_charset(ct: &str) -> Option<&str> {
    for part in ct.split(';').skip(1) {
        let trimmed = part.trim();
        if trimmed
            .as_bytes()
            .get(..8)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"charset="))
        {
            let val = trimmed[8..].trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

/// Prescan the first 1024 ASCII bytes of an HTML document for `<meta charset=...>`
/// or `<meta http-equiv="Content-Type" content="...charset=...">` per WHATWG HTML §13.2.3.2.
fn sniff_html_meta_charset(bytes: &[u8]) -> Option<String> {
    let head_len = bytes.len().min(1024);
    let head = String::from_utf8_lossy(&bytes[..head_len]);
    let lower = head.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<meta") {
        let start = pos + rel;
        let after = lower.as_bytes().get(start + 5).copied();
        if !matches!(after, Some(b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
            pos = start + 5;
            continue;
        }
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag_raw = &head[start..start + end_rel + 1];
        let tag_low = &lower[start..start + end_rel + 1];
        pos = start + end_rel + 1;

        // `<meta charset="...">`
        if let Some(cidx) = tag_low.find("charset") {
            let prev_ok = cidx == 0
                || matches!(
                    tag_low.as_bytes()[cidx - 1],
                    b' ' | b'\t' | b'\n' | b'\r' | b';' | b'"' | b'\''
                );
            if prev_ok {
                let rest = tag_raw[cidx + 7..].trim_start();
                if let Some(after_eq) = rest.strip_prefix('=') {
                    let after_eq = after_eq.trim_start();
                    let label = if let Some(q) = after_eq.strip_prefix('"') {
                        q.split('"').next().unwrap_or("")
                    } else if let Some(q) = after_eq.strip_prefix('\'') {
                        q.split('\'').next().unwrap_or("")
                    } else {
                        after_eq
                            .split(|c: char| c.is_ascii_whitespace() || c == ';' || c == '"' || c == '\'' || c == '>' || c == '/')
                            .next()
                            .unwrap_or("")
                    };
                    let label = label.trim();
                    if !label.is_empty() {
                        return Some(label.to_string());
                    }
                }
            }
        }
    }
    None
}

/// Decode text bytes following WHATWG Encoding sniffing precedence:
/// 1. BOM (`UTF-8`, `UTF-16LE`, `UTF-16BE`)
/// 2. HTTP `Content-Type` `charset=` parameter
/// 3. Optional HTML `<meta charset>` prescan (first 1024 bytes)
/// 4. Fallback UTF-8 (lossy)
///
/// Strips any leading U+FEFF and returns `(decoded_text, canonical_charset_name)`.
pub(crate) fn decode_text_bytes(
    bytes: &[u8],
    content_type: Option<&str>,
    sniff_html_meta: bool,
) -> (String, &'static str) {
    let (enc, slice) = if let Some((bom_enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        (bom_enc, &bytes[bom_len..])
    } else if let Some(label) = content_type.and_then(extract_content_type_charset)
        && let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes())
    {
        (enc, bytes)
    } else if sniff_html_meta
        && let Some(label) = sniff_html_meta_charset(bytes)
        && let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes())
    {
        // WHATWG: UTF-16 labels declared inside ASCII `<meta>` decode as UTF-8.
        let enc = if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
            encoding_rs::UTF_8
        } else {
            enc
        };
        (enc, bytes)
    } else {
        (encoding_rs::UTF_8, bytes)
    };
    let (cow, _) = enc.decode_without_bom_handling(slice);
    let text = cow
        .strip_prefix('\u{FEFF}')
        .map(str::to_string)
        .unwrap_or_else(|| cow.into_owned());
    (text, enc.name())
}

fn is_attachment_disposition(header: &str) -> bool {
    header
        .split(';')
        .next()
        .is_some_and(|tok| tok.trim().eq_ignore_ascii_case("attachment"))
}

/// Optional POST payload for top-level form navigation.
#[derive(Clone, Debug)]
pub(crate) struct FormPostPayload {
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Encode a `zipp_dom` `FormData` list into `(Content-Type, bytes)` for
/// `application/x-www-form-urlencoded`, `multipart/form-data`, or `text/plain`.
/// Buffering the multipart payload lets `307`/`308` redirects replay it cleanly.
pub(crate) fn encode_form_body(
    enctype: &str,
    form_data: &zipp_dom::traits_src::net::FormData,
) -> (String, Vec<u8>) {
    use zipp_dom::traits_src::net::{Entry, EntryValue};

    let lower = enctype.trim().to_ascii_lowercase();
    if lower.starts_with("multipart/form-data") {
        let mut rand_bytes = [0u8; 12];
        let _ = getrandom::fill(&mut rand_bytes);
        let mut boundary = String::from("----ZippFormBoundary");
        for b in rand_bytes {
            boundary.push_str(&format!("{b:02x}"));
        }
        let mut out = Vec::new();
        for Entry { name, value } in &form_data.0 {
            let safe_name = name.replace('"', "%22").replace(['\r', '\n'], "");
            out.extend_from_slice(b"--");
            out.extend_from_slice(boundary.as_bytes());
            out.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
            out.extend_from_slice(safe_name.as_bytes());
            match value {
                EntryValue::String(s) => {
                    out.extend_from_slice(b"\"\r\n\r\n");
                    out.extend_from_slice(s.as_bytes());
                    out.extend_from_slice(b"\r\n");
                }
                EntryValue::File(path) => {
                    let fname = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .replace('"', "%22")
                        .replace(['\r', '\n'], "");
                    let mime = mime_from_extension(path).unwrap_or("application/octet-stream");
                    let bytes = match std::fs::metadata(path) {
                        Ok(meta) if meta.len() <= MAX_DOC_BYTES as u64 => {
                            std::fs::read(path).unwrap_or_default()
                        }
                        _ => Vec::new(),
                    };
                    out.extend_from_slice(b"\"; filename=\"");
                    out.extend_from_slice(fname.as_bytes());
                    out.extend_from_slice(b"\"\r\nContent-Type: ");
                    out.extend_from_slice(mime.as_bytes());
                    out.extend_from_slice(b"\r\n\r\n");
                    out.extend_from_slice(&bytes);
                    out.extend_from_slice(b"\r\n");
                }
                EntryValue::EmptyFile => {
                    out.extend_from_slice(
                        b"\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n",
                    );
                }
            }
        }
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"--\r\n");
        (format!("multipart/form-data; boundary={boundary}"), out)
    } else if lower.starts_with("text/plain") {
        let mut body = String::new();
        for Entry { name, value } in &form_data.0 {
            body.push_str(name);
            body.push('=');
            body.push_str(value.as_ref());
            body.push_str("\r\n");
        }
        ("text/plain;charset=UTF-8".to_string(), body.into_bytes())
    } else {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for Entry { name, value } in &form_data.0 {
            ser.append_pair(name, value.as_ref());
        }
        let body = ser.finish();
        ("application/x-www-form-urlencoded".to_string(), body.into_bytes())
    }
}

/// Preserve the `#fragment` from `original` if `redirected` has no fragment.
fn preserve_fragment(original: &str, mut redirected: String) -> String {
    if !redirected.contains('#')
        && let Some((_, frag)) = original.split_once('#')
        && !frag.is_empty()
    {
        redirected.push('#');
        redirected.push_str(frag);
    }
    redirected
}

fn inject_refresh_meta(html: String, refresh_header: &str) -> String {
    let escaped = refresh_header
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let tag = format!("<meta http-equiv=\"refresh\" content=\"{escaped}\">");
    let lower = html.to_ascii_lowercase();
    let mut search = 0;
    while let Some(rel) = lower[search..].find("<head") {
        let idx = search + rel;
        let next = lower.as_bytes().get(idx + 5).copied();
        if matches!(next, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
            if let Some(gt_rel) = lower[idx..].find('>') {
                let pos = idx + gt_rel + 1;
                return format!("{}{tag}{}", &html[..pos], &html[pos..]);
            }
            break;
        }
        search = idx + 5;
    }
    format!("{tag}{html}")
}

/// Format a `reqwest::Error` together with its full `std::error::Error::source()` chain
/// so connect / TLS / HTTP/2 failures surface their root cause in logs and error pages.
fn format_reqwest_error(err: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        let s = src.to_string();
        if !s.is_empty() && !out.contains(&s) {
            out.push_str(": ");
            out.push_str(&s);
        }
        cur = src.source();
    }
    out
}

/// Load `url` as a top-level GET document: the page's own HTML, or a viewer page
/// for anything else, returning both the HTML and the final post-redirect URL.
pub(crate) fn fetch_document(url: &str, allow_download: bool) -> Result<FetchedDocument, String> {
    fetch_document_with_request(url, None, None, allow_download)
}

fn has_scheme(url: &str, scheme_with_colon: &str) -> bool {
    url.get(..scheme_with_colon.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme_with_colon))
}

fn headers_have_nosniff(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("x-content-type-options") && v.trim().eq_ignore_ascii_case("nosniff")
    })
}

fn headermap_has_nosniff(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get_all("x-content-type-options")
        .iter()
        .any(|v| v.to_str().is_ok_and(|s| s.trim().eq_ignore_ascii_case("nosniff")))
}

/// Classify a fetched `<iframe>` response, returning `(html_to_render, allow_scripts)`.
/// Attachments are rejected; non-HTML responses (`text/plain`, JSON, images, PDFs) are
/// rendered through safe viewer markup with `allow_scripts = false` so scripts never run.
pub(crate) fn classify_iframe_response(
    url: &str,
    bytes: Vec<u8>,
    raw_content_type: Option<&str>,
    nosniff: bool,
    is_attachment: bool,
) -> Result<(String, bool), String> {
    if is_attachment {
        return Err("attachment download blocked in iframe".to_string());
    }
    let mime = raw_content_type
        .map(|ct| ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty());
    let mime_ref = mime.as_deref();
    if mime_ref.is_some_and(is_html_mime)
        || (mime_ref.is_none() && !nosniff && looks_like_html(&bytes))
    {
        let (text, _) = decode_text_bytes(&bytes, raw_content_type, true);
        return Ok((text, true));
    }
    if mime_ref.is_some_and(is_text_mime) {
        let (text, _) = decode_text_bytes(&bytes, raw_content_type, false);
        return Ok((text_viewer_html(url, &text), false));
    }
    if mime_ref == Some("application/pdf") || (!nosniff && bytes.starts_with(b"%PDF-")) {
        return pdf_viewer_html(url, &bytes, None).map(|h| (h, false));
    }
    let sniffed_img = if nosniff { None } else { sniff_image(&bytes) };
    if let Some(image_mime) = sniffed_img.or(mime_ref.filter(|m| m.starts_with("image/"))) {
        return Ok((image_viewer_html(url, &bytes, image_mime), false));
    }
    if mime_ref.is_none() && !nosniff && looks_like_text(&bytes) {
        let (text, _) = decode_text_bytes(&bytes, raw_content_type, false);
        return Ok((text_viewer_html(url, &text), false));
    }
    Err(format!("unsupported iframe content type ({})", mime_ref.unwrap_or("unknown")))
}

/// Load `url` as a top-level document (supporting both GET and HTML form POST,
/// 20-hop manual redirects with per-hop `Set-Cookie` and Schemeful `SameSite`
/// enforcement, `Referer` & `Sec-Fetch-Site` metadata, and HTTP `Refresh`).
pub(crate) fn fetch_document_with_request(
    url: &str,
    post: Option<FormPostPayload>,
    initiator_url: Option<&str>,
    allow_download: bool,
) -> Result<FetchedDocument, String> {
    if has_scheme(url, "data:") {
        let (ct, bytes) = crate::decode_data_url(url)
            .ok_or_else(|| format!("invalid data URL: {url}"))?;
        let mime = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mime = (!mime.is_empty()).then_some(mime);
        let html = classify(
            url,
            bytes,
            mime,
            (!ct.is_empty()).then_some(ct.as_str()),
            None,
            false,
            false,
            allow_download,
        )?;
        return Ok(FetchedDocument {
            html,
            final_url: url.to_string(),
            no_content: false,
            cacheable: false,
        });
    }
    if has_scheme(url, "blob:") {
        let (ct, bytes) = crate::lookup_blob_for_navigation(url, initiator_url)
            .ok_or_else(|| format!("blob URL not found: {url}"))?;
        let mime = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mime = (!mime.is_empty()).then_some(mime);
        let html = classify(
            url,
            bytes,
            mime,
            (!ct.is_empty()).then_some(ct.as_str()),
            None,
            false,
            false,
            allow_download,
        )?;
        return Ok(FetchedDocument {
            html,
            final_url: url.to_string(),
            no_content: false,
            cacheable: false,
        });
    }
    if has_scheme(url, "file:") {
        let path = crate::parse_local_file_url(url)
            .ok_or_else(|| format!("invalid or remote file URL: {url}"))?;
        // An app (`--app`) shows its own files, not the machine's.
        if !crate::within_app_files(&path) {
            return Err(format!("{} is not this app's to read", path.display()));
        }
        let meta = std::fs::metadata(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if meta.len() > MAX_DOC_BYTES as u64 {
            return Err(format!("{} exceeds {} MiB limit", path.display(), MAX_DOC_BYTES / (1024 * 1024)));
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mime = mime_from_extension(&path);
        let html = classify(url, bytes, mime.map(str::to_string), None, None, false, false, allow_download)?;
        return Ok(FetchedDocument {
            html,
            final_url: url.to_string(),
            no_content: false,
            cacheable: false,
        });
    }

    let is_post = post.is_some();
    let wire_initial_url = url.split_once('#').map_or(url, |(base, _)| base);

    let cache = zipp_shell::cache::global();
    let revalidate = if !is_post {
        match cache.lookup("doc", wire_initial_url) {
            zipp_shell::cache::Lookup::Fresh(entry) => {
                let raw_ct = (!entry.content_type.is_empty()).then_some(entry.content_type.as_str());
                let mime = entry
                    .content_type
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let mime = (!mime.is_empty()).then_some(mime);
                let nosniff = headers_have_nosniff(&entry.headers);
                let html = classify(
                    url,
                    entry.body.as_ref().clone(),
                    mime,
                    raw_ct,
                    None,
                    false,
                    nosniff,
                    allow_download,
                )?;
                return Ok(FetchedDocument {
                    html,
                    final_url: url.to_string(),
                    no_content: false,
                    cacheable: true,
                });
            }
            zipp_shell::cache::Lookup::Revalidate(entry) => Some(entry),
            zipp_shell::cache::Lookup::Miss => None,
        }
    } else {
        None
    };

    let ua = crate::active_user_agent();
    let jar = zipp_shell::cookies::jar();
    let initiator_parsed = initiator_url.and_then(|u| url::Url::parse(u).ok());
    let mut cur_url = url::Url::parse(wire_initial_url)
        .map_err(|e| format!("invalid URL {url}: {e}"))?;
    let mut cur_method = if is_post {
        reqwest::Method::POST
    } else {
        reqwest::Method::GET
    };
    let mut cur_post = post;
    let mut cur_fragment: Option<String> = url.split_once('#').map(|(_, f)| f.to_string());
    let cur_referer_src: Option<url::Url> = initiator_parsed.clone();
    // Send `Sec-Fetch-User: ?1` only for user-initiated navigations (address bar
    // or active user gesture), not background prefetches or unprompted redirects.
    let is_user_activated = allow_download && (initiator_parsed.is_none() || crate::user_just_acted());
    let mut origin_header: Option<String> = if is_post {
        Some(
            initiator_parsed
                .as_ref()
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .map(|u| u.origin().ascii_serialization())
                .unwrap_or_else(|| "null".to_string()),
        )
    } else {
        None
    };

    // Monotonic redirect-chain SameSite & Sec-Fetch-Site tracking (RFC 6265bis /
    // Fetch Metadata): once any hop is cross-site or cross-origin, subsequent
    // hops back to the original site/origin stay tainted (`A -> evil -> A` never
    // regains `same-origin`/`same-site`, and address-bar `evil -> bank` transitions
    // from `none` to `cross-site`).
    let mut chain_same_site = match &initiator_parsed {
        Some(init) => zipp_shell::cookies::is_same_site(init, &cur_url),
        None => true,
    };
    let mut chain_same_origin = match &initiator_parsed {
        Some(init) => init.origin() == cur_url.origin(),
        None => true,
    };
    let mut chain_crossed_site = !chain_same_site;
    let mut prev_hop_url: Option<url::Url> = None;

    const MAX_REDIRECTS: usize = 20;
    let mut hops = 0usize;
    let response = loop {
        let is_safe = matches!(
            cur_method,
            reqwest::Method::GET | reqwest::Method::HEAD | reqwest::Method::OPTIONS | reqwest::Method::TRACE
        );
        if let Some(ref prev) = prev_hop_url {
            if !zipp_shell::cookies::is_same_site(prev, &cur_url) {
                chain_same_site = false;
                chain_same_origin = false;
                chain_crossed_site = true;
            } else if prev.origin() != cur_url.origin() {
                chain_same_origin = false;
            }
        }
        if let Some(ref init) = initiator_parsed {
            if !zipp_shell::cookies::is_same_site(init, &cur_url) {
                chain_same_site = false;
                chain_same_origin = false;
                chain_crossed_site = true;
            } else if init.origin() != cur_url.origin() {
                chain_same_origin = false;
            }
        }
        let is_same_site = chain_same_site;
        let sec_site = if initiator_parsed.is_none() && !chain_crossed_site {
            "none"
        } else if !chain_same_site || chain_crossed_site {
            "cross-site"
        } else if chain_same_origin {
            "same-origin"
        } else {
            "same-site"
        };

        let can_retry = cur_method == reqwest::Method::GET && cur_post.is_none();
        let build_req = |client: &reqwest::blocking::Client| {
            let mut req = client
                .request(cur_method.clone(), cur_url.clone())
                .header(reqwest::header::USER_AGENT, ua.as_str())
                .header(reqwest::header::ACCEPT, NAVIGATION_ACCEPT)
                .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
                .header("Sec-Fetch-Dest", "document")
                .header("Sec-Fetch-Mode", "navigate")
                .header("Sec-Fetch-Site", sec_site)
                .header("Upgrade-Insecure-Requests", "1");
            if is_user_activated {
                req = req.header("Sec-Fetch-User", "?1");
            }

            if let Some(ref orig) = origin_header
                && cur_method == reqwest::Method::POST
            {
                req = req.header("Origin", orig.as_str());
            }
            if let Some(ref from) = cur_referer_src
                && let Some(ref_val) = crate::compute_referer(from, &cur_url, false)
            {
                req = req.header("Referer", ref_val);
            }
            if let Some(cookie_hdr) = jar.cookies_for_context(
                &cur_url,
                zipp_shell::cookies::CookieRequestContext::TopLevelNavigation {
                    is_safe_method: is_safe,
                    is_same_site,
                },
            ) {
                req = req.header(reqwest::header::COOKIE, cookie_hdr);
            }
            if let Some(ref payload) = cur_post
                && cur_method == reqwest::Method::POST
            {
                if !payload.content_type.is_empty() {
                    req = req.header(reqwest::header::CONTENT_TYPE, payload.content_type.as_str());
                }
                req = req.body(payload.body.clone());
            }
            if hops == 0
                && cur_method == reqwest::Method::GET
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

        let first_client = crate::raw_http_client_for(&cur_url);
        let resp = match build_req(first_client).send() {
            Ok(r) => r,
            Err(e) if zipp_shell::net::is_http2_error(&e) => {
                crate::blog!("[NET] HTTP/2 protocol error for {cur_url}; retrying over HTTP/1.1");
                zipp_shell::net::mark_http1_fallback(&cur_url);
                build_req(crate::raw_http1_client())
                    .send()
                    .map_err(|e2| format_reqwest_error(&e2))?
            }
            Err(e) if can_retry && (e.is_connect() || e.is_request()) => {
                build_req(crate::raw_http_client_for(&cur_url))
                    .send()
                    .map_err(|e2| format_reqwest_error(&e2))?
            }
            Err(e) => return Err(format_reqwest_error(&e)),
        };
        // Save Set-Cookie on EVERY hop (including 3xx, 304, 4xx, 5xx) per RFC 6265.
        jar.set_cookies_from_headers(resp.headers(), &cur_url);

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc_raw) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
        {
            if hops >= MAX_REDIRECTS {
                return Err(format!("too many redirects (> {MAX_REDIRECTS}) loading {url}"));
            }
            let next_parsed = cur_url
                .join(loc_raw.trim())
                .map_err(|e| format!("invalid redirect Location {loc_raw:?}: {e}"))?;
            if !matches!(next_parsed.scheme(), "http" | "https") {
                return Err(format!("refused redirect to unsupported scheme: {next_parsed}"));
            }
            if let Some(frag) = next_parsed.fragment()
                && !frag.is_empty()
            {
                cur_fragment = Some(frag.to_string());
            }
            let cross_origin_hop = cur_url.origin() != next_parsed.origin();
            if status == 303 || ((status == 301 || status == 302) && cur_method == reqwest::Method::POST) {
                if cur_method != reqwest::Method::HEAD {
                    cur_method = reqwest::Method::GET;
                }
                cur_post = None;
                origin_header = None;
            } else if cross_origin_hop && origin_header.is_some() {
                origin_header = Some("null".to_string());
            }
            prev_hop_url = Some(cur_url);
            // Keep `cur_referer_src` pinned to the original navigation initiator across
            // redirects per Fetch Standard §4.4 (never leak intermediate redirect URLs).
            cur_url = next_parsed;
            cur_url.set_fragment(None);
            hops += 1;
            continue;
        }
        break resp;
    };

    let mut final_url = cur_url.as_str().to_string();
    if let Some(frag) = cur_fragment
        && !frag.is_empty()
    {
        final_url.push('#');
        final_url.push_str(&frag);
    } else {
        final_url = preserve_fragment(url, final_url);
    }
    let status = response.status().as_u16();
    if status == 204 || status == 205 {
        return Ok(FetchedDocument {
            html: String::new(),
            final_url,
            no_content: true,
            cacheable: false,
        });
    }
    if status == 304
        && hops == 0
        && let Some(prev) = revalidate
    {
        let cacheable = zipp_shell::cache::is_doc_page_cacheable(response.headers());
        let refreshed = cache.revalidate_304("doc", wire_initial_url, prev, response.headers());
        let raw_ct = (!refreshed.content_type.is_empty()).then_some(refreshed.content_type.as_str());
        let mime = refreshed
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mime = (!mime.is_empty()).then_some(mime);
        let nosniff = headers_have_nosniff(&refreshed.headers) || headermap_has_nosniff(response.headers());
        let html = classify(
            &final_url,
            refreshed.body.as_ref().clone(),
            mime,
            raw_ct,
            None,
            false,
            nosniff,
            allow_download,
        )?;
        return Ok(FetchedDocument {
            html,
            final_url,
            no_content: false,
            cacheable,
        });
    }

    let resp_headers = response.headers().clone();
    let header = |name: reqwest::header::HeaderName| {
        resp_headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
    };
    let raw_ct = header(reqwest::header::CONTENT_TYPE);
    let mime = raw_ct
        .as_deref()
        .map(|ct| ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty());
    let disposition_hdr = header(reqwest::header::CONTENT_DISPOSITION);
    let is_attachment = disposition_hdr
        .as_deref()
        .is_some_and(is_attachment_disposition);
    let disposition_name = disposition_hdr.as_deref().and_then(disposition_filename);
    let refresh_hdr = resp_headers
        .get("refresh")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let bytes = crate::read_response_capped(response, MAX_DOC_BYTES, &final_url)?;
    let page_cacheable = !is_post
        && hops == 0
        && !is_attachment
        && status == 200
        && zipp_shell::cache::is_doc_page_cacheable(&resp_headers);
    if !is_post && hops == 0 && !is_attachment {
        cache.store("doc", wire_initial_url, status, &resp_headers, bytes.clone());
    } else if is_post {
        cache.invalidate_url(wire_initial_url);
        cache.invalidate_url(cur_url.as_str());
    }
    if !is_attachment && mime.as_deref().is_some_and(|m| is_html_mime(m) || is_text_mime(m)) {
        let is_html = mime.as_deref().is_some_and(is_html_mime);
        let (text, _charset) = decode_text_bytes(&bytes, raw_ct.as_deref(), is_html);
        let mut html = if is_html {
            text
        } else {
            text_viewer_html(&final_url, &text)
        };
        if let Some(ref rh) = refresh_hdr
            && is_html
        {
            html = inject_refresh_meta(html, rh);
        }
        return Ok(FetchedDocument {
            html,
            final_url,
            no_content: false,
            cacheable: page_cacheable && is_html,
        });
    }
    let nosniff = headermap_has_nosniff(&resp_headers);
    let mut html = classify(
        &final_url,
        bytes,
        mime,
        raw_ct.as_deref(),
        disposition_name,
        is_attachment,
        nosniff,
        allow_download,
    )?;
    if let Some(ref rh) = refresh_hdr
        && !is_attachment
    {
        html = inject_refresh_meta(html, rh);
    }
    Ok(FetchedDocument {
        html,
        final_url,
        no_content: false,
        cacheable: page_cacheable,
    })
}

/// Decide what non-HTML-by-header content is, from its type and bytes.
#[allow(clippy::too_many_arguments)]
fn classify(
    url: &str,
    bytes: Vec<u8>,
    mime: Option<String>,
    raw_content_type: Option<&str>,
    filename: Option<String>,
    force_attachment: bool,
    nosniff: bool,
    allow_download: bool,
) -> Result<String, String> {
    if force_attachment {
        if !allow_download {
            return Err("attachment download disallowed".to_string());
        }
        let name = filename.unwrap_or_else(|| filename_from_url(url));
        let saved = save_to_downloads(&name, &bytes)?;
        crate::blog!("[DOWNLOAD] {url} -> {}", saved.display());
        return Ok(download_page_html(url, &saved, bytes.len()));
    }
    let mime = mime.as_deref();
    // Respect explicit HTML and text MIME types BEFORE magic-byte sniffing so
    // `text/plain` responses starting with `%PDF-` or image headers (including
    // cached / 304 responses) are never elevated into PDF/image viewers.
    if mime.is_some_and(is_html_mime) {
        let (text, _) = decode_text_bytes(&bytes, raw_content_type, true);
        return Ok(text);
    }
    if mime.is_some_and(is_text_mime) {
        let (text, _) = decode_text_bytes(&bytes, raw_content_type, false);
        return Ok(text_viewer_html(url, &text));
    }
    if mime == Some("application/pdf") || (!nosniff && bytes.starts_with(b"%PDF-")) {
        return pdf_viewer_html(url, &bytes, None);
    }
    let sniffed_img = if nosniff { None } else { sniff_image(&bytes) };
    if let Some(image_mime) = sniffed_img.or(mime.filter(|m| m.starts_with("image/"))) {
        return Ok(image_viewer_html(url, &bytes, image_mime));
    }
    if mime.is_none() && !nosniff && looks_like_html(&bytes) {
        let (text, _) = decode_text_bytes(&bytes, raw_content_type, true);
        return Ok(text);
    }
    if mime.is_none() && !nosniff && looks_like_text(&bytes) {
        let (text, _) = decode_text_bytes(&bytes, raw_content_type, false);
        return Ok(text_viewer_html(url, &text));
    }
    if !allow_download {
        return Err(format!("not a page ({})", mime.unwrap_or("unknown type")));
    }
    let name = filename.unwrap_or_else(|| filename_from_url(url));
    let saved = save_to_downloads(&name, &bytes)?;
    crate::blog!("[DOWNLOAD] {url} -> {}", saved.display());
    Ok(download_page_html(url, &saved, bytes.len()))
}

/// `zipp-save:` -- the PDF viewer's Save button. Fetches the file again,
/// validates it as a PDF, writes it to Downloads, and returns the viewer with a note.
pub(crate) fn save_pdf(url: &str) -> Result<String, String> {
    let bytes = if has_scheme(url, "file:") {
        let path = crate::parse_local_file_url(url)
            .ok_or_else(|| format!("invalid or remote file URL: {url}"))?;
        if !crate::within_app_files(&path) {
            return Err(format!("{} is not this app's to read", path.display()));
        }
        let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
        if meta.len() > MAX_DOC_BYTES as u64 {
            return Err(format!("{} exceeds {} MiB limit", path.display(), MAX_DOC_BYTES / (1024 * 1024)));
        }
        std::fs::read(&path).map_err(|e| e.to_string())?
    } else if has_scheme(url, "http://") || has_scheme(url, "https://") {
        let ua = crate::active_user_agent();
        let response = crate::http_client()
            .get(url)
            .header(reqwest::header::USER_AGENT, ua.as_str())
            .send()
            .map_err(|e| e.to_string())?;
        crate::read_response_capped(response, MAX_DOC_BYTES, url)?
    } else {
        return Err(format!("unsupported save scheme: {url}"));
    };
    // Validate as a readable PDF before writing anything to Downloads.
    hayro::hayro_syntax::Pdf::new(bytes.clone())
        .map_err(|e| format!("not a readable PDF: {e:?}"))?;
    let saved = save_to_downloads(&filename_from_url(url), &bytes)?;
    crate::blog!("[DOWNLOAD] {url} -> {}", saved.display());
    pdf_viewer_html(url, &bytes, Some(&format!("Saved to {}", saved.display())))
}

// ---------------------------------------------------------------------------
// Viewers
// ---------------------------------------------------------------------------

fn pdf_viewer_html(url: &str, bytes: &[u8], notice: Option<&str>) -> Result<String, String> {
    use hayro::hayro_interpret::InterpreterSettings;
    use hayro::hayro_syntax::Pdf;
    use hayro::vello_cpu::color::palette::css::WHITE;
    use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

    let pdf = Pdf::new(bytes.to_vec()).map_err(|e| format!("not a readable PDF: {e:?}"))?;
    let pages = pdf.pages();
    let total = pages.len();
    let cache = RenderCache::new();
    let interpreter = InterpreterSettings::default();
    let pixmap_settings = PixmapSettings { x_scale: PDF_SCALE, y_scale: PDF_SCALE, bg_color: WHITE };

    let mut body = String::new();
    for (index, page) in pages.iter().take(MAX_PDF_PAGES).enumerate() {
        let pixmap = render(page, &cache, &interpreter, &RenderSettings::default(), &pixmap_settings);
        let (width, height) = (pixmap.width(), pixmap.height());
        let png = pixmap.into_png().map_err(|e| format!("page {}: {e:?}", index + 1))?;
        body.push_str(&format!(
            r#"<img class="pdf-page" alt="Page {n}" width="{width}" height="{height}" src="data:image/png;base64,{data}">"#,
            n = index + 1,
            data = base64::engine::general_purpose::STANDARD.encode(png),
        ));
    }
    if total > MAX_PDF_PAGES {
        body.push_str(&format!(
            r#"<p class="pdf-more">Showing the first {MAX_PDF_PAGES} of {total} pages.</p>"#
        ));
    }

    let name = escape(&filename_from_url(url));
    let count = if total == 1 { "1 page".to_string() } else { format!("{total} pages") };
    let notice = notice
        .map(|n| format!(r#"<div class="pdf-notice">{}</div>"#, escape(n)))
        .unwrap_or_default();
    let save_href = format!(
        "zipp-save:?__zipp_chrome={}&url={}",
        crate::chrome_token(),
        urlencoding::encode(url)
    );
    Ok(format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>{name}</title><style>
html,body{{margin:0;background:#525659}}
.pdf-bar{{display:flex;align-items:center;gap:16px;height:44px;padding:0 16px;background:#323639;color:#f1f3f4;font:14px Arial,sans-serif}}
.pdf-name{{flex:1;min-width:0;overflow:hidden;white-space:nowrap}}
.pdf-count{{color:#bdc1c6;white-space:nowrap}}
.pdf-save{{color:#f1f3f4;text-decoration:none;border:1px solid #6f7378;border-radius:4px;padding:5px 14px}}
.pdf-notice{{background:#264d37;color:#d6f5df;font:13px Arial,sans-serif;padding:9px 16px}}
.pdf-pages{{padding:16px 0 8px}}
.pdf-page{{display:block;margin:0 auto 16px;max-width:calc(100% - 32px);height:auto;background:#fff;box-shadow:0 2px 6px rgba(0,0,0,.45)}}
.pdf-more{{color:#e8eaed;font:14px Arial,sans-serif;text-align:center;margin:8px 0 24px}}
</style></head><body><div class="pdf-bar"><span class="pdf-name">{name}</span><span class="pdf-count">{count}</span><a class="pdf-save" href="{href}">Save</a></div>{notice}<div class="pdf-pages">{body}</div></body></html>"#,
        href = escape(&save_href),
    ))
}

fn safe_image_mime(mime: &str) -> &str {
    let valid = mime.starts_with("image/")
        && mime.len() <= 64
        && mime
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'+' | b'-' | b'.'));
    if valid { mime } else { "image/png" }
}

fn image_viewer_html(url: &str, bytes: &[u8], mime: &str) -> String {
    let name = escape(&filename_from_url(url));
    let safe_mime = safe_image_mime(mime);
    // A data URI rather than the URL: the bytes are already here, and a URL that
    // needed cookies or a one-time token would not load a second time.
    let src = format!(
        "data:{safe_mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>{name}</title><style>
html,body{{margin:0;background:#0e0e0e}}
img{{display:block;margin:0 auto;max-width:100%;height:auto}}
</style></head><body><img alt="{name}" src="{src}"></body></html>"#
    )
}

fn text_viewer_html(url: &str, text: &str) -> String {
    let name = escape(&filename_from_url(url));
    format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>{name}</title><style>
html,body{{margin:0;background:#fff}}
pre{{margin:0;padding:12px 16px;white-space:pre-wrap;overflow-wrap:break-word;font:13px/1.5 Consolas,"Courier New",monospace;color:#202124}}
</style></head><body><pre>{}</pre></body></html>"#,
        escape(text)
    )
}

fn download_page_html(url: &str, saved: &Path, size: usize) -> String {
    let name = escape(&saved.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Downloaded {name}</title><style>
html,body{{margin:0;background:#f8f9fa;font:15px Arial,sans-serif;color:#202124}}
.dl{{max-width:640px;margin:64px auto;padding:28px 32px;background:#fff;border:1px solid #dadce0;border-radius:12px}}
h1{{font-size:22px;font-weight:600;margin:0 0 6px}}
p{{margin:10px 0;line-height:1.5;overflow-wrap:anywhere}}
.k{{color:#5f6368;font-size:13px}}
</style></head><body><div class="dl"><h1>Downloaded {name}</h1>
<p class="k">{size} from</p><p>{src}</p><p class="k">Saved to</p><p>{path}</p></div></body></html>"#,
        size = human_size(size),
        src = escape(url),
        path = escape(&saved.display().to_string()),
    )
}

// ---------------------------------------------------------------------------
// Classification helpers
// ---------------------------------------------------------------------------

fn is_html_mime(mime: &str) -> bool {
    matches!(mime, "text/html" | "application/xhtml+xml")
}

fn is_text_mime(mime: &str) -> bool {
    // `image/svg+xml` is XML, but it is an image: show it, not its source.
    !is_html_mime(mime)
        && !mime.starts_with("image/")
        && (mime.starts_with("text/")
            || matches!(
                mime,
                "application/json" | "application/xml" | "application/javascript" | "application/x-javascript"
            )
            || mime.ends_with("+json")
            || mime.ends_with("+xml"))
}

fn mime_from_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "html" | "htm" | "xhtml" => "text/html",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "txt" | "md" | "log" | "csv" | "rs" | "toml" | "ini" | "cfg" => "text/plain",
        "json" => "application/json",
        "xml" => "application/xml",
        "js" | "mjs" => "application/javascript",
        "css" => "text/css",
        _ => return None,
    })
}

fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") && bytes.len() > 26 {
        Some("image/bmp")
    } else {
        None
    }
}

fn looks_like_text(bytes: &[u8]) -> bool {
    // Recognize UTF-16LE / UTF-16BE BOM text documents (otherwise NUL bytes would reject them).
    if bytes.starts_with(b"\xFF\xFE") || bytes.starts_with(b"\xFE\xFF") {
        return true;
    }
    let head = &bytes[..bytes.len().min(4096)];
    !head.contains(&0) && std::str::from_utf8(head).is_ok_or_truncated()
}

fn looks_like_html(bytes: &[u8]) -> bool {
    if !looks_like_text(bytes) {
        return false;
    }
    let (decoded, _) = decode_text_bytes(&bytes[..bytes.len().min(2048)], None, true);
    let head = decoded.to_ascii_lowercase();
    let head = head.trim_start();
    head.starts_with("<!doctype html") || head.starts_with("<html") || head.contains("<head") || head.contains("<body")
}

/// A UTF-8 check that tolerates a multi-byte character cut off by the 4KB head.
trait Utf8Head {
    fn is_ok_or_truncated(&self) -> bool;
}
impl Utf8Head for Result<&str, std::str::Utf8Error> {
    fn is_ok_or_truncated(&self) -> bool {
        match self {
            Ok(_) => true,
            Err(e) => e.error_len().is_none(),
        }
    }
}

/// `filename="a.pdf"` or `filename*=UTF-8''a%20b.pdf` from a Content-Disposition.
fn disposition_filename(disposition: &str) -> Option<String> {
    for part in disposition.split(';').map(str::trim) {
        if let Some(value) = part.strip_prefix("filename*=") {
            let encoded = value.rsplit("''").next().unwrap_or(value);
            if let Ok(decoded) = urlencoding::decode(encoded.trim_matches('"')) {
                return Some(decoded.into_owned()).filter(|n| !n.is_empty());
            }
        }
    }
    disposition
        .split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("filename="))
        .map(|v| v.trim_matches('"').to_string())
        .filter(|n| !n.is_empty())
}

fn filename_from_url(url: &str) -> String {
    let path = url::Url::parse(url).map(|u| u.path().to_string()).unwrap_or_else(|_| url.to_string());
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let decoded = urlencoding::decode(last).map(|c| c.into_owned()).unwrap_or_else(|_| last.to_string());
    if decoded.is_empty() { "download".to_string() } else { decoded }
}

/// Decode raster or SVG image bytes into straight-alpha RGBA8 `(width, height, rgba)`.
pub(crate) fn decode_image_rgba(raw: &[u8], url: &str) -> Result<(u32, u32, Vec<u8>), String> {
    if let Ok(img) = image::load_from_memory(raw) {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        return Ok((w, h, rgba.into_raw()));
    }
    #[cfg(feature = "svg")]
    if let Some(pixmap) = zipp_renderer::rasterize_svg(raw) {
        let (w, h) = (pixmap.width(), pixmap.height());
        let src = pixmap.data();
        let mut out = vec![0u8; src.len()];
        for (o, s) in out.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            match s[3] {
                0 => {}
                255 => o.copy_from_slice(s),
                a => {
                    let a32 = u32::from(a);
                    o[0] = ((u32::from(s[0]) * 255 + a32 / 2) / a32).min(255) as u8;
                    o[1] = ((u32::from(s[1]) * 255 + a32 / 2) / a32).min(255) as u8;
                    o[2] = ((u32::from(s[2]) * 255 + a32 / 2) / a32).min(255) as u8;
                    o[3] = a;
                }
            }
        }
        return Ok((w, h, out));
    }
    Err(format!("image {url}: unsupported or corrupt image format"))
}

/// `__zippHostCall("image_info", url)`: an image's size, for `naturalWidth`.
pub(crate) fn image_info(url: &str) -> Result<String, String> {
    let (status, raw) = crate::fetch_bytes_for_page(url)?;
    if !(200..300).contains(&status) {
        return Ok("{\"width\":0,\"height\":0}".into());
    }
    let size = image::ImageReader::new(std::io::Cursor::new(&raw))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .or_else(|| {
            #[cfg(feature = "svg")]
            {
                zipp_renderer::svg_size(&raw)
            }
            #[cfg(not(feature = "svg"))]
            {
                None
            }
        })
        .unwrap_or((0, 0));
    Ok(format!("{{\"width\":{},\"height\":{}}}", size.0, size.1))
}

// ---------------------------------------------------------------------------
// Downloads
// ---------------------------------------------------------------------------

fn downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join("Downloads"))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

/// Write `bytes` to Downloads under a safe form of `name`, atomically never overwriting:
/// `a.pdf`, then `a (1).pdf`, `a (2).pdf`, ...
fn save_to_downloads(name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write as _;
    let dir = downloads_dir();
    let safe = sanitize_filename(name);
    let (stem, ext) = match safe.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (safe.clone(), String::new()),
    };
    for n in 0u32..10_000 {
        let candidate = if n == 0 {
            dir.join(&safe)
        } else {
            dir.join(format!("{stem} ({n}){ext}"))
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes) {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(format!("cannot save {}: {e}", candidate.display()));
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot save {}: {e}", candidate.display())),
        }
    }
    Err(format!("cannot save {safe}: too many existing files in {}", dir.display()))
}

fn is_windows_reserved_device(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(200)
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        return "download".to_string();
    }
    let stem = cleaned.split('.').next().unwrap_or("");
    if is_windows_reserved_device(stem) {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

fn human_size(bytes: usize) -> String {
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} bytes")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_type_and_content() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(sniff_image(b"%PDF-1.4"), None);
        assert!(is_text_mime("application/json") && is_text_mime("text/plain"));
        assert!(!is_text_mime("text/html") && is_html_mime("text/html"));
        assert!(is_text_mime("application/ld+json") && !is_text_mime("image/svg+xml"));
        assert!(looks_like_html(b"\xef\xbb\xbf<!DOCTYPE html><html>"));
        assert!(!looks_like_html(b"just some notes"));
        assert!(looks_like_text(b"plain text") && !looks_like_text(b"PK\x03\x04\x00\x00"));
    }

    #[test]
    fn filenames() {
        assert_eq!(filename_from_url("https://x.com/a/Lance%20CV.pdf?v=2"), "Lance CV.pdf");
        assert_eq!(filename_from_url("https://x.com/"), "download");
        assert_eq!(disposition_filename(r#"attachment; filename="r.pdf""#).as_deref(), Some("r.pdf"));
        assert_eq!(disposition_filename("attachment; filename*=UTF-8''a%20b.zip").as_deref(), Some("a b.zip"));
        assert_eq!(sanitize_filename(r#"..\evil/name?.zip"#), "_evil_name_.zip");
        assert_eq!(sanitize_filename("   "), "download");
    }

    #[test]
    fn preserves_fragment_across_redirects() {
        assert_eq!(
            preserve_fragment("https://lance.name/#work", "https://www.lance.name/".into()),
            "https://www.lance.name/#work"
        );
        assert_eq!(
            preserve_fragment("https://lance.name/#work", "https://www.lance.name/#about".into()),
            "https://www.lance.name/#about"
        );
        assert_eq!(
            preserve_fragment("https://lance.name/", "https://www.lance.name/".into()),
            "https://www.lance.name/"
        );
    }

    #[test]
    fn round3_charset_decoding_and_utf16_sniffing() {
        // Windows-1252 via Content-Type header (0xE9 = 'é', 0x80 = '€')
        let (s, enc) = decode_text_bytes(b"Caf\xe9 \x8010", Some("text/html; charset=windows-1252"), true);
        assert_eq!(s, "Café €10");
        assert_eq!(enc, "windows-1252");

        // Windows-1252 via HTML <meta charset> prescan
        let (s2, enc2) = decode_text_bytes(
            b"<head><meta charset=\"windows-1252\"></head><body>na\xefve</body>",
            Some("text/html"),
            true,
        );
        assert!(s2.contains("naïve"), "got: {s2}");
        assert_eq!(enc2, "windows-1252");

        // Shift_JIS via <meta http-equiv="Content-Type">
        let mut sjis = b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=Shift_JIS\"><p>".to_vec();
        sjis.extend_from_slice(&[0x93, 0xFA, 0x96, 0x7B]); // 日本
        let (s3, enc3) = decode_text_bytes(&sjis, Some("text/html"), true);
        assert!(s3.contains("日本"), "got: {s3}");
        assert_eq!(enc3, "Shift_JIS");

        // UTF-16LE BOM detection & HTML sniffing
        let mut utf16 = vec![0xFF, 0xFE];
        for cu in "<!DOCTYPE html><html><body>Hi</body></html>".encode_utf16() {
            utf16.extend_from_slice(&cu.to_le_bytes());
        }
        assert!(looks_like_text(&utf16));
        assert!(looks_like_html(&utf16));
        let (s4, enc4) = decode_text_bytes(&utf16, None, true);
        assert!(s4.starts_with("<!DOCTYPE html>"), "got: {s4}");
        assert_eq!(enc4, "UTF-16LE");

        // UTF-8 BOM stripped cleanly
        let (s5, _) = decode_text_bytes(b"\xEF\xBB\xBFhello", Some("text/plain"), false);
        assert_eq!(s5, "hello");
    }
}
