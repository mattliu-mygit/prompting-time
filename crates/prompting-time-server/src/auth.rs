use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode, header};

/// How many wrong or missing tokens the server answers with 401 in a [`WINDOW`].
const ALLOWED_FAILURES: usize = 5;
const WINDOW: Duration = Duration::from_secs(60);
/// The shortest token the server starts with, so guessing it is hopeless however many tries get
/// through.
pub const MIN_TOKEN_LENGTH: usize = 32;

/// Checks each request's bearer token. The right token always gets in: every client may reach the
/// server from one address, CoreWeave's edge, so refusing an address would let anyone lock the Mac
/// out. Failures past [`ALLOWED_FAILURES`] in a minute, from anywhere, get 429 to slow a guesser.
pub struct Auth {
    token: String,
    failures: Mutex<VecDeque<Instant>>,
}

impl Auth {
    pub fn new(token: String) -> Self {
        Self {
            token,
            failures: Mutex::new(VecDeque::new()),
        }
    }

    /// Ok when `headers` carry `Authorization: Bearer <token>`. Otherwise 401, or 429 once there
    /// have been 5 failures in the last minute.
    pub fn check(&self, headers: &HeaderMap) -> Result<(), StatusCode> {
        let presented = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if presented.is_some_and(|presented| same(presented.as_bytes(), self.token.as_bytes())) {
            return Ok(());
        }
        let now = Instant::now();
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while failures
            .front()
            .is_some_and(|failed| now.duration_since(*failed) >= WINDOW)
        {
            failures.pop_front();
        }
        if failures.len() >= ALLOWED_FAILURES {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        failures.push_back(now);
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Whether `a` and `b` are equal, in a time that depends only on their lengths.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .fold(0, |difference, (x, y)| difference | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bearer(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        headers
    }

    #[test]
    fn failures_are_rate_limited_but_the_right_token_always_gets_in() {
        let auth = Auth::new("invented-token".to_owned());
        for _ in 0..ALLOWED_FAILURES {
            assert_eq!(
                auth.check(&bearer("invented-tokeX")),
                Err(StatusCode::UNAUTHORIZED)
            );
        }
        assert_eq!(
            auth.check(&HeaderMap::new()),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(auth.check(&bearer("invented-token")), Ok(()));
    }
}
