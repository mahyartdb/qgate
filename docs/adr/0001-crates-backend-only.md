# Crate ships backend only; the application crate owns every page

A Qgateway Capability is a library crate with a ServiceProvider: backend routes, services, migrations and jobs, no pages. The application crate owns the Shell, every Page, the Effect schemas, the Menu and the Commands, because Inertia pages must exist as source files under the application's `resources/js/pages/` when Vite builds, and `resources/views/app.html` builds the asset path from the page name. A crate that ships a `.svelte` file ships nothing a page can resolve to.

This was verified against `laravel-rust` 0.3.0 source and this tree (`resources/views/app.html`, `@inertiajs/vite/dist/index.js`, `docs/packages.md`), and it is the reason there is no `qgateway-core` and no `qgateway-web` crate. Two consequences are also recorded in DESIGN.md §2: packages cannot register authentication guards, so the application registers `with_auth`; and a crate's own tests must run without importing the application crate, or they rot.

## Considered options

- **Pages inside each crate, copied at build time into the application's page directory.** Rejected: the copy is a second build step nobody owns, overrides fight the copy, and a fork cannot tell what came from the crate.
- **A separate prebuilt bundle per crate under `/vendor/<namespace>/`.** Rejected: Inertia resolves one page component by name from the application's build; a separate bundle is a different app, not a page in this one.
