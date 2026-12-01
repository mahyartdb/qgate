# qgate rules

Read [GLOSSARY.md](GLOSSARY.md) for the words, [PRODUCT.md](PRODUCT.md) for the scope, and [DESIGN.md](DESIGN.md) for the construction and the reasons behind it. Use the glossary's words in code, docs, messages, and commit subjects.

Nothing in the repo exists yet beyond these four documents. The layout and rules below are the design; follow them when creating the first code. Build in dependency order: `qgate-core`, then one Tool crate with its tests, then `qgate-tools`, then `qgate-fronts`, then `crates/qgate`. Each step compiles and passes its own tests before the next begins.

## Layout

```
Cargo.toml                  workspace root; Rune's [patch.crates-io] table lives here and only here
rust-toolchain.toml         the channel Rune's rust-toolchain.toml names at the pinned rev, or newer
crates/
  qgate-core/               the contract and the registry. No UI, no MCP, no argument parsing.
  qgate-tools/              the composition root: one function returning every Tool, one line each.
  qgate-tool-<id>/          one crate per Tool: logic and its descriptor only.
  qgate-fronts/             the command line and MCP. Depends on core and rmcp. Never on Rune.
  qgate/                    a library and a binary: argument dispatch, the window, the Shell. The only Rune code. The library target is what its own tests drive.
```

Dependency rules rustc cannot check for you:

- A Tool crate depends on `qgate-core` and its own libraries. Never on `rune`, `rmcp`, `tokio`, another Tool crate, or `qgate-fronts`.
- Tools never call each other. Composition between Tools happens only as a Hand-off. Code two Tools share moves into a plain library crate that both depend on.
- `qgate-core` depends on nothing from this workspace.
- Only `crates/qgate` imports `rune` or `rune_kit`. Only `crates/qgate-fronts` imports `rmcp`.
- The UI thread never runs an Operation. The window hands it to `rune::task::spawn`, which takes a plain `FnOnce() + Send + 'static` closure (not a future), and collects the answer in `poll`.

## Adding a Tool

1. Create `crates/qgate-tool-<id>` as a library crate.
2. Declare the Tool (id, name, optional Section, one-line description) and its Operations, marking the Main input and setting `needs_entropy` on any Operation that needs it.
3. Test every Operation through `qgate-core`'s `call`, the same way a Front calls it: the good path, and the exact Failure message for bad input.
4. Add the crate to `members` in the root `Cargo.toml`, and one line to the list in `qgate-tools`.
5. Run every gate below. The contract tests run over the whole list and fail on a duplicate or malformed id.

Nothing else changes. If a change makes you edit a second Tool, a front, or the core contract to add an ordinary Tool, stop and re-read DESIGN.md §6 and §3: the list is the only place a Tool is added, and a new Tool has no reason to widen a seam.

Removing a Tool is the reverse: delete the crate and the two lines.

## Changing a Tool

Change the crate. The contract and parity tests then tell you what broke: a renamed Operation or a changed Parameter fails every caller of the old shape.

- A Tool's or Operation's id is public: the command line takes it, and an agent sees `<tool>_<operation>`. Renaming one breaks scripts and agent configs that used the old name. Change behaviour freely; rename deliberately.
- Adding a Parameter with a default, or adding an Operation, breaks nobody; adding one without a default breaks every caller that omits it.
- Removing a Parameter, or changing a Parameter's type, is a rename in effect. It breaks every caller.

## Naming

- Tool id: a kebab-case noun matching `[a-z][a-z0-9-]*`. Operation: a kebab-case verb with the same pattern. Full id `<tool>.<operation>`. The agent sees `<tool>_<operation>`: Qgate's own rewrite joins with `_`, and the registry additionally rejects two full ids whose `[a-z0-9]`-only projections are equal — stricter than the flattest documented rewrite, as headroom against undocumented ones.
- An Operation is a verb; what varies is a Parameter. `hash.digest` with an `algorithm` Parameter, not `hash.sha256`.
- The registry rejects, at startup: duplicate ids, ids outside the pattern, ids that collide after the agent-facing rewrite, the command line's reserved words (`gui`, `mcp`, `list`, `help`, `schema`), and any Parameter named `entropy`, which is reserved for supplied Entropy.
- Write each description for two readers at once, a person and a model: what it does, what the input must look like, what comes back. No marketing.
- Element keys in the window are prefixed with the Tool id (`json/input`, `json/run`, `json/output`, `json/hand-off`, `json/param/<name>`). Keys address elements in scripts, tests, and accessibility ids, so two Tools must never share one.

## The contract

- An Operation is a synchronous function from values to values. It reads no files, makes no requests, touches no clipboard, and reads no clock. It never draws randomness of its own: one that needs any declares `needs_entropy`, and `call` supplies it as an `entropy` argument the Front provides.
- An Operation returns a Result or a Failure. It never panics on user input and never does input or output. `call` catches a panicking Operation and returns an Internal error instead of letting it kill the process — which requires `panic = "abort"` to stay unset in every profile. Usage errors come from `call` and the registry; an Operation itself never raises one.
- Everything a Tool hands to `qgate-core` is `Send + Sync + 'static`; the served rmcp handler, a shared registry, and `rune::task::spawn` all force it.
- Mark a Result `sensitive` when it must not be stored. A Hand-off in the window carries the mark forward; a pipe carries only the value.
- `stdout` carries only the result (command line) or protocol messages (MCP). Diagnostics go to `stderr`. A stray `println!` in either path breaks pipes and agents.

## Working with Rune and rmcp

- Both are pinned and both move fast. Read the API at the pinned rev, never from memory or from another framework. An API name you have not seen in the source at the pinned rev does not exist.
- Rune: every Rune line in the root manifest names one URL and one rev. Bump them together against Rune's own root `Cargo.toml`, then run `rune check`.
- rmcp: releases are frequent and breaking. It sits behind the adapter in `qgate-fronts`; change nothing outside that file when bumping it, and run the parity tests.
- On Windows `rune dev` restarts on change rather than patching live. Do not design around live patching.
- `tooling` is Rune's own cargo feature (its `hot` feature enables the same parsing). It is what makes a release build accept `--snap`, `--tree`, `--list-scenes`, and `--script`; debug builds always do. The binary enables it, so headless checks work on a release build.
- Rune's flag parser consumes its own flags (`--snap`, `--scene`, `--at`, `--scale`, `--theme`, `--size`, `--help`), exits on one that is missing its value, and hands every other word — unknown `--words` included — to the app as `rune::extra_args()`; it runs inside `rune::run`, `App::run`, the `run_windows*` entry points, and the first call to `rune::extra_args()`. The `mcp` and command line fronts never call any of those, which is why they live in `qgate-fronts` with no Rune dependency; the binary dispatches on its first argument before touching Rune. Qgate's parameters are still bare `name value` pairs after `--`, derived from the Parameters with no per-Operation aliases, so the three fronts share one grammar and no Parameter can be mistaken for a Rune flag on the window path. Only the window front reads `rune::extra_args()`.

## Gates

Run all of these before calling anything done:

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests that matter most, and where they live:

- **Contract tests** (`qgate-tools/tests`): every id is unique and well-formed; every Operation runs with minimal valid input — Parameter defaults, an empty Main input, and pinned entropy when the Operation needs it — and the outcome is a Result of the declared Kind or a Failure. The same tests assert the struct's field set equals the descriptor's Parameter set, both directions. The teeth are the id and Kind checks; a Failure is acceptable here because `call` already turns a panic into an Internal error, which the test counts as a failure.
- **Parity tests** (`qgate-fronts/tests`): the same call through the command line and through MCP over an in-memory pipe gives the same Result — for an Operation that needs Entropy, with the same entropy supplied to both — and a pipe equals a Hand-off in value, though a pipe carries no Sensitive mark. The window leg of parity is tested in `crates/qgate` with `App::headless_runtime`, because only that crate can build a window.
- **Pipes** (`qgate-fronts/tests`): input with and without a trailing newline, input whose correct Result ends in a newline, empty input, and input that is not UTF-8.
- **Effect-free** (`qgate-tools/tests`): holds an allow-list of crates a Tool crate may depend on, and fails if any Tool crate's `Cargo.toml` names one that is not on it. `std::fs` and `std::net` have no crate to list, so this test is the backstop and review against the contract's rules (PRODUCT C8) is the real check. A workspace-root `clippy.toml` names the banned items — functions (`std::fs::read`, `std::time::Instant::now`) under `disallowed-methods`, types (`std::fs::File`, `std::net::TcpStream`) under `disallowed-types` — and applies workspace-wide, because clippy config cannot be scoped per crate upward; the non-Tool crates opt out explicitly with `disallowed_methods = "allow"` and `disallowed_types = "allow"` under `[lints.clippy]` in their `Cargo.toml`, so the fronts keep `std::process::ExitCode`.

For any change to the window:

```
cargo run -p qgate -- gui --list-scenes
cargo run -p qgate -- gui --snap out/<scene>.png --scene <scene> --theme light --scale 2
cargo run -p qgate -- gui --snap out/<scene>.png --scene <scene> --theme dark --scale 2
cargo run -p qgate -- gui --tree out/<tree>.json
```

`out/` must exist. Give every state worth seeing a scene — at least empty, filled, result, Failure; DESIGN §7 lists the full set. Open both PNGs and read the tree before claiming a screen works.

## Deliberate choices — do not "fix" these

- No self-registration (no `linkme`, no `rune-register`). The list in `qgate-tools` is the single place a Tool is added.
- No run-time loading of Tools, native or WebAssembly.
- No per-Tool window code in v1. The Shell draws a Form from the Parameters. A Panel is a later, deliberate exception and lives in `crates/qgate`, never in a Tool crate.
- The deliberate choices above are cheap to overturn only if DESIGN.md is changed first; do not reverse one in code alone.
- One binary. The first argument selects the front.
- Operations have no side effects. Do not add a file, network, or clipboard call to an Operation to "save the caller a step".
