use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

pub const SCHEME: &str = "pt-plugin";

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

/// Each plugin's token, made the first time PT gives the window its page URL, for as long as PT runs.
static TOKENS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

/// The URL of a plugin's page entry, such as `pt-plugin://whooper/index.html?pt=<token>`.
pub fn page_url(plugin: &str, entry_file_name: &str) -> String {
    let token = TOKENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(plugin.to_owned())
        .or_insert_with(|| uuid::Uuid::new_v4().simple().to_string())
        .clone();
    format!(
        "{SCHEME}://{plugin}/{}?{TOKEN_PARAMETER}={token}",
        utf8_percent_encode(entry_file_name, SEGMENT)
    )
}

/// Whether `query` holds the token of `plugin`'s page.
pub fn has_token(plugin: &str, query: Option<&str>) -> bool {
    let tokens = TOKENS.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(token) = tokens.get(plugin) else {
        return false;
    };
    query.is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair.split_once('=') == Some((TOKEN_PARAMETER, token.as_str())))
    })
}
