//! The values an Operation or Call takes, and the value it gives back.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What a Parameter is. Each type maps onto one control in the Form, one
/// shape of value on the command line, and one JSON Schema type, so one
/// description drives every Front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ParameterType {
    Text,
    WholeNumber,
    OneOf,
    OnOff,
}

/// A named argument an Operation or Call accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parameter {
    name: String,
    #[serde(rename = "type")]
    kind: ParameterType,
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    choices: Vec<String>,
    main: bool,
}

impl Parameter {
    pub fn new(name: &str, kind: ParameterType, description: &str) -> Self {
        Self {
            name: name.to_owned(),
            kind,
            description: description.to_owned(),
            default: None,
            choices: Vec::new(),
            main: false,
        }
    }

    /// Marks this Parameter as the Main input: the one being transformed,
    /// that a Hand-off fills and a pipe feeds.
    pub fn main(mut self) -> Self {
        self.main = true;
        self
    }

    /// Gives the Parameter a default, so a caller may omit it.
    pub fn with_default(mut self, value: &str) -> Self {
        self.default = Some(value.to_owned());
        self
    }

    /// The allowed values, for a `OneOf` Parameter.
    pub fn with_choices(mut self, choices: &[&str]) -> Self {
        self.choices = choices.iter().map(|choice| (*choice).to_owned()).collect();
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> ParameterType {
        self.kind
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn default(&self) -> Option<&str> {
        self.default.as_deref()
    }

    pub fn choices(&self) -> &[String] {
        &self.choices
    }

    pub fn is_main(&self) -> bool {
        self.main
    }
}

/// What a value is. One Kind today; structured data and raw bytes arrive
/// with the first Tool that needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Text,
}

/// Every Parameter except the Main input, by name and as the string the
/// caller wrote.
pub type Values = BTreeMap<String, String>;

/// The value an Operation or Call returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Result {
    value: String,
    kind: Kind,
    sensitive: bool,
}

impl Result {
    /// A text Result that may be kept.
    pub fn text(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            kind: Kind::Text,
            sensitive: false,
        }
    }

    /// A text Result Qgate must never store, remember, or log.
    pub fn sensitive(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            kind: Kind::Text,
            sensitive: true,
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn is_sensitive(&self) -> bool {
        self.sensitive
    }

    /// Carries the Sensitive mark forward, as a Hand-off does.
    pub(crate) fn mark_sensitive(&mut self) {
        self.sensitive = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sensitive_result_keeps_its_value_and_its_mark() {
        let result = Result::sensitive("hunter2");
        assert_eq!(result.value(), "hunter2");
        assert!(result.is_sensitive());
    }

    #[test]
    fn a_plain_result_carries_no_mark() {
        assert!(!Result::text("hi").is_sensitive());
    }
}
