# Qgateway rules

Read [GLOSSARY.md](GLOSSARY.md) for the words, [PRODUCT.md](PRODUCT.md) for the scope, [DESIGN.md](DESIGN.md) for the construction, [docs/adr/](docs/adr/) for decisions that are hard to reverse, and [docs/matrix.md](docs/matrix.md) for what is built. Use the glossary's words in code, docs, messages and commit subjects.

The layout and rules below are the design. Follow them when creating more. Each step compiles and passes its gates before the next begins: shell first, then one Capability at a time.

This file merges with the operator-level `~/.config/opencode/AGENTS.md`; the repo file wins on conflict. Everything in that file about delegation, scope, irreversible actions, Git and verification applies here in full and is not repeated. What follows is only what is specific to this project.

## Stack and pins

- **Laravel for Rust, pinned exactly.** `laravel-rust = "=0.7.0"` in `Cargo.lock`, against the 0.2.0 the skeleton carries today. All twenty-five `laravel-rust-*` sub-crates resolve to 0.7.0. Upgrading is one deliberate step with the whole suite green, never a drive-by `cargo update`.
- **Rust pinned exactly.** `rust-toolchain.toml` names one channel, and the CI check fails if `rustc --version` differs from it. `rust-version` in `Cargo.toml` is a floor, not the pin. The skeleton today carries only `rust-version = "1.99"` and no toolchain file.
- **Frontend fixed.** Inertia v3, Svelte 5, Effect 4 (schema decoding of Inertia props only), Tailwind 4. Effect is data validation; Tailwind is styling; neither replaces the other. Do not swap one for the other.
- **SQLite only** for now (`database-sqlite`). No Postgres feature, no Redis.
- Read the version-matched docs before using an API: `.agents/skills/writing-laravel-rust-apps/scripts/docs-path.sh`, then `<docs>/documentation.md`. Never guess an API from Laravel PHP or from memory of an older version.
- `.agents/skills/` holds the framework's own skills, matched to the pin, with three edits of ours: every skill names `docs-path.sh` (this repo has no `docs-path.mjs`), the `store` examples drop the `Authenticated` extractor, and the `Post` example in `database-and-models` has no `body` or `votes`. Update them when the pin moves, by a three-way merge against the framework's `v<pin>` tag, never by copying over them. This file wins where a skill disagrees with it: the `ai` Cargo feature is not enabled and `laravel::ai` is not used, because the LLM Capability is the only path to a Model; and no `AI_*` key goes in `.env`, because a Credential is sealed in the vault and `.env` holds boot settings only.

## Layout

```
Cargo.toml                  workspace root; pinned versions and shared lints live here and only here
rust-toolchain.toml         the one compiler
crates/
  qgateway/                 the application: binary + lib `app`. Shell, login, all pages, the Menu, Effect schemas, wiring in src/app.rs, lifecycle commands, the Host.
  qgateway-llm/             backend crate: routes, services, migrations, jobs, no pages
  qgateway-identity/        backend crate: routes, services, migrations, no pages
  qgateway-mail/            later
  qgateway-proxy/           later
  qgateway-relay/           later
```

- The application crate owns every Page. A page must exist as a source file under `resources/js/pages/` when Vite builds, because `@inertiajs/vite` globs that directory and `resources/views/app.html` builds the asset path from the page name. A backend crate that ships a page ships nothing.
- The application crate owns `resources/js/lib/schema.ts` (Effect schemas), `HandleInertiaRequests::share` (the Menu), `src/capabilities.rs` (the one table mapping a Capability to its Page, API prefix and Command word), and the Commands.
- The application crate owns the `users`, `settings`, `secrets` and `requests_log` tables. No other crate creates or alters them.

## Dependency rules

- A backend crate depends on `laravel-rust` (with `default-features = false`, enabling only what it uses) and on its own libraries. Never on another backend crate. When two Capabilities need each other, the application crate supplies the seam: an `Inject<...>` the application binds.
- `cargo tree -i laravel-rust` must show one copy. Two copies means a lagging crate, and the build is wrong even when it compiles.

## Committed today, in this tree — do not reintroduce

These are verified in the skeleton. They are the defects the specs exist to prevent:

- `src/config/cors.rs` is `origins: Allowed::Any`, `methods: Allowed::Any`, `headers: Allowed::Any` on `api/*`. Any website can read a simple GET from the Interface. Replace with the exact-origin allowlist in DESIGN.md §4 before any route beyond `/api/version` exists.
- `.env` carries `APP_DEBUG=true` and `APP_ENV=local`. `local` disables trusted-host checking. Ship `APP_ENV=production`, `APP_DEBUG=false`.
- `tests/api.rs` asserts the old `Module` and `calls` vocabulary, and `src/models/module.rs` still carries a `token` column. The glossary word is **Client**; there is no Module table and no token. Rename or delete these with the first feature, in the same change that touches them.
- The skeleton has no `rust-toolchain.toml` and no `clippy.toml`.

## Adding a Capability

1. Create `crates/qgateway-<capability>` as a library crate. `publish = false` until the matrix says otherwise. It joins the `[workspace]` members in the root `Cargo.toml`, takes `laravel = { workspace = true, default-features = false }`, and enables only what it uses.
2. Write its service provider: JSON routes under one `/api/<capability>` prefix (the provider's own paths carry the `<capability>` part; the framework adds `/api`), its services, its migrations, its jobs. The group that proves §8 is `EncryptCookies`, `StartSession`, and the Guard that runs globally. No pages, no Commands, no schemas, no Menu entries, and no authentication guard.
3. Add one line registering the provider in the application crate's `src/app.rs`, one row to `src/capabilities.rs`, one page folder under `resources/js/pages/<Capability>/`, and its Effect schemas to `schema.ts`.
4. Declare every Request once, through the registry. Attach the route and the Command to that declaration; do not hand-write a second path. A Command's name is `<capability>:<request>` — clap matches one token.
5. Test it three ways in one test: the Interface, the Console, and the Command, with the same input. For a Value, compare shape and Failure, never the value.
6. Add a row to `capabilities.toml` first, and render `docs/matrix.md` from it. The row's `state` is `absent` until a test exists.
7. Run every gate below.

Nothing else changes. If adding a Capability means editing a second Capability's crate, stop and re-read DESIGN.md §2: Capabilities do not depend on each other.

Removing one is the reverse: delete the crate, the provider line, the registry row, the pages, and the row.

A page must never be reachable in the browser while its Request is absent from the Interface, or the reverse. The boot check asserts every page exists and every Command path is in `route:list`.

## Changing a Capability

- A Request name is public. Commands take it, the Interface takes it in the path, and the Log writes it. Renaming one breaks Programs that call it. Change behaviour freely; rename deliberately.
- Adding a field with a default breaks nobody. Adding one without a default breaks every caller that omits it.
- A Model's name is `<endpoint-name>/<model>` with an optional `:<level>`. Levels below are set on the Model; never discovered.

## Naming

- Capability id: a kebab-case noun matching `[a-z][a-z0-9-]*`. Request: a kebab-case verb with the same pattern. Full id `<capability>.<request>`.
- An Endpoint name is `[a-z0-9][a-z0-9_-]*`, unique, fixed at creation. It must exist. The rest of the name is the Model, verbatim.
- A trailing `:<level>` counts as a Level only when the word is one of `none, minimal, low, medium, high, xhigh, max` **and** the Model declares that Level. Otherwise it stays part of the Model's name, so `ollama/llama3:8b` names a model and `openai/gpt-5:high` names a Level.
- Reserved first words on the terminal, plus every framework command (`serve`, `list`, `help`, `route:list`, `key:generate`, `migrate`, `queue:work`, `schedule:run`, `tinker`, ...), may not be a Capability id or an Endpoint name:
  `init`, `start`, `stop`, `restart`, `status`, `update`, `reset-password`, `backup`, `deps`, `migrate`, `doctor`.
- Write each description for two readers at once, a person and a model: what it does, what the input must look like, what comes back. No marketing.
- Element keys in Pages are prefixed with the Capability id (`llm/input`, `llm/run`, `llm/result`). Keys address elements in scripts and tests, so two Capabilities must never share one.

## The contract

- A Request is one ask. It is declared once and reached through the Interface, the Console and a Command. A Command is an HTTP client of the running Host: no other process opens the database.
- `qgateway init`, `start`, `stop`, `restart`, `status`, `update`, `reset-password` and `backup` are Lifecycle commands. They run without the Host and are the only commands allowed to touch the database directly.
- A Request returns a Result or a Failure. It never panics on input. An Error (unreadable request, not allowed, Qgateway's own fault) is a different kind and is never written as a Failure.
- Exit status: `0` Result or clean Lifecycle command, `1` Failure, `2` Error the caller can fix, `3` Error in Qgateway itself.
- Stdout carries only the Result (Command) or protocol data. Diagnostics go to stderr. A stray print in a request path breaks pipes and the Console.
- Stdout is clean: only the Result, and only `init`/`start` may print the address and the Setup password.

## The Host

- `qgateway` binds `127.0.0.1` only, from `SERVER_HOST` in `.env`. It never binds another interface, and every Dependency is generated with its bind spelled out and forced to `127.0.0.1`. A Dependency that cannot be forced is left Unready.
- `init` runs once, in the foreground, and is the only other place a Setup password is printed; `qgateway reset-password` is the other, and refuses while a Host is running. It writes the boot `.env` beside the program, creates the Data folder beside it, runs the Migrations through the framework's own `migrate` command as a child process, and creates the Owner over a connection it opens itself. It also generates the vault's data key, seals it with the Setup password (Argon2id, 256 MiB, two passes) and stores it in the `secrets` table. `qgateway backup` copies the database with SQLite's own `VACUUM INTO` to `data/backups/<version>-<timestamp>.sqlite`, never over an earlier Backup, and refuses while a Host is running. `qgateway start` detaches, prints the address and how to stop, and prints no secret. `qgateway stop` ends only the process whose pid and start time the pid file records. There is no control token and no stop route. On Linux it sends `SIGTERM`. On Windows it ends the process and says so. On macOS it is not built and says so.
- `--data-dir` is the name of a folder beside the program on every Lifecycle command: `init`, `start`, `stop`, `status`, `reset-password`, `backup`. `main` moves each of them to the program folder before any setting is read, and a path (absolute, or with `..`) is refused, because the database is named relative to the program folder and one install must be one folder.
- On Windows a new process inherits every inheritable handle of its parent. A detached Host must not inherit the launcher's standard handles, or a script reading the launcher's output hangs until the Host stops. `start` clears `HANDLE_FLAG_INHERIT` on them around the spawn.
- Every page is behind `Authenticate`, in the `web` group: a guest is sent to the login page, and the page they asked for is kept for their return. The login page is behind `RedirectIfAuthenticated`: an Owner who opens it is sent to the home page. `GET /login`, `POST /login` and `POST /logout` live in `src/http/handlers/login.rs`; the home page in `home.rs`. A new page joins the `Authenticate` group in `src/routes/web.rs`; it is never registered bare.
- The Host boots **locked**. It serves the login page and static files until the Owner logs in with the Password, which unwraps the data key, and only then does the Interface answer. A Session the framework restores after a restart is not enough: the data key lives only in the memory of the process that unwrapped it, so a restart locks the Host again and the Password is asked once more.
- `qgateway reset-password` makes a **new** data key under the new Password, because the new Password cannot unwrap one sealed with the old. Every Credential becomes unreadable and must be entered again. It says so and asks, unless told with `--forget-credentials`.
- `boot` must not start anything. It runs once per process before the first request or command, on the calling thread, so a process started there is started by every process that boots, and a slow `boot` stalls that process. Side effects live in a server-only tick: `.when(|host| host.is_server())`. The queue worker `start` launches is `Host::Worker`, so it builds no Supervisor; a one-off command is `Host::Command` or no host at all. The queue worker is a child of `start`, not of `serve`.
- `boot` checks run there are limited to validation. Work that binds a port, spawns a process or writes files belongs to the tick.
- One Host owns the database at a time. A Command that meets a running Host talks to it; it never opens the database beside it.
- Nothing is written to the port but JSON on `/api` and `/v1` error paths. An HTML error page from a framework default is a defect.
- The Log records Owner actions and Interface Requests. The LLM keeps its own traffic table with retention. Neither stores a prompt, an answer, or a secret.

## Settings and secrets

- `.env` holds boot settings only: `APP_KEY`, `APP_ENV=production`, `APP_DEBUG=false`, `SERVER_HOST`, `SERVER_PORT`, `DATABASE_URL`, `LOG`, `APP_CIPHER=AES-256-GCM`. It is written by `init`, `0600`. The Settings page never rewrites it and never rewrites `APP_KEY`.
- Every editable Setting lives in the `settings` table and is read fresh on each use. A service that captured a secret at first resolve lies in the UI: it says saved while sending the old value.
- A Setting about the whole Host may need a restart to apply. Say so on its page.
- Secrets are sealed with a random data key, wrapped by the Owner's Password (Argon2id). The Password hashes with bcrypt via the framework; the unwrap uses the derived key. Rotating `APP_KEY` makes sealed Credentials unreadable: treat that as a first-class error with a recovery path, never a silent empty value.
- Decrypt failure is a Failure the Owner can act on. Never return an empty Credential because decryption failed.
- The mihomo config file is plaintext credentials. It is generated in a `0700` directory, `0600`, with binds hardcoded. DESIGN.md §6 states this exception; do not pretend otherwise.
- A Credential is shown once when saved and can be replaced. Show at most its last four characters afterward.
- Dependency config is generated from a typed struct. Never merge a subscription or a user's `.ovpn` into it: whitelist `tun`, `dns`, `listen`, `external-controller`, `secret`, `skip-cert-verify` and bind keys are Qgateway's to set or to refuse, not the file's.

## Migrations

- Migrations are forward-only. Never edit or rename one that has run anywhere; write a new forward one.
- Generate every migration with `cargo run -- make:migration <verb>_<noun>`, then prefix the generated filename with the crate that owns it: `<crate>_<generated name>`. Migrations are Rust files, never SQL.
- Package migrations run together with the application's in filename order. The timestamp keeps creation order; the crate prefix keeps two crates from ever sharing a name, since the migrations table is keyed on the bare filename and a duplicate never runs.
- A test asserts every migration filename is unique across crates.
- The application crate owns `users`, `settings`, `secrets` and `requests_log`. No other crate creates or alters them, and no crate takes a foreign key into another crate's table. Store a soft id and check it in code.
- A Backup is copied before any migration runs. A Host whose Version cannot read the database refuses to start and names the Backup to restore.
- A crate's tests run its own migrations against a temporary database. They never import the application crate.

## Working with the framework

- Read the API at the pinned version, never from memory. `laravel-rust` ships breaking releases weekly; treat the pin as the only truth and the upgrade guide as a step, not a drive-by.
- `laravel-rust` is the one hard pin. Every sub-crate resolves to `=0.7.0`; `cargo tree -i laravel-rust` must show one copy, and CI fails otherwise.
- Packages cannot register authentication guards. Only the application registers `with_auth`. A backend crate exposes services and routes; it never implies a guard exists.
- A package enables only the `laravel-rust` features it uses, with `default-features = false`. One crate taking defaults forces Inertia and MiniJinja onto every consumer, silently.
- The Interface guard (DESIGN.md §4) runs in middleware owned by the application crate. A backend crate registers routes; it does not choose its own access rules.
- `Process::start` children die when the handle drops or the request ends, and time out at 60 seconds by default. Supervision belongs to a server-only tick holding the handle, or to a long-running command. Never await `wait()` inside a tick.
- `boot` runs once per process before the first request or command, on the calling thread. A process started there is started by every process that boots, and a slow `boot` stalls that process. Side effects belong in a server-only tick gated with `when(|host| host.is_server())`.
- On Windows there is no signal to send a detached Host. `stop` ends the process by pid, after checking it started when the pid file says. Platform-only behaviour goes in `#[cfg(windows)]` and `#[cfg(target_os = "linux")]`. The Windows half is tested. The Linux half is written and has not been compiled or run on any machine; run it before trusting it.
- The `build-dir` in `.cargo/config.toml` is a shared cache. Release builds must not read it: a poisoned artifact from a same-user process would ship. Clean per-job builds for releases.

## Gates

Run all of these before calling anything done:

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm run types:check
npm run check
npm run build
```

And `cargo tree -i laravel-rust` must show one version. Report anything you did not run.

The tests that matter most, and where they live:

- **Guard tests** (application crate): every route, with an evil `Host`, an evil `Origin`, `Origin: null`, a cross-site `Sec-Fetch-Site`, a GET that must not change State, and an SDK-shaped request to `/v1` with no `Origin`. A route that returns data without the guard fails the suite.
- **Parity tests**: one Request sent three ways (Interface, Console, Command) gives the same Result shape and the same Failure. Assert on output, not exit code.
- **Registry test**: every Request declared once appears exactly once as an Interface route and once as a Command, with the same input schema.
- **Boot tests**: every Page name exists in the built page set; every Command path is in `route:list`; every migration filename is unique across crates.
- **Canary test**: a known secret placed in the Password, in every LLM Key and in every Credential field appears in no answer, no Log row, no log line and no Backup. Secrets are stored hashed or sealed, never readable.
- **Listener test**: after `start`, every Dependency listener is on `127.0.0.1`; the generated mihomo YAML contains no `0.0.0.0`, a controller secret, and ports inside the managed range.
- **Supervisor test**: a Proxy survives a session ending and a client disconnect; a crashed Dependency restarts with backoff and stops being restarted after the cap.
- **Settings test**: changing a Setting in the browser takes effect in the same process, without a restart, and a locked Host serves only login and static files.
- **Conversion tests** (LLM): recorded replays per shape pair, including parallel tool calls, thinking with tools, images, and a stream that errors after the commit. `/v1` refuses an unauthenticated request and accepts a keyed one.
- **Package tests**: each backend crate's handlers run against its own temporary database. Never import the application crate to make a package test pass.
- **Live tests**: `qgateway doctor --live` and the two spikes. They need the Owner's real accounts and are run by hand, logged in `capabilities.toml` with the date. Never in CI. `LIVE=1` does not make a live test run in CI; it makes it skip everywhere else.

## The matrix

`capabilities.toml` is the source of truth. `docs/matrix.md` is generated from it and never hand-edited.

- A row moves up only when the test that proves it is named in `test_ids` and exists.
- States: `absent`, `spike`, `partial`, `tested-offline`, `tested-live`, `shipped`.
- An agent may move a row up to `tested-live`. Only the Owner moves a row to `shipped`, and the row must carry the Owner's commit.
- CI fails if the rendered Markdown differs from the committed one, or if a row at `tested-*` or above names a test that does not exist.

## Deliberate choices — do not "fix" these

- Docs are the spine: GLOSSARY defines words, PRODUCT declares scope, DESIGN.md declares construction, ADRs record decisions. An agent does not invent product decisions while writing code.
- A Command is an HTTP client of the running Host. No process beside the Host opens the database.
- `qgateway init` once, foreground, prints the one-time Setup password. `start` detaches and prints no secret.
- The Host boots locked. Login gives the Password, which unwraps the data key; the pages behind the lock answer only while it is open. A restored Session after a restart is not enough.
- `.env` is boot settings only. Editable Settings live in the database and apply live.
- The vault key is wrapped by the Owner's Password with Argon2id (256 MiB, two passes). `APP_KEY` alone is not encryption for stored secrets.
- `qgateway reset-password` makes a new data key under the new Password: every sealed Credential becomes unreadable, and it asks before it does that.
- Every Dependency listener binds `127.0.0.1`. Mihomo's config is plaintext exception: generated, `0600`, binds hardcoded.
- No network mode, ever. The Host and every Dependency answer only this machine.
- No Capability ships a page. The application crate owns every Page, Menu entry, schema and Command.
- No Capability depends on another Capability's crate or tables. Seams are supplied by the application crate.
- No public crates until a second Application has used one for a month. The repo is public; crates.io is not.
- No bundled third-party binary and no stored credential in source. Mihomo is downloaded on click with a pinned SHA-256. Psiphon ships no binary and no IDs.
- No dependency is added without asking. No new crate without a `capabilities.toml` row.
- Be honest about what is not verified. Unverified items live in DESIGN.md §12 with the date they were last checked.

