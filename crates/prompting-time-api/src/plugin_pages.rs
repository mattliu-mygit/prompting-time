use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

pub const SCHEME: &str = "pt-plugin";

/// The end of the URL host that names a page the cloud instance serves, such as `whooper.cloud`.
/// A plugin's name has no dot, so no plugin on the Mac has a page at such a host.
pub const CLOUD_HOST_SUFFIX: &str = ".cloud";

/// The code of the error for a page file path that leaves the page's folder.
pub const OUTSIDE_PAGE_FOLDER: &str = "page-file-outside";

/// Characters a file name cannot hold as they are in a URL path segment.
const SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// The query parameter that carries a page's token.
const TOKEN_PARAMETER: &str = "pt";

/// The token of each page's URL host, made the first time PT gives the window the page's URL, for
/// as long as PT runs.
static TOKENS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

/// The URL of a plugin's page entry, such as `pt-plugin://whooper/index.html?pt=<token>`.
pub fn page_url(plugin: &str, entry_file_name: &str) -> String {
    with_token(
        plugin,
        &utf8_percent_encode(entry_file_name, SEGMENT).to_string(),
    )
}

/// The URL the Mac app gives the window for the page at `page_url`, which the cloud instance made
/// for its `plugin`: the same entry at the host `<plugin>.cloud`, with a token the Mac makes. The
/// cloud's own token is dropped, so the window never sees it.
pub fn cloud_page_url(plugin: &str, page_url: &str) -> String {
    let entry = page_url
        .strip_prefix(&format!("{SCHEME}://{plugin}/"))
        .and_then(|rest| rest.split('?').next())
        .unwrap_or_default();
    with_token(&format!("{plugin}{CLOUD_HOST_SUFFIX}"), entry)
}

fn with_token(host: &str, encoded_entry: &str) -> String {
    let token = TOKENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(host.to_owned())
        .or_insert_with(|| uuid::Uuid::new_v4().simple().to_string())
        .clone();
    format!("{SCHEME}://{host}/{encoded_entry}?{TOKEN_PARAMETER}={token}")
}

/// Whether `query` holds the token of the page at `host`.
pub fn has_token(host: &str, query: Option<&str>) -> bool {
    let tokens = TOKENS.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(token) = tokens.get(host) else {
        return false;
    };
    query.is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair.split_once('=') == Some((TOKEN_PARAMETER, token.as_str())))
    })
}

/// The type of a page file by its extension. Module scripts run only with a JavaScript type.
pub fn content_type(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
