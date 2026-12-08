# qgate rules

Read [GLOSSARY.md](GLOSSARY.md) for the words, [PRODUCT.md](PRODUCT.md) for the scope, and [DESIGN.md](DESIGN.md) for the construction and the reasons behind it. Use the glossary's words in code, docs, messages, and commit subjects.

Nothing in the repo existed beyond these four documents when they were written; the first code is now in, and the build order below is the record of how it grew. The layout and rules are the design; follow them when creating more. Each step compiles and passes its own tests before the next begins. Services come after the first Tool works end to end: `qgate-service-mailbox` needs a running host, and a host needs a Front that already serves something.

## Layout

```
Cargo.toml                  workspace base; Rune's [patch.crates-io] table lives here and only here
rust-toolchain.toml         the channel Rune's rust-toolchain.toml names at the pinned rev, or newer
crates/
  qgate-core/               the contract and the registry. No UI, no MCP, no HTTP, no argument parsing.
  qgate-tools/              the composition root: one function for Tools, one for Services, one line each.
  qgate-tool-<id>/          one crate per Tool: logic and its descriptor only.
  qgate-service-<id>/       one crate per Service: logic, its descriptor, and its state.
  qgate-fronts/             the command line, MCP, and the host's local API. Depends on core, rmcp, axum, and tokio. Never on Rune.
  qgate/                    a library and a binary: argument dispatch, the window, the Shell. The only Rune code. The library target is what its own tests drive.
```

Dependency rules rustc cannot check for you:

- A Tool crate depends on `qgate-core` and its own libraries. Never on `rune`, `rmcp`, `tokio`, `reqwest`, another Tool, a Service, or `qgate-fronts`.
- A Service crate depends on `qgate-core`, an HTTP client, a process library where it needs one, and its own libraries. Never on `rune`, `rmcp`, another Service, another Tool, or `qgate-fronts`. Code two Services share moves into a plain library crate that both depend on.
- Tools never call each other, and Services never call each other. Composition between them happens only as a Hand-off. Code two Tools share moves into a plain library crate that both depend on.
- `qgate-core` depends on nothing from this workspace.
- Only `crates/qgate` imports `rune` or `rune_kit`. Only `crates/qgate-fronts` imports `rmcp`.
- The UI thread never runs an Operation or a Call. The window hands it to `rune::task::spawn`, which takes a plain `FnOnce() + Send + 'static` closure (not a future), and collects the answer in `poll`.

## Adding a Tool

1. Create `crates/qgate-tool-<id>` as a library crate.
2. Declare the Tool (id, name, optional Section, one-line description) and its Operations, marking the Main input and setting `needs_entropy` on any Operation that needs it.
3. Test every Operation through `qgate-core`'s `call`, the same way a Front calls it: the good path, and the exact Failure message for bad input.
4. Add the crate to `members` in the root `Cargo.toml`, and one line to `tools()` in `qgate-tools`.
5. Run every gate below. The contract tests run over the whole list and fail on a duplicate or malformed id.

Nothing else changes. If a change makes you edit a second Tool, a front, or the core contract to add an ordinary Tool, stop and re-read DESIGN.md §6 and §3: the list is the only place a Tool is added, and a new Tool has no reason to widen a seam.

Removing a Tool is the reverse: delete the crate and the two lines.

## Adding a Service

1. Create `crates/qgate-service-<id>` as a library crate.
2. Declare the Service and its Calls, marking the Main input, `needs_entropy`, and each Call's `effects`. Every Call declares at least one effect; a Call that declares none belongs in a Tool.
3. Put its state in one file under `%APPDATA%\qgate\`, named after the Service. Read it at construction, write it after every change, and never hold a second copy in memory that can disagree with the file.
4. Test every Call through `call` against a fake: a fake Cloudflare and a fake D1 for `mailbox`, a fake process for `egress`. A Service test that reaches the network is a broken test.
5. Add the crate to `members` in the root `Cargo.toml`, and one line to `services()` in `qgate-tools`.
6. Run every gate below.

A Service must not start to do a Module's work. It does not spawn a Module, read a Module's files, parse a Module's output, or keep a Module's workflow. If a Service needs to know what a Module is doing, the Module tells it through a Call. Re-read DESIGN.md §9 "What a Service is for" before adding a Call that seems to reach outside the plumbing.

Removing a Service is the reverse: delete the crate and the two lines.

## Changing a Tool or a Service

Change the crate. The contract and parity tests then tell you what broke: a renamed Operation or Call, or a changed Parameter, fails every caller of the old shape.

- A Tool's, Service's, Operation's or Call's id is public: the command line takes it, the local API takes it in the path, and an agent sees `<tool>_<operation>`. Renaming one breaks scripts and agent configs that used the old name. Change behaviour freely; rename deliberately.
- Adding a Parameter with a default, or adding an Operation or Call, breaks nobody; adding one without a default breaks every caller that omits it.
- Removing a Parameter, or changing a Parameter's type, is a rename in effect. It breaks every caller.
- Adding an effect to a Call that had none turns a Tool into a Service. That is a different thing, and the registry rejects it; move the code rather than adding the flag.

## Naming

- Tool and Service id: a kebab-case noun matching `[a-z][a-z0-9-]*`. Operation and Call: a kebab-case verb with the same pattern. Full id `<tool>.<operation>`. The agent sees `<tool>_<operation>`: Qgate's own rewrite joins with `_`, and the registry additionally rejects two full ids whose `[a-z0-9]`-only projections are equal — stricter than the flattest documented rewrite, as headroom against undocumented ones.
- An Operation is a verb; what varies is a Parameter. `hash.digest` with an `algorithm` Parameter, not `hash.sha256`.
- The registry rejects, at startup: duplicate ids, ids outside the pattern, ids that collide after the agent-facing rewrite, the command line's reserved words (`gui`, `serve`, `mcp`, `list`, `help`, `schema`), any Parameter named `entropy`, which is reserved for supplied Entropy, an Operation that declares effects, a Call that declares none, and an effect name outside `net`, `fs`, `proc`, `clock`.
- Write each description for two readers at once, a person and a model: what it does, what the input must look like, what comes back. No marketing.
- Element keys in the window are prefixed with the Tool or Service id (`json/input`, `json/run`, `json/output`, `json/hand-off`, `json/param/<name>`). Keys address elements in scripts, tests, and accessibility ids, so two entries must never share one.

## The contract

- An Operation is a synchronous function from values to values. It reads no files, makes no requests, touches no clipboard, and reads no clock. It never draws randomness of its own: one that needs any declares `needs_entropy`, and `call` supplies it as an `entropy` argument the Front provides.
- A Call is the same shape with declared `effects`. The declaration is what the Fronts read and what review checks; nothing enforces it at run time. A Call that reads the clock, waits, or retries declares `clock` or `net` as it needs them, and a Call's error messages name the thing that failed at the caller's level.
- An Operation or Call returns a Result or a Failure. It never panics on user input and never does input or output. `call` catches a panicking one and returns an Internal error instead of letting it kill the process — which requires `panic = "abort"` to stay unset in every profile. Usage errors come from `call` and the registry; neither an Operation nor a Call raises one itself.
- Everything a Tool or Service hands to `qgate-core` is `Send + Sync + 'static`; the served rmcp handler, the host's HTTP workers, a shared registry, and `rune::task::spawn` all force it.
- Mark a Result `sensitive` when it must not be stored. A Hand-off in the window carries the mark forward; a pipe carries only the value. A Service that writes must never write a Sensitive value to its state file or to the call log.
- `stdout` carries only the result (command line), protocol messages (MCP), or the one listening line (`serve`). Diagnostics go to `stderr`. A stray `println!` in any path breaks pipes, agents, and clients.

## Working with Rune and rmcp

- Both are pinned and both move fast. Read the API at the pinned rev, never from memory or from another framework. An API name you have not seen in the source at the pinned rev does not exist.
- Rune: every Rune line in the root manifest names one URL and one rev. Bump them together against Rune's own root `Cargo.toml`, then run `rune check`.
- rmcp: releases are frequent and breaking. It sits behind the adapter in `qgate-fronts`; change nothing outside that file when bumping it, and run the parity tests.
- On Windows `rune dev` restarts on change rather than patching live. Do not design around live patching.
- `tooling` is Rune's own cargo feature (its `hot` feature enables the same parsing). It is what makes a release build accept `--snap`, `--tree`, `--list-scenes`, and `--script`; debug builds always do. The binary enables it, so headless checks work on a release build.
- Rune's flag parser consumes its own flags (`--snap`, `--scene`, `--at`, `--scale`, `--theme`, `--size`, `--help`), exits on one that is missing its value, and hands every other word — unknown `--words` included — to the app as `rune::extra_args()`; it runs inside `rune::run`, `App::run`, the `run_windows*` entry points, and the first call to `rune::extra_args()`. The `mcp`, `serve`, and command line fronts never call any of those, which is why they live in `qgate-fronts` with no Rune dependency; the binary dispatches on its first argument before touching Rune. Qgate's parameters are still bare `name value` pairs after `--`, derived from the Parameters with no per-Operation aliases, so the four fronts share one grammar and no Parameter can be mistaken for a Rune flag on the window path. Only the window front reads `rune::extra_args()`.

## The host

- `qgate serve` binds `127.0.0.1:8765` by default and never a non-loopback address. Every failure to bind prints the port, the likely cause, and the remedies; read DESIGN.md §9 "Port policy" before changing that message.
- The host writes `%APPDATA%\qgate\serve.json` (`port`, `pid`, `started_at`, `version`) before it serves the first request. A Module reads that file to find the port; a stale file names a dead pid.
- The host writes nothing to its port but JSON, including on an unknown path. An HTML error page from a framework default is a defect.
- The host logs every Call to `%APPDATA%\qgate\call.log`: timestamp, the `X-Qgate-Module` header, the full id, and the Result's Kind. Never a Sensitive value. The log is a record, not a gate: there are no grants and no prompts, by decision.
- The host owns the Services' credentials. A Service reads its token from `%APPDATA%\qgate\config.env` using the names Cloudflare's own tools use (`CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`), so the file works with `wrangler` and `cf` too.
- One host owns the state at a time. The window asks the host for a Service; it never runs a Service in its own process.

## Gates

Run all of these before calling anything done:

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests that matter most, and where they live:

- **Contract tests** (`qgate-tools/tests`): every id is unique and well-formed; every Operation and Call runs with minimal valid input — Parameter defaults, an empty Main input, and pinned entropy when one needs it — and the outcome is a Result of the declared Kind or a Failure. The same tests assert the struct's field set equals the descriptor's Parameter set, both directions, that no Operation declares effects, and that every Call declares at least one known effect. The teeth are the id, Kind and effect checks; a Failure is acceptable here because `call` already turns a panic into an Internal error, which the test counts as a failure.
- **Parity tests** (`qgate-fronts/tests`): the same call through the command line, the local API, and MCP over an in-memory pipe gives the same Result — for one that needs Entropy, with the same entropy supplied to all three — and a pipe equals a Hand-off in value, though a pipe carries no Sensitive mark. The window leg of parity is tested in `crates/qgate` with `App::headless_runtime`, because only that crate can build a window.
- **Pipes** (`qgate-fronts/tests`): input with and without a trailing newline, input whose correct Result ends in a newline, empty input, and input that is not UTF-8.
- **Host** (`qgate-fronts/tests`): the port-in-use message names the port and both remedies; `serve.json` appears before the first request; an unknown path returns JSON; a Call's HTTP status matches its Error kind; the call log holds no Sensitive value.
- **Services** (each Service crate's tests): every Call against a fake. `mailbox` proves a partial Cloudflare failure is reported rather than hidden, and that two aliases polled at once each see only their own mail.
- **Effect-free** (`qgate-tools/tests`): holds an allow-list of crates a Tool crate may depend on, and fails if any Tool crate's `Cargo.toml` names one that is not on it. A Service crate is exempt from the allow-list and is instead checked for the opposite: that it names the client it uses. `std::fs` and `std::net` have no crate to list, so this test is the backstop and review against the contract's rules (PRODUCT C8) is the real check. A workspace-root `clippy.toml` names the banned items — functions (`std::fs::read`, `std::time::Instant::now`) under `disallowed-methods`, types (`std::fs::File`, `std::net::TcpStream`) under `disallowed-types` — and applies workspace-wide, because clippy config cannot be scoped per crate upward. The non-Tool crates opt out explicitly: a crate that needs the clock, the port, or a file repeats the workspace lint tables in its own `Cargo.toml` and sets `disallowed_methods = "allow"` and `disallowed_types = "allow"` there. It cannot do this beside `[lints] workspace = true` — Cargo refuses to combine inheritance with an override, and names only those two ways out — so `qgate-fronts` carries its own copy. Keep a copy in step with the root when a workspace lint changes.

For any change to the window:

```
cargo run -p qgate -- gui --list-scenes
cargo run -p qgate -- gui --snap out/<scene>.png --scene <scene> --theme light --scale 2
cargo run -p qgate -- gui --snap out/<scene>.png --scene <scene> --theme dark --scale 2
cargo run -p qgate -- gui --tree out/<tree>.json
```

`out/` must exist. Give every state worth seeing a scene — at least empty, filled, result, Failure, and a pending Call; DESIGN §7 lists the full set. Open both PNGs and read the tree before claiming a screen works.

## Deliberate choices — do not "fix" these

- No self-registration (no `linkme`, no `rune-register`). The list in `qgate-tools` is the single place a Tool or Service is added.
- No run-time loading of Tools or Services, native or WebAssembly.
- No code a person drops in a folder is ever executed by Qgate. A Module is a caller over HTTP; nothing in configuration names a program to run.
- No grants, no consent prompts, no per-Module permissions. A Module has complete access, by decision. The call log is a record.
- No web pages: a request with an `Origin` header is refused with 403 (DESIGN §9). The host answers programs only.
- No MCP registration of Service Calls. An agent gets Operations, which cannot change anything.
- No dialect translation in the Router. It lists and forwards.
- No per-Tool window code in v1. The Shell draws a Form from the Parameters. A Panel is a later, deliberate exception and lives in `crates/qgate`, never in a Tool or Service crate.
- The deliberate choices above are cheap to overturn only if DESIGN.md is changed first; do not reverse one in code alone.
- One binary. The first argument selects the front.
- Operations have no side effects. Do not add a file, network, or clipboard call to an Operation to "save the caller a step"; make it a Service Call.
- Qgate never generates a VPN configuration, never creates a tunnel device, and never installs a sidecar. It imports what a person brings and tells them which sidecar it needs.
