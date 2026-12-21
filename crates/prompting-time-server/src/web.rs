use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{ConnectInfo, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use prompting_time_api::Host;
use tokio::net::TcpListener;

use crate::auth::Auth;
use crate::client;

#[derive(Clone)]
struct Server {
    host: Arc<Host>,
    auth: Arc<Auth>,
}

/// Serves `host` on `listener` until `shutdown` finishes: `GET /health`, and `GET /ws` for a client
/// that sends `token` as its bearer token. Connected sockets outlive `shutdown`; stopping the host
/// is the caller's.
pub async fn serve(
    listener: TcpListener,
    host: Arc<Host>,
    token: String,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let server = Server {
        host,
        auth: Arc::new(Auth::new(token)),
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/ws", get(connect))
        .with_state(server);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

/// 200: the server answers only once its host has started.
async fn health() -> StatusCode {
    StatusCode::OK
}

/// Checks the bearer token before anything else, then upgrades to the client's WebSocket.
async fn connect(
    State(server): State<Server>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if let Err(status) = server.auth.check(address.ip(), &headers) {
        return status.into_response();
    }
    match upgrade {
        Ok(upgrade) => upgrade
            .on_upgrade(move |socket| client::serve(socket, server.host))
            .into_response(),
        Err(rejection) => rejection.into_response(),
    }
}
