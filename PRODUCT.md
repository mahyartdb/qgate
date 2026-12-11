# Qgateway — product

What Qgateway is for, what it does first, and what it does not do. The language is in [GLOSSARY.md](GLOSSARY.md), the construction in [DESIGN.md](DESIGN.md), the rules for building it in [AGENTS.md](AGENTS.md), and the state of every Capability in [docs/matrix.md](docs/matrix.md).

## One sentence

Qgateway is one program on your own machine that owns the things several of your programs would otherwise each rebuild — mail on your domains, a way out to the internet, a local address for model requests, made-up identities — and offers them to any program on this machine.

## Why

Every new project of yours rebuilds the same blocks. Two of them carried byte-identical copies of a mail worker, a proxy bridge, and a list of identities to paste into a signup form, and two independent reimplementations of proxy supervision and a mail control plane. Those copies drift.

You want one place that holds the blocks, so the next project adds only what is new.

## Who it is for

One person: you. You write the programs that use it, and you use them.

That single fact removes work the product deliberately does not carry: no accounts beyond the Owner's login, no sharing, no marketplace, no hosted update service (`qgateway update` reads GitHub releases when you run it), no telemetry.

## The three ways in

| Way | Who uses it | What it answers |
|-----|-------------|-----------------|
| **The Interface** | a Client, with no Key by default; the Console, with the Owner's login | Qgateway's own Requests, under `/api` |
| **The LLM address** | a program that may hold an LLM Key | model requests in the provider's own shape, under `/v1` |
| **The terminal** | you | Commands, and the Lifecycle commands |

One rule ties the Capabilities together: **every Request is offered through the Interface and as a Command.** A Capability that works in the browser but not from a program is a defect. Model requests keep the provider's shape and are not Commands. The Shell's pages are the Owner's alone.

One rule bounds the product: **Qgateway owns the shared blocks and their state. A Program owns its own work.** Qgateway does not start a Program, read its files, parse its output, or know what it is for.

## The jobs

| # | Job | Who |
|---|-----|-----|
| J1 | Get a name, a username and a password for one signup | a Client, over the Interface |
| J2 | Get an Address and read the Email that arrives for it, with the code or link already pulled out | a Client, over the Interface |
| J3 | Get the Proxy address of a Proxy, so a browser profile or a program leaves from another address | a Client, over the Interface |
| J4 | Send a model request to the LLM address and get an answer from any Endpoint | a program on this machine; it may send an LLM Key |
| J5 | Add, disable or remove a Domain, a Proxy, a Subscription or an Endpoint | you in the Console, or a Client over the Interface |
| J6 | See what was asked, by which Client, and how it ended | you, in the browser |
| J7 | Start, stop, restart and check the Host | you, in the terminal |
| J8 | Run any Request by hand and see its Result | you, in the Console |

## Milestone one

The first point where Qgateway is useful to you:

- **Home.** `qgateway init` once, then `qgateway start` in the background. Log in with the Setup password. Set your own Password. Settings, the Log, and the Console. A one-line installer for Windows, Linux and macOS.
- **Identity.** J1. Identity is first because it is the smallest Capability: it proves that one Request is declared once and offered three ways before the LLM has code.
- **LLM.** J4 for chat completions and Anthropic messages, with streaming and tools. An LLM Key is required for every request to the LLM address, including from programs on this machine. Keys can be limited by Model, have an expiry, and be Disabled. Each Model name resolves to exactly one Endpoint; there is no failover list. No Levels, no Responses shape.

**Spiked, not shipped.** One Proxy from one WireGuard file, served by Mihomo on `127.0.0.1`, started and stopped with the Host. It proves Dependency install, supervision, the loopback bind and the Proxy address. J3 stays later; the spike decides its shape. Its numbers go in the matrix.

Everything else is later. Its state is tracked in [docs/matrix.md](docs/matrix.md), the plan of record. A row moves only when the test that proves it is named.

## Later, tracked in the matrix

Listed so that nobody thinks they were forgotten. The matrix says which are built, which are spiked, and what remains.

- **Mailbox.** Domains, the Mail Worker, Addresses, Email, code and link extraction. J2.
- **Proxies.** Share links, WireGuard files, proxy URLs, Subscriptions, Psiphon, WARP, Checks. J3.
- **LLM, the rest.** Levels, a failover list, the Responses shape, Endpoints that refresh their own tokens.
- **Relays.** Cloudflare, Vercel, Netlify, with an Allowlist and a Relay secret. A Relay is a program you deploy to your own hosting account. Those platforms' terms forbid proxying; the Relays page says so before each deploy, and the decision is yours.
- **OpenVPN** files.
- **Chains**: two Proxies in order.
- **A switch** that requires a Key from Clients on this machine too.
- **`qgateway update`.**
- **Public crates.** Not before a second Application has used one for a month.

## Not doing

- **Network mode.** Qgateway answers only this machine, and so does every Dependency. Qgateway writes each Dependency's configuration with its bind set to `127.0.0.1`, and leaves Unready one that cannot be bound that way. Reach Qgateway from elsewhere with a tunnel you run yourself.
- **Loading or supervising anyone's code.** Qgateway starts two things: itself and its Dependencies. It never loads, links, starts or supervises a Program, and nothing in its configuration names a Program to run. The model gateways that load plugins paid for it: 9router's public advisory list includes unauthenticated remote code execution.
- **Acting as an MCP client or server.**
- **Keeping what a Program should keep.** A Generated Identity is a Value. An Address is made on Request and not kept: Mailbox accepts mail for any Address at an Enabled Domain, and a Program reads Email by the Address string it kept. A Program that wants to remember either stores it itself. A Credential is shown once and can be replaced: saving a new one for the same service overwrites the old.
- **Accounts, sync, telemetry.**
- **Phone, web, languages other than English.**

## Day one

What you need on the first day, and where the answer lives:

| Question | Answer |
|----------|--------|
| Where is my data? | In the Data folder: the database, the Log, the Backups, the downloaded Dependencies. Nothing is written anywhere else. |
| The port is taken | `qgateway start` says which port, who holds it if it can tell, and how to choose another. |
| How does a program find Qgateway? | The Qgateway address is `http://127.0.0.1:<port>`. `qgateway status` prints it. |
| I lost the Password | `qgateway reset-password` on this machine sets a new Setup password. It needs the terminal, which is the point. |
| A Credential is wrong | Save a new one on the same page. It replaces the old. A Domain or Endpoint that depends on it turns Unready until you do. |
| How do I get an LLM Key? | On the LLM page. Shown once. A program uses it until it expires or you switch it off. |
| How do I back up? | A Backup is written before every migration and whenever you ask. Copy the Data folder to keep your own. |
| How do I uninstall? | Stop the Host and delete the Data folder and the binary. Qgateway writes nothing outside them. |
| Windows warns about an unknown publisher | The release is not signed yet. The installer prints the checksum to compare with the one on the release page. |

## What "done" means

| # | Check | How it is proven |
|---|-------|------------------|
| C1 | A Request is declared once. Each one appears as an Interface route and as a Command with the same input. | one test per Capability, listing the registry |
| C2 | The same Request with the same input gives the same Result shape, and the same Failure, through the Interface, the Console and the Command. Values differ by definition. | one test sends it three ways |
| C3 | Every route runs the Guard. `Host` must be `127.0.0.1:<port>`, `localhost:<port>` or `[::1]:<port>`. A present `Origin` must be the Console's; `Origin: null` is refused. A request with no `Origin` is accepted and never carries a session. No route changes State on GET. No CORS header is sent for any other origin. | automated, per route |
| C4 | A canary put in the Password, in every LLM Key and in every Credential appears in no answer, no Log row, no log line and no Backup. Stored secrets are hashed, never readable. automated |
| C5 | Every Dependency listener binds `127.0.0.1` and nothing else | automated, after each start |
| C6 | Every matrix row marked milestone-one is `tested-live`, with the test named. `tested-live` means the named test passes on Windows, Linux and macOS. | the matrix |
| C7 | The installer asks for a folder, prints where it installed, and puts `qgateway` on the PATH | by hand, on each of the three systems; not run in CI |
| C8 | No State changes on GET. A login refuses after a fixed number of failures. The session cookie is `HttpOnly` and `SameSite=Strict`, and dies when the Password changes. | automated |
| C9 | An Endpoint is called only at its Base URL: no redirect is followed and a Credential never reaches another host. | automated |
| C10 | Email HTML renders with no script, no form and no remote image | automated |
| C11 | A Backup is written before every migration. A Host whose Version cannot read the database refuses to start and names the Backup. | automated |
| C12 | `qgateway update` verifies the release checksum before replacing the binary. A Proxy's configuration is written only inside its own folder. | automated |

C3, C5 and C8 hold in milestone one. The others hold from the milestone that builds what they check.

## What came before, and what Qgateway takes from it

| System | What it does | Qgateway takes | Qgateway leaves |
|--------|--------------|----------------|-----------------|
| AutoZcoder | A model gateway with signup automation, a Cloudflare mail worker, a proxy pool, Psiphon and Surfshark | the Mail Worker shape, Psiphon supervision, the OpenAI and Anthropic shapes | signup automation, its workflows, its environment contract |
| ManyProxy | A library of proxy configurations served on local addresses | one engine, one listener per Proxy, Subscriptions, Checks, the words for a bad import | the desktop window, its own engine management |
| cfrelay | Cloudflare relays with an allowlist and a secret | the Relay rules: Allowlist, constant-time secret, redirects returned not followed | the interactive menu |
| Polygate | A local gateway that rotates exits | per-Endpoint Exit routing, Model names | exit rotation as a default; Polygate answers localhost without a Key, and so does Qgateway |
| 9router | A gateway that converts request shapes | the conversion table; a Level in the Model's name, written `model(high)` there and `model:high` here | plugins, token savers, combos |
| FreeRail | Inbox providers and code extraction | ranked candidates for a code | third-party inbox providers |

No existing project is a neutral, local home for these blocks that other programs reach over HTTP. Qgateway is that.
