# Qgate — product

What Qgate is for, what it will do, and what it will not do. The language is in [GLOSSARY.md](GLOSSARY.md), the construction in [DESIGN.md](DESIGN.md).

## One sentence

Qgate is one local host that holds many small, unrelated developer Tools and Services, offers every one of them the same way to four callers — you in the window, you in a terminal, a program over a local API, and an AI agent over MCP — and exists so that other applications can be built on it instead of rebuilding its parts.

## Why

As you described it:

- You want to add and remove parts whenever you like, without the rest of the app caring.
- Two unrelated tools should sit in one app and each be fully usable on its own.
- It should be easy to change a tool, and easy to connect one tool to another.
- Everything should have an exposed API.
- That API should be reachable over MCP and from the command line.

And then, the reason it became a foundation rather than a toolbox:

- Every new project of yours rebuilds the same blocks. Two of them — an account-automation gateway and a model gateway — carry **byte-identical copies** of a mail Worker, a browser signup generator, and a captcha minter, plus two independent reimplementations of relay deployment, proxy supervision, a loopback proxy bridge, and a mail control plane.
- Those copies drift. The two projects' relay registries are not compatible on disk, their mail deployers differ (one shells out to `wrangler`, one calls the Cloudflare REST API), and each added a capability the other lacks.
- You want one place that holds the blocks, so the next project adds only what is new.

Today those needs are met by separate websites, one-off scripts, single-purpose command line programs, and per-project copies of the same plumbing. None of them is in one place, none is reachable by an agent, and adding one usually means starting another project or editing a monolith.

## Who it is for

One person: you. You write the tools, you use them, and your programs and agent call them.

That single fact removes a lot of work, and the product deliberately does not carry it: no accounts, no sign-in, no sharing, no marketplace for other people's tools, no update service.

It also settles the access question. A **Module** that reaches the host can read every mailbox, use every Exit, and register every Provider. There are no grants and no consent prompts: this is a private application for an individual, and installing something malicious is the installer's problem. What Qgate does keep, because it costs nothing and is not a gate, is a plain-text record of what each Module called and when, in a file you can read.

## The jobs

| # | Job | Who |
|---|-----|-----|
| J1 | Run a tool by hand | you, in the window |
| J2 | Run the same tool from a terminal or script, and pipe tools together | you, in a shell |
| J3 | Let an agent list and call the same tools | your agent, over MCP |
| J4 | Pass one tool's result into another | you, in the window |
| J5 | Add or remove a tool without touching anything else | you, in the editor |
| J6 | Get a generated identity — an alias, a name, a password — for one signup | a Module, over the local API |
| J7 | Read the mail that arrived for one alias, and pull the verification code or link out of it | a Module, over the local API |
| J8 | Get a local proxy URL for one Exit, so a browser profile or an HTTP client leaves from another address | a Module, over the local API |
| J9 | Register a model Provider and reach it through the host's `/v1` surface | a Module, over the local API |
| J10 | Onboard a domain, deploy the mail Worker, and switch domains on and off | you, in the window |

One rule ties the jobs together: **every tool is offered to every caller** — until you Disable it, a later item. A tool that works in the window but not from the command line is a defect, not a design choice.

One rule bounds the foundation: **Qgate owns the shared plumbing and its state; a Module owns its own work.** Qgate does not start a Module, read its files, parse its output, or know what it is for.

## v1: the smallest version that does all ten jobs

- **Tools, all pure.** `json` (format, minify, validate), `passgen` (generate), `namegen` (first name, last name, full name, username), `mail` (alias, extract, parse), `egress` (parse, url, sidecar-config). They are unrelated on purpose, so that nothing accidental grows between them.
- **Services, all stateful.** `mailbox` (domain add, domain list, domain toggle, domain remove, worker deploy, inbox, message, message delete) and `egress` (exit add, exit list, exit remove, exit url). `router` is the third Service and is deferred with the stage that needs it.
- **One window.** Opened by `qgate` or `qgate gui`. A sidebar listing Tools and Services by **Section**, a **Form** for the open one (a control per **Parameter**, Run, a result area with Copy and "Send to…").
- **Command line.** `qgate <tool> <operation> [-- <name> <value>…]`, with the Main input from a pipe; `qgate list`; `qgate help <tool> [<operation>]`. Every Operation and Call gets all of this from its Parameters with no per-Operation code.
- **The host.** `qgate serve` binds `127.0.0.1:8765` and offers every Operation and Call as JSON over HTTP. It owns the Cloudflare token, the Domains, the Exits, and the sidecar processes.
- **MCP.** One server over stdio that exposes every Operation as a tool. Calls are not exposed: you said MCP comes last, and a Service can change your Cloudflare account.
- **Hand-off.** The "Send to…" menu in the window, and ordinary pipes in the terminal. Text results only.
- **Add, change, and remove by rebuilding.** Adding a Tool is an edit and a recompile; changing one is editing its crate; removing one deletes it. Sections come and go with the Tools that name them.

## Later, in the order worth taking them

1. **Router.** The host's `/v1` surface: register a Provider, list models, forward a chat completion. Dialect translation stays with the Module that needs it.
2. **Disable without rebuilding.** A Settings screen and `qgate tools disable|enable <tool>`.
3. **More Kinds.** Structured data and raw bytes, added with the first Tool that needs either.
4. **Panels.** A custom screen for a Tool or Service whose Form is not enough (a diff, a tree, an inbox list).
5. **Relay deploy.** The Service that deploys a Relay to a hosting platform and registers it as an Exit.
6. **More Tools and Services.**
7. **Remembering between runs.** Each Tool's Parameter values, restored when Qgate reopens. Never a Sensitive Result.
8. **MCP over HTTP**, served by the host, so one agent session can reach the open window. MCP exposing Calls, per Module, once you want it.
9. **A sandboxed Tool kind** (WebAssembly), only if a Tool ever has to be added without recompiling.
10. **`schema` on the command line.** Each Operation's and Call's Parameters as JSON Schema, for scripts — the word is reserved from day one.

## Not doing

- **Loading native compiled plugins at run time.** Rust has no stable ABI across compiler versions, so a native plugin breaks on the next toolchain update [D1 in DESIGN.md]; the WebAssembly kind in "Later" is a different, sandboxed thing and stays possible.
- **Loading a Module's code into the host, ever.** A Module is a separate program that calls the local API. Nothing Qgate runs is code a person dropped in a folder, so there is no path from configuration to executing someone else's code. The two model gateways that do load plugins learned this in public: one restricts its plugin list to a hard-coded entry with the comment "Only preset stdio plugins may spawn. No user-defined commands (RCE prevention)", and carries nineteen published security advisories.
- **Other people's tools, or a marketplace.** Every Tool and Service is written by you, so nothing reviews what one does. The effect-free rule for Tools is enforced by review and by the dependency allow-list test in C8, not by a sandbox.
- **A visual editor for connecting tools, or saved pipelines.** Hand-off is one step at a time; scripts chain things today.
- **Operations with side effects.** No Operation writes files, touches the network, or the clipboard. Everything that does is a Service Call, which the Fronts can tell apart from an Operation by its declared Effects.
- **Acting as an MCP client, or MCP resources, prompts, and sampling.** Qgate is a server of tools.
- **Translating between model dialects.** The Router lists and forwards. A Module that needs Anthropic-shaped or Gemini-shaped translation brings its own.
- **Accounts, sync, automatic updates, telemetry.**
- **Phone, web, languages other than English.**

## What "done" means for v1

| # | Check | How it is proven |
|---|-------|------------------|
| C1 | Adding a Tool touches exactly two existing places: the workspace member list and the composition root | by inspection, each time |
| C2 | Removing a Tool is deleting its crate and those two lines, and everything else still builds and passes | done once, with a throwaway Tool |
| C3 | An Operation that needs no Entropy returns the same Result for the same arguments through the command line, the local API, MCP, and the window; one that needs it does so given the same Entropy | automated for command line, local API and MCP; a headless window test for the fourth |
| C4 | For a text Result, `qgate a … \| qgate b …` and a Hand-off from a to b in the window give the same Result value, when a's Result carries no trailing newline; a pipe does not carry the Sensitive mark | automated |
| C5 | An agent you really use lists and calls the tools | by hand, in OpenCode first, then one more client |
| C6 | Every screen has a headless snapshot in light and dark, opened and looked at | by hand, on each UI change |
| C7 | The MCP server writes nothing to stdout except protocol messages; the host writes nothing to its port except JSON | automated |
| C8 | No Operation in the build touches a file, the network, the clipboard, the clock, or randomness of its own | by inspection in review, backed by the dependency allow-list test, which now also fails on an Operation that declares Effects |
| C9 | A Service Call that fails leaves no half-applied state: a domain onboarded in the Cloudflare account but absent from the local registry is detected and reported, not silently believed | automated against a fake Cloudflare |
| C10 | Two Modules polling two different aliases at the same time each get only their own mail | automated against a fake D1 |
| C11 | With the port taken, `qgate serve` says which port, why it failed, and what to run instead | automated, and read by hand |

## Connecting your agents

All four take the same command. `qgate` must be on `PATH` — `cargo install --path crates/qgate` puts it there — or give the full path. Checked against each vendor's documentation on 2026-11-28.

**OpenCode** — `opencode.json` or `opencode.jsonc`:

```json
{ "mcp": { "servers": { "qgate": { "type": "local", "command": ["qgate", "mcp"] } } } }
```

OpenCode exposes each tool as `qgate_<tool>_<operation>`; its documented rule replaces every character other than letters, numbers, `_`, and `-` with `_` (how a client presents the name is still on DESIGN §10's unverified list).

**Claude Code**:

```sh
claude mcp add qgate -- qgate mcp
```

This registers at `local` scope, private to the current project. Add `--scope user` to use it in every project.

**Cursor** — `~/.cursor/mcp.json` or `.cursor/mcp.json` in the project:

```json
{ "mcpServers": { "qgate": { "command": "qgate", "args": ["mcp"] } } }
```

**Claude Desktop** — `%APPDATA%\Claude\claude_desktop_config.json`:

```json
{ "mcpServers": { "qgate": { "command": "qgate", "args": ["mcp"] } } }
```

## What came before, and what Qgate takes from it

| System | What it does | Qgate takes | Qgate leaves |
|--------|--------------|-------------|--------------|
| DevToys 2 | One extension serves the window and a separate command line program | one definition, several fronts | the separate executable; piping is reported to misbehave when input is not a terminal, so Qgate tests pipes from day one |
| Raycast | The window's commands are also an MCP server | MCP is a projection of the same list, with fewer powers | its HTTP transport and per-app tokens |
| Alfred | "Universal Actions" list only the actions that accept the selected kind of thing | the Hand-off menu is filtered by Kind | the workflow editor |
| PowerToys | Its runner holds a hard-coded list of modules, and adding one touches several files | enable and disable at run time (later) | the scattered list |
| Tauri | Plugins are registered by hand, in process, and every command is denied until granted | explicit registration | the per-command grant prompt: a private app for one person does not need it |
| Unix filters | Bytes in, bytes out, an exit status, and the shell does the connecting | the command line's whole contract | — |
| Zed, Lapce | Extensions run in a WebAssembly sandbox | nothing yet | the sandbox, until a Tool needs it |
| FreeLLMAPI | 87 free model providers behind one `/v1`, with a bandit picking the winner | one process serving API and UI on one port; a registry that is a literal list with one line per entry; an explicit JSON 404 on unknown `/v1` paths so SDKs never parse HTML; streaming paths excluded from compression by mount order | bandit scoring, quota and cooldown engines, token budgets: LLM-proxy specifics that are dead weight in a general host |
| 9Router | A routing gateway that translates between model dialects and deploys relays to four hosting platforms | the relay header contract (`x-relay-target`, `x-relay-path`), which three independent codebases already speak; a provider as a data row — base URL, credential, dialect tag — rather than code | dialect translation, TLS interception, OAuth refresh for subscription CLIs, and every path that spawns a command from configuration |
| cloudflare_temp_email | A full self-hosted temp-mail stack on Workers, D1 and Email Routing | reject-before-write ordering on the inbound path; a `schema_version` row as the migration gate; deletes scoped by alias; a cursor for polling | raw-only storage with lazy parsing, non-unique `message_id`, `limit`/`offset` with a `count(*)` on the first page, the multi-user auth stack, and domains as an environment array |
| tempe-mail | The smallest project that automates catch-all from code | the proof that onboarding a domain is two API calls | its multi-tenant key model, expiring inboxes, and browser-side code detection |
| spinupmail | Multi-tenant temp mail with deduplication | `UNIQUE (address, message_id)` as a database constraint rather than a read-then-insert race; bodies capped at ingest | organisations and billing |
| AutoZcoder, Polygate | Your own two projects: the same four layers built twice | the list of blocks that were built twice, and the loopback proxy bridge that exists because Chromium cannot authenticate to SOCKS5 | their workflows, their process trees, their environment-variable contracts, and their stdout protocols: a Module's internals are its own |

## What Qgate does not take from anywhere

No existing project is a neutral, general-purpose local host that other programs publish into at run time. The two patterns that exist are an application extension host that runs third-party code in its own process (VS Code, Raycast, DevToys), and an API gateway configured by data rather than code (LiteLLM, 9Router's provider rows, FreeLLMAPI's custom platform). Qgate is a third thing: a host that owns shared state and offers it over one local API, where everything built on it is an ordinary program that calls in.
