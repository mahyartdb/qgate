//! Tool, Service, Operation and Call: the declared things, and the one
//! `dyn`-compatible function each Operation or Call carries.

use std::fmt;
use std::sync::Arc;

use serde::Serialize;

use crate::error::Error;
use crate::value::{Kind, Parameter, Result, Values};

/// What a Call is allowed to touch. Drawn from a fixed set, and declared on
/// the Call so a Front can read it and a reviewer can see it in one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Effects {
    Net,
    Fs,
    Proc,
    Clock,
}

impl Effects {
    /// Every effect name, in the order the descriptor lists them.
    pub const ALL: [Effects; 4] = [Effects::Net, Effects::Fs, Effects::Proc, Effects::Clock];

    pub fn name(self) -> &'static str {
        match self {
            Effects::Net => "net",
            Effects::Fs => "fs",
            Effects::Proc => "proc",
            Effects::Clock => "clock",
        }
    }
}

impl fmt::Display for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The erased, `dyn`-compatible function every Operation and Call carries.
/// Arguments and entropy in; a Result or an Error out. A missing or
/// ill-typed Parameter surfaces here as a Usage error.
pub type Runner =
    dyn Fn(&str, &Values, Option<&[u8]>) -> std::result::Result<Result, Error> + Send + Sync;

/// The shape a Tool and a Service share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Family {
    Tool,
    Service,
}

/// One transformation an Operation or Call performs: its descriptor and its
/// runner. Cheap to clone; the runner is shared.
#[derive(Clone)]
pub struct Operation {
    id: String,
    description: String,
    parameters: Vec<Parameter>,
    accepts: Option<Kind>,
    produces: Kind,
    needs_entropy: bool,
    sensitive: bool,
    effects: Vec<Effects>,
    runner: Arc<Runner>,
}

impl fmt::Debug for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Operation")
            .field("id", &self.id)
            .field("parameters", &self.parameters)
            .field("needs_entropy", &self.needs_entropy)
            .field("effects", &self.effects)
            .finish_non_exhaustive()
    }
}

impl Operation {
    /// An Operation that takes only its Main input. The function receives
    /// that input and nothing else.
    pub fn new(
        id: &str,
        description: &str,
        parameters: impl IntoIterator<Item = Parameter>,
        run: impl Fn(&str) -> std::result::Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        let runner: Arc<Runner> =
            Arc::new(move |input, _values, _entropy| run(input).map(Result::text));
        Self {
            id: id.to_owned(),
            description: description.to_owned(),
            parameters: parameters.into_iter().collect(),
            accepts: Some(Kind::Text),
            produces: Kind::Text,
            needs_entropy: false,
            sensitive: false,
            effects: Vec::new(),
            runner,
        }
    }

    /// Replaces the runner with one that also receives the other Parameters
    /// by name. Use it when the Operation has a Parameter beyond its Main
    /// input.
    pub fn with_values(
        mut self,
        run: impl Fn(&str, &Values) -> std::result::Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        self.runner = Arc::new(move |input, values, _entropy| run(input, values).map(Result::text));
        self
    }

    /// Declares that the Operation needs Entropy, and supplies the runner
    /// that receives it. The Front draws the bytes; the Operation never does.
    pub fn with_entropy(
        mut self,
        run: impl Fn(&str, &[u8]) -> std::result::Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        self.needs_entropy = true;
        let id = self.id.clone();
        self.runner = Arc::new(move |input, _values, entropy| match entropy {
            Some(bytes) => run(input, bytes).map(Result::text),
            None => Err(Error::Usage(format!(
                "{id} needs entropy and none was supplied"
            ))),
        });
        self
    }

    /// A runner that takes the input, the other Parameters, and Entropy.
    pub fn with_values_and_entropy(
        mut self,
        run: impl Fn(&str, &Values, &[u8]) -> std::result::Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        self.needs_entropy = true;
        let id = self.id.clone();
        self.runner = Arc::new(move |input, values, entropy| match entropy {
            Some(bytes) => run(input, values, bytes).map(Result::text),
            None => Err(Error::Usage(format!(
                "{id} needs entropy and none was supplied"
            ))),
        });
        self
    }

    /// Marks the Result Sensitive: Qgate never stores, remembers, or logs it.
    pub fn sensitive(mut self) -> Self {
        self.sensitive = true;
        self
    }

    /// Marks the Operation as one that generates rather than transforms: it
    /// has no Main input, so it is where a chain starts.
    pub fn generating(mut self) -> Self {
        self.accepts = None;
        self
    }

    /// Declares effects on an Operation. The registry rejects such an
    /// Operation: one that touches anything belongs in a Service as a Call.
    /// A `Call` is built through this, so the rule a Tool would break is the
    /// same rule a Service satisfies.
    pub(crate) fn with_effects(mut self, effects: impl IntoIterator<Item = Effects>) -> Self {
        self.effects = effects.into_iter().collect();
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }

    /// The Kind this one takes, or `None` when it only generates.
    pub fn accepts(&self) -> Option<Kind> {
        self.accepts
    }

    pub fn produces(&self) -> Kind {
        self.produces
    }

    pub fn needs_entropy(&self) -> bool {
        self.needs_entropy
    }

    pub fn is_sensitive(&self) -> bool {
        self.sensitive
    }

    /// What this one may touch. Empty for an Operation; a Call declares at
    /// least one.
    pub fn effects(&self) -> &[Effects] {
        &self.effects
    }

    /// The Main input, if there is one.
    pub fn main_input(&self) -> Option<&Parameter> {
        self.parameters.iter().find(|parameter| parameter.is_main())
    }

    /// Runs the runner. The registry wraps this in a panic catch, because it
    /// is the registry that knows the full id an Internal error must name.
    pub(crate) fn run(
        &self,
        input: &str,
        values: &Values,
        entropy: Option<&[u8]>,
    ) -> std::result::Result<Result, Error> {
        (self.runner)(input, values, entropy).map(|mut result| {
            if self.sensitive {
                result.mark_sensitive();
            }
            result
        })
    }
}

/// A Call is an Operation that declares its effects. It is a distinct type
/// so that a Tool cannot be handed one, and a Service cannot be handed a
/// plain Operation.
#[derive(Clone, Debug)]
pub struct Call(Operation);

impl Call {
    /// A Call taking only its Main input, declaring what it touches.
    pub fn new(
        id: &str,
        description: &str,
        parameters: impl IntoIterator<Item = Parameter>,
        effects: impl IntoIterator<Item = Effects>,
        run: impl Fn(&str) -> std::result::Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        let mut inner = Operation::new(id, description, parameters, run);
        inner = inner.with_effects(effects);
        Self(inner)
    }

    /// See [`Operation::with_values`].
    pub fn with_values(
        mut self,
        run: impl Fn(&str, &Values) -> std::result::Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        self.0 = self.0.with_values(run);
        self
    }

    /// See [`Operation::with_entropy`].
    pub fn with_entropy(
        mut self,
        run: impl Fn(&str, &[u8]) -> std::result::Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        self.0 = self.0.with_entropy(run);
        self
    }

    /// See [`Operation::sensitive`].
    pub fn sensitive(mut self) -> Self {
        self.0 = self.0.sensitive();
        self
    }

    /// See [`Operation::generating`].
    pub fn generating(mut self) -> Self {
        self.0 = self.0.generating();
        self
    }

    pub fn operation(&self) -> &Operation {
        &self.0
    }
}

/// A named set of related Operations. Pure: nothing in it touches anything.
#[derive(Clone, Debug)]
pub struct Tool {
    id: String,
    name: String,
    section: Option<String>,
    description: String,
    operations: Vec<Operation>,
}

impl Tool {
    pub fn new(id: &str, name: &str, section: Option<&str>, description: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            section: section.map(str::to_owned),
            description: description.to_owned(),
            operations: Vec::new(),
        }
    }

    pub fn with_operation(mut self, operation: Operation) -> Self {
        self.operations.push(operation);
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn section(&self) -> Option<&str> {
        self.section.as_deref()
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// The Operations as a slice, for the registry's index. Same as
    /// [`Tool::operations`]; named apart so the public method stays the one
    /// a Tool author reads.
    pub(crate) fn operations_slice(&self) -> &[Operation] {
        &self.operations
    }
}

/// A named set of related Calls. Stateful and effectful; its state lives in
/// the host process.
#[derive(Clone, Debug)]
pub struct Service {
    id: String,
    name: String,
    section: Option<String>,
    description: String,
    calls: Vec<Operation>,
}

impl Service {
    pub fn new(id: &str, name: &str, section: Option<&str>, description: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            section: section.map(str::to_owned),
            description: description.to_owned(),
            calls: Vec::new(),
        }
    }

    pub fn with_call(mut self, call: Call) -> Self {
        self.calls.push(call.0);
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn section(&self) -> Option<&str> {
        self.section.as_deref()
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn calls(&self) -> &[Operation] {
        &self.calls
    }

    /// The Calls as a slice, for the registry's index. Same as
    /// [`Service::calls`]; named apart so the public method stays the one a
    /// Service author reads.
    pub(crate) fn calls_slice(&self) -> &[Operation] {
        &self.calls
    }
}

/// One thing in the registry, whichever family it belongs to. A Front
/// iterates entries to list, describe, and dispatch without caring which.
#[derive(Debug)]
pub enum Entry<'a> {
    Tool(&'a Tool, &'a Operation),
    Service(&'a Service, &'a Operation),
}

impl<'a> Entry<'a> {
    pub fn family(&self) -> Family {
        match self {
            Entry::Tool(_, _) => Family::Tool,
            Entry::Service(_, _) => Family::Service,
        }
    }

    /// The container's id: the Tool's or the Service's.
    pub fn owner_id(&self) -> &'a str {
        match self {
            Entry::Tool(tool, _) => &tool.id,
            Entry::Service(service, _) => &service.id,
        }
    }

    pub fn owner_name(&self) -> &'a str {
        match self {
            Entry::Tool(tool, _) => &tool.name,
            Entry::Service(service, _) => &service.name,
        }
    }

    pub fn owner_description(&self) -> &'a str {
        match self {
            Entry::Tool(tool, _) => &tool.description,
            Entry::Service(service, _) => &service.description,
        }
    }

    pub fn section(&self) -> Option<&'a str> {
        match self {
            Entry::Tool(tool, _) => tool.section(),
            Entry::Service(service, _) => service.section(),
        }
    }

    /// The full id, `<tool>.<operation>`, as every Front names it.
    pub fn id(&self) -> String {
        format!("{}.{}", self.owner_id(), self.operation().id())
    }

    pub fn operation(&self) -> &'a Operation {
        match self {
            Entry::Tool(_, operation) | Entry::Service(_, operation) => operation,
        }
    }
}
