# Qgateway — design

How Qgateway is built, and why. The words are in [GLOSSARY.md](GLOSSARY.md), the scope in [PRODUCT.md](PRODUCT.md), the rules for building it in [AGENTS.md](AGENTS.md), and the state of every Capability in [docs/matrix.md](docs/matrix.md).

Framework facts below were checked against the `laravel-rust` 0.3.0 documentation and source on 2026-12-09. Anything not checked is listed as unverified in §12.

## 1. The answer in one page

> **A Capability is a crate with a service provider. The application crate owns every page. The Host is the only writer.**

```
                         the application crate `qgateway`
                         shell, login, pages, menu, schemas,
                         requests_log view, wiring in src/app.rs
                                      │
        ┌───────────────┬─────────────┴──────────────┬───────────────┐
        ▼               ▼                            ▼               ▼
   qgateway-mail  qgateway-proxy               qgateway-llm    qgateway-identity
   (later)        (later)                       (milestone 1)   (milestone 1)
        └───────────────┴─────────────┬──────────────┴───────────────┘
                                      │  a ServiceProvider registers
                                      │  routes, services, migrations, jobs
                                      ▼
                              the Host process
                         HTTP, the queue worker, the
                         Supervisor, Dependencies
```

Six decisions carry the design. To overturn one, change this document first, then the code.

| # | Decision | Because |
|---|----------|---------|
| D1 | One application crate owns every page. Backend crates register routes, services, migrations and jobs only. | A page must exist in the application's own `resources/js/pages/` for Vite to build it. A crate cannot ship one. |
| D2 | The Host is the only writer. Every Command is an HTTP client of the Host. | A second process writing SQLite beside a running Host races migrations and settings, and log rows get forgotten per surface. |
| D3 | `qgateway init` runs once in the foreground. `start` detaches. The Host boots locked. | A detached process cannot show you a password, and a password generated during `boot` races between processes. |
| D4 | Secrets are sealed with a random data key wrapped by the Owner's Password. `.env` holds boot settings only. | `APP_KEY` beside the database is the key taped to the lock. |
| D5 | Process-affecting work runs only in the Host, gated by a tick's `when`. | `boot` runs once per process, before the first request or command, on the calling thread, so a process started there is started by every process that boots: the server, the queue worker, every one-off command. Two supervisors means two mihomos fighting over one controller port. |
| D6 | Milestone one ships the shell, Identity and the LLM. Everything else is later and tracked in the matrix. | Five independent reviews put "everything" at 17 to 24 person-months. |

## 2. The workspace

```
Cargo.toml                  workspace root; one version for every crate
rust-toolchain.toml         the exact compiler
crates/
  qgateway/                 the application: binary + lib `app`, shell, login, pages, menu, schemas, wiring
  qgateway-llm/             backend crate: routes, services, migrations, jobs, no pages
  qgateway-identity/        backend crate: routes, services, migrations, no pages
  qgateway-mail/            later
  qgateway-proxy/           later
  qgateway-relay/           later
docs/
  adr/                      decisions that are hard to reverse, one paragraph each
  matrix.md                 generated; never hand-edit
capabilities.toml           the list the matrix is generated from
```

Dependency arrows. Nothing points backwards, and no backend crate depends on another backend crate.

```
qgateway        → qgateway-llm, qgateway-identity   (and later mail, proxy, relay)
qgateway-llm    → laravel-rust, qgateway-llm's own deps
qgateway-proxy  → laravel-rust, mihomo config generation
qgateway-mail   → laravel-rust, Cloudflare API client
```

The LLM needs to leave through a Proxy. It does not depend on `qgateway-proxy`. It takes `Inject<ProxyEgress>` and the application supplies the implementation, or, before Proxies exists, an implementation that only ever dials directly. If that seam grows a second shape, it becomes its own crate then.

### What a backend crate is

A library crate depending on `laravel-rust` with `default-features = false`. It implements one `ServiceProvider`:

```rust
pub struct LlmServiceProvider;

impl ServiceProvider for LlmServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.section::<LlmConfig>();   // /* if this crate defines a section here, name the registration call */
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.routing().api(|route| { /* ... */ });
        app.migrations().add(llm_migrations());
    }
}
```

The method names above are the framework's: `config`, `register` and `boot` on the trait, and the `Registrar` builders `routing()`, `middleware()`, `views()`, `events()`, `commands()`, `schedule()`, `ticks()`, `errors()`, `logging()`, `head()`, `migrations()`.

A backend crate contains no `.svelte` file, no Effect schema, no Menu entry and no Command. It cannot register an authentication guard; only the application does, with `with_auth`. It *can* register routes, migrations, config sections, services, middleware, commands, ticks and errors from `register`, which is asserted by the route test below. Package assets are a separate prebuilt bundle served under `/vendor/<namespace>/`; an Inertia page is resolved from the application's own tree, so an asset bundle is not a page.

### What the application crate owns

| Owns | Where |
|------|-------|
| `src/app.rs`: providers, auth guard, web and api routing, middleware, Host-aware ticks | `crates/qgateway` |
| every Page | `resources/js/pages/` |
| the Effect schemas | `resources/js/lib/schema.ts` |
| the Menu, built from shared props | `HandleInertiaRequests::share` |
| the Commands | `src/console/` |
| the Console's Request list | `src/capabilities.rs` (below) |

`src/capabilities.rs` is one table:

```rust
pub struct CapabilityPage {
    pub id: &'static str,            // "llm"
    pub title: &'static str,         // "LLM"
    pub page: &'static str,          // "Llm/Index"
    pub api_prefix: &'static str,    // "/api/llm"
    pub command: &'static str,       // "llm"
}
```

A boot check asserts that every `page` exists in the built page set, every migration filename is unique, and every Command's path is present in `route:list`. Adding a Capability later is: one crate, one provider line, one row here, one page folder. That is the honest cost. "One file plus one menu line" is not true.

### Naming

- Crate: `qgateway-<capability>`. Binary: `qgateway`. Module names match crate names, never "feature".
- Reserved first words on the command line: `init`, `start`, `stop`, `restart`, `status`, `update`, `reset-password`, plus the framework's own (`serve`, `list`, `help`, `route:list`, `key:generate`, `migrate`, `queue:work`, `schedule:run`, `tinker`, ...). A Capability or a Model may not take one.
- Model names: `<endpoint-name>/<model>`, Endpoint names `[a-z0-9][a-z0-9_-]*`. A trailing `:<level>` is a Level only when the Endpoint declares that Level; otherwise it is part of the model. Parsing takes the first `/` and checks the remainder against the Endpoint's Model list.

Three names collide and are renamed here, once:

| Collision | Resolution |
|-----------|------------|
| "Gateway" the product, the crate and the Capability | Product **Qgateway**. Capability **LLM**. Crate `qgateway-llm`. Never "gateway" bare in the UI; say "LLM address". |
| "Feature" (ours) vs Laravel feature flags and Cargo features | **Capability** everywhere, including crate names. |
| "Worker" (Laravel queue worker) vs Cloudflare's Worker | **Mail Worker** for ours; "the queue" for background work. |

## 3. One Request, three surfaces

A Request is a struct plus one `run`, declared once in its Capability's crate:

```rust
pub struct GenerateIdentity { /* fields */ }

impl GenerateIdentity {
    pub async fn run(ctx: &Ctx, input: Self) -> laravel::Result<Result, Failure> { /* ... */ }
}
```

Three thin adapters call it:

| Surface | Adapter | Writes the Log row |
|---------|---------|--------------------|
| Interface | one handler per Request, named and registered by the provider under `/api` | middleware |
| Console | the Owner's session sends the same Request to the same route | middleware |
| Command | a clap command in the application crate that posts the same Request to the Host | middleware, so it cannot be forgotten |

Because the Command and the Console both go through the middleware, parity is enforced by construction rather than by review.

### Validation and authorization

Input: `#[laravel::input]` structs with `#[validate(...)]` rules, deserialised by `Valid<T>`. The input fields are the Request's fields, so a Page, a Client and a Command all send the same JSON.

Authorization is per route, in the Guard (§4). A Request never trusts the caller beyond what the surface provides.

### Errors

Two kinds, as the glossary defines them. A **Failure** is a refused input or a dead dependency: HTTP 422, exit code 1, a message that names what to fix. An **Error** is a request never accepted: HTTP 400 for a malformed body, 401 for a missing LLM Key on `/v1`, 500 for Qgateway's own fault: exit code 2, except 3 for an internal fault.

Every route registers itself in the provider with `app.routing().api(|route| ...)`, as documented in `packages.md` §Routes. The application crate needs no knowledge of a Capability's handlers beyond the prefix it records in `src/capabilities.rs`.

## 4. The Guard

Middleware, on every route. This replaces the old design's "refuse any request with an `Origin` header": a browser UI needs to be let through, and that rule would refuse it. The point is the same one it made.

| Rule | `/api/*`, `/pages/*` (Console) | `/v1/*` (LLM) |
|------|-------------------------------|----------------|
| `Host` | must be `127.0.0.1:<port>`, `localhost:<port>` or `[::1]:<port>`; anything else is refused | same |
| `Origin` | if present, must be the Console's own origin; `Origin: null` is refused | ignored (SDKs send none) |
| `Origin` absent | accepted; never carries a Session | accepted |
| `Sec-Fetch-Site` | `cross-site` is refused on every write | ignored |
| Authentication | Owner Session | `Authorization: Bearer` or `x-api-key`, always |
| Content type | `application/json` on every write | `application/json` |
| CORS response headers | exact-origin echo only, `Vary: Origin` | none |
| `Upgrade` / WebSocket | refused | refused |
| State change on GET | none | n/a |
| CSRF | Session cookie `SameSite=Lax` plus the checks above, plus Inertia's token | n/a |

Two rules are configuration, not code: `APP_ENV=production` (which turns on trusted-host checking instead of trusting every host) and `APP_DEBUG=false`. The shipped skeleton has both the wrong way round: `APP_ENV=local`, `APP_DEBUG=true`, and `origins: Allowed::Any` in `src/config/cors.rs`. All three change before the first route is added.

Dev note: use `localhost` for both the server and the Vite dev server. `127.0.0.1` against `localhost` is cross-origin and the Guard refuses every Inertia POST.

**Stated plainly:** in default mode any program already running as the Owner can drive the Interface. The Guard stops browsers. It does not stop malware, and it does not stop a program you ran yourself. The later Switch makes a Key mandatory for local Clients too.

## 5. Process roles: one writer

Four kinds of process run the same binary. Each is selected by the first word.

```sh
qgateway init          foreground, once: writes .env, creates the Data folder, runs Migrations, creates the Owner, prints the Setup password, exits
qgateway start         detaches: the Host, which also runs the queue worker
qgateway stop          asks the running Host to shut down
qgateway status        prints the Qgateway address and Version
qgateway reset-password  local terminal only; issues a new Setup password
qgateway update        later
```

`start` spawns the binary with `serve`, detached, waits until the Host answers `GET /__qgateway`, then writes a pid file in the Data folder and prints the Qgateway address plus how to stop. There is no control token and no stop route. The pid file holds three lines: the pid, the address, and when the process started. The address is what `status` trusts to say a Host is there. The start time is what `stop` trusts to end the right process, because an operating system hands a pid out again.

`stop` reads the pid file and ends only the process that started when the file says. On Linux and macOS it sends `SIGTERM`, which the framework's `serve` treats as a graceful shutdown, so requests in flight finish. On Windows there is no signal to send a process with no console, so `stop` ends the process and says so; a request in flight is cut off. The pid file is left in place; `status` reports the Host running until it has gone, then finds the file stale and removes it.

**The Host is the only writer.** Commands for Requests, which are routes in the application crate (`#[command("start")]`, `#[command("stop")]`, ... for lifecycle, and one command per Request dispatched over HTTP), are HTTP clients. They never open the database. With the Host down they say: `Qgateway is not running. Run qgateway start.`

Because the binary's first word decides, the same dispatch serves Commands: `qgateway identity:generate` reaches a `#[command]` function in the `app` crate, which posts to the Host. Names are `capability:request` with a colon, the framework's own convention (clap matches a subcommand by one token, so a two-word name never dispatches). Unknown words print usage on stderr and exit 2. A Request with no Main input never reads stdin.

### `boot` must not start anything

`boot` runs once per process before the first request or command, on the calling thread, so a process started there is started by every process that boots, and a slow `boot` stalls that process. Starting a Dependency there means the queue worker started by `start` also starts mihomo, and the two collide on the controller port. Nothing that binds a port, spawns a process, or writes files belongs there.

Side effects run in a tick instead:

```rust
.with_ticks(|ticks, _| {
    ticks
        .every(5.seconds(), crate::experiments::supervisor_tick)
        .name("supervisor")
        .when(|host| host.is_server())
        .immediately();
})
```

`when(|host| host.is_server())` is the framework's own gate: ticks are evaluated with the current `Host`, and `Host::Server` is only the HTTP server. The queue worker `start` launches is `Host::Worker`, and a one-off command is `Host::Command` or no host at all, so neither builds the Supervisor. The Supervisor singleton is created lazily on first resolve, inside that tick, never at `boot`.

### Detaching

`start` cannot use Laravel's `Process`: dropping a `RunningProcess` terminates the child, and the default timeout is 60 seconds. It uses `std::process::Command` with platform flags (creation flags on Windows, a new process group on Linux), stdout and stderr redirected to a log file in the Data folder, and the parent prints the address and exits.

The framework reads `.env` from the folder a process starts in, and every path in `.env` is relative to it (`laravel-rust-core-0.3.0/src/config/env.rs:67`, `app.rs:51`). So a Host started from any other folder comes up with no key and no database, answers the probe all the same, and would be called running. `start` refuses, before it starts anything, when the program's own folder has no `.env`. The install folder is the program beside `.env`, `public`, `resources` and `storage`.

The launcher reads the same settings as the Host, so the port is the one in the program's `.env` and not the framework's default. The framework reads `.env` inside `Application::run`, so `main` moves the process to the program folder first, for the word `start` only. A relative `--data-dir` meant the folder the person stood in: `main` remembers that folder before it moves, and `start` resolves the path against it. `status` and `stop` never move, so the same relative path resolves to the same folder from all three. No other command moves, because a path a person types for `init` means where they stand.

Windows gives a new process every inheritable handle of its parent. The pipe a script reads `start`'s output through is one, so the Host would hold it open for as long as it ran, and the script would wait for output that had already ended. `start` marks its own three standard handles not inheritable around the spawn, and puts them back. `std` offers no narrower list on stable Rust 1.100.1: `inherit_handles` is unstable and `raw_attribute` does not exist.

## 6. The Supervisor and Dependencies

One process owns every Dependency. It must outlive requests, restart a crashed child with backoff, and die with the Host and nothing else.

```
Host process
  ├── the Supervisor (a tick, host only)
  │     ├── mihomo          one process, one listener per Proxy
  │     └── psiphon client  one process per enabled psiphon Proxy, keyed by name
  ├── the queue worker      a child of `start`, not of `serve`
  └── the HTTP server
```

Rules:

- **One mihomo.** One process, one listener per Proxy, `listen: 127.0.0.1` hardcoded in the generated config with no per-Proxy override. `external-controller` on `127.0.0.1` with a random secret generated at `init`. Everyone's traffic is counted from `/connections` and attributed approximately; reloads are validated before they are sent, because `PUT /configs` drops every live connection.
- **The plaintext exception, stated.** mihomo needs a config file holding every proxy password and the controller secret. It is written `0600` inside a `0700` folder in the Data folder, and its contents are credentials. Encrypting the database does not protect this file. This is the weakest point in the design and the price of using mihomo. A test asserts the generated YAML has no `0.0.0.0`, a controller secret, and port inside the assigned pool.
- **Download on click.** `qgateway deps install` fetches the official release, checks a pinned SHA-256, and writes it into the Data folder. Never from `releases/latest`; a tag and digest are pinned in `capabilities.toml` per platform. mihomo's `main` branch is a different MIT project; release tags are GPL-3.0. The binary is never bundled in a release asset and never linked.
- **Kinds.** Mihomo carries Share links, WireGuard files, proxy URLs, Subscriptions, `.ovpn` files, and WARP. The Psiphon client carries Psiphon regions. No other Dependency in v1.
- **Supervisor shape.** A singleton built by the first host tick, holding `Arc<Mutex<Supervised>>`. Children are started with Laravel's `Process` with `.forever()` and polled with `running()`; nobody awaits `wait()` inside a tick, because cancellation would kill the child. On Windows the Host assigns every child to a Job Object with kill-on-job-close, created before the first child; the Host itself starts outside any job.
- **Tests.** A fake controller over HTTP and a fake dependency binary (a script that echoes notices) so package tests need no mihomo installed. The spike measures the real one.

### The mihomo config we generate

```yaml
mixed-port: 0            # unused; listeners carry the ports
allow-lan: false
bind-address: 127.0.0.1
external-controller: 127.0.0.1:19090
secret: <random, from init>
listeners:
  - name: proxy-3
    type: socks
    listen: 127.0.0.1
    port: 10803
    proxy: ss-3          # the outbound for this Proxy
proxies:
  - name: ss-3
    type: ss
    server: …
    port: …
    cipher: …
```

No `tun` section is ever generated: Qgateway never creates a virtual interface, so it needs no administrator rights.

## 7. Settings and secrets

Two places, one rule: **`.env` is what the Host needs before it can open the database. Everything else is a Setting.**

| Place | Holds | Changed by |
|-------|-------|------------|
| `.env` (written by `init`, 0600) | `APP_KEY`, `APP_ENV=production`, `APP_DEBUG=false`, `SERVER_HOST=127.0.0.1`, `SERVER_PORT`, `DATABASE_URL`, `LOG` | `qgateway init` only; never rewritten by Settings |
| `settings` table | every editable Setting, including ones that need a restart | the Settings page; the Host reads them fresh on each use |

A Setting that cannot apply live (port, bind) says "takes effect after restart" and is saved in the table; `start` applies it. The table is read per use with a per-request cache. A service never captures a secret at first resolve and holds it. That is the bug where the page says "saved" and the old token keeps being sent.

**Backups.** Before every Migration runs, and on `qgateway backup`, the database is copied to `data/backups/<version>-<timestamp>.sqlite`. A Host whose `Version` is newer than the last Migration it can read refuses to start and names the Backup to restore.

### Secrets

`APP_KEY` in `.env` protects cookies and sessions. It does not protect the vault, because it sits beside the database it would unlock. Copying the whole folder still opens everything. That sentence is in DESIGN.md so nobody mistakes it for encryption.

The vault:

- A random 32-byte **data key**, generated at `init`, sealed with the Owner's Password: Argon2id for the Password (256 MiB, two passes, measured at 305 ms per derivation on the development machine) and AES-256-GCM for the seal (the framework's `laravel::crypt`, `APP_CIPHER=AES-256-GCM`). The cost travels with each wrapped key, so raising it does not stop old rows from opening.
- The wrapped key lives in the `secrets` table. Every Credential in that table is sealed with the data key.
- The Host boots **locked**: it serves the login page and static files, and nothing else. Logging in unwraps the data key, and only then does the Interface answer. The unwrapped key lives only in the memory of the process that unwrapped it, so a restart locks the Host again and the Password is asked once more: a restored Session is not enough.
- Changing the Password re-wraps. Losing it means the data key is unrecoverable; `qgateway reset-password` issues a new Setup password **and a new data key**, so every Credential must be entered again. It says so and asks before it changes anything. That is stated on the reset page.
- A wrong Password is a Failure with a generic message. Login is rate limited (§4 and C8).

What this protects: a copied database, a synced folder, a stolen laptop disk without the Password. What it does not protect against: malware running as the Owner while the Host is unlocked, and the mihomo config file (§6). Both are said in the README.

Debate recorded, decision taken: an OS keystore (DPAPI on Windows, Keychain on macOS, Secret Service on Linux) would bind secrets to the OS user and let the folder move less freely. It was not chosen because the product is portable by design and the folder is the backup. Revisit when a second Application ships.

## 8. The Interface and the Commands

Routes are registered by the provider, under one prefix per Capability:

```rust
app.routing().api(|route| {
    route.post("/identity/generate", identity::generate);   // → /api/identity/generate
    route.get("/identity/health", identity::health);
});
```

`/api` routes are stateless and have no session, so the Console cannot use them as-is: the Console sends Requests through the same handlers with the Owner's Session attached, which means the routes live in one group with both the Guard and the session middleware. Proven, 2026-12-15: a Capability's provider attaches its own group — `EncryptCookies`, `StartSession`, and the Guard which runs globally — so the Console's POST carries its Session to the same handler a Client reaches with none, and no CSRF token is asked, because a Client cannot carry one; the SameSite=Lax cookie and the Guard's Origin rules protect the write (§4). A package registers no auth guard; it registers routes only.

### Command names

Reserved: `init`, `start`, `stop`, `restart`, `status`, `update`, `reset-password`, `backup`, `deps`, and the framework's own (`serve`, `list`, `help`, `route:list`, `key:generate`, `migrate`, `queue:work`, `schedule:run`, `tinker`). A Capability or a Model may not take one. The registry rejects a collision at boot, loudly.

### Exit status

| Code | Meaning |
|------|---------|
| 0 | a Result, or a Lifecycle command that ended cleanly |
| 1 | a Failure |
| 2 | an Error the caller can fix: unknown Capability, missing or malformed input, Host not running |
| 3 | an Error in Qgateway itself |

A Command returns `laravel::Result<u8>` so the code is exact. A piped Result goes to stdout with exactly one trailing newline; a single trailing newline on stdin is transport and is stripped. Empty input is input. Input that is not UTF-8 is an Error (exit 2), never a Failure.

## 9. The LLM

### Shapes and conversion

The LLM answers two shapes: OpenAI chat completions and Anthropic messages. It converts between them.

**When the request shape equals the Endpoint's shape, bytes pass through untouched.** Conversion runs only across shapes. That is what keeps Anthropic thinking signatures intact, and it is the single most important rule in this section.

When conversion does run, there is one canonical internal representation, and one table with a disposition per field: translate, reject with a 400 naming the field, or ignore and report in `x-qgateway-dropped`. A field is never dropped silently.

| Field | Risk | Disposition |
|-------|------|-------------|
| `max_tokens` | absent on Anthropic | 400, never defaulted |
| thinking blocks + `signature` | must be echoed verbatim within a tool-use turn | Anthropic→Anthropic verbatim; elsewhere the whole block is dropped and reported |
| `tool_choice: required` with no tools | Anthropic 400 | 400 naming the field |
| parallel `tool_calls` | order must be preserved | translate, order kept |
| `stop` (string) | Anthropic wants an array | translate; empty string omits |
| `temperature > 1` | Anthropic refuses | 400, never clamped |
| `response_format` | no Anthropic equivalent | 400 on Anthropic |
| image `url` | fetching it is SSRF | 400, tell the client to inline base64 |
| system prompt mid-conversation | Anthropic refuses | hoist only a leading one; 400 otherwise |
| `n > 1` | no equivalent | 400 |

Streaming: the request commits to an Endpoint on the first content delta, not the first token. Before commit, a 4xx passes through as HTTP. After commit, a failure emits the shape's own error event, closes without `[DONE]`, and marks the attempt partial. A stream that carries an error frame after a 200 is read as an error and never folded into the answer.

Usage is normalised: prompt tokens are input plus cached read plus cached creation, merged from the Anthropic `message_start` and `message_delta`, and from OpenAI only when `stream_options.include_usage` was sent. Qgateway injects it upstream and swallows the trailing usage-only chunk unless the client asked for it.

### Keys and routing

An LLM Key is required on every `/v1` request. It is stored only as a SHA-256 hash with a prefix, shown once, compared in constant time, and checked for disabled, expiry and Model allowlist on every attempt. A Key is checked against the Model without its Level.

There is no failover list in milestone one. A later backup list holds full `(endpoint, model, level)` triples, falls back only on 408, 429, 5xx, connection failure, TLS failure and timeout, only before commit, and never on 400, 401, 403, 404 or 422.

An Endpoint's Exit is set by the Owner per Endpoint: one Proxy, a round robin over Proxies, or none. Requests go through `socks5h` (remote DNS), with a client per Endpoint-plus-Exit identity, a per-chunk idle deadline, and no compression on `text/event-stream`. The framework's HTTP client is the transport; whether it pools per origin must be checked before the pool is keyed wrong (§12).

### Naming

`<endpoint-name>/<model>:<level>`. Endpoint names are `[a-z0-9][a-z0-9_-]*`, unique, and fixed at creation. The first segment is the Endpoint. The remainder is the Model, verbatim. A trailing `:<word>` counts as a Level only if the word is in the seven (none, minimal, low, medium, high, xhigh, max) **and** the Model declares it; otherwise it stays part of the Model name. So `ollama/llama3:8b` names a model and `openai/gpt-5:high` names a level.

Levels are set on the Model by the Owner, seeded from a static table for known providers: same shape, or they do not work. Nothing is probed automatically. A Level a Model does not declare is a 400 naming the Model and the Level.

`/v1/models` returns the prefixed names in OpenAI shape, and the Anthropic shape when `anthropic-version` is present. It is filtered by the calling Key.

### Endpoints registered by Programs

A Client on this machine may add an Endpoint. Such an Endpoint:

- is namespaced to its Client and cannot shadow an Owner's Model name;
- uses only the Credential it was given with, never an Owner's;
- is rejected unless its Base URL is https, resolves to a global address (not loopback, private, link-local, CGNAT, ULA or metadata), carries no userinfo, and is not followed on redirect.

Owner Edits to an Endpoint need the Owner's Session and the Credential typed again. A stored Credential is never returned; the last four characters may be shown.

## 10. Data model and migrations

One SQLite file. One migrations table, keyed on the bare filename, shared by every crate.

**Migration filenames are `<crate>_<timestamp>_<verb>_<noun>.rs`** — `llm_2026_12_11_090000_create_endpoints.rs`. Generate the file with `cargo run -- make:migration create_endpoints` and prefix the crate name; the framework's timestamp keeps creation order and the crate prefix keeps two crates from sharing a name. That matters because the migrations table is keyed on the bare filename: two crates shipping the same name means the second never runs, silently, forever, since migrations are forward-only. A test unions every migration filename and asserts uniqueness.

Package migrations run together with the application's in filename order. Timestamps are the only ordering lever; provider order does not matter.

| Table | Owner crate | Holds |
|-------|-------------|-------|
| `users` | `qgateway` | the Owner (one row) |
| `settings` | `qgateway` | every editable Setting |
| `secrets` | `qgateway` | wrapped data key, sealed Credentials |
| `requests_log` | `qgateway` | Owner actions and Interface Requests, one line each |
| `llm_endpoints`, `llm_models`, `llm_keys`, `llm_requests` | `qgateway-llm` | Endpoints, Models with their Levels, LLM Key hashes and limits, traffic with retention pruning |
| `identity_*` | `qgateway-identity` | nothing across restarts; Values are not kept |
| `mail_*`, `proxy_*`, `relay_*` | later crates | their own tables |

Rules that keep crates independent:

- **One crate owns shared tables.** `users`, `settings`, `secrets` and `requests_log` belong to `qgateway`.
- **No cross-crate foreign keys.** A crate stores soft ids and the shared table's name, never a constraint into another crate's table. If a table needs a foreign key to `users`, the crate that needs it is the application crate, or the key is dropped and checked in code.
- **Each crate's tests run its own migrations** against a temporary database. They do not import the application crate: package tests that depend on the app are circular and rot.

### The Log has two tables

`requests_log` holds Owner actions: logins, Settings changes, Endpoint edits, Domain adds. It is what the Log page shows.

`llm_requests` holds traffic: time, LLM Key, Model, Endpoint, attempts, outcome, tokens, duration. Pruned by retention on a tick. Model traffic outnumbers management actions by orders of magnitude; one table would make the Log page scan millions of rows and grow the database without bound.

Neither table stores a prompt, an answer, a body, or a secret. A canary test puts a known secret in every field and greps both tables, the logs and a Backup for it.

## 11. Testing

Three tiers, and the matrix says which tier proved each row.

| Tier | What | Where it runs |
|------|------|---------------|
| **Offline** | all risky logic: link parsing, config generation, the conversion table, SSE state machine, MIME parsing, the Guard, URL policy | every change, no network, no accounts |
| **Recorded** | HTTP replays per external API (Cloudflare, providers), refreshed monthly by hand | CI |
| **Live** | `qgateway doctor --live`, and the two spikes | by hand, per release, with the Owner's own accounts |

Most external surfaces still run by hand because they need the Owner's accounts: Cloudflare deploys a Worker and rewrites rules; WARP registers an identity per run; Vercel consumes deploy quota; provider streaming costs tokens and fails roughly 1 in 20 runs. The manual `release-verify` workflow covers what needs no Owner account: clean-runner installer/lifecycle/terminal close, OpenVPN against a local easy-rsa server, and Psiphon against a private `psiphond` with the run's own IDs.

**The matrix is generated, not written.** `capabilities.toml` is the source: id, surface, state, test ids, evidence, date. `docs/matrix.md` is rendered from it. CI fails if the rendered Markdown differs, if a row names a test that does not exist, or if a row is `shipped` without the Owner's commit. States: `absent`, `spike`, `partial`, `tested-offline`, `tested-live`, `shipped`. An agent may move a row up to `tested-live`. Only the Owner moves a row to `shipped`.

## 12. Unverified

Read at the pinned framework version and run. Everything else below is a guess with a date on it.

**Verified 2026-12-09**
- Pages resolve from `resources/js/pages/` in the application, built by one Vite glob; a crate cannot ship a page. `resources/views/app.html:9`; `@inertiajs/vite/dist/index.js:415`.
- Packages cannot register authentication guards. `docs/packages.md:108`.
- Ticks run in the server and in every queue worker, and `when(|host| host.is_server())` gates them. `docs/tasks.md:237,252,269`.
- `boot` runs once per process, before the first request or command, on the calling thread. `docs/lifecycle.md:47`. A slow `boot` stalls that process, and the same document requires `boot` to return quickly and not start background work. Starting a Dependency there means every process that boots starts one. Side effects belong in a server-only tick instead.
- Dropping a `RunningProcess` terminates the child; the default timeout is 60 seconds. `docs/processes.md:264,335`.
- `APP_BASE_PATH` cannot be set in `.env`. `docs/configuration.md:251`.
- Migrations are keyed on the bare filename and are forward-only. `docs/migrations.md:110`.
- `cargo tree` on the skeleton resolves `laravel-rust` 0.2.0; crates.io has 0.3.0. The skeleton's `cors.rs` is `Allowed::Any`.
- `laravel-rust` 0.3.0 exists on crates.io, and every `laravel-rust-*` sub-crate in the lockfile has a 0.3.0.

**Verified 2026-12-13, on Windows, by running the built binary**
- The framework reads `.env` from the current directory, and `APP_BASE_PATH` defaults to `.`. `laravel-rust-core-0.3.0/src/config/env.rs:67,151`; `app.rs:51`. A Host started away from the program's folder ran with no key: `/` answered `500` with `no application encryption key has been specified`, while `GET /__qgateway` answered `200`.
- `start`, `status` and `stop` work from a foreign working directory, and from a console window that then closes. The Host outlived it with its parent gone.
- Windows reports an exited process as running while a handle to it is open: `OpenProcess` and `GetProcessTimes` both answer. Only `GetExitCodeProcess` says it has gone.
- `cmd /C pause` with no input exits in 40 ms. It is a sleeping child only while its input is a pipe held open.
- A `start` run with its output captured kept both pipes open until the Host stopped, so a script reading the output hung. The launcher's standard handles were inheritable and went to the Host. Clearing `HANDLE_FLAG_INHERIT` on them around the spawn fixed it, and the Host still received the log file for its own output.
- With no `--port`, `start` used port 8000 while the program's `.env` named another, because the launcher had read `.env` from the folder it was run in.
- A relative `--data-dir` was created beside the program once `start` moved there, not where the person stood.

**Verified 2026-12-17, on Windows**
- `laravel-rust` 0.3.0's `Registrar::singleton` registers `T` directly (wrapping in `Arc::new` internally), while `singleton_as` registers `Arc<dyn Trait>`. Registering `Arc<Vault>` with `singleton` bound `Arc<Vault>` instead of `Vault`.
- Attaching `EncryptCookies` + `StartSession` in BOTH `middleware.api` AND a Capability route's own `MiddlewareGroup` runs cookie decryption/session loading twice and breaks Owner session recognition on `/api/*`. Keeping `EncryptCookies + StartSession + unlocked_api + require_key_if_enabled` once on `middleware.api` and registering Capability `/api/*` routes cleanly under `app.routing().api(...)` fixes double-decryption and closes both the locked-Host API leak (F2) and Owner auth on `/api/llm/*` (F1/F5).
- `middleware.api` runs before route matching (`Request::current_route()` is `None`), so `unlocked_api` matches known Capability `/api/*` prefixes and lets unknown `/api/*` paths fall through to `404` while refusing locked Capability APIs with `503` JSON.
- `qgateway-llm` enforces Owner-session checks on `POST`/`GET`/`DELETE /api/llm/endpoints` (defaulting unauthenticated callers to `EndpointScope::Program`) and re-validates C9 Program URL policy immediately before upstream dispatch.
- Real-binary hand-run verified `init`, `doctor`, `backup`, `start`, `status`, `/v1/models` (401 unkeyed, 200 keyed after login + key mint), `POST /api/identity/generate`, `identity:generate`, all 9 Owner pages (`Welcome`, `Console`, `Identity/Index`, `Llm/Index`, `Mail/Index`, `Proxy/Index`, `Relay/Index`, `Settings`, `Log`), `restart` (locking vault so old session cookies redirect to `/login`), and `stop`.

**Verified 2026-12-15, on Windows**
- A provider's `routing().api()` routes get the `/api` prefix and the `api` group like the application's own: `laravel-rust-http-0.3.0/src/routing/files.rs:33,106`. One group per Capability — `EncryptCookies`, `StartSession`, the global Guard — gives the Console its Session on the same handler a Client reaches with none. `crates/qgateway-identity/src/provider.rs`.
- `StartSession` writes a fresh row for a request with no session cookie, and the framework's lottery garbage-collects expired rows on 2 of 100 requests. `laravel-rust-http-0.3.0/src/session/middleware.rs:147,196`; `laravel-rust-0.3.0/src/session/database.rs:60`.
- Global middleware (`middleware.append`) runs for `web` and `api` routes alike; the Guard and the Log row are global. `laravel-rust-0.3.0/src/foundation/mod.rs:1287`.
- The harness sends `Sec-Fetch-Site: same-origin` on every request, so `web`-group CSRF passes without a token in tests. `laravel-rust-0.3.0/src/testing/request.rs:170`. A real Client sends none and must not touch the `web` group at all, which the api group's absence of CSRF is for.
- `Next` has no public constructor: middleware cannot nest other middleware, so composition happens at the route level with `MiddlewareGroup::new().with(..)`. `laravel-rust-http-0.3.0/src/http/middleware/pipeline.rs:105,114,146`.
- clap matches a subcommand by exactly one token, so a Command name is `identity:generate`, not the two-word form. `laravel-rust-console-0.3.0/src/console/mod.rs:569`.
- Identity as one Request three ways, against the real binary: a guest Client POST, the Console's POST with its Session, and `qgateway identity:generate` against a running Host all print the same JSON shape; the Log row `identity.generate` is written for each; a restart sends the Owner back to the login page.

**Verified 2026-12-23, in CI on Linux and macOS, and by live hand-runs**
- CI run 51294552476 (ubuntu-latest, macos-latest, windows-latest) ran the full workspace suite, fmt, clippy, frontend checks and the matrix check green. The Linux half of `start` and `stop` ran: `SIGTERM` through `libc::kill`, and the start time read from field 22 of `/proc/<pid>/stat`. The first CI run caught an off-by-one: `nth(19)` after consuming the state field read field 23 (`vsize`), which grows as the Host serves requests, so `stop` judged the process Reused and refused to signal it. `nth(18)` reads starttime; a unit test now grows the address space and checks the start time stays the same.
- The macOS half ran: `SIGTERM` through `libc::kill`, and the start time read through `proc_pidinfo(PROC_PIDTBSDINFO)` (`pbi_start_tvsec`/`pbi_start_tvusec`) — the pinned `libc 0.2.191` carries no apple `kinfo_proc`, so libproc instead of `sysctl`. A short `proc_pidinfo` read (a sandboxed process) reads as `None`, which fails closed: `stop` says `AlreadyGone` rather than signalling a stranger.
- Live LLM run, 2026-12-23, two Owner Endpoints over the Owner's Polygate gateway (`http://127.0.0.1:4317/v1`, model `freebuff/deepseek/deepseek-v4-flash`): `poly-openai` (shape `openai`) and `poly-anthropic` (shape `anthropic`). Same-shape chat/completions and messages returned 200 `pong`; both cross-shape directions returned 200; `/v1/responses` returned 200; both SSE streams ended (`data: [DONE]` and `message_stop`); every call landed in `llm_requests`.
- Live proxy spike, 2026-12-23 on Windows: mihomo v1.19.25 zip verified with `qgateway deps verify-checksum`; a Cloudflare WARP WireGuard config registered through the WARP API was imported; mihomo listened only on 127.0.0.1:42000 and controller 127.0.0.1:41999; generated YAML had no `0.0.0.0`; egress through `socks5h://127.0.0.1:42000` was Cloudflare WARP (`warp=on`) while direct was `warp=off`; first request 4226 ms; `stop` ended mihomo and closed the port; after restart the Host stayed locked with no mihomo, and the server tick started mihomo after login. The spike found three defects, all fixed: multi-line WireGuard `Address`/`DNS` lines were overwritten by the parser; WireGuard outbounds lacked `remote-dns-resolve` so a local fake-ip resolver sent unreachable addresses into the tunnel; mihomo only started on a Proxy mutation, not when the Host's vault opened.
- Live mailbox spike, 2026-12-23 on `mahyar.cc.cd`: a temporary Cloudflare Email Worker (generated by qgateway) and one literal Email Routing rule forwarded to `/api/mail/ingest` through a cloudflared quick tunnel. Control, 1 MB (780,000-byte attachment) and 10 MB (7,450,000-byte attachment, 10,195,113 bytes raw) messages were sent from Gmail; Cloudflare delivered all three to the Worker (Worker analytics CPU: 1.015 ms control, 7.702 and 14.829 ms for 1 MB in two runs, 92.351 ms for 10 MB; errors 0; one subrequest each). Control and 1 MB were stored end-to-end through Cloudflare, the Worker, the tunnel and ingest. The 10 MB message reached the Worker under the 10 MiB guard rail and was forwarded; its ingest against the fixed Host (10,456,671-byte JSON body) returned 201 in 230 ms and stored the 7,450,000-byte attachment (Gmail SMTP uploads of 10 MB over the local TUN link reset repeatedly). A new Email Routing rule needed about 30 s to propagate. The spike found two defects, both fixed: the generated Worker compared the shared secret against an inbound email header (which no internet mail carries) and dropped every message; and `/api/mail/ingest` sat under the framework's 2 MB default `LimitBody`, so a 10 MB message was refused 413 before the handler ran (now 24 MB on that route, with the 10 MiB raw guard rail kept).
- Windows installer hand-run, 2026-12-23: `scripts/install.ps1 -BinaryPath` in a clean temp folder asked for a folder, printed the SHA-256, installed `qgateway.exe` with a matching hash, added the folder to the user PATH (a new shell resolved `qgateway.exe`; a second run said PATH already contains it). `scripts/install.sh` logic was smoke-tested under Git Bash with a Linux `uname` shim (prompt, SHA-256 print, 755 install, `.bashrc` PATH line); a clean Linux or macOS machine was not available.
- The Host survives its launcher exiting on all three systems: `tests/start_launch.rs` runs the real binary from a foreign folder and requires the launcher's output to end while the Host keeps answering.

**Verified 2026-12-25, on Windows, by live hand-runs against a real install**
- `qgateway deps install` downloaded the pinned mihomo v1.19.25 zip, verified sha256 `33a4fbe6...`, and extracted `mihomo.exe` (46,159,872 bytes) to `data/proxy/bin/mihomo.exe`; `deps status` and `doctor` report it installed.
- Live WARP registration: `POST /api/proxy/import` with `kind: "warp"` and no supplied identity made `LiveWarpRegistrar` generate an X25519 keypair, register through the Cloudflare WARP API and seal the result; mihomo started on `127.0.0.1:42000` and egressed `ip=104.28.251.139 warp=on loc=NL` in 1465 ms. The database held no plaintext token. The live run fixed: `endpoint.v4` can carry a `:0` port suffix, and the peer IP is preferred over the hostname so mihomo never needs DNS before the tunnel is up.
- Live Relay deploys through the production Host's `HttpDeployTransport`: a temporary Cloudflare Worker relay and a Vercel Edge relay were deployed, both answered 200 to an allowlisted target with the Relay secret, 401 with a wrong secret and 403 for a host off the Allowlist, and both were removed through the Host (`DELETE /api/relay/{name}` returned 204). The temporary Cloudflare token was revoked and no worker, project or process remained. The live runs fixed: Cloudflare's multipart module part needs `filename="relay.js"`; Vercel needs the project created before the env upsert, `ssoProtection: null` so the relay is public, the deployment's own URL rather than a stale production alias, and `/api/relay` in the endpoint path.
- `doctor --live --password-stdin` unlocked the vault and checked live: enabled LLM Endpoint `poly-openai` ok (HTTP 200), Proxy `warp-live` ok (`127.0.0.1:42000`), Cloudflare and Vercel Relay credentials ok (HTTP 200), Mailbox reported no enabled Domains. The live run fixed: a 1-token completion made the Polygate gateway answer 502, so the probe asks for 16 tokens.
- `--version` prints `qgateway 0.1.0`; the framework's own `--version` printed `Laravel for Rust 0.3.0`.
- Release workflow run 51699057308 built `v0.1.0` and published `qgateway-x86_64-pc-windows-msvc.zip`, `qgateway-x86_64-unknown-linux-gnu.tar.gz`, `qgateway-aarch64-apple-darwin.tar.gz` and `SHA256SUMS.txt`. Because the repository is private, release assets are served only through the GitHub API; both installers accept a token (`-Token`/`--token` or `GITHUB_TOKEN`) and download assets by API URL. The API answers the installer's user agent with minified JSON, so `install.sh` splits fields before looking up an asset.
- Windows installer against the published release with `GITHUB_TOKEN`: downloaded the zip and sums, verified the archive SHA-256, installed `qgateway.exe`, added the folder to the user PATH, and `qgateway --version` printed `qgateway 0.1.0`. The live run fixed: the staging folder was removed before the extracted binary was copied to the install folder.
- Installers workflow run 51702285998: `install.sh` on ubuntu-latest and macos-latest downloaded the release archive through the API with `GITHUB_TOKEN`, verified its SHA-256, installed the binary, printed `qgateway 0.1.0`, and wrote the PATH entry to the shell rc file.
- `qgateway update` against the release zip: replaced a placeholder target with the archive's `qgateway.exe` (the target printed `qgateway 0.1.0`), and a corrupted checksum line exited 1 with the target untouched.

**Verified 2026-12-27, on Windows and in CI, by live hand-runs and the release-verify workflow**
- The repository is public; anonymous release downloads work. Release v0.1.1 (workflow run 52025151415) ships the binary plus `resources/views/app.html` and `public/build` — a Host installed without them answered `/login` with 500 `the view app doesn't exist`; that live failure added the frontend to the archives and both installers.
- Windows anonymous install of v0.1.1: archive checksum verified, frontend installed, `qgateway init` (fixed: init spawned a sibling named `qgate.exe`, so the installed `qgateway.exe` could not migrate its own install; it now runs its own current executable), `deps install`, `start`, login page 200, login 200, `stop`, and `qgateway update` against the release zip replaced the binary (wrong-checksum refusal re-verified).
- `release-verify` run 52026332901 on ubuntu-latest and macos-latest: `install.sh` anonymous install, init, start inside a pty, the pty closed while the Host kept answering, login 200, and stop — the real-terminal-close detach question, answered on both runners.
- OpenVPN live (same CI run): an easy-rsa EC server with tls-crypt on the runner, the imported `.ovpn` through qgateway 0.1.1, mihomo started the `openvpn` outbound, and egress through the socks listener returned 200. The first attempt found the parser refusing inline `<tls-crypt>` while mihomo v1.19.25's OpenVPN outbound requires it (and supports only AES-128-GCM/AES-256-GCM with SHA256); `parse_openvpn` now accepts `<tls-crypt>`, refuses `<tls-auth>` with that reason, and validates cipher/auth/cert-key combinations.
- Psiphon launch shape live: the official `psiphon-tunnel-core-i686` binary (sha256 `1e211bdd...`) accepted Qgateway's placeholder config and opened a SOCKS5 listener on `127.0.0.1:<managed port>`; the run fixed `build_psiphon_args` to `-config/-serverList/-dataRootDirectory` (port and interface come from the config JSON; `-listenInterface` makes that build exit quietly with status 0). The supervision seam itself was verified live the next day; see the 2026-12-27 block below.
- Psiphon terms answered 2026-12-27 from https://psiphon.ca/en/terms.html (§3, binding English version, updated 2026-11-02): "You may connect to the Psiphon network only using client applications published by us. Connections from modified or third-party clients may be blocked." The tunnel-core code is GPL-3.0 and the Terms say that restriction "does not limit any rights you have under the open-source licences". Qgateway never bundles the binary and never ships IDs; the Owner supplies both and carries the Terms question. The binary repo (Psiphon-Labs/psiphon-tunnel-core-binaries) hosts release-candidate `psiphond` and client binaries; Qgateway's placeholder IDs remain clearly labeled and non-connecting.
- The AutoZcoder Psiphon-ID question is unchanged: no IDs in this repo, placeholders only.

**Verified 2026-12-27, Psiphon supervision, Netlify refusal, macOS CI, release v0.1.3**
- Psiphon supervision live (release-verify run 52139461400, release v0.1.3): the job started its own `psiphond` (open-source, OSSH on 127.0.0.1:9999) and the official `psiphon-tunnel-core` client, imported a Proxy with `TargetServerEntry`, and the Host supervised the child: import 200, egress through the listener at 127.0.0.1:42000 returned 200 (`4.154.103.107`), `/api/proxy/ps-own/check` returned `ok:true`, and psiphond logged 6701 bytes. Three config fixes came out of the runs: `build_psiphon_args` uses the flags the official binary accepts (`-config`/`-serverList`/`-dataRootDirectory`, not `--format`/`--interface`/`--port`); `write_psiphon_config` drops `ListenInterface` (it takes an interface name, not `127.0.0.1`; given `127.0.0.1` the client exits 0 after its NetworkID notice; loopback is its default); and it omits `EgressRegion` when `TargetServerEntry` is present (the client errors "TargetServerEntry does not support EgressRegion"). `reconcile_psiphon` starts one child per enabled `psiphon` row under the Proxy's name, and Proxy mutations and the tick call `reconcile_dependencies` (mihomo + Psiphon). Test `the_host_supervises_a_psiphon_child_per_enabled_proxy` fails when the reconcile is removed.
- Netlify deploy stays an honest refusal: Netlify accepts Edge Functions only as an `eszip2` bundle its own Deno edge-bundler emits (declared in `manifest.json`), which Qgateway cannot produce; the error now says so and points at the Netlify CLI. Verified against Netlify's API docs and the `netlify/build` edge-bundler source; no Netlify account was available to run one.
- macOS CI: GitHub's hosted arm64 macOS pool has been short of machines since November 2026; a job queues about 15 minutes and is cancelled with "The job was not acquired by Runner of type hosted" and zero steps. `runner-retry.yml` re-runs only jobs cancelled with zero steps (bounded by `run_attempt`, never a real failure) and `ci.yml` cancels superseded pushes to main so they release their runner; `macos-15-intel` is the only Intel label and retires August 2027, so the gate stays on arm64 with the retry. Verified: it re-ran the macOS jobs that were cancelled on runs 52041585454, 52026656581 and 52139461400 and they passed.
- Release v0.1.3 (run 52137244735) carries the Psiphon fixes; `installers.yml` and `release-verify.yml` ran against it.

**Verified 2026-12-28, the last five rows live, a JSON answer for the application's own routes, and a history audit**
- All fifteen rows of the matrix are `tested-live`. The five that were `tested-offline` were run against a real Host (v0.1.3) on Windows with the Owner's accounts:
  - **Levels**: one Endpoint declaring `low`/`medium`/`high`; `poly/<model>`, `poly/<model>:low` and `poly/<model>:high` each answered 200 `pong` with the Level stripped before upstream (the gateway itself 404s a model name that carries a Level); `:xhigh` 400 naming the Level; unknown model 404; no Key 401 JSON.
  - **Responses shape**: string input and typed-item input both 200 `object=response` `status=completed` `pong`; streaming emitted the Responses SSE event sequence through `response.completed`; `previous_response_id` refused 400 with the documented message.
  - **Failover list**: a per-Key list `[dead, poly]`; a request to `dead/<model>` logged two `dead` 502 errors and fell back to `poly` 200 with outcome `failed-over`, all three attempts in `llm_requests`.
  - **Chains**: two separately registered WARP Proxies chained entry → exit; egress through the chain listener returned `warp=on` with an address different from either single hop, so traffic crossed both tunnels. Self-reference, one hop, three hops and an unknown hop were each refused 422 with the reason; the generated YAML had no `0.0.0.0`. Two chains sharing one entry (a diamond) is not a cycle and is accepted; the walk only ever sees the `chain -> entry` edge a chain row stores.
  - **Require a Key locally**: off, an unkeyed Client reached `/api/identity/generate`; on, the same call answered 401 JSON `Client Key required` with no restart, `/api/version` stayed 200, the Owner Session still passed, a minted `qgc_` Key passed in `X-Qgateway-Key` and in `Authorization: Bearer`, a wrong Key was refused, and the listing showed the prefix and never the Key.
- The Owner's gateway was degraded at the end of the day (every model 429 quota or 503 `route_unavailable`/`circuit_open`). Qgateway passed each upstream status through unchanged and redacted the bearer fragment inside an upstream error body. The evidence above was gathered earlier the same day while the gateway answered.
- **A chain cannot be a hop.** `validate_two_hop_chain` documents it, but the rule lived only in a pattern-match in the importer that happened to reject a chain's stored config, and the refusal said "two non-Psiphon mihomo outbounds", which was not the reason. Chain rows are now marked unchainable where the flag is built and the refusal names the hop and the real reason. `a_chain_cannot_use_a_chain_as_a_hop` pins it for a chain in either position.
- **The application's own JSON routes answer JSON.** `/api/settings` and `/api/client-keys` are registered with the Owner's pages, outside the framework's `api` group, so a caller sending `Accept: */*` got an HTML error page for a wrong verb and a redirect to the login page as a guest, where every Capability `/api/*` path answers JSON. Two wrong turns are worth recording: a route-group middleware cannot fix it (a wrong verb is answered from a router-level fallback outside every group's middleware), and neither can a global one (the framework renders errors from a snapshot of the request taken before global middleware runs, `laravel-rust-http-0.3.0/src/errors/boundary.rs:236`). The supported hook is `with_errors`: a `respond` step turns an HTML error, or a redirect to `/login`, on those two paths into the JSON a Client gets elsewhere. A browser that asks for `text/html` is untouched: `POST /api/settings` still redirects to `/settings` and a guest is still sent to `/login`. `the_application_json_routes_answer_json_even_when_accept_says_nothing` fails without the hook.
- **History audit before the repository stays public.** 50 commits, one branch, four tags, no stash; 921 blobs scanned for token, key, bearer, password and digest shapes. Every hit was a test vector (`abc`, the empty digest), the pinned mihomo SHA-256, a canary such as `sk-CANARY-…`, or a lockfile checksum. `.env.testing` carries no key and `.env.example` has an empty `APP_KEY`. Commit messages carry no secret and no attribution trailer. One Psiphon datastore file was committed by mistake at `7337ce2` and removed at `e077013`; its content is an empty bolt schema with no server entry and no ID.
- **Windows Storage Sense deletes a running install under `%TEMP%`.** With temp-file cleanup on and its age set to 0 days, it removed `.env`, the log, the pid file, `mihomo.yaml`, the frontend folders and scratch scripts from a Host that was running; the Host kept answering because it held those files open, and `qgateway stop` then said "not running" because the pid file was gone. Nothing in Qgateway removes those files. An install belongs in a folder of its own, never under the system temp folder.

**Not verified here, and why**
- A physical clean Linux or macOS machine (C7): the installers ran on GitHub runners only.
- A Netlify deploy: no account was available; the refusal is deliberate and covered by `netlify_refuses_honestly_without_touching_the_network`.
- `qgateway init`/`start`/`update` verified on Windows and in CI runners; Windows SmartScreen and macOS Gatekeeper behaviour on a physical clean machine is still untested.
- Moving a row to `shipped` is the Owner's, with the Owner's commit.

**Verified by building, still to do**
- A backend crate registering routes from a service provider, with the application crate serving its pages. This is the first step of milestone one and the thing that decides §2.
- Whether the Listener pooling of the framework's HTTP client is per origin, which decides how Endpoint-plus-Exit clients are pooled.
- Whether `Host::is_server()` is false inside the queue worker spawned by `start`.

**Not verified, and why**
- Whether Psiphon's official console client is meant to be redistributed by third parties. Psiphon's README links the binaries repo; its Terms of Service, section 3, say you may connect "only using client applications published by us", and section 2 say the services are for individuals. Qgateway never ships or downloads the client, so the question is the Owner's, answered in Settings. Read from the binding English ToS on 2026-12-27; recorded under the 2026-12-27 verification block.
- Whether AutoZcoder's Psiphon IDs were issued to anyone identifiable. They are not placeholders. Qgateway ships no IDs; placeholders from Psiphon's own test config are the default and the Owner may replace them.
- Whether an `.ovpn` file survives mihomo's OpenVPN outbound. It does: mihomo v1.19.25 (the pin) ships the `openvpn` outbound (since v1.19.25), requires an inline tls-crypt key, and supports AES-128-GCM/AES-256-GCM with SHA256 — verified live in CI 2026-12-27 with egress 200 through an imported `.ovpn`.
- Whether the Cloudflare Email Routing limits and the Worker CPU cap behave as documented for a 1 MB and a 10 MB message: measured by the mailbox spike on 2026-12-23; the numbers are in `capabilities.toml` and `docs/matrix.md`.
- Whether the framework's test harness marks a crate's own tables under `refresh_database`. Package tests therefore use their own temporary database.
- Whether `cargo tree` in a two-application workspace resolves one `laravel-rust`. To be checked before crates are published.
- macOS Gatekeeper and Windows SmartScreen behaviour for an unsigned binary dropped by `curl`. To be checked on a clean machine; the installer must say what it cannot do.
- `qgateway init` on a fresh install was failing, checked 2026-12-13 and fixed the same day. With a `.env` beside the program it exited 1 with `no such table: users`: it counted users before any Migration had run. With no `.env` at all it exited 1 with `database connection `postgres` isn't defined`, the framework's default (`laravel-rust-core-0.3.0/src/config/database.rs:26`). Its tests passed because the test harness creates the schema. It now creates the Data folder beside the program, writes the `.env` there, runs the Migrations through the framework's own `migrate` command as a child process, and creates the Owner over a connection it opens itself. The whole chain is tested against the real binary in `tests/init_fresh.rs`.
- `PRODUCT.md` says `start` names who holds a taken port; it names only the port and the remedy.

## 13. Milestone one, in order

Each step ends with its gate green before the next begins.

| # | Step | Gate |
|---|------|------|
| 1 | Pin `laravel-rust = "=0.3.0"`, commit the lockfile, add `rust-toolchain.toml`, commit the skeleton as the base | fresh clone builds; `cargo tree` shows one laravel-rust; `rustc --version` matches the file |
| 2 | `qgateway init`: writes `.env` (production, debug off), creates the Data folder, runs Migrations, creates the Owner, prints the Setup password | running it twice refuses the second time |
| 3 | `qgateway start` detached, `status`, `stop`; pid file with the process start time; the Host started from the program's own folder | works from a foreign working directory on all three systems; no orphan after the window that started it is closed. Done on Windows by hand 2026-12-13; Linux and macOS verified in CI 2026-12-23 |
| 4 | The Guard and the CORS allowlist | the table in §4 fails and passes as written; `Origin: null`, `Host: evil.com`, a cross-site GET, and a raw SDK call to `/v1` with a Key |
| 5 | One dummy Request through the registry: Interface, Console and Command | one implementation, one Log row; a Command with the Host down says so |
| 6 | Settings snapshot and vault locked at boot | changing a Setting applies live; a locked Host serves only login and static files |
| 7 | A backend crate test seam: handler tests against a temporary database, plus the migration filename test | the crate's tests pass without importing the application |
| 8 | Identity: `identity/generate`, one Page, one Command | C1 and C2 pass for it |
| 9 | The Log page and both log tables | one row per surface action; canary absent |
| 10 | `qgateway-llm`: Endpoints, LLM Keys, conversion, streaming commit rule | recorded replays for both shapes; one live run per Endpoint. Done 2026-12-23 (two Endpoints, both shapes, cross-shape, Responses, streams) |
| 11 | The two spikes, with numbers | the matrix records them; the spike branch is deleted. Both spikes run 2026-12-23, numbers in the matrix |
| 12 | Installers, signing manifest, third-party notices | clean machine, three systems. Windows installer hand-run 2026-12-23 and against releases v0.1.0/v0.1.1 2026-12-25/27 (anonymous, checksum verified); `install.sh` verified against releases in CI on ubuntu-latest and macos-latest (runs 51702285998, 52026656581); pty terminal-close and OpenVPN egress verified in CI run 52026332901; physical clean machines remain manual |

Steps 1 to 7 must be green before any feature code. Step 5 is the one that decides whether §2 and §3 are real.

## 14. What this costs, stated whole

1. **A framework moving fast.** Six releases in eight days. Pins and deliberate upgrades are the tax. An upgrade is one Feature-step, never a drive-by.
2. **Two processes to babysit.** Host and queue worker, plus a child per Dependency. `start` owns all of them; `stop` must reach every one.
3. **The mihomo config file is plaintext.** §6. No vault fixes that.
4. **Conversion is the heaviest code we will write.** The disposition table is the work, and every row needs a replay fixture.
5. **Six external services cannot be tested in CI.** The matrix is a manual discipline guarded by a generator, not a hope.

## 15. What it does not cost

- **Nothing in the glossary changes.** Capabilities, Requests, Host, Dependency, Exit, Level and Shape are defined once and used everywhere.
- **No new dependency inside a Capability.** A backend crate depends on `laravel-rust` and its own libraries, never on another Capability's crate.
- **No consent system.** A program on this machine reaches the Interface without a Key, unless the Owner turns the Switch on. The Log is a record, not a gate.
