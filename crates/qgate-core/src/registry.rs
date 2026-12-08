//! The registry: the one list of everything in the build, validated at
//! startup before any Front can list or run a thing.

use std::collections::BTreeMap;
use std::fmt;

use crate::descriptor::{Effects, Entry, Family, Operation, Service, Tool};
use crate::error::Error;
use crate::value::{Result, Values};

/// Why a set of Tools and Services was refused. Every message names the
/// thing that is wrong and what the pattern or rule is, because the person
/// reading it is about to fix a declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryError {
    message: String,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RegistryError {}

/// Words the command line reserves, so no Tool or Service may take them.
pub const RESERVED: [&str; 6] = ["gui", "serve", "mcp", "list", "help", "schema"];

/// Everything in the build, in the order it was listed.
pub struct Registry {
    tools: Vec<Tool>,
    services: Vec<Service>,
    /// Full id to where it lives, for dispatch.
    index: BTreeMap<String, Location>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Location {
    family: Family,
    owner: usize,
    member: usize,
}

impl Registry {
    /// Validates every Tool and Service and indexes them. Returns the first
    /// problem found, worded for the person who wrote the declaration.
    pub fn new(
        tools: impl IntoIterator<Item = Tool>,
        services: impl IntoIterator<Item = Service>,
    ) -> std::result::Result<Self, RegistryError> {
        let tools: Vec<Tool> = tools.into_iter().collect();
        let services: Vec<Service> = services.into_iter().collect();

        for tool in &tools {
            validate_owner_id(tool.id(), "Tool")?;
            if tool.operations().is_empty() {
                return Err(registry_error(format!(
                    "Tool `{}` has no Operations; a Tool must offer at least one",
                    tool.id()
                )));
            }
            validate_members(tool.id(), tool.operations(), Family::Tool)?;
        }
        for service in &services {
            validate_owner_id(service.id(), "Service")?;
            if service.calls().is_empty() {
                return Err(registry_error(format!(
                    "Service `{}` has no Calls; a Service must offer at least one",
                    service.id()
                )));
            }
            validate_members(service.id(), service.calls(), Family::Service)?;
        }

        let mut index = BTreeMap::new();
        let mut seen_owner: BTreeMap<String, Family> = BTreeMap::new();
        for (owner, tool) in tools.iter().enumerate() {
            if let Some(previous) = seen_owner.get(tool.id()) {
                return Err(registry_error(format!(
                    "the id `{}` is used twice: once by a {} and once by a Tool",
                    tool.id(),
                    family_word(*previous)
                )));
            }
            seen_owner.insert(tool.id().to_owned(), Family::Tool);
            for (member, operation) in tool.operations().iter().enumerate() {
                index.insert(
                    format!("{}.{}", tool.id(), operation.id()),
                    Location {
                        family: Family::Tool,
                        owner,
                        member,
                    },
                );
            }
        }
        for (owner, service) in services.iter().enumerate() {
            if let Some(previous) = seen_owner.get(service.id()) {
                return Err(registry_error(format!(
                    "the id `{}` is used twice: once by a {} and once by a Service",
                    service.id(),
                    family_word(*previous)
                )));
            }
            seen_owner.insert(service.id().to_owned(), Family::Service);
            for (member, operation) in service.calls().iter().enumerate() {
                index.insert(
                    format!("{}.{}", service.id(), operation.id()),
                    Location {
                        family: Family::Service,
                        owner,
                        member,
                    },
                );
            }
        }

        // Two full ids that differ only in `-` and `_` collide for an agent,
        // which is handed `<tool>_<operation>`; the rewrite joins with `_`
        // and clients may flatten further, so the stricter check is the
        // safe one.
        let mut projections: BTreeMap<String, &str> = BTreeMap::new();
        for id in index.keys() {
            let projection: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
            if let Some(other) = projections.get(&projection) {
                return Err(registry_error(format!(
                    "the ids `{other}` and `{id}` collide once `-` and `_` are removed, so an agent could not tell them apart"
                )));
            }
            projections.insert(projection, id);
        }

        Ok(Self {
            tools,
            services,
            index,
        })
    }

    /// Runs one Operation or Call by its full id.
    pub fn call(
        &self,
        id: &str,
        input: &str,
        values: &Values,
        entropy: Option<&[u8]>,
    ) -> std::result::Result<Result, Error> {
        let location = self
            .index
            .get(id)
            .ok_or_else(|| Error::Usage(unknown_id_message(self, id)))?;
        let operation = self.operation_at(*location);
        match (operation.needs_entropy(), entropy.is_some()) {
            (true, false) => {
                return Err(Error::Usage(format!(
                    "`{id}` needs entropy and none was supplied"
                )));
            }
            (false, true) => {
                return Err(Error::Usage(format!(
                    "`{id}` does not need entropy, so none may be given"
                )));
            }
            _ => {}
        }
        let prepared = prepare_values(operation, values)?;
        // A panic in one Operation costs that call, not the process. The
        // catch lives here and not in the Operation because only the
        // registry knows the full id a report must name.
        // `AssertUnwindSafe` is sound: an Operation is a pure function of its
        // arguments, and a Service Call guards its state behind a lock, so a
        // panic leaves nothing half-updated for the next caller to see.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            operation.run(input, &prepared, entropy)
        }));
        match outcome {
            Ok(result) => result,
            Err(payload) => Err(Error::Internal(format!(
                "{id} panicked: {}",
                panic_message(payload.as_ref())
            ))),
        }
    }

    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    pub fn services(&self) -> &[Service] {
        &self.services
    }

    /// Every Operation and every Call, in listing order.
    pub fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        let tools = self.tools.iter().flat_map(|tool| {
            tool.operations()
                .iter()
                .map(move |operation| Entry::Tool(tool, operation))
        });
        let services = self.services.iter().flat_map(|service| {
            service
                .calls()
                .iter()
                .map(move |operation| Entry::Service(service, operation))
        });
        tools.chain(services)
    }

    /// Finds one entry by its full id.
    pub fn entry(&self, id: &str) -> Option<Entry<'_>> {
        let location = *self.index.get(id)?;
        Some(match location.family {
            Family::Tool => {
                let tool = &self.tools[location.owner];
                Entry::Tool(tool, &tool.operations_slice()[location.member])
            }
            Family::Service => {
                let service = &self.services[location.owner];
                Entry::Service(service, &service.calls_slice()[location.member])
            }
        })
    }

    fn operation_at(&self, location: Location) -> &Operation {
        match location.family {
            Family::Tool => &self.tools[location.owner].operations_slice()[location.member],
            Family::Service => &self.services[location.owner].calls_slice()[location.member],
        }
    }
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registry")
            .field(
                "tools",
                &self.tools.iter().map(|tool| tool.id()).collect::<Vec<_>>(),
            )
            .field(
                "services",
                &self
                    .services
                    .iter()
                    .map(|service| service.id())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

fn validate_owner_id(id: &str, family: &str) -> std::result::Result<(), RegistryError> {
    if !is_valid_id(id) {
        return Err(registry_error(format!(
            "{family} id `{id}` does not match `[a-z][a-z0-9-]*`: use lower-case letters, digits, and hyphens, starting with a letter"
        )));
    }
    if let Some(word) = RESERVED.iter().find(|word| **word == id) {
        return Err(registry_error(format!(
            "{family} id `{word}` is a word the command line reserves; choose another id"
        )));
    }
    Ok(())
}

fn validate_members(
    owner: &str,
    members: &[Operation],
    family: Family,
) -> std::result::Result<(), RegistryError> {
    let mut seen: BTreeMap<&str, ()> = BTreeMap::new();
    for operation in members {
        if !is_valid_id(operation.id()) {
            return Err(registry_error(format!(
                "`{owner}` has a {} id `{}` that does not match `[a-z][a-z0-9-]*`",
                member_word(family),
                operation.id(),
            )));
        }
        if seen.insert(operation.id(), ()).is_some() {
            return Err(registry_error(format!(
                "`{owner}` has two {}s with the id `{}`",
                member_word(family),
                operation.id(),
            )));
        }
        for parameter in operation.parameters() {
            if !is_valid_id(parameter.name()) {
                return Err(registry_error(format!(
                    "`{owner}.{}` has a Parameter named `{}` that does not match `[a-z][a-z0-9-]*`",
                    operation.id(),
                    parameter.name()
                )));
            }
            if parameter.name() == "entropy" {
                return Err(registry_error(format!(
                    "`{owner}.{}` has a Parameter named `entropy`, which is reserved for supplied Entropy",
                    operation.id(),
                )));
            }
        }
        match family {
            Family::Tool if !operation.effects().is_empty() => {
                return Err(registry_error(format!(
                    "`{owner}.{}` is an Operation but declares effects ({}); an Operation touches nothing. Move it to a Service as a Call",
                    operation.id(),
                    effect_list(operation.effects())
                )));
            }
            Family::Service if operation.effects().is_empty() => {
                return Err(registry_error(format!(
                    "`{owner}.{}` is a Call but declares no effects; a Call that touches nothing belongs in a Tool",
                    operation.id(),
                )));
            }
            Family::Service => {
                let mut unique = operation.effects().to_vec();
                unique.sort();
                unique.dedup();
                if unique.len() != operation.effects().len() {
                    return Err(registry_error(format!(
                        "`{owner}.{}` declares the same effect twice: {}",
                        operation.id(),
                        effect_list(operation.effects())
                    )));
                }
            }
            Family::Tool => {}
        }
        let mains = operation
            .parameters()
            .iter()
            .filter(|parameter| parameter.is_main())
            .count();
        if mains > 1 {
            return Err(registry_error(format!(
                "`{owner}.{}` marks {} Parameters as the Main input; at most one may be",
                operation.id(),
                mains
            )));
        }
    }
    Ok(())
}

fn prepare_values(operation: &Operation, values: &Values) -> std::result::Result<Values, Error> {
    let mut prepared = Values::new();
    for parameter in operation.parameters() {
        if parameter.is_main() {
            continue;
        }
        match values.get(parameter.name()) {
            Some(value) => {
                prepared.insert(parameter.name().to_owned(), value.clone());
            }
            None => match parameter.default() {
                Some(default) => {
                    prepared.insert(parameter.name().to_owned(), default.to_owned());
                }
                None => {
                    return Err(Error::Usage(format!(
                        "`{}` needs a Parameter `{}` and none was given",
                        operation.id(),
                        parameter.name()
                    )));
                }
            },
        }
    }
    for name in values.keys() {
        if !operation
            .parameters()
            .iter()
            .any(|parameter| parameter.name() == name && !parameter.is_main())
        {
            return Err(Error::Usage(format!(
                "`{}` has no Parameter named `{name}`",
                operation.id()
            )));
        }
    }
    Ok(prepared)
}

fn unknown_id_message(registry: &Registry, id: &str) -> String {
    let known: Vec<String> = registry.entries().map(|entry| entry.id()).collect();
    if known.is_empty() {
        return format!("`{id}` is not known; nothing is registered");
    }
    format!("`{id}` is not known; the ids are: {}", known.join(", "))
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

fn is_valid_id(id: &str) -> bool {
    let mut characters = id.chars();
    match characters.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    characters.all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    })
}

fn family_word(family: Family) -> &'static str {
    match family {
        Family::Tool => "Tool",
        Family::Service => "Service",
    }
}

fn member_word(family: Family) -> &'static str {
    match family {
        Family::Tool => "Operation",
        Family::Service => "Call",
    }
}

fn effect_list(effects: &[Effects]) -> String {
    effects
        .iter()
        .map(|effect| effect.name())
        .collect::<Vec<_>>()
        .join(", ")
}

fn registry_error(message: String) -> RegistryError {
    RegistryError { message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::Effects;
    use crate::value::{Parameter, ParameterType};

    fn operation(id: &str) -> Operation {
        Operation::new(
            id,
            "does the thing",
            [Parameter::new("input", ParameterType::Text, "what goes in").main()],
            |input| Ok(input.to_owned()),
        )
    }

    #[test]
    fn ids_follow_the_pattern() {
        assert!(is_valid_id("json"));
        assert!(is_valid_id("json-tools"));
        assert!(is_valid_id("a1"));
        assert!(!is_valid_id("Json"));
        assert!(!is_valid_id("1json"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("json_tools"));
        assert!(!is_valid_id("-json"));
    }

    #[test]
    fn an_operation_that_declares_effects_is_rejected() {
        let op = operation("run").with_effects([Effects::Net]);
        let error = Registry::new(
            [Tool::new("json", "JSON", None, "d").with_operation(op)],
            [],
        )
        .err();
        assert!(
            error.is_some(),
            "an Operation with effects belongs in a Service"
        );
        let message = error.map(|e| e.to_string()).unwrap_or_default();
        assert!(
            message.contains("net"),
            "the message names the declared effect: {message}"
        );
    }
}
