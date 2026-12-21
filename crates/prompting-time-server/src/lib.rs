//! `prompting-time-server`: a Prompting Time instance without a window, serving the app's commands
//! and changes to a client over a WebSocket.

mod auth;
mod client;
pub mod logins;
pub mod slack;
pub mod upkeep;
mod web;

pub use auth::MIN_TOKEN_LENGTH;
pub use web::serve;
