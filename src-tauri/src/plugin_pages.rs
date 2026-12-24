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

use percent_encoding::percent_decode_str;
use prompting_time_api::plugin_pages::{CLOUD_HOST_SUFFIX, OUTSIDE_PAGE_FOLDER, has_token};
pub use prompting_time_api::plugin_pages::{SCHEME, cloud_page_url, page_url};
use prompting_time_api::{Instance, PluginFile, PluginPageFileRequest, Request as ApiRequest};
use tauri::http::{Method, Request, Response, StatusCode, header};

use crate::state::AppState;

/// What a plugin's page may load: its own files, styles it sets inline, and images and fonts as
/// data URLs. It may fetch nothing, so the page reaches no network, and submits no forms. The frame's
/// sandbox (scripts only) already keeps it from Prompting Time's window and from Tauri.
///
/// `'wasm-unsafe-eval'` lets it compile WebAssembly, such as Shiki's regular expression engine,
/// and still evaluates no string as JavaScript. `worker-src blob:` lets it start a Web Worker from
/// a blob: URL it made, the one kind WebKit starts in the frame: its origin is opaque, so WebKit
/// refuses a worker from the page's own pt-plugin: files whatever the policy says. A worker keeps the
/// page's policy, so it reaches no network either.
pub const PAGE_CSP: &str = "default-src 'none'; script-src pt-plugin: 'wasm-unsafe-eval'; worker-src blob:; style-src pt-plugin: 'unsafe-inline'; img-src pt-plugin: data:; font-src pt-plugin: data:; connect-src 'none'; form-action 'none'; base-uri 'none'";

/// How long the window may reuse a page file whose name carries its content's hash, as Vite names
/// what it builds: `assets/index-B7NvPNne.js`. A new build names changed files anew, so the window
/// never reuses an old one; it takes the page's `index.html`, which names them, from the plugin
/// each time. WKWebView honors it for a scheme handler's responses: loading a frame three times
/// under this policy and sandbox asked the handler for a hashed file once and for a `no-cache` one
/// each time, and with `no-cache` on both, for each every time.
const HASHED_CACHE: &str = "public, max-age=31536000, immutable";
/// How the window takes every other page file: from the plugin each time it loads one, since an
/// update replaces it under the same name.
const UNHASHED_CACHE: &str = "no-cache";

/// What an SVG file may load. A frame can open an SVG image as a document, where it could run
/// script as an HTML document does, so it runs none and loads only inline styles and data URLs.
const SVG_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:";

/// Answers one request from a plugin's page. Each answer allows the origin "null", the origin of a
/// sandboxed frame, since the page's module scripts and fonts load as cross-origin requests. A page
/// at `<plugin>.cloud` is the cloud instance's, whose files the shell reads from it.
pub async fn respond(state: Option<&AppState>, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != Method::GET {
        return failure(
            StatusCode::METHOD_NOT_ALLOWED,
            "Plugin pages are read with GET.",
        );
    }
    let (Some(state), Some(host)) = (state, request.uri().host()) else {
        return failure(StatusCode::NOT_FOUND, "No such plugin page.");
    };
    let Ok(path) = percent_decode_str(request.uri().path()).decode_utf8() else {
        return failure(StatusCode::NOT_FOUND, "No such plugin page file.");
    };
    let cache = if is_hashed(&path) {
        HASHED_CACHE
    } else {
        UNHASHED_CACHE
    };
    let (instance, plugin) = match host.strip_suffix(CLOUD_HOST_SUFFIX) {
        Some(plugin) => (Instance::Cloud, plugin),
        None => (Instance::Local, host),
    };
    let page_file = ApiRequest::PluginPageFile(PluginPageFileRequest {
        plugin: plugin.to_owned(),
        path: path.into_owned(),
    });
    let file: Result<PluginFile, _> = state
        .route(instance, page_file, &|_| {})
        .await
        .and_then(TryInto::try_into);
    match file {
        Ok(file)
            if file.content_type.starts_with("text/html")
                && !has_token(host, request.uri().query()) =>
        {
            failure(
                StatusCode::FORBIDDEN,
                "A plugin's page loads only at the address Prompting Time gives its frame.",
            )
        }
        Ok(file) => with_common_headers(Response::builder())
            .header(header::CONTENT_TYPE, &file.content_type)
            .header(
                header::CONTENT_SECURITY_POLICY,
                if file.content_type == "image/svg+xml" {
                    SVG_CSP
                } else {
                    PAGE_CSP
                },
            )
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::CACHE_CONTROL, cache)
            .body(file.bytes)
            .expect("static headers are valid"),
        Err(error) if error.code == OUTSIDE_PAGE_FOLDER => {
            failure(StatusCode::FORBIDDEN, &error.message)
        }
        Err(error) => failure(StatusCode::NOT_FOUND, &error.message),
    }
}

/// Whether a page file's path names it as Vite names a file it builds: in `assets/`, with a hash of
/// 8 letters, digits, `-`, or `_` after a `-` and before the extension, such as
/// `/assets/index-B7NvPNne.js` or `/assets/astro-BngVf-Vk.js`. A hash of lowercase letters alone,
/// about 1 in 1,350 of Vite's, could be a word, as in `assets/page-settings.js`, so it doesn't
/// count: that file is only taken anew each time.
fn is_hashed(path: &str) -> bool {
    const HASH_LENGTH: usize = 8;
    let Some(name) = path.strip_prefix("/assets/") else {
        return false;
    };
    let file_name = name.rsplit('/').next().unwrap_or(name);
    let Some((stem, extension)) = file_name.rsplit_once('.') else {
        return false;
    };
    let stem = stem.as_bytes();
    if extension.is_empty()
        || stem.len() <= HASH_LENGTH + 1
        || stem[stem.len() - HASH_LENGTH - 1] != b'-'
    {
        return false;
    }
    let hash = &stem[stem.len() - HASH_LENGTH..];
    hash.iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && !hash.iter().all(u8::is_ascii_lowercase)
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use std::sync::Arc;

    use prompting_time_api::{Handler, Host};
    use prompting_time_core::plugins::{
        PAGE_FILE_LIMIT, PluginHost, PluginHostConfig, PluginSource,
    };

    use super::*;
    use crate::state::NoopNotifier;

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
            folder.join("page/dist/assets/index-B7NvPNne.js"),
            "export {};",
        )
        .unwrap();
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

    /// A state whose Mac instance has the plugin installed and no conversations.
    async fn host_with_plugin(root: &Path) -> Arc<AppState> {
        let host = PluginHost::new(PluginHostConfig {
            plugins_dir: root.join("plugins"),
            state_home: root.join("state"),
            cache_home: root.join("cache"),
            downloader: root.join("no-curl"),
            withheld_variables: &[],
            plugin_users: false,
            readable: Vec::new(),
            storage_helper: None,
            forge_key_file: None,
        })
        .unwrap();
        let folder = root.join("source/page-agent");
        write_plugin(&folder);
        host.install(PluginSource::Folder { path: folder })
            .await
            .unwrap();
        AppState::with_host(
            Host::new(Handler::new(
                None,
                Vec::new(),
                None,
                Some(host),
                Err("HOME"),
            )),
            None,
            Arc::new(NoopNotifier),
        )
    }

    async fn get(state: &AppState, uri: &str) -> Response<Vec<u8>> {
        respond(
            Some(state),
            &Request::builder().uri(uri).body(Vec::new()).unwrap(),
        )
        .await
    }

    fn header_value(response: &Response<Vec<u8>>, name: header::HeaderName) -> &str {
        response.headers()[name].to_str().unwrap()
    }

    #[tokio::test]
    async fn page_files_are_served_with_their_type_the_null_origin_and_the_page_policy() {
        let root = tempfile::tempdir().unwrap();
        let host = host_with_plugin(root.path()).await;

        let page = get(&host, &page_url("page-agent", "index.html")).await;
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
        // The frame allows forms so their submit events fire; this keeps any submission from leaving.
        assert!(PAGE_CSP.contains("form-action 'none'"), "{PAGE_CSP}");
        // The page compiles WebAssembly and starts workers from its own blobs, and still evaluates
        // no string as JavaScript and reaches no network.
        assert!(
            PAGE_CSP.contains("script-src pt-plugin: 'wasm-unsafe-eval';"),
            "{PAGE_CSP}"
        );
        assert!(!PAGE_CSP.contains("'unsafe-eval'"), "{PAGE_CSP}");
        assert!(PAGE_CSP.contains("worker-src blob:;"), "{PAGE_CSP}");
        assert!(PAGE_CSP.contains("connect-src 'none'"), "{PAGE_CSP}");
        assert_eq!(
            header_value(&page, header::X_CONTENT_TYPE_OPTIONS),
            "nosniff"
        );

        let script = get(&host, "pt-plugin://page-agent/assets/index.js").await;
        assert_eq!(script.status(), StatusCode::OK);
        assert_eq!(
            header_value(&script, header::CONTENT_TYPE),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            header_value(&script, header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "null"
        );
        let encoded = get(&host, "pt-plugin://page-agent/assets/two%20words.css").await;
        assert_eq!(encoded.status(), StatusCode::OK);
        assert_eq!(
            header_value(&encoded, header::CONTENT_TYPE),
            "text/css; charset=utf-8"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_built_files_hashed_name_is_reused_and_every_other_file_is_taken_anew() {
        let root = tempfile::tempdir().unwrap();
        let host = host_with_plugin(root.path()).await;

        let hashed = get(&host, "pt-plugin://page-agent/assets/index-B7NvPNne.js").await;
        assert_eq!(hashed.status(), StatusCode::OK);
        assert_eq!(header_value(&hashed, header::CACHE_CONTROL), HASHED_CACHE);
        // The document names the hashed files, so a new build reaches the window through it.
        for uri in [
            page_url("page-agent", "index.html"),
            "pt-plugin://page-agent/assets/index.js".to_owned(),
            "pt-plugin://page-agent/assets/two%20words.css".to_owned(),
        ] {
            let response = get(&host, &uri).await;
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            assert_eq!(
                header_value(&response, header::CACHE_CONTROL),
                "no-cache",
                "{uri}"
            );
        }
        host.shutdown().await;
    }

    #[test]
    fn a_hashed_name_is_vites_name_for_a_built_file() {
        for path in [
            "/assets/index-B7NvPNne.js",
            "/assets/astro-BngVf-Vk.js",
            "/assets/ahk2-_6rzW9BS.js",
            "/assets/KatagamiMono-Italic-C4BEMTlN.woff2",
            "/assets/fonts/Text-DcOqIsox.woff2",
        ] {
            assert!(is_hashed(path), "{path}");
        }
        for path in [
            "/index.html",
            "/index-B7NvPNne.js",
            "/assets/index.js",
            "/assets/settings.js",
            "/assets/page-settings.js",
            "/assets/x-B7NvPNn.js",
            "/assets/x-B7NvPNne",
            "/assets/x-B7NvPNne.",
            "/assets/index-B7NvPNne.js.map",
            "/assets/x-B7Nv.Pne.js",
            "/assets/B7NvPNne.js",
            "/assets/-B7NvPNne.js",
            "/assets/é-B7NvPNnéé.js",
        ] {
            assert!(!is_hashed(path), "{path}");
        }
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
            let response = get(&host, uri).await;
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
            assert_eq!(
                get(&host, uri).await.status(),
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
        let post = respond(
            Some(&host),
            &Request::builder()
                .method(Method::POST)
                .uri("pt-plugin://page-agent/index.html")
                .body(Vec::new())
                .unwrap(),
        )
        .await;
        assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
        let unavailable = respond(
            None,
            &Request::builder()
                .uri("pt-plugin://page-agent/index.html")
                .body(Vec::new())
                .unwrap(),
        )
        .await;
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

        assert_eq!(get(&host, &page).await.status(), StatusCode::OK);
        for uri in [
            "pt-plugin://page-agent/index.html".to_owned(),
            "pt-plugin://page-agent/index.html?pt=".to_owned(),
            format!("pt-plugin://page-agent/index.html?pt={other_token}"),
            format!("pt-plugin://page-agent/index.html?ptx={other_token}"),
        ] {
            let response = get(&host, &uri).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
            assert_ne!(response.body(), b"<!doctype html><title>Page</title>");
        }
        // The page's other files, such as its scripts, need no token.
        assert_eq!(
            get(&host, "pt-plugin://page-agent/assets/index.js")
                .await
                .status(),
            StatusCode::OK
        );
        // An SVG image is a document too when a frame opens it, so it runs no script.
        let icon = get(&host, "pt-plugin://page-agent/assets/icon.svg").await;
        assert_eq!(icon.status(), StatusCode::OK);
        assert_eq!(header_value(&icon, header::CONTENT_TYPE), "image/svg+xml");
        let policy = header_value(&icon, header::CONTENT_SECURITY_POLICY);
        assert!(policy.starts_with("default-src 'none'"), "{policy}");
        assert!(!policy.contains("script-src"), "{policy}");
        host.shutdown().await;
    }
}
