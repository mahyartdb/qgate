//! Endpoint naming, Model name parsing, and Level resolution (DESIGN.md §2, §9).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Reserved command words that may never be used as an Endpoint name.
pub const RESERVED_WORDS: &[&str] = &[
    "init",
    "start",
    "stop",
    "restart",
    "status",
    "update",
    "reset-password",
    "backup",
    "deps",
    "migrate",
    "doctor",
    "serve",
    "list",
    "help",
    "route:list",
    "key:generate",
    "queue:work",
    "schedule:run",
    "tinker",
];

/// The seven canonical Level words (DESIGN.md §9).
pub const KNOWN_LEVELS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Errors produced when validating Endpoint names or resolving Model names and Levels.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NamingError {
    #[error("endpoint name is empty")]
    EmptyEndpointName,

    #[error("endpoint name `{0}` must match `[a-z0-9][a-z0-9_-]*`")]
    InvalidEndpointName(String),

    #[error("endpoint name `{0}` is reserved")]
    ReservedEndpointName(String),

    #[error("model name `{0}` must be `<endpoint-name>/<model>`")]
    InvalidModelName(String),

    #[error("model `{model}` does not declare level `{level}`")]
    UnsupportedLevel { model: String, level: String },
}

/// Whether `word` is one of the seven valid Level words.
pub fn is_known_level(word: &str) -> bool {
    KNOWN_LEVELS.contains(&word)
}

/// Validate an Endpoint name: `[a-z0-9][a-z0-9_-]*` and not a reserved word.
pub fn validate_endpoint_name(name: &str) -> Result<(), NamingError> {
    if name.is_empty() {
        return Err(NamingError::EmptyEndpointName);
    }

    if RESERVED_WORDS.contains(&name) {
        return Err(NamingError::ReservedEndpointName(name.to_owned()));
    }

    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err(NamingError::EmptyEndpointName);
    };
    let valid_first = first.is_ascii_lowercase() || first.is_ascii_digit();
    let valid_rest = bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if !valid_first || !valid_rest {
        return Err(NamingError::InvalidEndpointName(name.to_owned()));
    }

    Ok(())
}

/// Filter and order a list of declared Levels to valid canonical Level words.
pub fn sanitize_levels(levels: &[String]) -> Vec<String> {
    KNOWN_LEVELS
        .iter()
        .copied()
        .filter(|known| levels.iter().any(|declared| declared == known))
        .map(str::to_owned)
        .collect()
}

/// Static seed table of known provider Levels (DESIGN.md §9).
///
/// Levels are set on the Model by the Owner, seeded from this table and never
/// probed automatically.
pub fn seed_levels(endpoint_hint: &str, model_id: &str) -> Vec<String> {
    let endpoint = endpoint_hint.to_ascii_lowercase();
    let model = model_id.to_ascii_lowercase();

    let raw: &[&str] = if endpoint.contains("anthropic") || model.starts_with("claude-") {
        if model.contains("opus-4-6") || model.contains("opus-4.6") || model.contains("sonnet-4-6") {
            &["low", "medium", "high", "max"]
        } else {
            &["low", "medium", "high"]
        }
    } else if endpoint.contains("openai")
        || model.starts_with("gpt-")
        || model.starts_with("o3")
        || model.starts_with("o4")
    {
        if model.contains("codex")
            || model.contains("gpt-5.2")
            || model.contains("gpt-5.3")
            || model.contains("gpt-5.4")
        {
            &["none", "low", "medium", "high", "xhigh"]
        } else if model.starts_with("o3") || model.starts_with("o4") || model.starts_with("gpt-5") {
            &["low", "medium", "high"]
        } else {
            &[]
        }
    } else if endpoint.contains("google")
        || endpoint.contains("gemini")
        || model.starts_with("gemini-2.5")
        || model.starts_with("gemini-3")
    {
        &["minimal", "low", "medium", "high"]
    } else if endpoint.contains("xai") || model.starts_with("grok-3-mini") {
        &["low", "high"]
    } else {
        &[]
    };

    raw.iter().map(|s| (*s).to_owned()).collect()
}

/// A Model name split on its first `/` before Level resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedModelName {
    pub raw: String,
    pub endpoint_name: String,
    pub model_part: String,
}

/// Split `<endpoint-name>/<model>[:<level>]` on the first `/` and validate the Endpoint name.
pub fn split_endpoint_and_model(raw: &str) -> Result<ParsedModelName, NamingError> {
    let Some((endpoint_name, model_part)) = raw.split_once('/') else {
        return Err(NamingError::InvalidModelName(raw.to_owned()));
    };

    validate_endpoint_name(endpoint_name)?;
    if model_part.is_empty() {
        return Err(NamingError::InvalidModelName(raw.to_owned()));
    }

    Ok(ParsedModelName {
        raw: raw.to_owned(),
        endpoint_name: endpoint_name.to_owned(),
        model_part: model_part.to_owned(),
    })
}

/// A Model name resolved against an Endpoint Model's declared Levels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedModel {
    pub endpoint_name: String,
    pub model_id: String,
    pub level: Option<String>,
    pub declared_levels: Vec<String>,
}

impl ResolvedModel {
    /// The bare `<endpoint-name>/<model_id>` name without any Level suffix, used
    /// for LLM Key allowlist checks (DESIGN.md §9).
    pub fn bare_model(&self) -> String {
        format!("{}/{}", self.endpoint_name, self.model_id)
    }
}

/// Resolve `<endpoint-name>/<model>[:<level>]` against `declared_levels`.
///
/// A trailing `:<word>` counts as a Level ONLY when `<word>` is one of the seven
/// known Level words AND the Model declares it; if it is a known Level word the
/// Model does NOT declare, this returns [`NamingError::UnsupportedLevel`]. Any
/// other trailing `:<tag>` (such as `ollama/llama3:8b`) stays part of the Model
/// name verbatim.
pub fn resolve_model_name(raw: &str, declared_levels: &[String]) -> Result<ResolvedModel, NamingError> {
    let parsed = split_endpoint_and_model(raw)?;
    let declared = sanitize_levels(declared_levels);

    if let Some((prefix, suffix)) = parsed.model_part.rsplit_once(':')
        && !prefix.is_empty()
        && is_known_level(suffix)
    {
        if declared.iter().any(|level| level == suffix) {
            return Ok(ResolvedModel {
                endpoint_name: parsed.endpoint_name,
                model_id: prefix.to_owned(),
                level: Some(suffix.to_owned()),
                declared_levels: declared,
            });
        }

        return Err(NamingError::UnsupportedLevel {
            model: format!("{}/{}", parsed.endpoint_name, prefix),
            level: suffix.to_owned(),
        });
    }

    Ok(ResolvedModel {
        endpoint_name: parsed.endpoint_name,
        model_id: parsed.model_part,
        level: None,
        declared_levels: declared,
    })
}
