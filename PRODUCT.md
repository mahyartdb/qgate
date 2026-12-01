# Qgate — product

What Qgate is for, what it will do, and what it will not do. The language is in [GLOSSARY.md](GLOSSARY.md), the construction in [DESIGN.md](DESIGN.md).

## One sentence

Qgate is one desktop app that holds many small, unrelated developer tools, and offers every one of them the same way to three callers: you in the window, you in a terminal or script, and an AI agent over MCP.

## Why

As you described it:

- You want to add and remove parts whenever you like, without the rest of the app caring.
- Two unrelated tools should sit in one app and each be fully usable on its own.
- It should be easy to change a tool, and easy to connect one tool to another.
- Everything should have an exposed API.
- That API should be reachable over MCP and from the command line.

Today those needs are met by separate websites, one-off scripts, and single-purpose command line programs. None of them is in one place, none is reachable by an agent, and adding one usually means starting another project or editing a monolith.

## Who it is for

One person: you. You write the tools, you use them, and your agent calls them.

That single fact removes a lot of work, and the product deliberately does not carry it: no accounts, no sign-in, no sharing, no marketplace for other people's tools, no update service.

## The jobs

| # | Job | Who |
|---|-----|-----|
| J1 | Run a tool by hand | you, in the window |
| J2 | Run the same tool from a terminal or script, and pipe tools together | you, in a shell |
| J3 | Let an agent list and call the same tools | your agent, over MCP |
| J4 | Pass one tool's result into another | you, in the window |
| J5 | Add or remove a tool without touching anything else | you, in the editor |

One rule ties the jobs together: **every tool is offered to every caller** — until you Disable it, a later item. A tool that works in the window but not from the command line is a defect, not a design choice.

## v1: the smallest version that does all five jobs

- **Two reference Tools.** `json` (format, minify, validate) and `passgen` (generate a password). They are unrelated on purpose, so that nothing accidental grows between them.
- **One window.** Opened by `qgate` or `qgate gui`. A sidebar listing Tools by **Section**, a **Form** for the open Tool (a control per **Parameter**, Run, a result area with Copy and "Send to…").
- **Command line.** `qgate <tool> <operation> [-- <name> <value>…]`, with the Main input from a pipe; `qgate list`; `qgate help <tool> [<operation>]`. Every Operation gets all of this from its Parameters with no per-Operation code.
- **MCP.** One server over stdio that exposes every Operation as a tool.
- **Hand-off.** The "Send to…" menu in the window, and ordinary pipes in the terminal. Text results only.
- **Add, change, and remove by rebuilding.** Adding a Tool is an edit and a recompile; changing one is editing its crate; removing one deletes it. Sections come and go with the Tools that name them.

## Later, in the order worth taking them

1. **Disable without rebuilding.** A Settings screen and `qgate tools disable|enable <tool>`.
2. **More Kinds.** Structured data and raw bytes, added with the first Tool that needs either.
3. **Panels.** A custom screen for a Tool whose Form is not enough (a diff, a tree).
4. **Run on change.** Re-run as you type, for Operations with a Main input.
5. **More Tools.**
6. **Remembering between runs.** Each Tool's Parameter values, restored when Qgate reopens. Never a Sensitive Result.
7. **MCP over HTTP**, served by the running app, so one agent session can reach the open window.
8. **A sandboxed Tool kind** (WebAssembly), only if a Tool ever has to be added without recompiling.
9. **`schema` on the command line.** Each Operation's Parameters as JSON Schema, for scripts — the word is reserved from day one.

## Not doing

- **Loading native compiled plugins at run time.** Rust has no stable ABI across compiler versions, so a native plugin breaks on the next toolchain update [D1 in DESIGN.md]; the WebAssembly kind in "Later" is a different, sandboxed thing and stays possible.
- **Other people's tools, or a marketplace.** Every Tool is written by you, so nothing reviews what a Tool does. The effect-free rule is enforced by review and by the dependency check in C8, not by a sandbox.
- **A visual editor for connecting tools, or saved pipelines.** Hand-off is one step at a time; scripts chain things today.
- **Operations with side effects.** No Operation writes files, touches the network, or the clipboard. The window, the command line, and the agent do their own input and output.
- **Resources, prompts, or sampling in MCP, or acting as an MCP client.** Qgate is a server of tools.
- **Accounts, sync, automatic updates, telemetry.**
- **Phone, web, languages other than English.**

## What "done" means for v1

| # | Check | How it is proven |
|---|-------|------------------|
| C1 | Adding a Tool touches exactly two existing places: the workspace member list and the composition root | by inspection, each time |
| C2 | Removing a Tool is deleting its crate and those two lines, and everything else still builds and passes | done once, with a throwaway Tool |
| C3 | An Operation that needs no Entropy returns the same Result for the same arguments through the command line, MCP, and the window; one that needs it does so given the same Entropy | automated for command line and MCP; a headless window test for the third |
| C4 | For a text Result, `qgate a … \| qgate b …` and a Hand-off from a to b in the window give the same Result value, when a's Result carries no trailing newline; a pipe does not carry the Sensitive mark | automated |
| C5 | An agent you really use lists and calls the tools | by hand, in OpenCode first, then one more client |
| C6 | Every screen has a headless snapshot in light and dark, opened and looked at | by hand, on each UI change |
| C7 | The MCP server writes nothing to stdout except protocol messages | automated |
| C8 | No Operation in the build touches a file, the network, the clipboard, the clock, or randomness of its own | by inspection in review, backed by the dependency allow-list test |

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
|---------|--------------|-------------|--------------|
| DevToys 2 | One extension serves the window and a separate command line program | one definition, several fronts | the separate executable; piping is reported to misbehave when input is not a terminal, so Qgate tests pipes from day one |
| Raycast | The window's commands are also an MCP server | MCP is a projection of the same list, with fewer powers | its HTTP transport and per-app tokens |
| Alfred | "Universal Actions" list only the actions that accept the selected kind of thing | the Hand-off menu is filtered by Kind | the workflow editor |
| PowerToys | Its runner holds a hard-coded list of modules, and adding one touches several files | enable and disable at run time (later) | the scattered list |
| Tauri | Plugins are registered by hand, in process, and every command is denied until granted | explicit registration; deny by default is why an agent may only run effect-free Operations | — |
| Unix filters | Bytes in, bytes out, an exit status, and the shell does the connecting | the command line's whole contract | — |
| Zed, Lapce | Extensions run in a WebAssembly sandbox | nothing yet | the sandbox, until a Tool needs it |
