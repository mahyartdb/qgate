//! The Identity Capability (GLOSSARY.md): makes up a first name, a last
//! name, a username and a password on Request. A Generated Identity is a
//! Value: Identity keeps nothing, so this crate has no migrations, no
//! tables and no state.

pub mod names;
pub mod provider;
pub mod request;

pub use provider::IdentityServiceProvider;
pub use request::{GenerateIdentity, Identity};
