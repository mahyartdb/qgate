//! The Mailbox Capability (GLOSSARY.md): Domains, the Mail Worker,
//! Addresses, Email, and the code and link pulled out of it.

pub mod extract;
pub mod mime;
pub mod provider;
pub mod sanitize;
pub mod seam;
pub mod worker_script;

pub use extract::{ExtractedCode, ExtractedLink};
pub use provider::MailServiceProvider;
pub use seam::{Mailbox, SecretStore};

laravel::db::migrations!(fn migrations = "migrations");

pub use provider::handler;
