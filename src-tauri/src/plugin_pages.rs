//! The pt-plugin:// scheme, which serves each plugin's page to the sandboxed frame the window shows
//! it in: `pt-plugin://<plugin>/<path in the page's folder>`, such as
//! `pt-plugin://whooper/index.html?pt=<token>` for Whooper's `page/dist/index.html`.
//!
//! A frame can navigate itself anywhere its window's policy allows, which is any `pt-plugin:` URL,
//! and the window takes whatever then runs in a plugin's frame for that plugin's page. So each
//! plugin's HTML documents are served only with a token this process makes for that plugin and
//! puts only in the page URL it gives the window: a page can reload itself, but cannot load another
//! plugin's page, whose token it never sees. The page's other files, such as its scripts, need no
//! token; another page could load them, but only as its own code. An SVG image, which a frame can
//! also open as a document, runs no script.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use prompting_time_core::plugins::{PageFileError, PluginHost};
use tauri::http::{Method, Request, Response, StatusCode, header};

pub const SCHEME: &str = "pt-plugin";

/// What a plugin's page may load: its own files, styles it sets inline, and images and fonts as
/// data URLs. It may fetch nothing, so the page reaches no network, and submits no forms. The frame's
/// sandbox (scripts only) already keeps it from Prompting Time's window and from Tauri.
pub const PAGE_CSP: &str = "default-src 'none'; script-src pt-plugin:; style-src pt-plugin: 'unsafe-inline'; img-src pt-plugin: data:; font-src pt-plugin: data:; connect-src 'none'; form-action 'none'; base-uri 'none'";

/// What an SVG file may load. A frame can open an SVG image as a document, where it could run
/// script as an HTML document does, so it runs none and loads only inline styles and data URLs.
const SVG_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:";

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
fn has_token(plugin: &str, query: Option<&str>) -> bool {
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

/// Answers one request from a plugin's page. Each answer allows the origin "null", the origin of a
/// sandboxed frame, since the page's module scripts and fonts load as cross-origin requests.
pub fn respond(plugins: Option<&PluginHost>, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != Method::GET {
        return failure(
            StatusCode::METHOD_NOT_ALLOWED,
            "Plugin pages are read with GET.",
        );
    }
    let (Some(plugins), Some(plugin)) = (plugins, request.uri().host()) else {
        return failure(StatusCode::NOT_FOUND, "No such plugin page.");
    };
    let Ok(path) = percent_decode_str(request.uri().path()).decode_utf8() else {
        return failure(StatusCode::NOT_FOUND, "No such plugin page file.");
    };
    let content_type = content_type(&path);
    match plugins.page_file(plugin, &path) {
        Ok(_)
            if content_type.starts_with("text/html")
                && !has_token(plugin, request.uri().query()) =>
        {
            failure(
                StatusCode::FORBIDDEN,
                "A plugin's page loads only at the address Prompting Time gives its frame.",
            )
        }
        Ok(bytes) => with_common_headers(Response::builder())
            .header(header::CONTENT_TYPE, content_type)
            .header(
                header::CONTENT_SECURITY_POLICY,
                if content_type == "image/svg+xml" {
                    SVG_CSP
                } else {
                    PAGE_CSP
                },
            )
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            // An update replaces the files while the window runs, so nothing is reused.
            .header(header::CACHE_CONTROL, "no-store")
            .body(bytes)
            .expect("static headers are valid"),
        Err(error @ PageFileError::Outside(_)) => {
            failure(StatusCode::FORBIDDEN, &error.to_string())
        }
        Err(error) => failure(StatusCode::NOT_FOUND, &error.to_string()),
    }
}

fn with_common_headers(builder: tauri::http::response::Builder) -> tauri::http::response::Builder {
    builder.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "null")
}

fn failure(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    with_common_headers(Response::builder())
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(message.as_bytes().to_vec())
        .expect("static headers are valid")
}

/// The type of a page file by its extension. Module scripts run only with a JavaScript type.
fn content_type(path: &str) -> &'static str {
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use prompting_time_core::plugins::{PAGE_FILE_LIMIT, PluginHostConfig, PluginSource};

    use super::*;

    /// An invented plugin whose page lives in page/dist, beside a file the page must not read.
    fn write_plugin(folder: &Path) {
        let manifest = serde_json::json!({
            "manifest_version": 1,
            "name": "page-agent",
            "title": "Page agent",
            "version": "0.1.0",
            "description": "An invented plugin with a page.",
            "start": ["bin/run"],
            "prerequisites": [],
            "page": { "entry": "page/dist/index.html", "protocol": 2 },
            "settings": "schemas/settings.json",
            "actions": []
        });
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::create_dir_all(folder.join("schemas")).unwrap();
        fs::create_dir_all(folder.join("page/dist/assets")).unwrap();
        fs::write(
            folder.join("prompting-time-plugin.json"),
            manifest.to_string(),
        )
        .unwrap();
        fs::write(folder.join("bin/run"), "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(folder.join("bin/run"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            folder.join("schemas/settings.json"),
            r#"{"type": "object"}"#,
        )
        .unwrap();
        fs::write(
            folder.join("page/dist/index.html"),
            "<!doctype html><title>Page</title>",
        )
        .unwrap();
        fs::write(folder.join("page/dist/assets/index.js"), "export {};").unwrap();
        fs::write(
            folder.join("page/dist/assets/icon.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script href="index.js"/></svg>"#,
        )
        .unwrap();
        // Sparse, so it takes no space.
        fs::File::create(folder.join("page/dist/huge.wasm"))
            .unwrap()
            .set_len(PAGE_FILE_LIMIT + 1)
            .unwrap();
        fs::write(folder.join("page/dist/assets/two words.css"), "body {}").unwrap();
        fs::write(folder.join("secret.txt"), "not for the page").unwrap();
        symlink("../../secret.txt", folder.join("page/dist/escape.txt")).unwrap();
    }

    async fn host_with_plugin(root: &Path) -> PluginHost {
        let host = PluginHost::new(PluginHostConfig {
            plugins_dir: root.join("plugins"),
            state_home: root.join("state"),
            downloader: root.join("no-curl"),
        })
        .unwrap();
        let folder = root.join("source/page-agent");
        write_plugin(&folder);
        host.install(PluginSource::Folder { path: folder })
            .await
            .unwrap();
        host
    }

    fn get(host: &PluginHost, uri: &str) -> Response<Vec<u8>> {
        respond(
            Some(host),
            &Request::builder().uri(uri).body(Vec::new()).unwrap(),
        )
    }

    fn header_value(response: &Response<Vec<u8>>, name: header::HeaderName) -> &str {
        response.headers()[name].to_str().unwrap()
    }

    #[tokio::test]
    async fn page_files_are_served_with_their_type_the_null_origin_and_the_page_policy() {
        let root = tempfile::tempdir().unwrap();
        let host = host_with_plugin(root.path()).await;

        let page = get(&host, &page_url("page-agent", "index.html"));
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.body(), b"<!doctype html><title>Page</title>");
        assert_eq!(
            header_value(&page, header::CONTENT_TYPE),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            header_value(&page, header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "null"
        );
        assert_eq!(
            header_value(&page, header::CONTENT_SECURITY_POLICY),
            PAGE_CSP
        );
        assert_eq!(
            header_value(&page, header::X_CONTENT_TYPE_OPTIONS),
            "nosniff"
        );

        let script = get(&host, "pt-plugin://page-agent/assets/index.js");
        assert_eq!(script.status(), StatusCode::OK);
        assert_eq!(
            header_value(&script, header::CONTENT_TYPE),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            header_value(&script, header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "null"
        );
        let encoded = get(&host, "pt-plugin://page-agent/assets/two%20words.css");
        assert_eq!(encoded.status(), StatusCode::OK);
        assert_eq!(
            header_value(&encoded, header::CONTENT_TYPE),
            "text/css; charset=utf-8"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn paths_outside_the_page_folder_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let host = host_with_plugin(root.path()).await;

        for uri in [
            "pt-plugin://page-agent/../../secret.txt",
            "pt-plugin://page-agent/%2e%2e/%2e%2e/secret.txt",
            "pt-plugin://page-agent/assets/..%2f..%2f..%2fsecret.txt",
            "pt-plugin://page-agent/escape.txt",
        ] {
            let response = get(&host, uri);
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
            assert_ne!(response.body(), b"not for the page", "{uri}");
            assert_eq!(
                header_value(&response, header::ACCESS_CONTROL_ALLOW_ORIGIN),
                "null"
            );
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn missing_files_unknown_plugins_and_other_methods_are_not_served() {
        let root = tempfile::tempdir().unwrap();
        let host = host_with_plugin(root.path()).await;

        for uri in [
            "pt-plugin://page-agent/missing.js",
            "pt-plugin://page-agent/missing.html",
            "pt-plugin://page-agent/huge.wasm",
            "pt-plugin://page-agent/assets",
            "pt-plugin://page-agent/",
            "pt-plugin://other-agent/index.html",
        ] {
            assert_eq!(get(&host, uri).status(), StatusCode::NOT_FOUND, "{uri}");
        }
        let post = respond(
            Some(&host),
            &Request::builder()
                .method(Method::POST)
                .uri("pt-plugin://page-agent/index.html")
                .body(Vec::new())
                .unwrap(),
        );
        assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
        let unavailable = respond(
            None,
            &Request::builder()
                .uri("pt-plugin://page-agent/index.html")
                .body(Vec::new())
                .unwrap(),
        );
        assert_eq!(unavailable.status(), StatusCode::NOT_FOUND);
        host.shutdown().await;
    }

    #[test]
    fn a_page_url_names_the_plugin_encodes_the_entry_and_carries_the_plugins_token() {
        let whooper = page_url("whooper", "index.html");
        let (address, token) = whooper.split_once("?pt=").unwrap();
        assert_eq!(address, "pt-plugin://whooper/index.html");
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(
            page_url("whooper", "index.html"),
            whooper,
            "a plugin keeps its token"
        );
        let fixture = page_url("fixture", "my page#1.html");
        let (address, other) = fixture.split_once("?pt=").unwrap();
        assert_eq!(address, "pt-plugin://fixture/my%20page%231.html");
        assert_ne!(other, token, "each plugin has its own token");
    }

    #[tokio::test]
    async fn a_page_document_loads_only_with_its_own_plugins_token() {
        let root = tempfile::tempdir().unwrap();
        let host = host_with_plugin(root.path()).await;
        let page = page_url("page-agent", "index.html");
        let other = page_url("another-agent", "index.html");
        let (_, other_token) = other.split_once("?pt=").unwrap();

        assert_eq!(get(&host, &page).status(), StatusCode::OK);
        for uri in [
            "pt-plugin://page-agent/index.html".to_owned(),
            "pt-plugin://page-agent/index.html?pt=".to_owned(),
            format!("pt-plugin://page-agent/index.html?pt={other_token}"),
            format!("pt-plugin://page-agent/index.html?ptx={other_token}"),
        ] {
            let response = get(&host, &uri);
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
            assert_ne!(response.body(), b"<!doctype html><title>Page</title>");
        }
        // The page's other files, such as its scripts, need no token.
        assert_eq!(
            get(&host, "pt-plugin://page-agent/assets/index.js").status(),
            StatusCode::OK
        );
        // An SVG image is a document too when a frame opens it, so it runs no script.
        let icon = get(&host, "pt-plugin://page-agent/assets/icon.svg");
        assert_eq!(icon.status(), StatusCode::OK);
        assert_eq!(header_value(&icon, header::CONTENT_TYPE), "image/svg+xml");
        let policy = header_value(&icon, header::CONTENT_SECURITY_POLICY);
        assert!(policy.starts_with("default-src 'none'"), "{policy}");
        assert!(!policy.contains("script-src"), "{policy}");
        host.shutdown().await;
    }
}
