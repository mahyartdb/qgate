//! The LLM Capability (GLOSSARY.md): takes model requests on the LLM
//! address and sends each one to the Endpoint that serves its Model.

pub mod client;
pub mod convert;
pub mod failover;
pub mod keys;
pub mod naming;
pub mod provider;
pub mod responses;
pub mod seam;
pub mod sse;
pub mod store;
pub mod url_policy;

pub use client::{ClientPool, ClientPoolKey};
pub use convert::{
    ConversionError, ConvertedRequest, ConvertedResponse, DROPPED_HEADER, Shape, Usage, convert_response,
    prepare_request,
};
pub use failover::{FailoverClass, classify};
pub use keys::{GeneratedKey, KeyAuthError};
pub use naming::{
    KNOWN_LEVELS, NamingError, RESERVED_WORDS, ResolvedModel, is_known_level, resolve_model_name, sanitize_levels,
    seed_levels, split_endpoint_and_model, validate_endpoint_name,
};
pub use provider::{LlmServiceProvider, prune_traffic};
pub use seam::{
    BoxFuture, DirectExitDialer, ExitDialer, ExitResolution, LockedSecretStore, MemorySecretStore, SealedSecret,
    SeamError, SecretStore, StaticExitDialer,
};
pub use sse::{PreCommitError, RelayItem, SseParser, SseRelay, StreamOutcome};
pub use store::FailoverTriple;
pub use url_policy::{EndpointScope, UrlPolicyError, is_global_ip, validate_endpoint_url, validate_url_syntax};
