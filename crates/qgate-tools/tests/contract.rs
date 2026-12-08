//! Every Operation and Call in the build, run the way a Front runs it: the
//! declared defaults, an empty Main input, and pinned Entropy where one needs
//! it. The list is the thing under test, so these run over whatever `tools()`
//! and `services()` hold, including nothing.

use qgate_core::{Effects, Error, Family, Parameter, ParameterType, Registry, call};

const ENTROPY: [u8; 32] = [7; 32];

fn registry() -> Registry {
    match Registry::new(qgate_tools::tools(), qgate_tools::services()) {
        Ok(registry) => registry,
        Err(error) => panic!("the build's own list is refused: {error}"),
    }
}

fn sample(parameter: &Parameter) -> String {
    match parameter.default() {
        Some(default) => default.to_owned(),
        None => match parameter.kind() {
            ParameterType::Text => "text".to_owned(),
            ParameterType::WholeNumber => "1".to_owned(),
            ParameterType::OnOff => "on".to_owned(),
            ParameterType::OneOf => parameter
                .choices()
                .first()
                .cloned()
                .unwrap_or_else(|| "choice".to_owned()),
        },
    }
}

#[test]
fn the_list_is_accepted() {
    let _ = registry();
}

#[test]
fn every_entry_runs_or_fails_on_its_input() {
    let registry = registry();
    for entry in registry.entries() {
        let operation = entry.operation();
        let values: Vec<(String, String)> = operation
            .parameters()
            .iter()
            .filter(|parameter| !parameter.is_main())
            .map(|parameter| (parameter.name().to_owned(), sample(parameter)))
            .collect();
        let borrowed: Vec<(&str, &str)> = values
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let entropy = operation.needs_entropy().then_some(&ENTROPY[..]);
        match call(&registry, &entry.id(), "", borrowed, entropy) {
            Ok(result) => assert_eq!(
                result.kind(),
                operation.produces(),
                "`{}` returned a Kind it did not declare",
                entry.id()
            ),
            Err(Error::Failure(_)) => {}
            Err(other) => panic!("`{}` with minimal valid input gave {other}", entry.id()),
        }
    }
}

#[test]
fn operations_touch_nothing_and_calls_declare_what_they_touch() {
    let registry = registry();
    for entry in registry.entries() {
        let effects = entry.operation().effects();
        match entry.family() {
            Family::Tool => assert!(
                effects.is_empty(),
                "`{}` is an Operation but declares effects",
                entry.id()
            ),
            Family::Service => {
                assert!(
                    !effects.is_empty(),
                    "`{}` is a Call but declares nothing",
                    entry.id()
                );
                assert!(
                    effects.iter().all(|effect| Effects::ALL.contains(effect)),
                    "`{}` declares an effect outside the set",
                    entry.id()
                );
            }
        }
    }
}
