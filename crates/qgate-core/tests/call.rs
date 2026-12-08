//! What `call` does: it hands a Result back, it classifies a returned error,
//! and it turns a panic into an Internal error instead of killing the process.

use qgate_core::{
    Call, Effects, Error, Operation, Parameter, ParameterType, Registry, Service, Tool, call,
};

fn text_parameter(name: &str) -> Parameter {
    Parameter::new(name, ParameterType::Text, "what goes in").main()
}

#[test]
fn a_result_is_returned_with_its_kind() {
    let op = Operation::new("shout", "upper-cases", [text_parameter("input")], |input| {
        Ok(input.to_uppercase())
    });
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    let outcome = call(&registry, "text.shout", "hello", [], None);
    match outcome {
        Ok(result) => {
            assert_eq!(result.value(), "HELLO");
            assert!(!result.is_sensitive(), "a plain Operation is not sensitive");
        }
        Err(error) => panic!("expected a Result, got {error}"),
    }
}

#[test]
fn a_failure_keeps_its_message_verbatim() {
    let op = Operation::new("parse", "rejects", [text_parameter("input")], |_| {
        Err(Error::Failure(
            "line 1, column 3: expected a value".to_owned(),
        ))
    });
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.parse", "x", [], None) {
        Err(Error::Failure(message)) => assert_eq!(message, "line 1, column 3: expected a value"),
        other => panic!("expected the Failure verbatim, got {other:?}"),
    }
}

#[test]
fn a_panicking_operation_becomes_an_internal_error() {
    let op = Operation::new(
        "boom",
        "panics",
        [text_parameter("input")],
        |_| -> Result<String, Error> { panic!("the operation is broken") },
    );
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.boom", "x", [], None) {
        Err(Error::Internal(message)) => {
            assert!(
                message.contains("the operation is broken"),
                "the panic message must survive so the bug is reportable: {message}"
            );
            assert!(
                message.contains("text.boom"),
                "the message must name the Operation: {message}"
            );
        }
        other => panic!("expected an Internal error, got {other:?}"),
    }
}

#[test]
fn the_process_survives_a_panicking_operation() {
    let boom = Operation::new(
        "boom",
        "panics",
        [text_parameter("input")],
        |_| -> Result<String, Error> { panic!("the operation is broken") },
    );
    let fine = Operation::new("fine", "works", [text_parameter("input")], |input| {
        Ok(input.to_owned())
    });
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d")
            .with_operation(boom)
            .with_operation(fine)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    let first = call(&registry, "text.boom", "x", [], None);
    assert!(first.is_err(), "the panicking call must fail");
    let second = call(&registry, "text.fine", "still here", [], None);
    match second {
        Ok(result) => assert_eq!(result.value(), "still here"),
        Err(error) => panic!("a second call after a panic must still work: {error}"),
    }
}

#[test]
fn an_unknown_id_is_a_usage_error() {
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(operation("run"))],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.missing", "x", [], None) {
        Err(Error::Usage(message)) => assert!(message.contains("text.missing"), "{message}"),
        other => panic!("expected a Usage error, got {other:?}"),
    }
}

#[test]
fn an_unknown_parameter_is_a_usage_error() {
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(operation("run"))],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.run", "x", [("nope", "1")], None) {
        Err(Error::Usage(message)) => assert!(
            message.contains("nope"),
            "the message names the Parameter: {message}"
        ),
        other => panic!("expected a Usage error, got {other:?}"),
    }
}

#[test]
fn entropy_is_handed_to_an_operation_that_needs_it() {
    let op = Operation::new(
        "pick",
        "picks a byte",
        [text_parameter("input")],
        |_input| Ok("unused".to_owned()),
    )
    .with_entropy(|_input, entropy: &[u8]| Ok(format!("{}", entropy[0])));
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.pick", "x", [], Some(&[7, 0, 0, 0])) {
        Ok(result) => assert_eq!(result.value(), "7"),
        Err(error) => panic!("expected a Result, got {error}"),
    }
}

#[test]
fn an_operation_that_needs_entropy_without_any_is_a_usage_error() {
    let op = Operation::new(
        "pick",
        "picks a byte",
        [text_parameter("input")],
        |_input| Ok("unused".to_owned()),
    )
    .with_entropy(|_input, entropy: &[u8]| Ok(format!("{}", entropy[0])));
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.pick", "x", [], None) {
        Err(Error::Usage(message)) => assert!(
            message.contains("entropy"),
            "the message names what is missing: {message}"
        ),
        other => panic!("expected a Usage error, got {other:?}"),
    }
}

#[test]
fn entropy_given_to_an_operation_that_does_not_need_it_is_a_usage_error() {
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(operation("run"))],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.run", "x", [], Some(&[1, 2, 3])) {
        Err(Error::Usage(message)) => assert!(
            message.contains("entropy"),
            "the message names what was unwanted: {message}"
        ),
        other => panic!("expected a Usage error, got {other:?}"),
    }
}

#[test]
fn too_little_entropy_is_a_failure_naming_the_amount() {
    let op = Operation::new(
        "pick",
        "needs 8 bytes",
        [text_parameter("input")],
        |_input| Ok("unused".to_owned()),
    )
    .with_entropy(|_input, entropy: &[u8]| {
        if entropy.len() < 8 {
            return Err(Error::Failure(format!(
                "needs 8 bytes of entropy, got {}",
                entropy.len()
            )));
        }
        Ok(format!("{}", entropy[0]))
    });
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.pick", "x", [], Some(&[1, 2, 3])) {
        Err(Error::Failure(message)) => assert_eq!(message, "needs 8 bytes of entropy, got 3"),
        other => panic!("expected a Failure, got {other:?}"),
    }
}

#[test]
fn a_sensitive_result_keeps_its_mark() {
    let op = Operation::new(
        "secret",
        "makes a secret",
        [text_parameter("input")],
        |input| Ok(input.to_owned()),
    )
    .sensitive();
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.secret", "hunter2", [], None) {
        Ok(result) => assert!(
            result.is_sensitive(),
            "a declared Sensitive Result must carry the mark"
        ),
        Err(error) => panic!("expected a Result, got {error}"),
    }
}

#[test]
fn a_call_is_reached_by_the_same_call_path() {
    let registry = Registry::new(
        [],
        [Service::new("ping", "PING", None, "d").with_call(Call::new(
            "now",
            "answers",
            [text_parameter("input")],
            [Effects::Clock],
            |input| Ok(input.to_owned()),
        ))],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "ping.now", "x", [], None) {
        Ok(result) => assert_eq!(result.value(), "x"),
        Err(error) => panic!("a Call is called exactly like an Operation: {error}"),
    }
}

#[test]
fn parameters_are_handed_over_by_name() {
    let op = Operation::new(
        "join",
        "joins",
        [
            text_parameter("input"),
            Parameter::new("sep", ParameterType::Text, "the separator").with_default("-"),
        ],
        |_input| Ok("unused".to_owned()),
    )
    .with_values(|input, values| {
        let sep = values.get("sep").cloned().unwrap_or_default();
        Ok(format!("{input}{sep}joined"))
    });
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.join", "a", [("sep", "+")], None) {
        Ok(result) => assert_eq!(result.value(), "a+joined"),
        Err(error) => panic!("expected a Result, got {error}"),
    }
}

#[test]
fn a_missing_parameter_takes_its_default() {
    let op = Operation::new(
        "join",
        "joins",
        [
            text_parameter("input"),
            Parameter::new("sep", ParameterType::Text, "the separator").with_default("-"),
        ],
        |_input| Ok("unused".to_owned()),
    )
    .with_values(|input, values| {
        let sep = values.get("sep").cloned().unwrap_or_default();
        Ok(format!("{input}{sep}joined"))
    });
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.join", "a", [], None) {
        Ok(result) => assert_eq!(result.value(), "a-joined"),
        Err(error) => panic!("expected a Result, got {error}"),
    }
}

#[test]
fn a_missing_parameter_with_no_default_is_a_usage_error() {
    let op = Operation::new(
        "join",
        "joins",
        [
            text_parameter("input"),
            Parameter::new("sep", ParameterType::Text, "the separator"),
        ],
        |_input| Ok("unused".to_owned()),
    )
    .with_values(|input, values| {
        let sep = values.get("sep").cloned().unwrap_or_default();
        Ok(format!("{input}{sep}joined"))
    });
    let registry = Registry::new(
        [Tool::new("text", "TEXT", None, "d").with_operation(op)],
        [],
    );
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => panic!("registry: {error}"),
    };
    match call(&registry, "text.join", "a", [], None) {
        Err(Error::Usage(message)) => assert!(
            message.contains("sep"),
            "the message names the missing Parameter: {message}"
        ),
        other => panic!("expected a Usage error, got {other:?}"),
    }
}

fn operation(id: &str) -> Operation {
    Operation::new(id, "does the thing", [text_parameter("input")], |input| {
        Ok(input.to_owned())
    })
}
