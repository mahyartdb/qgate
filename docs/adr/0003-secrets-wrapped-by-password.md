# Secrets are sealed by a key wrapped with the Password; the Host boots locked

`.env` holds boot settings only. Editable Settings live in the `settings` table and apply live. Stored secrets are sealed with a random data key; that key is wrapped by the Owner's Password and held in memory only after login. The Host therefore boots locked: it serves the login page and static assets until the Owner unlocks it, and Dependencies and Jobs start after unlock. `qgateway init` creates everything in the foreground and prints the one-time Setup password to the terminal, because a detached process has no terminal anyone is watching and a password minted during `boot` races between processes.

`APP_KEY` in `.env` buys cookies and sessions, not secret storage: it sits in the same folder as the database it would unlock. Accepting that location is what made wrapping necessary. Copying the folder still opens everything without the Password; that limit is deliberate and is stated in DESIGN.md §7, alongside the mihomo config file, which stays plaintext by construction and is the weakest point in the design.

## Considered options

- **OS keystore wrapping (DPAPI on Windows, Keychain on macOS, Secret Service on Linux).** Rejected for now: it binds secrets to one OS user and breaks the portable folder. Revisit when a second Application ships.
- **Plaintext secrets with restrictive permissions.** Rejected: a copied folder or a synced backup would open everything, and the Settings page would still say "saved" while a lazily-built singleton kept the old value.
