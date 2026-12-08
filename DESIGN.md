# Qgate — design

How Qgate is built, and why it is built that way. The words are in [GLOSSARY.md](GLOSSARY.md), the scope in [PRODUCT.md](PRODUCT.md), the rules for working in the repo in [AGENTS.md](AGENTS.md).

External facts below were checked against their primary sources on 2026-11-28 and 2026-12-07 and are listed with their sources in §12. The Rune revision checked was `86df731`.

## 1. The answer in one page

Qgate has one idea at its centre and everything else follows from it:

> **An Operation is a plain function and a Call is a function with declared effects. Every Front is a thin adapter in front of the same list of them.**

```
                    qgate-tools  (the list: one line per Tool, one per Service)
                         │
        ┌────────────┬───┴────────────┬───────────────┐
        ▼            ▼                ▼               ▼
 command line       MCP          local API         window
 (qgate-fronts) (qgate-fronts)  (qgate-fronts)  (crates/qgate, Rune)
        │            │                │               │
        └────────────┴────────┬───────┴───────────────┘
                              │  call(op, values, entropy) → Result | Error
                              ▼
                         qgate-core  (the contract: Tool, Service, Operation, Call,
                                      Parameter, Kind, Result, Effects)
                              │
              ┌───────────────┴────────────────┐
              ▼                                ▼
    qgate-tool-json, -passgen,       qgate-service-mailbox,
    -namegen, -mail, -egress         -egress   (state, network, processes)
    (plain Rust, no I/O)
```

A Tool knows nothing about the window, the command line, the local API, or MCP. A Service knows nothing about them either. Adding a Tool or a Service adds a crate and two lines. Removing one deletes them.

Seven decisions carry the design. To overturn one, change this document first, on purpose, and then the code; never the code alone. Each is surprising without its reason and the result of a real trade-off, so each gets a section — D6's is the "Sections are derived" subsection of §7. D1, D2, D4 and D7 are expensive to reverse once Tools and Services exist; D3, D5 and D6 are cheap, and are recorded so nobody relitigates them by accident.

| # | Decision | Because |
|---|----------|---------|
| D1 | Tools are Rust crates compiled into the binary. Nothing is loaded at run time. | Rust has no stable ABI; the alternatives are an unmaintained crate or a WebAssembly runtime nobody needs yet |
| D2 | The contract lives in Qgate's own small core crate. `rmcp` is an adapter behind it, not the model. | `rmcp`'s router cannot be called without a live peer and its tool trait cannot be used as `dyn`; and it ships breaking releases every week or two |
| D3 | Tools and Services are listed by hand in one function. No self-registration. | Self-registration hides what is in the build, cannot be iterated for tests, and its one benefit is saved by the composition root anyway |
| D4 | A Tool has no window code in v1. The Shell draws a Form from the Parameters. | A generated Form is the only way a new Tool gets a window with zero UI work, and it is what keeps Tools free of Rune |
| D5 | Connecting Tools is a one-step, typed Hand-off: a menu filtered by Kind, and pipes on the command line. No graph. | It is the smallest mechanism that connects any two Tools, and the only one with shipped precedent in this kind of app |
| D6 | A Section is not a thing a person manages. It exists exactly while some Tool or Service names it. | Adding and removing Sections then costs nothing extra, and there is no second list to keep in step with the first |
| D7 | Effects live in a second kind of thing, a Service, behind a host process. A Module is a caller over HTTP, never code loaded into the host. | The plumbing other applications rebuild — mail, egress, providers — is stateful and effectful; keeping it out of Tools preserves the guarantee that makes an Operation safe to hand to an agent, and keeping it out of the host's address space means nothing a person installs can be executed by configuration |

## 2. The model

```
Tool                                   Service
 ├─ id, name, section?, description     ├─ id, name, section?, description
 └─ operations: [Operation]             └─ calls: [Call]
      ├─ id, description                     ├─ id, description
      ├─ parameters: [Parameter]             ├─ parameters: [Parameter]   one may be the Main input
      │    one may be the Main input         ├─ accepts:  Kind?
      ├─ accepts:  Kind?                     ├─ produces: Kind
      ├─ produces: Kind                      ├─ needs_entropy: bool
      └─ needs_entropy: bool                 └─ effects: [Effects]         non-empty
           the Front must supply Entropy
```

### Tool and Operation

The unit a person adds, removes, and opens. `json`, `passgen`, `namegen` are Tools. A Tool groups Operations that belong together and nothing more: two Tools never call each other and never share state.

An Operation is a synchronous function from values to a Result. It is the atom every Front offers. `json.format` is one. An Operation:

- reads no files, makes no requests, touches no clipboard, and reads no clock;
- never draws randomness of its own. An Operation that needs any (`passgen.generate`) declares it, and the Front supplies it as a value through `call`. Given the same inputs, including that value, an Operation always returns the same Result;
- returns a Result or a Failure, and never panics on user input. `call` itself catches a panicking Operation and returns an Internal error, so a bug in one Tool costs that call, not the process;
- does no input or output of its own;
- declares no Effects. The registry refuses a Tool whose Operation declares any, at startup, before any Front can list it.

These rules are what makes one Operation safe to offer to an agent without a permission system. An agent may run any Operation because no Operation can change anything. They are also what makes the parity tests possible: the same call must give the same Result on every Front, which is only true of a function with no hidden inputs.

### Service and Call

A Service is the same shape with the effects left in. `mailbox` is a Service. A Call has Parameters, a Main input, a Result, a Kind, and `needs_entropy` exactly as an Operation does, and one extra field: `effects`, a non-empty list drawn from a fixed set.

| Effect | What a Call with it may do |
|---|---|
| `net` | make requests, including to the Cloudflare API |
| `fs` | read and write files under Qgate's own directory |
| `proc` | start, stop, and watch a sidecar process |
| `clock` | read the time |

A Call declares what it may touch and the Fronts believe it. The declaration is not a sandbox and not a permission check: nothing intercepts a Call at run time. It is what lets a Front decide what to expose and what to record, and what lets a reviewer see in one line which Calls are safe to hand to an agent.

The registry rejects, at startup, an Operation with effects, a Call with none, and an effect name outside the set.

### What a Service is for, and what it must not become

A Service exists for one reason: to hold state and effects that several callers need and that must have exactly one owner. The Cloudflare token is the clearest case. With one owner, there is one token, one rate-limit budget, and one record of what was called. With two — a library each project links, or a token each project reads — the budget is spent twice as fast and the blast radius is the union of both.

A Service must not grow a workflow. The line is the one in PRODUCT.md: **Qgate owns the shared plumbing and its state; a Module owns its own work.** Concretely:

| Qgate's Service | The Module |
|---|---|
| onboards a domain, deploys the Worker, reads a message for one alias | decides when to sign up, on which site, with which alias |
| turns an Exit into a local proxy URL | decides which Exit a profile uses, and when to rotate |
| registers a Provider and forwards a request | decides what to prompt, and what the answer means |
| logs what was called | keeps its own browser profiles, logs, and state |

A Service that starts to parse a Module's output, read a Module's files, or supervise a Module's process tree has crossed the line. The two projects that were studied crossed it in both directions and paid for it: one reads twenty environment variables from its child, scrapes the child's stdout for a token, and is called back on a loopback port by the child; the other keeps warm state — verified proxies, blocked domains — in module memory that a restart loses and no outside tool can restore.

### Randomness

`passgen.generate` cannot be a pure function, and `passgen` is one of the reference Tools. The design does not bend the rule for it; it moves the impurity to the edge. An Operation or Call that needs randomness sets `needs_entropy`. `call` then requires an `entropy` argument, a byte string it treats as its only source of randomness, and rejects the call with a Usage error when it is missing. The Fronts draw 32 bytes; a command line pair must decode to at least 32 bytes or it is a Usage error, and one that needs more than it was given returns a Failure rather than stretching it.

Each Front obtains that value in its own way, which is the only place the four differ:

| Front | Where `entropy` comes from |
|-------|----------------------------|
| window | drawn fresh from the operating system on every run; the run bumps the revision |
| command line | the operating system, on every run, unless the pair `entropy <hex>` is given after `--`, so a script can reproduce a Result; the window has no such control, so reproducibility is a command line feature. It is written like a Parameter because the command line has only one shape of pair, but it is not one: no Operation or Call may have a Parameter named `entropy`, and the pair is a Usage error on one that does not need it |
| local API | the host draws from the operating system before each call that needs it, unless the request carries `entropy` as hex, which exists so a test and a script can reproduce a Result |
| MCP | the adapter draws from the operating system before each call that needs it |

An agent therefore never sees `entropy` in `inputSchema`; it is not a Parameter. A password is reproducible only by a person who deliberately supplied the value. `qgate help` for an Operation that needs Entropy prints the `entropy <hex>` pair, so a script author can learn it from the app itself; a value passed there lands in shell history and process listings, so it is for throwaway reproduction, not for real secrets. The window front, the local API, and the MCP adapter take their entropy source as a function that defaults to the operating system and can be pinned, so a parity test can feed the same bytes to every leg.

### Parameter, Main input, Result, Kind

A Parameter has a name, a type drawn from a small fixed set (text, whole number, one of a list, on or off), a description, and an optional default. Each of the four maps onto exactly one control in the Form, one shape of value on the command line, one JSON Schema type, and one field in a local API request body, so one description drives all four. A fifth type is added with the Tool that needs it, in `qgate-core`, once.

The **Main input** is the Parameter being transformed, if there is one. `json.format` has one; `passgen.generate` does not. It is the Parameter a Hand-off fills, a pipe feeds, and a local API caller sets as `input`. Marking it, instead of guessing, is what lets the Hand-off menu be exact.

A **Result** has a **Kind** and a `sensitive` flag. v1 has one Kind, text. Structured data and raw bytes are added with the first Tool that needs them; nothing in the design assumes their absence beyond the menu's filter.

### Why `sensitive` is part of the Result and not a Tool setting

`passgen.generate` produces a password, so its Result is sensitive. But so is anything a later Hand-off makes from that password. A flag on the Tool could not express that; a flag on the value can, and a Hand-off in the window copies it forward — a pipe carries only the value (§8). Qgate itself then never stores a sensitive Result on disk and never writes one to a log. It does not stop a person from copying one to the clipboard on purpose; that is what the Result is for. In v1 nothing is stored between runs, so the flag gates nothing yet; it exists so the first persistence path — "Remembering between runs", later — already has the data.

A Service makes the flag load-bearing sooner, because a Service writes. `mailbox.message` returns an extracted verification link; that Result is Sensitive, so the call log records that the Call happened and what it returned in Kind, and never the value.

## 3. The seams

Four seams matter. At each one, the thing on the left can be replaced without the thing on the right noticing.

| Seam | Left | Right | What crosses it |
|------|-------|-------|-----------------|
| S1 | any Front | `qgate-core` | `call(op, values, entropy) → Result \| Error`, and the list of Tools and Services for display |
| S2 | `qgate-core` | a Tool or Service crate | the declaration and its functions |
| S3 | `qgate-fronts` | `rmcp` | MCP requests in, `CallToolResult`s out |
| S4 | `qgate-fronts` | the local API | HTTP requests in, JSON envelopes out; the host owns Service state behind it |

S1 and S2 are real seams with several implementations on each side: four Fronts, N Tools and Services. S3 is not a substitutability seam — it has one adapter, which by the usual rule makes it a hypothetical one. It earns its place as a blast-radius seam instead: `rmcp` ships breaking releases weekly, and one file absorbs that churn so nothing else in Qgate ever hears about it. S4 is the same kind of seam for the local API: the transport is HTTP and JSON, and the shape of a request and a response is fixed by §9, so a second implementation — a Unix socket, an in-process call from the window — is possible without anything on the Module side noticing. The same reasoning is why `qgate-tools` is its own crate rather than a function in `qgate-core` or of the binary: the composition root must be reachable by `qgate-fronts`, which may not depend on Rune, and by the binary, which links the fronts for dispatch while keeping every Rune import out of them. One crate for one function is the cheapest shape that satisfies both.

The **interface is also the test surface.** Every Operation and Call is tested through `call`, the same way a Front uses it, so the tests survive any restructuring of a crate's internals and prove what callers actually see.

What is deliberately *not* a seam: there is no trait for "a Front" and no plugin point for new ones. A fifth Front would be written directly against `qgate-core`, like the other four.

## 4. D1 — Tools are compiled in

### Options considered

| | A. Crates compiled in | B. Native libraries loaded at run time | C. WebAssembly loaded at run time |
|-|------------------------|------------------------------------------|------------------------------------|
| Add a Tool | one line, recompile | drop in a file | drop in a file |
| Remove while running | no (disable: later) | unsafe on Windows (the file is locked; unloading is ref-counted and racy from `DllMain`) | yes |
| Tool can use any Rust crate | yes | only with a stable ABI | only what compiles to `wasm32` |
| Tool can share code with another Tool | yes, as a plain library crate | awkwardly | no |
| Stability | the compiler's | Rust's default layout is "explicitly unstable" across compiler versions | runtime's |
| Cost today | none | a stable-ABI layer with no maintained implementation | a large runtime dependency |

### Findings

- **B has no maintained foundation.** `abi_stable` was last released 2023-10-12. `stabby`'s own README warns that since Rust 1.78 its trait objects use "lookup … through linear search (O(n))" and that "compilation times suffer". Microsoft's `FreeLibrary` documentation states the reference-counting and the "not safe to call `FreeLibrary` from `DllMain`" hazard.
- **C is real but heavy.** `wasmtime` is at 51.0.0 with MSRV 1.97.0 and 26 default features. Its Component Model is "not in phase 4 in the standardization process". Zed and Lapce use it because they run *other people's* code.
- **A is first-class in Cargo.** With the resolver Cargo has used since edition 2024 (`"3"`, which keeps resolver 2's feature rules) features unify only within the selected package's build graph, so a per-Tool feature is a genuine composition mechanism if it is ever wanted.

### Decision

**A.** Every Tool and Service is a workspace crate compiled into the one binary.

The thing B and C buy is adding a Tool without recompiling. The obvious rebuttal — dylibs built by the same compiler from the same workspace are ABI-compatible, so a plugin folder rebuilt alongside the app would work — is true and beside the point: rebuilding that folder is recompiling, so the dylib machinery would be paid in full to save one edited line and a `cargo build`. For Tools you write yourself, in a language you are already compiling, the trade buys nothing and costs a sandbox or an unstable ABI. If a Tool ever genuinely must arrive as a file (someone else's code, or code that must not be trusted), the seam to add it at is S2, as a second kind of Tool behind the same contract. Nothing in D2–D7 would change.

### What this costs

Removing a Tool is a rebuild. For the "I don't want this in my sidebar today" case, the answer is **Disable**: a persisted per-Tool switch that every Front respects. It is deliberately the first item after v1, not in it, because PowerToys, Lapce, and Node-RED all model removal-while-running as a state rather than a file operation, and v1 is too small to need it with a handful of Tools.

## 5. D2 — Qgate owns the contract; `rmcp` is an adapter

### The alternative, and why it fails

The obvious design is to let `rmcp` be the model: annotate one method per Operation with `#[tool]`, get `inputSchema` for free, and build the CLI and window on `rmcp`'s macros and `ToolRouter`. That alternative is ruled out by what Qgate is, not by an SDK quirk: Qgate's contract is descriptor-driven — one runtime list of Parameters drives the Form, the command line, the local API body, and `inputSchema` — while rmcp's macro path wants a compile-time argument struct per tool. Annotating per Operation would fork the one list into per-tool statics, which is exactly the coupling the design removes. Three verified facts close the remaining door:

1. `ToolRouter::call` needs a `ToolCallContext`, which is `#[non_exhaustive]` and requires a `RequestContext<RoleServer>` — a live peer. The command line has no peer.
2. `AsyncTool<S>` is documented "not dyn compatible", so Tools could not be held as `dyn` across crate boundaries even if the macros were otherwise usable.
3. `rmcp` released nine times in the nine weeks to 3.12.0, and 3.x is a breaking generation from 2.x. Building the contract on it would put that churn into every Tool crate.

### Decision

`qgate-core` defines the contract in plain Rust, with no dependency on `rmcp` or Rune:

- a `Tool` and a `Service` are data: id, name, section?, description, and their Operations or Calls;
- an `Operation` and a `Call` are data plus one `dyn`-compatible function;
- Parameter types derive `serde` and `schemars`, so each one carries its own JSON Schema.

`qgate-fronts` holds a single adapter, and it is honest to name it: rmcp's `ServerHandler` — its idiomatic server shape — with every Operation registered by hand from `qgate-core`'s list, not its macros and not its router. An MCP `tools/call` becomes `call(op, values, entropy)`, and a Result becomes a `CallToolResult` whose content is the Result's text; `structuredContent` arrives with the structured Kind, not before. The MCP server is tools-only and stateless, runs each `call` inside `tokio::task::spawn_blocking` so a slow Operation cannot stall the connection loop, and **does not register Calls at all** — a Service can change a Cloudflare account, and an agent is the one caller you do not hand that to without being asked.

At S1, `values` is pinned: a map of Parameter name to a core `Value` — the four Parameter types — with entropy as its own argument. Each Front converts into that map at its edge (JSON `arguments` from MCP, `name value` strings from the command line, a JSON body from the local API, typed controls from the Form), and the map is deserialised by `serde` into the struct each Operation or Call declares, inside its callable. The erased callable is one `dyn`-compatible function per Operation or Call — arguments and entropy in, a Result or an Error out — Usage, Failure, or Internal, since deserialising the values into the struct happens inside the callable, so a missing or ill-typed Parameter surfaces there as a Usage error — stored as `Box<dyn Runner + Send + Sync + 'static>`; the bounds are part of the contract because four consumers force them: rmcp's served handler, the host's HTTP workers, a shared registry read from tokio workers, and `rune::task::spawn`. Each JSON Schema is generated by `schemars` once, at construction, and carried as data. Core `Value` deserialises as its bare primitive, and a declared struct uses `deny_unknown_fields`, so a Parameter the descriptor lists but the struct lacks fails loudly instead of being dropped silently. The agreement runs both ways: a contract test asserts the struct's field set equals the descriptor's Parameter set, so a struct field the descriptor does not list — an input no Front could ever set — fails in the contract tests, before it can ship, not silently at every call. The erased callable itself is never written by a Tool or Service author: one generic constructor in `qgate-core` builds it from the typed function, and the callable it builds raises Usage for a missing or ill-typed value. The typed function takes the struct and the entropy bytes separately — entropy is never a field of the struct. The cost, stated whole: the adapter is the mapping table in §9, in one file; and `inputSchema` comes from one `schemars` derive per Parameter type instead of from `rmcp`'s macros. That is the price of one list driving four fronts, and it is smaller than the fork it replaces.

### MCP facts this rests on

- The current specification is `2026-07-28`. It removed the `initialize` handshake and sessions; every request carries its protocol version, and `server/discover` is the one method mandatory regardless of which capabilities a server declares (one that declares tools must also serve `tools/list` and answer `tools/call`). `rmcp` implements it and remains compatible with `2025-11-25` and earlier, which is what a dual-era server needs.
- stdio is newline-delimited JSON-RPC. The server "MUST NOT" write non-protocol data to stdout; stderr is free for logging. This is the same discipline the command line front needs.
- Batching was removed in `2025-06-18`. One request, one response.
- Tool annotations are "untrusted" by specification. They are documentation for a model, not a security boundary — which is exactly why the effect-free rule in §2, not annotations, is what makes it safe to expose an Operation. It is also why a Service Call is kept out of MCP rather than exposed with an annotation that says "careful".
- `rmcp`'s `IntoTransport` accepts any `AsyncRead + AsyncWrite` pair, so MCP can be served over an in-memory duplex in a test with no process and no socket. The parity tests use this.

### Why not the reverse — make MCP the only API?

Because an agent host is the least convenient caller for a human, a command line is the most, and a Module in another language cannot speak MCP at all without a client library. Building the contract to MCP's shape optimises for the caller that needs it least.

## 6. D3 — one hand-written list

### The alternative

Rune ships `rune-register`, a self-registration macro on `linkme` (0.3.38) whose documentation says it exists "so new scenes, stories and knob groups don't all edit one central list". It would let each Tool crate register itself.

### Why the list wins anyway

| | Hand-written list | Self-registration |
|---|---|---|
| What is in the build | readable in one place | the transitive link graph; a crate is only collected if it is linked, so a Tool can vanish silently |
| Order | the order written | module-path order, fixed by `rune-register::collect` |
| Tests over "every Tool" | iterate the list | a second list, or global state |
| Toggling a Tool for a test | edit one line in a file already open | learn the registration mechanism first |
| Adding a Tool | one line here **and** a workspace member line | still one workspace member line, plus the registration |

Self-registration saves exactly one line per Tool and costs visibility, testability, and a silent-failure mode. `rune-register` is a month old at this revision and used nowhere else in Rune's own tree.

### Decision

`qgate-tools` exposes `pub fn tools() -> Vec<Tool>` and `pub fn services() -> Vec<Service>`. One line per Tool, one per Service. It is the composition root: the only crate that depends on every Tool and Service crate, and the only place one is added.

This is the same choice Tauri made (`.plugin(init())`) and the opposite of PowerToys, whose runner holds a hard-coded list *and* requires touching several other files per module — the lesson being not "avoid a list" but "keep it to one list". It is also what both model gateways studied do: FreeLLMAPI's provider registry is a literal map with one `register(...)` line per provider, and 9Router's is a generated file of static imports. A registry that is a list is the reason their id sets stay honest, and the reason a contract test can iterate them.

## 7. D4 — the Shell draws the Form

A Tool or Service ships no window code. The Shell renders the open one from its description: a control per Parameter, Run, a result area with Copy and "Send to…".

This is what makes "add a Tool" cost zero UI work. It also happens to keep Tool crates free of Rune — with its eight-entry `[patch.crates-io]` table and git-pinned revision — so they stay quick to compile and test; the Panel escape keeps that true when one needs custom UI.

### How a Tool is drawn

```
Sidebar                          Form
┌──────────────┐   ┌─────────────────────────────────────┐
│ Data         │   │ JSON · format                        │
│   JSON       │   │ ┌─────────────────────────────────┐ │
│              │   │ │  Main input (text)               │ │
│ Identity     │   │ └─────────────────────────────────┘ │
│   namegen    │   │ indent  [ 2 ▾ ]   sort keys [ on ] │
│   passgen    │   │              [ Run ]  [ ⋯ ]        │
│              │   │  ⋯ opens the Hand-off menu         │
│ Network      │   │ ┌─────────────────────────────────┐ │
│   mailbox    │   │ │  Result (text)                   │ │
│   egress     │   │ └─────────────────────────────────┘ │
└──────────────┘   └─────────────────────────────────────┘
```

`rune-kit` supplies the shell (`Sidebar`, `SplitView`, `Toolbar`), `TextInput`/`TextArea`, `Select`, `Switch`, and `Menu` (via `Menu::new(key).trigger(button)`) for "Send to…".

A Service's Form is drawn the same way and differs in two places only. A Call that takes time shows a pending state between Run and the Result, because a Call may be waiting on a network round trip. And a Call's Parameters are not remembered between runs even when "Remembering between runs" arrives, because a Service Parameter may be a credential.

### Sections are derived

A Section has no record of its own. It is a name a Tool or Service carries, and the sidebar shows one Section per distinct name, in the order they are listed, with the entries that named it beneath. That is the whole of D6.

You asked to add and remove parts *and sections* whenever you want. This gives you that without a Section ever being something you edit: add a Tool naming a new Section and the Section appears; remove the last entry in a Section and it goes; move one between Sections by changing one word in its declaration. Rename a Section by changing that word in each entry that names it.

What it cannot do, deliberately: show an empty Section, or put Sections in an order the entries do not imply. An empty Section is a dead label in a sidebar, and if ordering ever matters, a `section_order` in the declarations is a small change made then. The alternative, a managed list of Sections that entries point at by id, needs a place to live, a rename path, and a rule for one that names a Section nobody created. It buys an empty label.

### Window defaults

The small questions a Form raises, answered once so no Front invents its own answer:

- **Nothing stored between runs in v1.** Parameter values and Results live in memory and are gone when the window closes. Per-Tool state that persists is a later item, taken with the first Tool that clearly wants it.
- **First launch** opens the first Tool in the list, so the window is never an empty shell.
- **Theme** follows the system, light or dark.
- **Copy** writes the Result's text to the clipboard. A Sensitive Result can be copied; that is its purpose. Qgate only refuses to *keep* it.
- **A large Result** is shown in a scrolling area and never truncated. A Result that will not fit is the Operation's business, not the Shell's.
- **Keyboard** reaches every control in order, Enter runs from the last Parameter — on one whose Operation needs Entropy, Enter gives a fresh Result — and Escape closes the Hand-off menu.
- **Title and identity.** The window is titled `Qgate`.
- **Accessibility** rides on Rune: every control carries a role and a label from its Parameter, every icon-only button is labelled, and text follows the system size. Nothing custom is built for it in v1; the headless tree (`--tree`) shows what a screen reader would get.

### State, per Tool

Rune's `memo(id, version, build)` reuses a subtree until `version` changes, and its documentation is explicit that "a view runs top to bottom every commit". So state is split one struct per Tool or Service, holding every mutable thing a handler can read — its Parameter values, its pending run, its last Result, and its Hand-off menu's open state — behind one revision counter. Which one is open, and any pending Hand-off prefill, live in one Shell-level struct beside the per-entry map, under the same rule. The Form is built under `memo(format!("{tool}/form"), state.revision, …)`. Editing `json` bumps only `json`'s revision, so `passgen`'s Form is not rebuilt. The window's theme, scale, and reduced-motion setting need no place in `version`: Rune folds the window environment into every memo itself.

### Running an Operation or a Call

The UI thread never runs one. Run hands it to `rune::task::spawn`, which takes a plain `FnOnce() + Send + 'static` closure on a shared worker pool, and the answer lands in `poll` — the pattern Rune documents for `Latest`. A run carries a sequence number; an answer whose number is not the current one is dropped, so a slow `format` cannot overwrite a faster one that was started later. A Call uses the same path; the only difference is that the window shows a pending state until the answer lands, because a Call's duration is not bounded by the machine.

### Headless by default

Rune renders the same tree offscreen. The window declares scenes for every state worth seeing (empty, filled, Result, Failure, Send-to open, sensitive Result, pending Call), and `--list-scenes`, `--snap`, `--tree`, and `--script` render and drive them. Tests assert on state and presented rects, never pixels.

### When a Form is not enough

A diff viewer, a tree, an inbox list, or a chart needs a **Panel**: custom window code for one Tool or Service. It is a later, deliberate exception. A Panel lives in `crates/qgate` behind a `match` on the id — never in the Tool or Service crate — because neither may depend on Rune. The Operation or Call remains the thing every Front calls; the Panel is only another way to drive it.

## 8. D5 — Hand-off

### Options considered

| | One-step typed Hand-off | Saved pipelines | Visual graph |
|---|---|---|---|
| Connect any two Tools | yes | yes | yes |
| Work on the command line | a pipe, free | a new concept | a new concept |
| Reachable by an agent | already is (it calls two tools) | a composite tool | a composite tool |
| UI work in v1 | one menu | an editor and a model for "a pipeline is a Tool" | a canvas |

### Decision

**Hand-off, one step at a time.**

- In the window: a Result has a "Send to…" menu listing every Operation and Call whose Main input accepts the Result's Kind, across all Tools and Services. Choosing one opens it with the value filled in.
- On the command line: an Operation or Call with a Main input takes it from the command line when it is given there, and otherwise reads it from stdin when stdin is not a terminal. If the Main input is given on the command line, stdin is never read and never errors — under mintty every interactive stdin looks like a pipe, so a readable stdin cannot mean it was meant. `qgate json minify -- | qgate json validate --` is a Hand-off.
- Over the local API: a Module passes the value in the next request's `input`. Nothing to build.
- Over MCP: an agent chains by calling two tools. Nothing to build.
- The menu is fine at a handful of Tools and unusable at thirty; when the list outgrows a menu it gains type-to-filter, and not sooner.

The menu is Alfred's Universal Actions model: typed content, and a list of actions filtered by that type. The pipe is the Unix filter model. Both are proven; neither needs a graph.

### The rule that makes it exact

A Hand-off is allowed iff the receiving Operation or Call has a Main input whose Kind equals the Result's Kind. No conversion, no coercion, no "probably fits". One with no Main input (`passgen.generate`) is never a Hand-off target and never appears in the menu; it is where a chain starts, not where one continues. In v1 every Result is text and every Main input is text, so the filter lets every Main input through — which is why v1 ships the *mechanism* (the declaration, the filter, the mark carried forward in the window) with a trivial filter, and the first structured-data Tool is what makes the filter real.

### stdin is where this goes wrong

DevToys 2 accepts piped input by design, yet a third-party report on v2.0.9.0 for macOS found that a pipe was treated as stray arguments and the command failed. Whatever the cause, it is the failure mode to expect when a command line is a second front on a shared core. So input handling is a tested contract, not an implementation detail. The pipe transport has two halves: stdout carries the Result followed by exactly one newline, and a single trailing newline on stdin is transport, stripped before the Operation sees the value. Empty input is input like any other — the Operation sees the empty text and classifies it, usually a Failure — because empty and missing are different things. Also tested: input without the trailing newline, and input that is not UTF-8 — undecodable bytes never reach an Operation as text, so that is a Usage error (exit 2), not a Failure. The raw-bytes Kind, when it arrives, bypasses both halves. One quirk is accepted: under mintty on Windows, a child's stdin is a pipe even interactively, so `qgate json format` with neither a Parameter nor a redirect waits on stdin instead of erroring.

### Exit status

| Code | Meaning |
|------:|---------|
| 0 | a Result; or a front that ended cleanly (`list`, `help <tool>`, `mcp` shutdown, `serve` shutdown, closed window) |
| 1 | a Failure: the Operation or Call ran and rejected its input |
| 2 | a Usage error: unknown Tool, Service, Operation or Call, missing or malformed Parameter, wrong Kind on a pipe, input that is not UTF-8 |
| 3 | an Internal error |

The result goes to stdout, the reason to stderr. This matches the GNU convention where 0 is success and nonzero is failure.

## 9. D7 — Services, the host, and Modules

This is the decision that makes Qgate a foundation rather than a toolbox. It is written last because it builds on all six before it and overturns none of them.

### The problem

Everything in D1–D6 assumes a pure function. That assumption is what makes an Operation safe to hand to an agent with no permission system, provable across Fronts, and testable without a network. The plumbing that other applications rebuild is none of those things:

- **Mail.** Onboarding a domain calls the Cloudflare API, deploys a Worker, creates a D1 database, writes a catch-all rule, and reads messages back. It holds a token, a domain list, and a round-robin position.
- **Egress.** Turning a VPN configuration into a usable proxy means starting a sidecar process, holding a port, watching it for crashes, and handing out a URL.
- **Providers.** A model endpoint has a credential that must be stored, and a registry that must survive a restart.

Three ways to hold that, and what each costs:

| | How | Cost |
|---|---|---|
| A. A library crate each project links | Projects depend on `qgate-tools` and call in-process | Every project holds the token and spends the same rate-limit budget; a crash in one takes the others; each project pays the full compile |
| B. Bend the rule: let Operations have effects | One kind of thing, effects allowed by declaration | The guarantee that makes an agent safe is gone; the effect-free test becomes an allow-list with exceptions; the parity proof stops holding |
| C. A second kind of thing behind a host process | Services, plus a local API, plus Modules as callers | A host process that must run; a second kind to learn; a consent question that has to be answered |

### Decision

**C.** Services behind a host, and Modules as callers.

**A Service is a second kind of thing in the contract**, not a special Operation. It shares the Parameter, Kind, Result, Main input, and Entropy machinery exactly, so every Front, every test, and the Hand-off menu work on it unchanged. It differs in one declared field, `effects`, and in where its state lives: in the host process, under `%APPDATA%\qgate`.

**The host is the process `qgate serve` runs.** It owns the Services' state, their credentials, their sidecar processes, and their rate-limit budget. It is not a new kind of thing in the contract; it is the process that runs the local API Front, so it is built in `qgate-fronts` against `qgate-core` like the other three.

**A Module is a caller.** It is an ordinary program in any language, in its own process, that sends HTTP requests to the host. Qgate never loads it, links it, starts it, stops it, reads its files, or parses its output. Nothing in Qgate's configuration names a program to execute, and that is the whole security model: there is no path from a config file to running someone else's code. The two model gateways studied both have that path and both have paid for it — 9Router restricts its plugin list to a hard-coded entry with the comment "Only preset stdio plugins may spawn. No user-defined commands (RCE prevention)", and has nineteen published security advisories including unauthenticated remote code execution through its MCP plugin routes.

### The local API

One port, loopback only, JSON in and JSON out.

```
GET  /                         what the host is: name, version, port, pid, uptime
GET  /tools                    every Tool and Operation, with Parameters and JSON Schema
GET  /services                 every Service and Call, with Parameters, Effects and JSON Schema
POST /call/{tool}/{operation}  body: {"input": "...", "values": {"name": ...}, "entropy": "<hex>"}
POST /call/{service}/{call}    same shape
GET  /log                      what was called, by which Module, and when
```

- **Default address `127.0.0.1:8765`.** Loopback only. The host never binds a non-loopback address, because the Services hold a Cloudflare token and a mailbox, and a Module is trusted only in the sense that the person who ran it is trusted — not in the sense that the network is.
- **A Call's result is the same envelope as an Operation's**, so a Module can treat them alike, with one difference it can see: `/services` says what each Call touches.
- **Errors use the same three kinds**, mapped to HTTP: a Usage error is `400`, a Failure is `422`, an Internal error is `500`. The body carries the kind's name and the message, so a Module never has to parse prose to branch.
- **No authentication.** A private application for an individual; a Module that reaches the port is a Module the person ran. What the host does keep is a plain-text call log, one line per Call, at `%APPDATA%\qgate\call.log`: timestamp, Module name from the request's `X-Qgate-Module` header, the full id, and the Result's Kind — never a Sensitive value. It is not a gate and not a prompt; it is a record, and it is what makes "what did that script just do" answerable.
- **No web pages.** The host answers only programs: a request that carries an `Origin` header — which every browser attaches and command-line clients do not — is refused with `403` before it reaches anything. Without this, a page you visit could POST a Call that changes state even though it could never read the answer, and Chrome 142 and later would gate it behind a Local Network Access prompt besides (§12). A Module that wants a browser front runs its own small server and calls the host itself. Adding a named-origin mode is a deliberate decision, taken here first, never in code.

### Port policy

The port is fixed so that a Module needs no discovery, and every failure says what to do next.

1. `qgate serve` binds `127.0.0.1:8765`. On success it writes `%APPDATA%\qgate\serve.json` with `port`, `pid`, `started_at`, and `version`, then prints one line to stdout: `qgate serve listening on http://127.0.0.1:8765`.
2. **Port in use.** The message names the port, what the host learned about who holds it, and both remedies, in that order:
   ```
   qgate serve: cannot bind 127.0.0.1:8765 — the address is already in use.
     Another qgate is running here: pid 12345, started 2026-12-08T00:30:05Z.
     Fix one of:
       qgate serve --port <n>      use another fixed port
       qgate serve --port 0        let the system choose, then read the port from
                                   %APPDATA%\qgate\serve.json
       stop the program holding the port, then run qgate serve again
   ```
   The host asks the port with `GET /` before it reports. A qgate host answers, so its pid and start time are named. Something that answers differently is said not to be a qgate host. Something that holds the port and says nothing is reported as not answering, with no guess about what it is. A failed start creates and changes nothing: `serve.json` and `call.log` are written only once the port is bound.
3. **`--port 0`** lets the system choose. The chosen port is written to `serve.json` before the first request is served, so a Module that reads the file never sees a half-started host.
4. **A Module that finds no `serve.json`, or a `pid` that is not alive,** gets a clear answer rather than a connection refused: `curl` shows the refusal, and `GET /` on a stale port is not reachable — so the rule for Modules is written into the README and into `/` itself: *Qgate is not running. Start it with `qgate serve`.*
5. **The host does not shut down when idle.** A Module may run for hours between calls. Shutdown is `qgate serve --stop`, Ctrl-C, or the window closing when the window is the one that started it.
6. **The window is a client of the host, not a second host.** When the window needs a Service it asks the host; if no host is running, the window starts one on the default port. There is exactly one owner of the Cloudflare token at any moment.

### What a Module gets

Against the requirement that other applications build on Qgate without rebuilding its parts, and against what the two studied projects actually duplicate:

| The Module asks for | The Service answers with | What the Module no longer builds |
|---|---|---|
| `namegen` first / last / full / username, `passgen` generate, `mail` alias | an alias, a name, a password — all pure, all instant | its own name lists, its own password generator, its own alias scheme |
| `mailbox` inbox / message | the messages for one alias, with the verification code and link already extracted | a mail Worker, a deployer, a D1 schema, an extractor, a poller |
| `egress` exit add / exit url | a local proxy URL bound to one imported Exit | a sidecar supervisor, a loopback bridge, a pool |
| `router` (later) provider register / models | a `/v1` surface listing its Providers and forwarding to them | its own registry and credential store |

**Parallel use is the normal case, not an edge case.** Many browser profiles each need their own alias and their own Exit, and each polls only its own mail. Three properties make that work without any coordination in Qgate:

- **An alias is a value, not a provisioned thing.** The domain's catch-all rule delivers mail for any local part, so handing out fifty aliases is fifty pure calls and no state.
- **Reading is one indexed query per alias.** `WHERE address = ? AND seq > ?` hits a covering index, so fifty profiles polling at two-second intervals cost fifty requests per interval and no contention.
- **The budget is the Cloudflare token's rate limit, 1,200 requests per five minutes.** One owner spending it is the reason the host exists; a Module that needs more waits, and the call log shows why.

The loopback proxy bridge is a Service because the reason for it is a browser limitation, not a preference: Chromium supports SOCKS5 but no SOCKS5 username or password, and ignores credentials embedded in a proxy URL. So a local unauthenticated hop on `127.0.0.1` is the only form that works for every browser engine and for an HTTP client alike. Both studied projects had to build one.

### What this costs

1. **A host process must run.** `qgate serve`, started by hand, by the window, or by a Module's own launcher. If it is not running, Service Calls fail with a message that says so, and pure Operations still work from the command line without it.
2. **Two kinds of thing to learn.** A Tool and a Service differ by one field and by where state lives. The contract tests, the Fronts, and the Hand-off menu treat them alike, so the difference is visible in exactly two places: the sidebar's Section, and whether MCP lists it.
3. **Effects are declared, not enforced.** Nothing intercepts a Call. The declaration is documentation that a test can check and a Front can read. Review is what keeps a Call inside its declared effects, exactly as review is what keeps an Operation pure.
4. **State needs a home, and it is a plain file.** `%APPDATA%\qgate\` holds `config.env` (the token), `serve.json`, `call.log`, and one JSON file per Service. Readable, editable, and backed up by copying the folder. A leaked folder is a leaked Cloudflare token, which is why the token is scoped to the permissions in §11 and may be pinned to an IP — and why the file is written owner-only.

### What it does not cost

- **Nothing in D1–D6 changes.** Tools stay compiled in, listed by hand, pure, and drawn from their Parameters.
- **No new dependency for a pure Tool.** A Tool crate still depends on `qgate-core` and its own libraries and nothing else.
- **No consent system.** A Module has complete access, by decision. The call log is a record, not a gate.

## 10. The four Fronts

### Command line

```
qgate, qgate gui                            open the window
qgate serve [--port <n>]                    run the host on 127.0.0.1:8765
qgate serve --stop                          stop the running host
qgate list                                  every Tool and Operation, one `<tool> <operation>` per line
qgate list --services                       every Service and Call
qgate help <tool>                           the Tool's Operations
qgate help <tool> <operation>               its Parameters, derived
qgate mcp                                   serve MCP over stdio until stdin closes
qgate <tool> <operation> [-- name value…]
qgate <service> <call> [-- name value…]
```

`qgate gui` also opens the window and is the explicit form, for scripts and shortcuts. Parameters are bare `name value` pairs after `--`, and every Qgate word is bare too (`gui`, `serve`, `mcp`, `list`, `help`, `schema`). `--` and the pairs are optional: an Operation whose Main input comes from a pipe can be run with no pairs at all, and even without `--`. Rune's flag parser runs over the whole of argv in every debug build and in every release build with the `tooling` feature, consuming or exiting on its own flags (`--snap`, `--scene`, `--at`, `--scale`, `--theme`, `--size`, `--help` included) and passing every other word through to the app. The `mcp`, `serve` and command line fronts never invoke it, so a bare-pair grammar is not strictly forced — but it is right anyway: it needs no per-Parameter alias table, so the command line is derived entirely from the Parameters, the same source as the Form, the local API body, and `inputSchema`, and no Parameter can be mistaken for a flag on the window path. A name given twice on one command line is a Usage error (exit 2), never a silent overwrite.

`gui`, `serve`, `mcp`, `list`, `help`, and `schema` are the command line's reserved words — `schema` stays reserved for the later subcommand of the same name. The registry rejects a Tool or Service id that collides with any of them. An unknown first word, or bare `help`, prints a one-screen usage to stderr and exits 2; every other Usage error exits 2 as well. `qgate mcp` serves until stdin closes — the shutdown signal — then exits 0.

### Local API

`qgate serve` serves `127.0.0.1:8765` as described in §9. Every Operation and every Call is reachable at `POST /call/{id}`; the two listings describe them. Nothing is written to stdout except the single listening line, and nothing but JSON is written to the port — no HTML error pages, so a client that expected JSON never parses markup. An unknown path returns a JSON 404 naming the correct base, which is a small thing both gateways studied do deliberately for the same reason.

### MCP

`qgate mcp` serves stdio. Every **Operation** becomes one MCP tool named `<tool>_<operation>`, with its description and JSON Schema as `inputSchema`. **No Call is registered.** A Result returns as its text (structuredContent arrives with the structured Kind, §5); a Failure returns as a tool error (`isError: true`) with the message, because `rmcp` documents that protocol errors are "rendered opaquely" and the caller never sees them. A Usage error returns as JSON-RPC `invalid_params`; the specification's own example returns the same code for an unknown tool, so the two share `-32602` over MCP by design, as they share exit 2 on the command line. Losing the message to opaque rendering is acceptable here because the remedy — the Parameter the schema wants — is already in the `inputSchema` the agent holds; a Failure is well-formed input the Operation rejected, with no schema to consult, so its message must travel in-band.

`rmcp` exposes `ToolRouter::list_all()` and `get()`, but they are not used for dispatch (see D2); the adapter registers each Operation by hand from `qgate-core`'s list. The spec's optional human-readable `title` on a tool carries the Operation's Tool's name when the adapter is written, and the server's `serverInfo` name is `qgate`.

### The window

The binary reads its first argument. No argument, or `gui`, opens the window; `serve` runs the host; anything else goes to `qgate-fronts`. This matters: `rune::run`, `App::run`, and the first call to `rune::extra_args()` all run Rune's parser, and that parser calls `std::process::exit(2)` on a malformed flag. The `mcp`, `serve` and command line fronts therefore never call into Rune at all.

### Parity

One table, one truth. The parity tests run each row.

| | window | command line | local API | MCP |
|---|---|---|---|---|
| lists every Tool and Operation | sidebar | `list` | `GET /tools` | `tools/list` |
| lists every Service and Call | sidebar | `list --services` | `GET /services` | not listed, by decision |
| names an Operation | click | `<tool> <operation>` | `POST /call/<tool>/<operation>` | `<tool>_<operation>` |
| passes Parameters | Form controls | `name value` pairs | `values` object | `arguments` |
| passes a Main input | text field | the Parameter, else stdin | `input` | `arguments` |
| supplies Entropy | drawn fresh on every run | drawn from the OS, or the pair `entropy <hex>` | drawn by the host, or `entropy` in the body | drawn by the adapter |
| returns a Result | result area | stdout | `200` with the value | the Result's text |
| returns a Failure | inline message | stderr, exit 1 | `422` | `isError: true` |
| returns a Usage error | cannot (the Form is valid by construction) | stderr, exit 2 | `400` | JSON-RPC `invalid_params` |
| returns an Internal error | inline message | stderr, exit 3 | `500` | JSON-RPC `internal_error` |

## 11. The Services in detail

Each Service's design is fixed here so the crates are written once. Everything in this section was checked against the sources in §12.

### mailbox

**What it owns:** the Cloudflare account's mail plumbing, the Domain list, the deployed Worker, the D1 database, and the reading of stored messages.

**The Cloudflare sequence for one domain**, all of it REST, no `wrangler`, no dashboard:

```
GET  /zones?name=<domain>                       → zone_id                      Zone Read
POST /zones/{zone_id}/email/routing/dns          {"name":"<domain>"}            Zone Settings Write
PUT  /zones/{zone_id}/email/routing/rules/catch_all                            Email Routing Rules Write
     {"matchers":[{"type":"all"}],
      "actions":[{"type":"worker","value":["<worker>"]}],
      "enabled":true}
```

Cloudflare creates and locks the MX, SPF and DKIM records itself; the app never writes DNS. `GET /zones/{zone_id}/email/routing/dns` returns the authoritative record values, so nothing is hardcoded. The catch-all rule is an update, never a create — `wrangler email routing rules create` cannot build an `all` matcher either. A Worker needs no verified destination address; only the `forward` action does.

**Storage is D1, read directly.** The Worker writes; Qgate reads with the D1 REST query endpoint and the same token. There is no read endpoint on the Worker, no shared secret, and nothing on `workers.dev` to protect — which is a smaller surface than the secret you asked for, and the reason there is none. D1 wins over KV (eventual consistency, lexicographic listing only), Durable Object SQLite (cannot be read from outside its instance), and R2 (no query by recipient).

**The schema** is the smallest that does the jobs in PRODUCT.md, with the lessons from five shipped temp-mail projects:

```sql
CREATE TABLE domains (
  name        TEXT PRIMARY KEY,
  zone_id     TEXT NOT NULL,
  enabled     INTEGER NOT NULL DEFAULT 1,
  updated_at  TEXT NOT NULL
);
CREATE TABLE messages (
  seq         INTEGER PRIMARY KEY AUTOINCREMENT,
  id          TEXT NOT NULL UNIQUE,
  address     TEXT NOT NULL,
  message_id  TEXT NOT NULL,
  sender      TEXT NOT NULL DEFAULT '',
  subject     TEXT NOT NULL DEFAULT '',
  received_at INTEGER NOT NULL,
  size        INTEGER NOT NULL DEFAULT 0,
  body_text   TEXT NOT NULL DEFAULT '',
  body_html   TEXT NOT NULL DEFAULT '',
  codes       TEXT NOT NULL DEFAULT '[]',
  links       TEXT NOT NULL DEFAULT '[]',
  UNIQUE (address, message_id)
);
CREATE INDEX idx_messages_address_seq ON messages(address, seq DESC);
```

- **`UNIQUE (address, message_id)`** because a Worker error returns a 4xx and the sender retries, so the handler can run twice for one message. The busiest of the five projects indexes `message_id` without a unique constraint and inserts blindly, and can store duplicates.
- **`seq INTEGER PRIMARY KEY AUTOINCREMENT`** is the cursor. Never cursor on `received_at`: equal timestamps and sender clock skew break it, and `AUTOINCREMENT` stops rowid reuse after deletes.
- **Bodies are parsed once at ingest and capped** (256 KB each) because D1 caps a row at 2,000,000 bytes. The busiest project stores raw MIME and parses on every read, so every polling profile pays the parse; that is the wrong shape for fifty profiles.
- **No raw column.** Raw bytes are only needed for attachments, which are out of scope. If they ever matter, gzip goes to R2.
- **No users, roles, passkeys, or per-address passwords.** One owner.

**The Worker** is one file with an `email()` handler and a `scheduled()` sweep, uploaded as a module with a D1 binding:

```json
{ "main_module": "worker.js", "compatibility_date": "<today>",
  "bindings": [ { "type": "d1", "name": "DB", "database_id": "<uuid>" } ] }
```

The handler rejects before it writes (sender blocklist, then a disabled domain), parses once with `postal-mime` — MIT-0, vendored as its `dist/esm/` directory since it is not a single file — extracts codes and links, and ends with a single `INSERT … ON CONFLICT DO NOTHING`. `message.raw` is single-use, so it is read exactly once. No `ctx.waitUntil()`: work there delays the SMTP reply and makes the sender retry.

**Extraction** is deterministic and ordered, with no model: the `OTP-Token` header when present and unique; then a labelled code near a verification keyword, in several languages; then grouped digits; then bare 4–8 digits, rejecting years 1900–2099 and valid `YYYYMMDD`; then anchors from the HTML, ranked by whether the path or the anchor text contains `verify|confirm|activate|reset|token|login` and whether the host matches the sender. Unsubscribe, privacy, preferences, and tracking-pixel URLs are rejected. A link is never fetched — a GET can consume a one-time token. HTML is converted to text by removing script, style, and head, then tags, then decoding entities, capped at 256 KB before conversion. The busiest project extracts links only through a paid model; that dependency is not copied.

**Retention** is a `scheduled()` delete, chunked at 1,000 rows, hourly, keeping 30 days. D1 has no TTL, and a large `DELETE` exceeds execution limits if not chunked. The busiest project ships its cleanup cron commented out, and its docs record what happens without it: inbound mail stops when the database fills.

**Calls:** `domain-add`, `domain-list`, `domain-toggle`, `domain-remove`, `worker-deploy`, `inbox`, `message`, `message-delete`. `domain-add` is the one that must be honest about partial failure: if the Cloudflare side succeeds and the local registry write fails, the Call reports the zone id it created so the next run can find and adopt it, rather than leaving an orphan that looks like a domain that does not exist.

**Limits that shape the design:** 30 domains per zone, 200 rules per domain, 200 destination addresses per account, 25 MiB per message, 10 ms CPU per Worker invocation on the free plan, 100,000 Worker requests per day, 10 D1 databases at 500 MB each. Catch-all exists only at the zone apex, so a subdomain gets literal rules only — `x@example.com` works, `x@mail.example.com` does not. Non-Cloudflare MX records on a zone block onboarding with error `2008`. Mail to an address with no matching rule and no catch-all is rejected and the sender does not retry, so a misconfigured domain loses verification mail silently; `domain-add` therefore verifies the catch-all rule after writing it and reports the zone's routing status rather than assuming.

### egress

**What it owns:** the Exit list, the sidecar processes, and the local proxy URLs.

**Imports, never generates.** A person brings a WireGuard `.conf` from a VPN provider, a `vless://` URI, or a proxy URL. Qgate parses it, validates it, and writes the sidecar configuration. No key pair is invented, no server is chosen, no account is created.

**What it emits:** a local `socks5://127.0.0.1:<port>` URL, plus the sidecar configuration text. The port is allocated from a range Qgate owns, so two Exits never collide, and each Exit keeps its port across restarts.

**The sidecar is a separate program the person installs.** `wireproxy` (ISC) turns a WireGuard configuration into a local SOCKS5 or HTTP proxy in userspace with no TUN device and no administrator rights — the only ready-made option that needs neither. `sing-box` (GPL-3.0-or-later) and `xray-core` (MPL-2.0) handle VLESS and the rest; both are Go, so neither links into a Rust binary, and `sing-box`'s licence means it is run as a separate process rather than bundled. Qgate does not download, install, or update a sidecar. It says which one an Exit needs, whether it is on `PATH`, and how to get it.

**Why a loopback hop exists at all:** Chromium supports SOCKS5 but no SOCKS5 username or password, and ignores credentials embedded in a proxy URL. So the local listener must be unauthenticated on `127.0.0.1`, which makes it a Service concern rather than a URL the Module builds. Playwright takes `proxy: { server, username, password }` per browser context, and credentials only work for HTTP proxies; `reqwest` takes a proxy per client, not per request, so one client per Exit is the pattern.

**Calls:** `exit-add`, `exit-list`, `exit-remove`, `exit-url`, `sidecar-config`. The pure Tool `egress` holds `parse`, `url`, and `sidecar-config`; the Service holds the list and the processes. That split is deliberate: generating a URL from a pasted configuration needs nothing, and holding a port needs something.

**What it will not do:** embed a WireGuard implementation. That means a userspace TCP/IP stack — `gotatun` plus `smoltcp` — which makes Qgate a network client rather than a host of tools, and `boringtun` has no Windows TUN code at all. It will not create a TUN device, because that needs administrator rights and routes the whole machine. It will not deploy a relay in v1.

### router (later)

**What it owns:** the Provider registry and the `/v1` surface.

A Provider is a data row: a name, a base URL, a credential, and a dialect tag. Registering one is a Call; listing models is a Call; forwarding a chat completion is a Call. The host holds the credentials, so a Module never has to.

**It translates nothing.** Dialect translation is where the studied gateways carry their weight — 174 KB of adapters in one of them, for four dialects — and it is specific to model tooling. A Module that needs an Anthropic-shaped or Gemini-shaped surface brings its own.

**Relay, when it comes, speaks the header contract three codebases already use:**

```
x-relay-target: https://host.example      the destination
x-relay-path:   /path/of/the/request      the path on it
x-relay-key:    <secret>                  constant-time compared
x-relay-control: ping                     returns the relay's own egress address
```

Two of your projects and 9Router all use the first two headers verbatim, which is why a Relay is a cheap Service to add later. The terms of the hosting platforms are recorded in §12 and belong next to the Relay in the window, not in a footnote: Cloudflare's Self-Serve Subscription Agreement 2.2.1(j) forbids using the Services "to provide a virtual private network or other similar proxy services", and Vercel's Acceptable Use Policy forbids "Scrape, proxy, act as a VPN, or host media for hot-linking". The decision to deploy one is yours; Qgate's job is to make the consequence visible.

## 12. What is verified and what is not

Every external claim in this document was checked on 2026-11-28 or 2026-12-07 against the source named in §13, unless a later date is given. These were not verified, and the design names them so they are checked when first relied upon:

- **What the build has verified so far (2026-12-08).** `qgate-core`, `qgate-tools`, the host in `qgate-fronts`, the `ping` Service, and `crates/qgate` compile and pass their gates on rustc 1.100.1, the channel `rust-toolchain.toml` names: 49 tests, including one that launches `qgate serve --port 0` and calls `ping.now` over a socket, and one that refuses a request carrying an `Origin` header. The host is `axum 0.8.9` over `tokio`, and Entropy is drawn with `getrandom 0.4`; both were read at the pinned version and run. Verified by building: Cargo does not allow a lint override beside `lints.workspace = true` (AGENTS "Effect-free"). On this channel Cargo also warns that `rmcp` and `schemars` are declared and unused; both are pinned ahead of the code that needs them.
- **Not built, so not verified.** `qgate serve --stop`: §9 lists it as a shutdown path and §10 as a command, and the command answers that it is not built yet. The window, `mcp`, `list`, `help`, and the command line front.
- **The listings carry no JSON Schema yet.** §9's route table says `/tools` and `/services` list "Parameters and JSON Schema". They list Parameters only. The Schema arrives with the MCP adapter, the first Front that needs it (§5).
- **A killed host leaves `serve.json` behind.** §9's port policy asks a Module to tell a live pid from a dead one. That check is platform-specific and nothing in Qgate does it for a Module. What a Module can rely on is the port: if it cannot connect, the host is not there, whatever the file says. Whether the host should remove `serve.json` on a clean stop is not decided.
- **The `ping` Service is a stand-in.** It proves a Module can reach a Call. When `mailbox` lands it is deleted; whether `ping.now` returns as a health-check Call afterwards is decided then, not smuggled back in.
- **Chrome's Local Network Access prompts for loopback.** Since Chrome 142 (read in Chrome's and MDN's documentation on 2026-12-08, not tried in a browser here), a public web page needs the user's permission before it may fetch `127.0.0.1`, and the permission exists only in secure contexts. It is a second layer behind §9's "No web pages" rule, and it does not replace that rule: it is a browser's behaviour, not a property of the host.

- **"Send to…" is not a button menu yet.** `rune-kit`'s `context_menu(key, trigger, point)` takes an `Option<PointerPress>` and positions itself at that point: it is a right-click menu. A menu opened from a `⋯` button needs `Menu::new(key).trigger(button)` with its own open state in the Form. That is a design question for the first snapshot, not a missing piece.
- **`server/discover` from rmcp's default handler.** The specification makes it mandatory; whether the default `ServerHandler` answers it or the adapter must implement it is checked when the adapter is first written, since a missed probe fails every modern client.
- **`schemars` output satisfies every MCP client.** The specification requires `inputSchema` to be a JSON Schema object; `schemars` 1.x emits 2020-12. Real clients are the test (C5).
- **How OpenCode and Claude Code render a tool named `json_format`.** The naming rule is documented; the presentation is not.
- **Rune on this machine's toolchain.** Rune's rev wants 1.99.1. This machine has 1.99.1 as rustup's default but a separate 1.97.1 install earlier on `PATH`, so a bare `rustc` is 1.97.1. `rust-toolchain.toml` makes cargo choose; it has not been confirmed that the pinned build compiles here.
- **The `worker` action's value format in a catch-all rule.** The schema says a string; the Worker *name* is strongly implied by the documentation's note that renaming a Worker removes its route binding, but it is not stated verbatim.
- **Numeric MX priorities.** Read them from `GET /zones/{zone_id}/email/routing/dns`; never invent them.
- **Whether a later script upload drops a secret binding it omits.** Wrangler passes `keep_bindings` to preserve them, which suggests it does. Set any secret last.
- **`cf` CLI email commands.** No Email Routing command is documented; the exact command is unknown.
- **Whether `mail-parser` compiles on this toolchain.** Its MSRV is 1.98. `mailparse` (0BSD, MSRV 1.85) is the fallback. Neither is needed while the Worker extracts codes and links at ingest.
- **The `wireproxy` Windows build.** The release exists; nobody has run it here.
- **The D1 schema in §11.** It is a design proposal, not tested against D1. Run it once in a scratch database first.
- **Cloudflare enforcement of 2.2.1(j) against relay Workers.** The clause text is verified. No statement from Cloudflare about specific suspensions was found.

`qgate-core`, `qgate-tools`, the host in `qgate-fronts`, and the binary's dispatch exist and pass their gates. The window, MCP, the command line front, every Tool, and every Service do not exist yet.

## 13. Sources

Checked 2026-11-28 (Rune, MCP, clients, Rust modularity, prior art) and 2026-12-07 (Cloudflare mail, storage, auth, egress, datasets, the five temp-mail projects, the two gateways).

**Rune, at `86df731`** — read in a local clone of `anomalyco/rune`, branch `dev`:

- `README.md`: the eight-entry `[patch.crates-io]` table; "pin a rev of `dev`".
- `crates/rune/README.md` §App lifetime (`App::args`, `.windowless()`, `AppHandle::update` from any thread); §Requests off the main thread (`Latest`); §Multiple windows and overlays; §Agent tooling and §Testing an app headless (`App::headless_runtime`, `rt.find`, `rt.presented`); "Listing Rune's flags in an app-owned CLI"; §An external app crate and §Compatible edits and restart boundaries.
- `crates/rune/src/memo.rs`: "A view runs top to bottom every commit"; `memo(id, version, build)`.
- `crates/rune/src/tooling/args.rs`: `parse_split`, "unrecognised arguments become `extra_args`", `die` → `std::process::exit(2)`; `Args::parse` runs from `app.rs:1308`, lazily from `tooling.rs:151`, and from the `run_windows*` entry points through `window_args` — all lazy, none at process start.
- `crates/rune-core/src/task.rs`: `spawn(name, work: impl FnOnce() + Send + 'static)`.
- `crates/rune-register/src/lib.rs`: `slice!`, `register!`, `collect`; "A part is only collected if its crate is linked in".
- `crates/rune-kit/README.md` §The split, §App shell, `context_menu`.
- `crates/rune-cli/README.md` and `src/dev/mod.rs`: `rune dev` "running in watch-and-restart mode on Windows"; `src/dev/hot.rs`: a change outside the app crate's patch globs is a restart.

**MCP**

- Specification `2026-07-28`: `basic/transports/stdio.md`, `basic/transports/streamable-http.md`, `basic/versioning.md`, `server/discover.md`, `server/tools.md`; `schema/2026-07-28/schema.ts` — https://modelcontextprotocol.io/specification/2026-07-28 and https://github.com/modelcontextprotocol/modelcontextprotocol
- Changelogs `2025-03-26` (batching added) and `2025-06-18` (batching removed; structured output added).
- `rmcp` 3.12.0 — https://github.com/modelcontextprotocol/rust-sdk and https://docs.rs/rmcp — `ToolRouter` (`list_all`, `get`, `call`), `ToolCallContext` (`#[non_exhaustive]`), `AsyncTool` ("not dyn compatible"), `IntoTransport` over `(stdin(), stdout())`; MSRV 1.88.

**Clients**

- OpenCode MCP servers — https://opencode.ai/docs/mcp-servers/
- Claude Code — https://claude.com/docs/en/mcp and `/mcp-quickstart`
- Cursor — https://cursor.com/docs/mcp
- Claude Desktop — https://modelcontextprotocol.io/quickstart/user

**Rust modularity**

- `linkme` 0.3.38 — https://docs.rs/linkme — and `impl/src/declaration.rs`, `impl/src/linker.rs`.
- `inventory` 0.3.25 — https://github.com/dtolnay/inventory.
- Cargo Book — features (unification, optional dependencies) and resolver (`"3"` is the edition-2024 default; features unify per selected package) — https://doc.rust-lang.org/cargo/reference/
- `schemars` 1.x — https://docs.rs/schemars — emits JSON Schema 2020-12 by default.
- Rust Reference, "Dyn compatibility" — https://doc.rust-lang.org/reference/items/traits.html#dyn-compatibility
- `abi_stable` 0.11.3 (2023-10-12) — https://crates.io/crates/abi_stable
- `stabby` 72.1.16 — https://github.com/ZettaScaleLabs/stabby — the unstable-ABI and O(n) vtable passages.
- `libloading` 0.9.1 — https://docs.rs/libloading
- Microsoft `FreeLibrary` — https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-freelibrary
- `wasmtime` 51.0.0 — https://docs.wasmtime.dev/stability-platform-support.html and `/stability-wasm-proposals.html`; https://docs.rs/wasmtime
- `wasmi` 2.0.4 — https://github.com/wasmi-labs/wasmi
- `extism` 1.41.0 — https://github.com/extism/extism and issue #666.

**Cloudflare mail** (checked 2026-12-07)

- Email Routing enable and DNS — https://developers.cloudflare.com/api/resources/email_routing/subresources/dns/methods/create/ ; https://github.com/cloudflare/api-schemas/blob/main/openapi.json (`/zones/{zone_id}/email/routing/dns`) ; https://developers.cloudflare.com/email-service/configuration/domains/
- Catch-all rule — https://developers.cloudflare.com/api/resources/email_routing/subresources/rules/subresources/catch_alls/methods/update/
- Rule model, catch-all precedence, subaddressing, subdomains — https://developers.cloudflare.com/email-service/configuration/email-routing-addresses/ ; https://developers.cloudflare.com/email-service/configuration/subdomains/
- Email handler, `message.raw` single use, error handling and retry, `waitUntil` — https://developers.cloudflare.com/email-service/api/route-emails/email-handler/
- Limits and pricing — https://developers.cloudflare.com/email-service/platform/limits/ ; https://developers.cloudflare.com/email-service/platform/pricing/ ; https://developers.cloudflare.com/workers/platform/limits/
- Inbound authentication and RBL — https://developers.cloudflare.com/email-service/concepts/email-lifecycle/ ; https://developers.cloudflare.com/changelog/2025-06-30-mail-authentication/ ; https://developers.cloudflare.com/email-service/reference/postmaster/
- Wrangler's catch-all update command — https://github.com/cloudflare/workers-sdk/blob/main/packages/wrangler/src/email-routing/rules/update.ts

**Cloudflare Workers and storage** (checked 2026-12-07)

- Script upload, multipart metadata, bindings — https://developers.cloudflare.com/api/resources/workers/subresources/scripts/methods/update/ ; https://developers.cloudflare.com/workers/configuration/multipart-upload-metadata/
- Secrets — https://developers.cloudflare.com/api/resources/workers/subresources/scripts/subresources/secrets/methods/update/ ; https://developers.cloudflare.com/workers/configuration/secrets/
- workers.dev subdomain and Browser Integrity Check — https://developers.cloudflare.com/workers/configuration/routing/workers-dev/
- D1 create, query, limits, pricing, read replication — https://developers.cloudflare.com/api/resources/d1/subresources/database/methods/create/ ; https://developers.cloudflare.com/api/resources/d1/subresources/database/methods/query/ ; https://developers.cloudflare.com/d1/platform/limits/ ; https://developers.cloudflare.com/d1/platform/pricing/ ; https://developers.cloudflare.com/d1/best-practices/read-replication/
- KV and R2 limits and pricing — https://developers.cloudflare.com/kv/platform/limits/ ; https://developers.cloudflare.com/kv/concepts/how-kv-works/ ; https://developers.cloudflare.com/r2/platform/limits/
- Durable Object storage privacy — https://developers.cloudflare.com/durable-objects/api/sqlite-storage-api/
- Cron Triggers — https://developers.cloudflare.com/workers/configuration/cron-triggers/
- `postal-mime` 4.2.1, MIT-0, `dist/esm/` siblings — https://raw.githubusercontent.com/postalsys/postal-mime/master/package.json ; https://data.jsdelivr.com/v1/package/npm/postal-mime@4.2.1/flat
- `mail-parser` 1.0.4 (MSRV 1.98) and `mailparse` 0.19.0 (0BSD, MSRV 1.85) — https://docs.rs/mail-parser/latest/mail_parser/struct.MessageParser.html ; https://raw.githubusercontent.com/staktrace/mailparse/master/README.md

**Cloudflare authentication** (checked 2026-12-07)

- Create a token, restrict by IP, roll a token, token formats — https://developers.cloudflare.com/fundamentals/api/get-started/create-token/ ; https://developers.cloudflare.com/fundamentals/api/how-to/restrict-tokens/ ; https://developers.cloudflare.com/fundamentals/api/how-to/roll-token/ ; https://developers.cloudflare.com/fundamentals/api/get-started/token-formats/
- Permission names and scopes — https://developers.cloudflare.com/fundamentals/api/reference/permissions/
- Verify, list accounts, list zones — https://developers.cloudflare.com/api/resources/user/subresources/tokens/methods/verify/ ; https://developers.cloudflare.com/api/resources/accounts/methods/list/ ; https://developers.cloudflare.com/api/resources/zones/methods/list/
- Rate limits and error envelope — https://developers.cloudflare.com/fundamentals/api/reference/limits/ ; https://developers.cloudflare.com/fundamentals/api/troubleshooting/
- Environment variables and local files — https://developers.cloudflare.com/workers/wrangler/system-environment-variables/ ; https://developers.cloudflare.com/workers/local-development/environment-variables/
- The permission set the mailbox Service needs: `Zone Read`, `Zone Settings Write`, `Email Routing Rules Write`, `DNS Read` (zone-scoped); `Account Settings Read`, `Workers Scripts Write`, `D1 Write` (account-scoped). `Email Routing Addresses` is not needed, because nothing is forwarded.

**Egress and relays** (checked 2026-12-07)

- Cloudflare Self-Serve Subscription Agreement 2.2.1(j), 2.2.1(c), 2.7(e), and clause 8 — https://www.cloudflare.com/terms/
- Vercel Acceptable Use Policy and Fair Use Guidelines — https://vercel.com/legal/acceptable-use-policy ; https://vercel.com/docs/limits/fair-use-guidelines
- Cloudflare WARP: "WARP does not provide anonymity" — https://developers.cloudflare.com/warp-client/warp-modes/
- Worker TCP restrictions — https://developers.cloudflare.com/workers/runtime-apis/tcp-sockets/
- `wireproxy` (ISC), userspace WireGuard to SOCKS5 — https://github.com/pufferffish/wireproxy
- `sing-box` (GPL-3.0-or-later) and `xray-core` (MPL-2.0) — https://github.com/SagerNet/sing-box/blob/testing/LICENSE ; https://github.com/XTLS/Xray-core/blob/main/LICENSE ; https://sing-box.sagernet.org/configuration/inbound/ ; https://xtls.github.io/config/inbounds/socks.html
- `boringtun` has no Windows TUN; `gotatun` has `IpSend`/`IpRecv` — https://github.com/cloudflare/boringtun/blob/master/boringtun/src/device/mod.rs ; https://docs.rs/gotatun/latest/gotatun/tun/
- Chromium SOCKS5: no authentication, proxy-side DNS, TCP only — https://chromium.googlesource.com/chromium/src/+/HEAD/net/docs/proxy.md
- Playwright proxy option — https://playwright.dev/docs/network#http-proxy
- `reqwest` proxy per client, `ureq` per request — https://docs.rs/reqwest/latest/reqwest/struct.ClientBuilder.html ; https://docs.rs/ureq/latest/reqwest/struct.Proxy.html
- WireGuard configuration format — https://git.zx2c4.com/wireguard-tools/about/src/man/wg.8 ; https://www.wireguard.com/quickstart/

**Name and username data** (checked 2026-12-07)

- US SSA baby names (CC0) — https://www.ssa.gov/oact/babynames/ ; https://catalog.data.gov/dataset/baby-names-from-social-security-card-applications-national-data
- US Census 2010 surnames, 162,253 rows (public domain) — https://www.census.gov/topics/population/genealogy/data/2010_surnames.html ; https://www2.census.gov/topics/genealogy/2010surnames/names.zip
- EFF large wordlist, 7,776 words (CC BY 4.0) — https://www.eff.org/files/2016/07/18/eff_large_wordlist.txt
- Persian first names with romanisation (MIT / Apache-2.0) — https://github.com/mohammadhejazirad/persian-names ; https://github.com/farbodbj/persian-gender-by-name
- Iranian surname frequencies, 100,999 rows (Apache-2.0) — https://github.com/farbodbj/iranian-surname-frequencies
- Turkish names with frequencies (MIT) — https://github.com/mkozturk/turkishnames
- Arabic and South Asian lists — https://huggingface.co/datasets/takiuddinahmed/muslim-names-dataset ; https://github.com/ByteBaker/indian-names
- Excluded for provenance: `names-dataset` ("extracted from the Facebook massive dump (533M users)", per its own README) — https://github.com/philipperemy/name-dataset ; SecLists username lists (credential-enumeration wordlists).
- Embedding precedent: `petname` moved from `build.rs` to a proc macro for compile time — https://github.com/allenap/rust-petname

**Projects studied for what to borrow** (read 2026-12-07)

- `dreamhunter2333/cloudflare_temp_email` — schema `db/schema.sql`; inbound `worker/src/email/index.ts`, `storage.ts`; list and delete `worker/src/common.ts`; deploy docs `vitepress-docs/docs/en/guide/email-routing.md`, `common-issues.md`; code extraction `worker/src/mail_ai_processing/extract_code.ts`
- `Ghufrnainun/tempe-mail` — catch-all automation `src/cf/routing.ts`; redaction `src/api/redact.ts`
- `ridvan/spinupmail` — deduplication `packages/backend/src/modules/inbound-email/handler.ts`; caps `storage.ts`
- `akazwz/smail` — D1 metadata plus R2 body `worker/src/inbox.ts`; notification hub `worker/src/inbox-hub.ts`
- `hirotomasato/tempik` — minimal schema `src/db/schema.sql`
- `tashfeenahmed/freellmapi` (MIT) — registry `server/src/providers/index.ts`; routes `server/src/app.ts`; storage and encryption `server/src/db/index.ts`, `server/src/lib/crypto.ts`
- `decolua/9router` (MIT) — relay header contract `src/lib/network/netlifyRelay.js`; relay deploy routes `src/app/api/proxy-pools/*-deploy/route.js`; plugin allowlist `src/lib/mcp/stdioSseBridge.js:104`; advisories https://github.com/decolua/9router/security/advisories
- `B3hnamR/AutoZcoder` and `B3hnamR/Polygate` — relay contract `zcode_gateway/relay_deploy.py`, `backend/relay-deploy.ts`; loopback bridge `generator/sidecar_proxy.py`, `backend/socks-bridge.ts`; mail control plane `zcode_gateway/generator.py`, `backend/zai-mail.ts`; generator environment contract `backend/zai-generator.ts:372-420`

**Prior art**

- PowerToys runner (hard-coded module list in `src/runner/main.cpp`) — https://github.com/microsoft/PowerToys; Command Palette extensibility — https://learn.microsoft.com/en-us/windows/powertoys/command-palette/extensibility-overview
- DevToys command line tools — https://devtoys.app/doc/articles/extension-development/guidelines/command-line-tool.html; the pipe report — https://www.issoh.co.jp/tech/details/4356/
- Raycast MCP — https://manual.raycast.com/ai/mcp; manifest — https://developers.raycast.com/information/manifest
- Alfred Universal Actions — https://www.alfredapp.com/help/features/universal-actions/
- Tauri plugins — https://v2.tauri.app/plugin/ and `/learn/security/writing-plugin-permissions/`
- Zed extensions — https://zed.dev/docs/extensions; Lapce `volt.toml` — https://github.com/lapce/lapce/blob/master/lapce-proxy/src/plugin/wasi.rs
- Node-RED nodes — https://nodered.org/docs/creating-nodes/
- GNU coreutils exit status — https://www.gnu.org/software/coreutils/manual/html_node/Exit-status.html
