//! The failover rule (DESIGN.md §9 "Keys and routing"): a backup list is
//! tried only for a failure the next Endpoint could survive, and only
//! before the stream has committed to the first one.

/// Whether a failed attempt may be retried on the next failover triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailoverClass {
    /// 408, 429, 5xx, and a connection, TLS or timeout failure.
    Retryable,
    /// 400, 401, 403, 404, 422 and every other 4xx: the next Endpoint
    /// would be refused the same way, so the client sees this failure.
    Permanent,
}

/// Classify one failed attempt.
///
/// `status` is the upstream HTTP status when one arrived. `transport_error`
/// says no status arrived at all: the connection, the TLS handshake or the
/// deadline failed, or the stream closed before its first content.
pub fn classify(status: Option<u16>, transport_error: bool) -> FailoverClass {
    if transport_error {
        return FailoverClass::Retryable;
    }

    match status {
        Some(408 | 429 | 500 | 502 | 503 | 504) => FailoverClass::Retryable,
        _ => FailoverClass::Permanent,
    }
}

/// The `outcome` word written to `llm_requests` for each attempt of one
/// request, in order.
pub mod outcome {
    /// The attempt failed and nothing was sent to the client from it.
    pub const ERROR: &str = "error";
    /// The stream committed and then broke; the client saw part of the answer.
    pub const PARTIAL: &str = "partial";
    /// The attempt answered in full.
    pub const OK: &str = "ok";
    /// A fallback attempt that answered in full after an earlier attempt failed.
    pub const FAILED_OVER: &str = "failed-over";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_statuses_and_transport_errors_fail_over() {
        for status in [408, 429, 500, 502, 503, 504] {
            assert_eq!(classify(Some(status), false), FailoverClass::Retryable, "{status}");
        }
        assert_eq!(classify(None, true), FailoverClass::Retryable);
    }

    #[test]
    fn permanent_statuses_stop_at_the_first_failure() {
        for status in [400, 401, 403, 404, 422] {
            assert_eq!(classify(Some(status), false), FailoverClass::Permanent, "{status}");
        }
        // Every other 4xx, and a status nobody classifies, are permanent too.
        for status in [402, 405, 409, 410, 418, 499, 301, 302, 307] {
            assert_eq!(classify(Some(status), false), FailoverClass::Permanent, "{status}");
        }
        assert_eq!(classify(None, false), FailoverClass::Permanent);
    }
}
