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

/// Load `url` as a top-level document: the page's own HTML, or a viewer page
/// for anything else, returning both the HTML and the final post-redirect URL.
///
/// With `allow_download` false (prerendering), content that would be saved to
/// disk is an error instead -- a background prefetch must never write files.
pub(crate) fn fetch_document(url: &str, allow_download: bool) -> Result<FetchedDocument, String> {
    if url.starts_with("file:") {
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
        let html = classify(url, bytes, mime.map(str::to_string), None, allow_download)?;
        return Ok(FetchedDocument {
            html,
            final_url: url.to_string(),
        });
    }

    // Asked for as a browser navigates, not as a script fetches: a server may
    // answer the two differently. softn.com sends an app's page
    // (`/play/<name>`) only to a request that accepts HTML, and the rest of
    // its site's "there is no page here" to anything else -- which is what
    // every app opened in this browser showed.
    let cache = zipp_shell::cache::global();
    let revalidate = match cache.lookup("doc", url) {
        zipp_shell::cache::Lookup::Fresh(entry) => {
            let mime = entry
                .content_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let mime = (!mime.is_empty()).then_some(mime);
            let html = classify(url, entry.body.as_ref().clone(), mime, None, allow_download)?;
            return Ok(FetchedDocument {
                html,
                final_url: url.to_string(),
            });
        }
        zipp_shell::cache::Lookup::Revalidate(entry) => Some(entry),
        zipp_shell::cache::Lookup::Miss => None,
    };

    let ua = crate::active_user_agent();
    let mut req = crate::http_client()
        .get(url)
        .header(reqwest::header::USER_AGENT, ua.as_str())
        .header(reqwest::header::ACCEPT, NAVIGATION_ACCEPT)
        .header("Sec-Fetch-Dest", "document")
        .header("Sec-Fetch-Mode", "navigate")
        .header("Sec-Fetch-Site", "none")
        .header("Sec-Fetch-User", "?1")
        .header("Upgrade-Insecure-Requests", "1");
    if let Some(ref prev) = revalidate {
        if let Some(ref etag) = prev.etag {
            req = req.header(reqwest::header::IF_NONE_MATCH, etag.as_str());
        }
        if let Some(ref lm) = prev.last_modified {
            req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
        }
    }
    let response = req.send().map_err(|e| e.to_string())?;
    let final_url = preserve_fragment(url, response.url().as_str().to_string());
    let status = response.status().as_u16();
    if status == 304
        && let Some(prev) = revalidate
    {
        let refreshed = cache.revalidate_304("doc", url, prev, response.headers());
        let mime = refreshed
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mime = (!mime.is_empty()).then_some(mime);
        let html = classify(&final_url, refreshed.body.as_ref().clone(), mime, None, allow_download)?;
        return Ok(FetchedDocument { html, final_url });
    }

    let resp_headers = response.headers().clone();
    let header = |name: reqwest::header::HeaderName| {
        resp_headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
    };
    let mime = header(reqwest::header::CONTENT_TYPE)
        .map(|ct| ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty());
    let disposition_name = header(reqwest::header::CONTENT_DISPOSITION).and_then(|d| disposition_filename(&d));

    let bytes = crate::read_response_capped(response, MAX_DOC_BYTES, &final_url)?;
    if final_url == url {
        cache.store("doc", url, status, &resp_headers, bytes.clone());
    }
    if mime.as_deref().is_some_and(|m| is_html_mime(m) || is_text_mime(m)) {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let html = if mime.as_deref().is_some_and(is_html_mime) {
            text
        } else {
            text_viewer_html(&final_url, &text)
        };
        return Ok(FetchedDocument { html, final_url });
    }
    let html = classify(&final_url, bytes, mime, disposition_name, allow_download)?;
    Ok(FetchedDocument { html, final_url })
}

/// Decide what non-HTML-by-header content is, from its type and bytes.
fn classify(
    url: &str,
    bytes: Vec<u8>,
    mime: Option<String>,
    filename: Option<String>,
    allow_download: bool,
) -> Result<String, String> {
    let mime = mime.as_deref();
    if mime == Some("application/pdf") || bytes.starts_with(b"%PDF-") {
        return pdf_viewer_html(url, &bytes, None);
    }
    if let Some(image_mime) = sniff_image(&bytes).or(mime.filter(|m| m.starts_with("image/"))) {
        return Ok(image_viewer_html(url, &bytes, image_mime));
    }
    if mime.is_some_and(is_html_mime) || (mime.is_none() && looks_like_html(&bytes)) {
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    if mime.is_some_and(is_text_mime) || (mime.is_none() && looks_like_text(&bytes)) {
        return Ok(text_viewer_html(url, &String::from_utf8_lossy(&bytes)));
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
    let bytes = if url.starts_with("file:") {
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
    } else if url.starts_with("http://") || url.starts_with("https://") {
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
    let head = &bytes[..bytes.len().min(4096)];
    !head.contains(&0) && std::str::from_utf8(head).is_ok_or_truncated()
}

fn looks_like_html(bytes: &[u8]) -> bool {
    if !looks_like_text(bytes) {
        return false;
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
    let head = head.trim_start_matches('\u{feff}').trim_start();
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
}
