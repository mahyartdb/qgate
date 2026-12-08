//! The `ping` Service: one Call that answers with the time, so a Module can
//! prove the host is up and that a Call can reach it.

use std::time::{SystemTime, UNIX_EPOCH};

use qgate_core::{Call, Effects, Error, Service};

/// The `ping` Service.
pub fn service() -> Service {
    Service::new(
        "ping",
        "Ping",
        Some("Host"),
        "Checks that the host answers. `now` returns the host's clock.",
    )
    .with_call(Call::new(
        "now",
        "Returns the host's current time as seconds since 1970, in UTC. Takes no input.",
        [],
        [Effects::Clock],
        |_input| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs().to_string())
                .map_err(|_| {
                    Error::Internal(
                        "the host's clock reads before 1970, so it cannot give the time; set the system clock and call again"
                            .to_owned(),
                    )
                })
        },
    ))
}
