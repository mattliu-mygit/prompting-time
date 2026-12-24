use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use prompting_time_api::Host;
use tokio::net::TcpListener;

use crate::auth::Auth;
use crate::{client, private_args};

#[derive(Clone)]
struct Server {
    host: Arc<Host>,
    auth: Arc<Auth>,
    data: Option<PathBuf>,
}

/// Serves `host` on `listener` until `shutdown` finishes: `GET /health`, and, for a client that
/// sends `token` as its bearer token, `GET /ws` and `PUT /private-args`, which keeps the private
/// egress hosts in the data folder `data` (`private_args`; 404 without one). Connected sockets
/// outlive `shutdown`; stopping the host is the caller's.
pub async fn serve(
    listener: TcpListener,
    host: Arc<Host>,
    token: String,
    data: Option<PathBuf>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let server = Server {
        host,
        auth: Arc::new(Auth::new(token)),
        data,
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/ws", get(connect))
        .route("/private-args", put(private_args))
        .with_state(server);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

/// 200 once the host has started, or 503 when it started without its conversations, such as with a
/// database it couldn't open: a successor answering 503 isn't taken in place of this instance.
async fn health(State(server): State<Server>) -> StatusCode {
    match server.host.handler().startup_diagnostic() {
        None => StatusCode::OK,
        Some(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Checks the bearer token before anything else, then upgrades to the client's WebSocket.
async fn connect(
    State(server): State<Server>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if let Err(status) = server.auth.check(&headers) {
        return status.into_response();
    }
    match upgrade {
        Ok(upgrade) => upgrade
            .on_upgrade(move |socket| client::serve(socket, server.host))
            .into_response(),
        Err(rejection) => rejection.into_response(),
    }
}

/// Checks the bearer token before reading the body, then replaces the instance's private egress
/// hosts with the body, when `private_args::parse` takes it: 200 with the hosts before and now, as
/// `{"previous": [...], "hosts": [...]}`, or 400 saying which line it refused.
async fn private_args(State(server): State<Server>, headers: HeaderMap, body: Body) -> Response {
    if let Err(status) = server.auth.check(&headers) {
        return status.into_response();
    }
    let Some(data) = &server.data else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(body) = to_bytes(body, private_args::MAX_BYTES).await else {
        let limit = private_args::MAX_BYTES / 1024;
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("at most {limit} KiB"),
        )
            .into_response();
    };
    let Ok(text) = std::str::from_utf8(&body) else {
        return (StatusCode::BAD_REQUEST, "not UTF-8").into_response();
    };
    let hosts = match private_args::parse(text) {
        Ok(hosts) => hosts,
        Err(error) => return (StatusCode::BAD_REQUEST, error).into_response(),
    };
    let previous = private_args::read(data).unwrap_or_default();
    match private_args::write(data, text) {
        Ok(()) => Json(serde_json::json!({ "previous": previous, "hosts": hosts })).into_response(),
        Err(error) => {
            let message = format!("can't write {}: {error}", private_args::FILE);
            (StatusCode::INTERNAL_SERVER_ERROR, message).into_response()
        }
    }
}
