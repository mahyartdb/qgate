# Qgateway

One program on your own machine that owns the things several of your programs
would otherwise each rebuild: mail on your domains, a way out to the internet,
a local address for model requests, and made-up identities. It offers them to
any program on this machine. You set it up and watch it in the browser.

Qgateway is early. What exists today is the base the rest is built on; the
Capabilities are tracked in [docs/matrix.md](docs/matrix.md).

## What is here

- `GET /` — the welcome page.
- `GET /api/version` — Qgateway's version, as JSON.
- `GET /up` — health check.

The Interface answers only this machine, and no website may read its answers:
CORS is closed and a test keeps it closed.

## Documents

| File | What it holds |
|------|---------------|
| [GLOSSARY.md](GLOSSARY.md) | the words, and the ones to avoid |
| [PRODUCT.md](PRODUCT.md) | what Qgateway is for, what comes first, what it will not do |
| [DESIGN.md](DESIGN.md) | how it is built, and the decisions behind it |
| [AGENTS.md](AGENTS.md) | the rules for building it |
| [docs/matrix.md](docs/matrix.md) | what is built, spiked, or not started; generated from `capabilities.toml` |
| [docs/adr/](docs/adr/) | decisions that are hard to reverse |

## Development

```sh
cp .env.example .env
cargo run -- key:generate   # writes APP_KEY into .env
npm install
cargo test                  # feature tests, in-memory app
npm run types:check
npm run check
npm run build
```

The app needs Rust `1.100.1`, pinned in `rust-toolchain.toml`, and Laravel
for Rust `0.3.0`, pinned in `Cargo.toml`.

After `npm run build`, `cargo test` also checks that every page the build
knows about exists in this crate.

## License

MIT.
