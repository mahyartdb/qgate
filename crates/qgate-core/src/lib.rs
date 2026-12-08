//! Qgate's contract: the nouns every Front speaks, and the one `call` they
//! all go through.
//!
//! A Tool holds Operations and is pure. A Service holds Calls and declares
//! what they touch. The two share everything else, so a Front, a test, and
//! the Hand-off menu treat them alike.

mod descriptor;
mod error;
mod registry;
mod value;

pub use descriptor::{Call, Effects, Entry, Family, Operation, Service, Tool};
pub use error::Error;
pub use registry::{Registry, RegistryError};
pub use value::{Kind, Parameter, ParameterType, Result, Values};

/// The version of the `qgate-core` crate, as the host reports it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Runs one Operation or Call by its full id.
///
/// `values` holds every Parameter except the Main input, by name and as the
/// string the caller wrote; any iterable of pairs is accepted, borrowed or
/// owned, so a Front hands over what it parsed without building a map
/// first. `entropy` is the Front-supplied randomness, for one that declared
/// `needs_entropy`.
pub fn call<'a>(
    registry: &Registry,
    id: &str,
    input: &str,
    values: impl IntoIterator<Item = (&'a str, &'a str)>,
    entropy: Option<&[u8]>,
) -> std::result::Result<Result, Error> {
    let values: Values = values
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    registry.call(id, input, &values, entropy)
}
