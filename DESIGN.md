# Qgate — design

How Qgate is built, and why it is built that way. The words are in [GLOSSARY.md](GLOSSARY.md), the scope in [PRODUCT.md](PRODUCT.md), the rules for working in the repo in [AGENTS.md](AGENTS.md).

External facts below were checked against their primary sources on 2026-11-28 and are listed with their sources in §11. The Rune revision checked was `86df731`.

## 1. The answer in one page

Qgate has one idea at its centre and everything else follows from it:

> **An Operation is a plain function. Every Front is a thin adapter in front of the same list of them.**

```
                    qgate-tools  (the list: one line per Tool)
                         │
          ┌──────────────┼──────────────────┐
          ▼              ▼                  ▼
   command line         MCP              window
   (qgate-fronts)   (qgate-fronts)   (crates/qgate, Rune)
          │              │                  │
          └──────────────┴──────────────────┘
                         │  call(operation, values, entropy) → Result | Error
                         ▼
                    qgate-core  (the contract: Tool, Operation, Parameter, Kind, Result)
                         │
          ┌──────────────┼──────────────┐
          ▼              ▼              ▼
   qgate-tool-json  qgate-tool-passgen  …   (plain Rust, no I/O)
```

A Tool knows nothing about the window, the command line, or MCP. A Front knows nothing about any particular Tool. Adding a Tool adds a crate and two lines. Removing one deletes them.

Five decisions carry the design, plus a sixth that exists to stop a second list being born. To overturn one, change this document first, on purpose, and then the code; never the code alone. Each is surprising without its reason and the result of a real trade-off, so each gets a section — D6's is the "Sections are derived" subsection of §7. D1, D2 and D4 are expensive to reverse once Tools exist; D3, D5 and D6 are cheap, and are recorded so nobody relitigates them by accident.

| # | Decision | Because |
|---|----------|---------|
| D1 | Tools are Rust crates compiled into the binary. Nothing is loaded at run time. | Rust has no stable ABI; the alternatives are an unmaintained crate or a WebAssembly runtime nobody needs yet |
| D2 | The contract lives in Qgate's own small core crate. `rmcp` is an adapter behind it, not the model. | `rmcp`'s router cannot be called without a live peer and its tool trait cannot be used as `dyn`; and it ships breaking releases every week or two |
| D3 | Tools are listed by hand in one function. No self-registration. | Self-registration hides what is in the build, cannot be iterated for tests, and its one benefit is saved by the composition root anyway |
| D4 | A Tool has no window code in v1. The Shell draws a Form from the Parameters. | A generated Form is the only way a new Tool gets a window with zero UI work, and it is what keeps Tools free of Rune |
| D5 | Connecting Tools is a one-step, typed Hand-off: a menu filtered by Kind, and pipes on the command line. No graph. | It is the smallest mechanism that connects any two Tools, and the only one with shipped precedent in this kind of app |
| D6 | A Section is not a thing a person manages. It exists exactly while some Tool names it. | Adding and removing Sections then costs nothing extra, and there is no second list to keep in step with the first |

## 2. The model

```
Tool
 ├─ id, name, section?, description
 └─ operations: [Operation]
      ├─ id, description
      ├─ parameters: [Parameter]      one of them may be the Main input
      ├─ accepts:  Kind?              None when the Operation only generates
      ├─ produces: Kind
      └─ needs_entropy: bool          the Front must supply Entropy (not a Parameter)
```

### Tool

The unit a person adds, removes, and opens. `json` and `passgen` are Tools. A Tool groups Operations that belong together and nothing more: two Tools never call each other and never share state.

### Operation

A synchronous function from values to a Result. It is the atom every Front offers. `json.format` is one. An Operation:

- reads no files, makes no requests, touches no clipboard, and reads no clock;
- never draws randomness of its own. An Operation that needs any (`passgen.generate`) declares it, and the Front supplies it as a value through `call`. Given the same inputs, including that value, an Operation always returns the same Result;
- returns a Result or a Failure, and never panics on user input. `call` itself catches a panicking Operation and returns an Internal error, so a bug in one Tool costs that call, not the process;
- does no input or output of its own.

These rules are what makes one Operation safe to offer to an agent without a permission system. An agent may run any Operation because no Operation can change anything. They are also what makes the parity tests possible: the same call must give the same Result on every Front, which is only true of a function with no hidden inputs.

### Randomness

`passgen.generate` cannot be a pure function, and `passgen` is one of the two reference Tools. The design does not bend the rule for it; it moves the impurity to the edge. An Operation that needs randomness sets `needs_entropy`. `call` then requires an `entropy` argument, a byte string the Operation treats as its only source of randomness, and rejects the call with a Usage error when it is missing. The Fronts draw 32 bytes; a command line pair must decode to at least 32 bytes or it is a Usage error, and an Operation that needs more than it was given returns a Failure rather than stretching it.

Each Front obtains that value in its own way, which is the only place the three differ:

| Front | Where `entropy` comes from |
|-------|----------------------------|
| window | drawn fresh from the operating system on every run; the run bumps the Tool's revision |
| command line | the operating system, on every run, unless the pair `entropy <hex>` is given after `--`, so a script can reproduce a Result; the window has no such control, so reproducibility is a command line feature. It is written like a Parameter because the command line has only one shape of pair, but it is not one: no Operation may have a Parameter named `entropy`, and the pair is a Usage error on an Operation that does not need it |
| MCP | the adapter draws from the operating system before each call that needs it |

An agent therefore never sees `entropy` in `inputSchema`; it is not a Parameter. A password is reproducible only by a person who deliberately supplied the value. `qgate help` for an Operation that needs Entropy prints the `entropy <hex>` pair, so a script author can learn it from the app itself; a value passed there lands in shell history and process listings, so it is for throwaway reproduction, not for real secrets. The window front and the MCP adapter take their entropy source as a function that defaults to the operating system and can be pinned, so a parity test can feed the same bytes to every leg.

### Parameter, Main input, Result, Kind

A Parameter has a name, a type drawn from a small fixed set (text, whole number, one of a list, on or off), a description, and an optional default. Each of the four maps onto exactly one control in the Form, one shape of value on the command line, and one JSON Schema type, so one description drives all three. A fifth type is added with the Tool that needs it, in `qgate-core`, once.

The **Main input** is the Parameter being transformed, if there is one. `json.format` has one; `passgen.generate` does not. It is the Parameter a Hand-off fills and a pipe feeds. Marking it, instead of guessing, is what lets the Hand-off menu be exact.

A **Result** has a **Kind** and a `sensitive` flag. v1 has one Kind, text. Structured data and raw bytes are added with the first Tool that needs them; nothing in the design assumes their absence beyond the menu's filter.

### Why `sensitive` is part of the Result and not a Tool setting

`passgen.generate` produces a password, so its Result is sensitive. But so is anything a later Hand-off makes from that password. A flag on the Tool could not express that; a flag on the value can, and a Hand-off in the window copies it forward — a pipe carries only the value (§8). Qgate itself then never stores a sensitive Result on disk and never writes one to a log. It does not stop a person from copying one to the clipboard on purpose; that is what the Result is for. In v1 nothing is stored between runs, so the flag gates nothing yet; it exists so the first persistence path — "Remembering between runs", later — already has the data.

## 3. The seams

Three seams matter. At each one, the thing on the left can be replaced without the thing on the right noticing.

| Seam | Left | Right | What crosses it |
|-----:|------|-------|-----------------|
| S1 | any Front | `qgate-core` | `call(Operation, values, entropy) → Result \| Error`, and the list of Tools for display |
| S2 | `qgate-core` | a Tool crate | the Tool's declaration and its Operations' functions |
| S3 | `qgate-fronts` | `rmcp` | MCP requests in, `CallToolResult`s out |

S1 and S2 are real seams with several implementations on each side: three Fronts, N Tools. S3 is not a substitutability seam — it has one adapter, which by the usual rule makes it a hypothetical one. It earns its place as a blast-radius seam instead: `rmcp` ships breaking releases weekly, and one file absorbs that churn so nothing else in Qgate ever hears about it. The same reasoning is why `qgate-tools` is its own crate rather than a function in `qgate-core` or of the binary: the composition root must be reachable by `qgate-fronts`, which may not depend on Rune, and by the binary, which links the fronts for dispatch while keeping every Rune import out of them. One crate for one function is the cheapest shape that satisfies both.

The **interface is also the test surface.** Every Operation is tested through `call`, the same way a Front uses it, so the tests survive any restructuring of a Tool's internals and prove what callers actually see.

What is deliberately *not* a seam: there is no trait for "a Front" and no plugin point for new ones. A fourth Front would be written directly against `qgate-core`, like the other three.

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
- **C is real but heavy.** `wasmtime` is at 51.0.0 with MSRV 1.97.0 and 26 default features. Its Component Model is "not at phase 4 in the standardization process". Zed and Lapce use it because they run *other people's* code.
- **A is first-class in Cargo.** With the resolver Cargo has used since edition 2024 (`"3"`, which keeps resolver 2's feature rules) features unify only within the selected package's build graph, so a per-Tool feature is a genuine composition mechanism if it is ever wanted.

### Decision

**A.** Every Tool is a workspace crate compiled into the one binary.

The thing B and C buy is adding a Tool without recompiling. The obvious rebuttal — dylibs built by the same compiler from the same workspace are ABI-compatible, so a plugin folder rebuilt alongside the app would work — is true and beside the point: rebuilding that folder is recompiling, so the dylib machinery would be paid in full to save one edited line and a `cargo build`. For Tools you write yourself, in a language you are already compiling, the trade buys nothing and costs a sandbox or an unstable ABI. If a Tool ever genuinely must arrive as a file (someone else's code, or code that must not be trusted), the seam to add it at is S2, as a second kind of Tool behind the same contract. Nothing in D2–D6 would change.

### What this costs

Removing a Tool is a rebuild. For the "I don't want this in my sidebar today" case, the answer is **Disable**: a persisted per-Tool switch that every Front respects. It is deliberately the first item after v1, not in it, because PowerToys, Lapce, and Node-RED all model removal-while-running as a state rather than a file operation, and v1 is too small to need it with two Tools.

## 5. D2 — Qgate owns the contract; `rmcp` is an adapter

### The alternative, and why it fails

The obvious design is to let `rmcp` be the model: annotate one method per Operation with `#[tool]`, get `inputSchema` for free, and build the CLI and window on `rmcp`'s macros and `ToolRouter`. That alternative is ruled out by what Qgate is, not by an SDK quirk: Qgate's contract is descriptor-driven — one runtime list of Parameters drives the Form, the command line, and `inputSchema` — while rmcp's macro path wants a compile-time argument struct per tool. Annotating per Operation would fork the one list into per-tool statics, which is exactly the coupling the design removes. Three verified facts close the remaining door:

1. `ToolRouter::call` needs a `ToolCallContext`, which is `#[non_exhaustive]` and requires a `RequestContext<RoleServer>` — a live peer. The command line has no peer.
2. `AsyncTool<S>` is documented "not dyn compatible", so Tools could not be held as `dyn` across crate boundaries even if the macros were otherwise usable.
3. `rmcp` released nine times in the nine weeks to 3.12.0, and 3.x is a breaking generation from 2.x. Building the contract on it would put that churn into every Tool crate.

### Decision

`qgate-core` defines the contract in plain Rust, with no dependency on `rmcp` or Rune:

- a `Tool` is data: id, name, section?, description, and its Operations;
- an `Operation` is data plus one `dyn`-compatible function;
- Parameter types derive `serde` and `schemars`, so each Operation carries its own JSON Schema.

`qgate-fronts` holds a single adapter, and it is honest to name it: rmcp's `ServerHandler` — its idiomatic server shape — with every Operation registered by hand from `qgate-core`'s list, not its macros and not its router. An MCP `tools/call` becomes `call(Operation, values, entropy)`, and a Result becomes a `CallToolResult` whose content is the Result's text; `structuredContent` arrives with the structured Kind, not before. The MCP server is tools-only and stateless, and runs each `call` inside `tokio::task::spawn_blocking` so a slow Operation cannot stall the connection loop.

At S1, `values` is pinned: a map of Parameter name to a core `Value` — the four Parameter types — with entropy as its own argument. Each Front converts into that map at its edge (JSON `arguments` from MCP, `name value` strings from the command line, typed controls from the Form), and the map is deserialised by `serde` into the struct each Operation declares, inside its callable. The erased callable is one `dyn`-compatible function per Operation — arguments and entropy in, a Result or an Error out — Usage, Failure, or Internal, since deserialising the values into the Operation's struct happens inside the callable, so a missing or ill-typed Parameter surfaces there as a Usage error — stored as `Box<dyn Runner + Send + Sync + 'static>`; the bounds are part of the contract because three consumers force them: rmcp's served handler, a shared registry read from tokio workers, and `rune::task::spawn`. Each Operation's JSON Schema is generated by `schemars` once, at construction, and carried as data. Core `Value` deserialises as its bare primitive, and an Operation's struct declares `deny_unknown_fields`, so a Parameter the descriptor lists but the struct lacks fails loudly instead of being dropped silently. The agreement runs both ways: a contract test asserts the struct's field set equals the descriptor's Parameter set, so a struct field the descriptor does not list — an input no Front could ever set — fails in the contract tests, before it can ship, not silently at every call. The erased callable itself is never written by a Tool: one generic constructor in `qgate-core` builds it from the Operation's typed function, and the callable it builds raises Usage for a missing or ill-typed value. The typed function takes the struct and the entropy bytes separately — entropy is never a field of the struct. The cost, stated whole: the adapter is the mapping table in §9, in one file; and `inputSchema` comes from one `schemars` derive per Parameter type instead of from `rmcp`'s macros. That is the price of one list driving three fronts, and it is smaller than the fork it replaces.

### MCP facts this rests on

- The current specification is `2026-07-28`. It removed the `initialize` handshake and sessions; every request carries its protocol version, and `server/discover` is the one method mandatory regardless of which capabilities a server declares (one that declares tools must also serve `tools/list` and answer `tools/call`). `rmcp` implements it and remains compatible with `2025-11-25` and earlier, which is what a dual-era server needs.
- stdio is newline-delimited JSON-RPC. The server "MUST NOT" write non-protocol data to stdout; stderr is free for logging. This is the same discipline the command line front needs.
- Batching was removed in `2025-06-18`. One request, one response.
- Tool annotations are "untrusted" by specification. They are documentation for a model, not a security boundary — which is exactly why the effect-free rule in §2, not annotations, is what makes it safe to expose an Operation.
- `rmcp`'s `IntoTransport` accepts any `AsyncRead + AsyncWrite` pair, so MCP can be served over an in-memory duplex in a test with no process and no socket. The parity tests use this.

### Why not the reverse — make MCP the only API?

Because an agent host is the least convenient caller for a human, and a command line is the most. Building the contract to MCP's shape optimises for the caller that needs it least.

## 6. D3 — one hand-written list

### The alternative

Rune ships `rune-register`, a self-registration macro on `linkme` (0.3.38) whose documentation says it exists "so new scenes, stories and knob groups don't all edit one central list". It would let each Tool crate register itself.

### Why the list wins anyway

| | Hand-written list | Self-registration |
|-|-------------------|-------------------|
| What is in the build | readable in one place | the transitive link graph; a crate is only collected if it is linked, so a Tool can vanish silently |
| Order | the order written | module-path order, fixed by `rune-register::collect` |
| Tests over "every Tool" | iterate the list | a second list, or global state |
| Toggling a Tool for a test | edit one line in a file already open | learn the registration mechanism first |
| Adding a Tool | one line here **and** a workspace member line | still one workspace member line, plus the registration |

Self-registration saves exactly one line per Tool and costs visibility, testability, and a silent-failure mode. `rune-register` is a month old at this revision and used nowhere else in Rune's own tree.

### Decision

`qgate-tools` exposes `pub fn tools() -> Vec<Tool>`. One line per Tool. It is the composition root: the only crate that depends on every Tool crate, and the only place a Tool is added.

This is the same choice Tauri made (`.plugin(init())`) and the opposite of PowerToys, whose runner holds a hard-coded list *and* requires touching several other files per module — the lesson being not "avoid a list" but "keep it to one list".

## 7. D4 — the Shell draws the Form

A Tool ships no window code. The Shell renders the open Tool from its description: a control per Parameter, Run, a result area with Copy and "Send to…".

This is what makes "add a Tool" cost zero UI work. It also happens to keep Tool crates free of Rune — with its eight-entry `[patch.crates-io]` table and git-pinned revision — so they stay quick to compile and test; the Panel escape keeps that true when a Tool needs custom UI.

### How a Tool is drawn

```
Sidebar                          Form
┌──────────────┐   ┌─────────────────────────────────────┐
│ Data         │   │ JSON · format                        │
│   JSON       │   │ ┌─────────────────────────────────┐ │
│              │   │ │  Main input (text)               │ │
│ Security     │   │ └─────────────────────────────────┘ │
│   passgen    │   │ indent  [ 2 ▾ ]   sort keys [ on ] │
│              │   │              [ Run ]  [ ⋯ ]        │
│              │   │  ⋯ opens the Hand-off menu         │
│              │   │ ┌─────────────────────────────────┐ │
│              │   │ │  Result (text)                   │ │
│              │   │ └─────────────────────────────────┘ │
└──────────────┘   └─────────────────────────────────────┘
```

`rune-kit` supplies the shell (`Sidebar`, `SplitView`, `Toolbar`), `TextInput`/`TextArea`, `Select`, `Switch`, and `Menu` (via `Menu::new(key).trigger(button)`) for "Send to…".

### Sections are derived

A Section has no record of its own. It is a name a Tool carries, and the sidebar shows one Section per distinct name, in the order the Tools are listed, with the Tools that named it beneath. That is the whole of D6.

You asked to add and remove parts *and sections* whenever you want. This gives you that without a Section ever being something you edit: add a Tool naming a new Section and the Section appears; remove the last Tool in a Section and it goes; move a Tool between Sections by changing one word in its declaration. Rename a Section by changing that word in each of its Tools.

What it cannot do, deliberately: show an empty Section, or put Sections in an order the Tools do not imply. An empty Section is a dead label in a sidebar, and if ordering ever matters, a `section_order` in the Tool declarations is a small change made then. The alternative, a managed list of Sections that Tools point at by id, needs a place to live, a rename path, and a rule for a Tool that names a Section nobody created. It buys an empty label.

### Window defaults

The small questions a Form raises, answered once so no Front invents its own answer:

- **Nothing stored between runs in v1.** Parameter values and Results live in memory and are gone when the window closes. Per-Tool state that persists is a later item, taken with the first Tool that clearly wants it.
- **First launch** opens the first Tool in the list, so the window is never an empty shell.
- **Theme** follows the system, light or dark.
- **Copy** writes the Result's text to the clipboard. A Sensitive Result can be copied; that is its purpose. Qgate only refuses to *keep* it.
- **A large Result** is shown in a scrolling area and never truncated. A Result that will not fit is the Operation's business, not the Shell's.
- **Keyboard** reaches every control in order, Enter runs from the last Parameter — on a Tool whose Operation needs Entropy, Enter gives a fresh Result — and Escape closes the Hand-off menu.
- **Title and identity.** The window is titled `Qgate`.
- **Accessibility** rides on Rune: every control carries a role and a label from its Parameter, every icon-only button is labelled, and text follows the system size. Nothing custom is built for it in v1; the headless tree (`--tree`) shows what a screen reader would get.

### State, per Tool

Rune's `memo(id, version, build)` reuses a subtree until `version` changes, and its documentation is explicit that "a view runs top to bottom every commit". So state is split one struct per Tool, holding every mutable thing a handler can read — that Tool's Parameter values, its pending run, its last Result, and its Hand-off menu's open state — behind one revision counter. Which Tool is open, and any pending Hand-off prefill, live in one Shell-level struct beside the per-Tool map, under the same rule. The Form is built under `memo(format!("{tool}/form"), tool_state.revision, …)`. Editing `json` bumps only `json`'s revision, so `passgen`'s Form is not rebuilt. The window's theme, scale, and reduced-motion setting need no place in `version`: Rune folds the window environment into every memo itself.

### Running an Operation

The UI thread never runs an Operation. Run hands it to `rune::task::spawn`, which takes a plain `FnOnce() + Send + 'static` closure on a shared worker pool, and the answer lands in `poll` — the pattern Rune documents for `Latest`. A run carries a sequence number; an answer whose number is not the current one is dropped, so a slow `format` cannot overwrite a faster one that was started later.

### Headless by default

Rune renders the same tree offscreen. The window declares scenes for every state worth seeing (empty, filled, Result, Failure, Send-to open, sensitive Result), and `--list-scenes`, `--snap`, `--tree`, and `--script` render and drive them. Tests assert on state and presented rects, never pixels.

### When a Form is not enough

A diff viewer, a tree, or a chart needs a **Panel**: custom window code for one Tool. It is a later, deliberate exception. A Panel lives in `crates/qgate` behind a `match` on the Tool id — never in the Tool crate — because a Tool crate must not depend on Rune. The Operation remains the thing every Front calls; the Panel is only another way to drive it.

## 8. D5 — Hand-off

### Options considered

| | One-step typed Hand-off | Saved pipelines | Visual graph |
|-|------------------------|------------------|--------------|
| Connect any two Tools | yes | yes | yes |
| Work on the command line | a pipe, free | a new concept | a new concept |
| Reachable by an agent | already is (it calls two tools) | a composite tool | a composite tool |
| UI work in v1 | one menu | an editor and a model for "a pipeline is a Tool" | a canvas |

### Decision

**Hand-off, one step at a time.**

- In the window: a Result has a "Send to…" menu listing every Operation whose Main input accepts the Result's Kind, across all Tools. Choosing one opens that Tool with the value filled in.
- On the command line: an Operation with a Main input takes it from the command line when it is given there, and otherwise reads it from stdin when stdin is not a terminal. If the Main input is given on the command line, stdin is never read and never errors — under mintty every interactive stdin looks like a pipe, so a readable stdin cannot mean it was meant. `qgate json minify -- | qgate json validate --` is a Hand-off.
- Over MCP: an agent chains by calling two tools. Nothing to build.
- The menu is fine at two Tools and unusable at thirty; when the list outgrows a menu it gains type-to-filter, and not sooner.

The menu is Alfred's Universal Actions model: typed content, and a list of actions filtered by that type. The pipe is the Unix filter model. Both are proven; neither needs a graph.

### The rule that makes it exact

A Hand-off is allowed iff the receiving Operation has a Main input whose Kind equals the Result's Kind. No conversion, no coercion, no "probably fits". An Operation with no Main input (`passgen.generate`) is never a Hand-off target and never appears in the menu; it is where a chain starts, not where one continues. In v1 every Result is text and every Main input is text, so the filter lets every Main input through — which is why v1 ships the *mechanism* (the declaration, the filter, the mark carried forward in the window) with a trivial filter, and the first structured-data Tool is what makes the filter real.

### stdin is where this goes wrong

DevToys 2 accepts piped input by design, yet a third-party report on v2.0.9.0 for macOS found that a pipe was treated as stray arguments and the command failed. Whatever the cause, it is the failure mode to expect when a command line is a second front on a shared core. So input handling is a tested contract, not an implementation detail. The pipe transport has two halves: stdout carries the Result followed by exactly one newline, and a single trailing newline on stdin is transport, stripped before the Operation sees the value. Empty input is input like any other — the Operation sees the empty text and classifies it, usually a Failure — because empty and missing are different things. Also tested: input without the trailing newline, and input that is not UTF-8 — undecodable bytes never reach an Operation as text, so that is a Usage error (exit 2), not a Failure. The raw-bytes Kind, when it arrives, bypasses both halves. One quirk is accepted: under mintty on Windows, a child's stdin is a pipe even interactively, so `qgate json format` with neither a Parameter nor a redirect waits on stdin instead of erroring.

### Exit status

| Code | Meaning |
|-----:|---------|
| 0 | a Result; or a front that ended cleanly (`list`, `help <tool>`, `mcp` shutdown, closed window) |
| 1 | a Failure: the Operation ran and rejected its input |
| 2 | a Usage error: unknown Tool or Operation, missing or malformed Parameter, wrong Kind on a pipe, input that is not UTF-8 |
| 3 | an Internal error |

The result goes to stdout, the reason to stderr. This matches the GNU convention where 0 is success and nonzero is failure.

## 9. The three Fronts

### Command line

```
qgate, qgate gui                            open the window
qgate list                                  every Tool and Operation, one `<tool> <operation>` per line
qgate help <tool>                           the Tool's Operations
qgate help <tool> <operation>               its Parameters, derived
qgate mcp                                   serve MCP over stdio until stdin closes
qgate <tool> <operation> [-- name value…]
```

`qgate gui` also opens the window and is the explicit form, for scripts and shortcuts. Parameters are bare `name value` pairs after `--`, and every Qgate word is bare too (`gui`, `mcp`, `list`, `help`, `schema`). `--` and the pairs are optional: an Operation whose Main input comes from a pipe can be run with no pairs at all, and even without `--`. Rune's flag parser runs over the whole of argv in every debug build and in every release build with the `tooling` feature, consuming or exiting on its own flags (`--snap`, `--scene`, `--at`, `--scale`, `--theme`, `--size`, `--help` included) and passing every other word through to the app. The `mcp` and command line fronts never invoke it, so a bare-pair grammar is not strictly forced — but it is right anyway: it needs no per-Parameter alias table, so the command line is derived entirely from the Parameters, the same source as the Form and `inputSchema`, and no Parameter can be mistaken for a flag on the window path. A name given twice on one command line is a Usage error (exit 2), never a silent overwrite.

`gui`, `mcp`, `list`, `help`, and `schema` are the command line's reserved words — `schema` stays reserved for the later subcommand of the same name. The registry rejects a Tool id that collides with any of them. An unknown first word, or bare `help`, prints a one-screen usage to stderr and exits 2; every other Usage error exits 2 as well. `qgate mcp` serves until stdin closes — the shutdown signal — then exits 0.

### MCP

`qgate mcp` serves stdio. Every Operation becomes one MCP tool named `<tool>_<operation>`, with the Operation's description and JSON Schema as `inputSchema`. A Result returns as its text (structuredContent arrives with the structured Kind, §5); a Failure returns as a tool error (`isError: true`) with the message, because `rmcp` documents that protocol errors are "rendered opaquely" and the caller never sees them. A Usage error returns as JSON-RPC `invalid_params`; the specification's own example returns the same code for an unknown tool, so the two share `-32602` over MCP by design, as they share exit 2 on the command line. Losing the message to opaque rendering is acceptable here because the remedy — the Parameter the schema wants — is already in the `inputSchema` the agent holds; a Failure is well-formed input the Operation rejected, with no schema to consult, so its message must travel in-band.

`rmcp` exposes `ToolRouter::list_all()` and `get()`, but they are not used for dispatch (see D2); the adapter registers each Operation by hand from `qgate-core`'s list. The spec's optional human-readable `title` on a tool carries the Operation's Tool's name when the adapter is written, and the server's `serverInfo` name is `qgate`.

### The window

The binary reads its first argument. No argument, or `gui`, opens the window; anything else goes to `qgate-fronts`. This matters: `rune::run`, `App::run`, and the first call to `rune::extra_args()` all run Rune's parser, and that parser calls `std::process::exit(2)` on a malformed flag. The `mcp` and command line fronts therefore never call into Rune at all.

### Parity

One table, one truth. The parity tests run each row.

| | window | command line | MCP |
|---|--------|--------------|-----|
| lists every Tool and Operation | sidebar | `list` | `tools/list` |
| names an Operation | click | `<tool> <operation>` | `<tool>_<operation>` |
| passes Parameters | Form controls | `name value` pairs | `arguments` |
| passes a Main input | text field | the Parameter, else stdin | `arguments` |
| supplies Entropy | drawn fresh on every run | drawn from the OS, or the pair `entropy <hex>` | drawn by the adapter |
| returns a Result | result area | stdout | the Result's text |
| returns a Failure | inline message | stderr, exit 1 | `isError: true` |
| returns a Usage error | cannot (the Form is valid by construction) | stderr, exit 2 | JSON-RPC `invalid_params` |
| returns an Internal error | inline message | stderr, exit 3 | JSON-RPC `internal_error` |

## 10. What is verified and what is not

Every external claim in this document was checked on 2026-11-28 against the source named in §11. These were not verified, and the design names them so they are checked when first relied upon:

- **"Send to…" is not a button menu yet.** `rune-kit`'s `context_menu(key, trigger, point)` takes an `Option<PointerPress>` and positions itself at that point: it is a right-click menu. A menu opened from a `⋯` button needs `Menu::new(key).trigger(button)` with its own open state in the Form. That is a design question for the first snapshot, not a missing piece.
- **`server/discover` from rmcp's default handler.** The specification makes it mandatory; whether the default `ServerHandler` answers it or the adapter must implement it is checked when the adapter is first written, since a missed probe fails every modern client.
- **`schemars` output satisfies every MCP client.** The specification requires `inputSchema` to be a JSON Schema object; `schemars` 1.x emits 2020-12. Real clients are the test (C5).
- **How OpenCode and Claude Code render a tool named `json_format`.** The naming rule is documented; the presentation is not.
- **Rune on this machine's toolchain.** Rune's rev wants 1.99.1. This machine has 1.99.1 as rustup's default but a separate 1.97.1 install earlier on `PATH`, so a bare `rustc` is 1.97.1. `rust-toolchain.toml` makes cargo choose; it has not been confirmed that the pinned build compiles here.

Nothing has been compiled. No code exists.

## 11. Sources

Checked 2026-11-28.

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
- Claude Code — https://code.claude.com/docs/en/mcp and `/mcp-quickstart`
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

**Prior art**

- PowerToys runner (hard-coded module list in `src/runner/main.cpp`) — https://github.com/microsoft/PowerToys; Command Palette extensibility — https://learn.microsoft.com/en-us/windows/powertoys/command-palette/extensibility-overview
- DevToys command line tools — https://devtoys.app/doc/articles/extension-development/guidelines/command-line-tool.html; the pipe report — https://www.issoh.co.jp/tech/details/4356/
- Raycast MCP — https://manual.raycast.com/ai/model-context-protocol; manifest — https://developers.raycast.com/information/manifest
- Alfred Universal Actions — https://www.alfredapp.com/help/features/universal-actions/
- Tauri plugins — https://v2.tauri.app/develop/plugins/ and `/learn/security/writing-plugin-permissions/`
- Zed extensions — https://zed.dev/docs/extensions/developing-extensions; Lapce `volt.toml` — https://github.com/lapce/lapce/blob/master/lapce-proxy/src/plugin/wasi.rs
- Node-RED nodes — https://nodered.org/docs/creating-nodes/node-js
- GNU coreutils exit status — https://www.gnu.org/software/coreutils/manual/html_node/Exit-status.html
