use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode, header};

/// How many wrong or missing tokens one address may send before it is refused.
const ALLOWED_FAILURES: u32 = 5;
/// How long an address that used up its failures gets 429s.
const LOCKOUT: Duration = Duration::from_secs(60);

/// Checks each request's bearer token, and refuses an address that keeps sending wrong ones.
pub struct Auth {
    token: String,
    failures: Mutex<HashMap<IpAddr, Failures>>,
}

struct Failures {
    count: u32,
    last: Instant,
}

impl Auth {
    pub fn new(token: String) -> Self {
        Self {
            token,
            failures: Mutex::new(HashMap::new()),
        }
    }

    /// Ok when `headers` carry `Authorization: Bearer <token>`. Otherwise 401, or 429 for 60 s
    /// after an address's fifth failure, even with the right token.
    pub fn check(&self, address: IpAddr, headers: &HeaderMap) -> Result<(), StatusCode> {
        let now = Instant::now();
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        failures.retain(|_, failure| now.duration_since(failure.last) < LOCKOUT);
        if failures
            .get(&address)
            .is_some_and(|failure| failure.count >= ALLOWED_FAILURES)
        {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let presented = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if presented.is_some_and(|presented| same(presented.as_bytes(), self.token.as_bytes())) {
            failures.remove(&address);
            return Ok(());
        }
        let failure = failures.entry(address).or_insert(Failures {
            count: 0,
            last: now,
        });
        failure.count += 1;
        failure.last = now;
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
    fn five_failures_lock_out_only_their_address() {
        let auth = Auth::new("invented-token".to_owned());
        let address: IpAddr = "192.0.2.1".parse().unwrap();
        assert_eq!(auth.check(address, &bearer("invented-token")), Ok(()));
        for _ in 0..ALLOWED_FAILURES {
            assert_eq!(
                auth.check(address, &bearer("invented-tokeX")),
                Err(StatusCode::UNAUTHORIZED)
            );
        }
        assert_eq!(
            auth.check(address, &bearer("invented-token")),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(
            auth.check("192.0.2.2".parse().unwrap(), &bearer("invented-token")),
            Ok(())
        );
        assert_eq!(
            auth.check(address, &HeaderMap::new()),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
    }
}
