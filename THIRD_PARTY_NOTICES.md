# Third-party notices

Qgateway is not open-source software. This file carries the notices for the
third-party code Qgateway uses or asks you to install. It does not grant any
license over Qgateway itself.

## Cargo dependencies (linked or built into the binary)

Versions are the ones `Cargo.lock` resolves at this release. Each crate is
copyright its authors; the license text ships with the crate on
[crates.io](https://crates.io). `MIT OR Apache-2.0` means you may take either
license for that crate.

| Crate | Version | License |
|-------|---------|---------|
| laravel-rust | 0.7.0 | MIT |
| aws-lc-sys | 0.48.0 | ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) |
| argon2 | 0.6.0 | MIT OR Apache-2.0 |
| getrandom | 0.2.17, 0.3.4, 0.4.4 | MIT OR Apache-2.0 |
| tokio | 1.54.1 | MIT |
| serde | 1.0.229 | MIT OR Apache-2.0 |
| serde_json | 1.0.157 | MIT OR Apache-2.0 |
| reqwest | 0.13.5 | MIT OR Apache-2.0 |
| sha2 | 0.11.3 | MIT OR Apache-2.0 |
| subtle | 2.6.1 | BSD-3-Clause |
| url | 2.5.9 | MIT OR Apache-2.0 |
| ipnet | 2.12.3 | MIT OR Apache-2.0 |
| mail-parser | 1.0.5 | Apache-2.0 OR MIT |
| ammonia | 4.2.6 | MIT OR Apache-2.0 |
| regex | 1.13.2 | MIT OR Apache-2.0 |
| semver | 1.0.28 | MIT OR Apache-2.0 |
| base64 | 0.23.1 | MIT OR Apache-2.0 |
| hex | 0.4.3 | MIT OR Apache-2.0 |
| uuid | 1.29.3 | Apache-2.0 OR MIT |
| mimalloc | 0.1.52 | MIT |

Also built into the binary on one platform each: `libc` 0.2.191
(MIT OR Apache-2.0) on Linux, `windows-sys` 0.61.2 and 0.101.0 (MIT OR
Apache-2.0) on Windows.

mimalloc bundles the Microsoft `mimalloc` C library, whose license is MIT
(copyright Microsoft Corporation and Saarland University); the crate carries
it in the source it builds from.

`aws-lc-sys` builds and links the AWS-LC cryptography library from C and
assembly sources the crate carries; its license is the row above. It comes
with the framework's TLS stack (`rustls`), not with a Qgateway dependency.

## Frontend dependencies (built into the Interface assets)

`npm ci` installs the exact tree `package-lock.json` resolves. All MIT.

| Package | License |
|---------|---------|
| @inertiajs/svelte | MIT |
| svelte | MIT |
| effect | MIT |
| tailwindcss | MIT |
| vite-plus (and @voidzero-dev/vite-plus-core) | MIT |

## External Dependencies (downloaded on click, never bundled)

Qgateway never ships these binaries in a release asset and never links them.
They are downloaded separately, each with a pinned SHA-256, into the Data
folder when you ask for them, and run supervised on this machine.

### mihomo

GPLv3 (release tags; mihomo's `main` branch is a different MIT project, and
Qgateway pins release tags only). Downloaded on click from the official
release, checksum-verified, written `0600` into the Data folder. Its
configuration file holds credentials in plaintext; see DESIGN.md §6. Source
and license: https://github.com/MetaCubeX/mihomo

### Psiphon

Qgateway ships no Psiphon binary and no Psiphon IDs. The Psiphon console
client is Owner-supplied: you download it yourself from Psiphon and point
Qgateway at it. Psiphon's Terms of Service (section 3) restrict use to
clients they publish and their services to individuals, so whether you may
use it at all is your decision, made in Settings. Source and license:
https://github.com/Psiphon-Labs/psiphon-tunnel-core (its console client is
built by Psiphon Inc.)

## Relays (external platforms)

Relays are programs you deploy to your own hosting account on Cloudflare,
Vercel or Netlify. Those platforms' terms forbid proxying; the Relays page
says so before each deploy, and the decision is yours. Use of each platform
is governed by that platform's own terms and privacy policy:

- Cloudflare: https://www.cloudflare.com/terms/
- Vercel: https://vercel.com/legal/terms
- Netlify: https://www.netlify.com/terms/

Qgateway transfers nothing to them except what you deploy and what your own
Relay sends.

## Tooling

This repository is built with Rust (MIT OR Apache-2.0, the Rust project) and
Node.js (MIT, the Node.js contributors). Neither ships inside the Qgateway
binary or its assets.
