//! The registry's startup rules: an id must match the pattern, ids must be
//! unique after the agent-facing rewrite, reserved words are refused, and the
//! Tool/Service split is enforced by the presence of declared effects.

use qgate_core::{
    Call, Effects, Error, Operation, Parameter, ParameterType, Registry, Service, Tool,
};

fn parameter(name: &str) -> Parameter {
    Parameter::new(name, ParameterType::Text, "what goes in").main()
}

fn operation(id: &str) -> Operation {
    Operation::new(id, "does the thing", [parameter("input")], |_input| {
        Ok("done".to_owned())
    })
}

fn tool(id: &str) -> Tool {
    Tool::new(id, &id.to_uppercase(), None, "a tool for tests").with_operation(operation("run"))
}

fn call(id: &str) -> Call {
    Call::new(
        id,
        "does the thing",
        [parameter("input")],
        [Effects::Net],
        |_input| Ok("done".to_owned()),
    )
}

fn service(id: &str) -> Service {
    Service::new(id, &id.to_uppercase(), None, "a service for tests").with_call(call("run"))
}

#[test]
fn a_well_formed_tool_is_accepted() {
    let registry = Registry::new([tool("json")], []);
    assert!(registry.is_ok(), "{registry:?}");
}

#[test]
fn a_well_formed_service_is_accepted() {
    let registry = Registry::new([], [service("mailbox")]);
    assert!(registry.is_ok(), "{registry:?}");
}

#[test]
fn an_uppercase_id_is_rejected_with_a_message_naming_the_pattern() {
    let error = Registry::new([tool("JSON")], []).err();
    assert!(error.is_some(), "an uppercase id must be rejected");
    let message = error.map(|e| e.to_string()).unwrap_or_default();
    assert!(
        message.contains("[a-z][a-z0-9-]*"),
        "the message must name the pattern so the fix is obvious: {message}"
    );
}

#[test]
fn an_id_starting_with_a_digit_is_rejected() {
    let error = Registry::new([tool("2json")], []).err();
    assert!(
        error.is_some(),
        "an id that starts with a digit must be rejected"
    );
}

#[test]
fn two_tools_with_the_same_id_are_rejected_naming_both() {
    let error = Registry::new([tool("json"), tool("json")], []).err();
    assert!(error.is_some(), "a duplicate id must be rejected");
    let message = error.map(|e| e.to_string()).unwrap_or_default();
    assert!(
        message.contains("json"),
        "the message must name the id: {message}"
    );
}

#[test]
fn a_tool_and_a_service_with_the_same_id_are_rejected() {
    let error = Registry::new([tool("mail")], [service("mail")]).err();
    assert!(error.is_some(), "a Tool and a Service may not share an id");
}

#[test]
fn two_ids_that_collide_after_the_agent_rewrite_are_rejected() {
    // `json_tools` and `json-tools` both rewrite to `json_tools` for an agent.
    let error = Registry::new([tool("json-tools"), tool("json_tools")], []).err();
    assert!(
        error.is_some(),
        "ids colliding after the rewrite must be rejected"
    );
}

#[test]
fn a_tool_named_after_a_reserved_word_is_rejected() {
    for word in ["gui", "serve", "mcp", "list", "help", "schema"] {
        let error = Registry::new([tool(word)], []).err();
        assert!(
            error.is_some(),
            "the reserved word `{word}` must be rejected"
        );
        let message = error.map(|e| e.to_string()).unwrap_or_default();
        assert!(
            message.contains(word),
            "the message must name the word: {message}"
        );
    }
}

#[test]
fn a_parameter_named_entropy_is_rejected() {
    let op = Operation::new("run", "does the thing", [parameter("entropy")], |_| {
        Ok("done".to_owned())
    });
    let error = Registry::new(
        [Tool::new("json", "JSON", None, "d").with_operation(op)],
        [],
    )
    .err();
    assert!(
        error.is_some(),
        "`entropy` is reserved for supplied Entropy"
    );
    let message = error.map(|e| e.to_string()).unwrap_or_default();
    assert!(
        message.contains("entropy"),
        "the message must name the Parameter: {message}"
    );
}

// An Operation that declares effects is checked in `registry.rs`'s own
// tests: building one needs the crate-private `with_effects`, which is the
// point — a Tool author cannot reach it.

#[test]
fn a_call_that_declares_no_effects_is_rejected() {
    let bare = Call::new("run", "does the thing", [parameter("input")], [], |_| {
        Ok("done".to_owned())
    });
    let error = Registry::new(
        [],
        [Service::new("mailbox", "MAILBOX", None, "d").with_call(bare)],
    )
    .err();
    assert!(error.is_some(), "a Call with no effects belongs in a Tool");
}

#[test]
fn a_call_declaring_the_same_effect_twice_is_rejected() {
    let twice = Call::new(
        "run",
        "d",
        [parameter("input")],
        [Effects::Net, Effects::Net],
        |_| Ok("done".to_owned()),
    );
    let error = Registry::new(
        [],
        [Service::new("mailbox", "M", None, "d").with_call(twice)],
    )
    .err();
    assert!(
        error.is_some(),
        "a duplicate effect is a mistake, not a stronger declaration"
    );
}

#[test]
fn two_operations_in_one_tool_with_the_same_id_are_rejected() {
    let t = Tool::new("json", "JSON", None, "d")
        .with_operation(operation("run"))
        .with_operation(operation("run"));
    let error = Registry::new([t], []).err();
    assert!(error.is_some(), "a duplicate Operation id must be rejected");
}

#[test]
fn a_tool_with_no_operations_is_rejected() {
    let error = Registry::new([Tool::new("json", "JSON", None, "d")], []).err();
    assert!(
        error.is_some(),
        "a Tool that offers nothing cannot be listed"
    );
}

#[test]
fn a_section_is_kept_exactly_as_declared() {
    let t = Tool::new("json", "JSON", Some("Data"), "d").with_operation(operation("run"));
    let registry = Registry::new([t], []);
    assert!(registry.is_ok(), "{registry:?}");
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    let section = registry
        .entries()
        .next()
        .and_then(|entry| entry.section().map(str::to_owned));
    assert_eq!(section.as_deref(), Some("Data"));
}

#[test]
fn an_error_renders_its_kind_and_message() {
    let error = Error::Usage("unknown Tool `jsoon`".to_owned());
    assert_eq!(error.to_string(), "usage error: unknown Tool `jsoon`");
}
