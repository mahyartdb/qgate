# Qgateway

Qgateway is a program you install on your own machine. It owns the things several of your programs would otherwise each rebuild: mail on your domains, a way out to the internet, a local address for model requests, and made-up identities. It offers them to any program on this machine. You set it up and watch it in the browser.

## Language

### The pieces

**Qgateway**:
The product: the base code, and the program built from it. Its binary is `qgateway`.
_Avoid_: Qgate, the suite, the platform, the toolbox

**Application**:
A program built on Qgateway's code: Qgateway itself, or a fork that adds its own Capabilities and pages.
_Avoid_: app (when Qgateway is meant), plugin, extension, edition

**Crate**:
One Rust package in the workspace. The application crate is `qgateway`; a backend crate is named `qgateway-<capability>`.
_Avoid_: module, package, repo

**Capability**:
One thing Qgateway offers that you set up and use. A Capability has its own page, its own Settings and its own stored data.
_Avoid_: feature, module, tool, service, plugin, part, piece, block

**Home**:
The Capability that holds what every page needs: logging in, the Menu, the Settings about the whole Host, the Log, and the Console. It is the page you land on.
_Avoid_: shell (for this), dashboard, admin

### Who

**Owner**:
The one person who logs in to the browser. The username is `admin`.
_Avoid_: user, admin, account

**Client**:
A program on this machine that sends Requests to the Interface. A Client is never logged in.
_Avoid_: module, plugin, caller, user

**Program**:
Any separate software that uses Qgateway: a Client, or an Application.
_Avoid_: app, plugin, module

### Secrets

**Setup password**:
The one-time Password printed at the end of `qgateway init`. It stops working when the Owner sets their own.
_Avoid_: default password, temporary password

**Password**:
The secret the Owner logs in with. There is no default.
_Avoid_: passphrase, PIN

**Data key**:
The random 256-bit key every Credential is sealed with. The Host generates one at `init` and seals it with the Owner's Password; the Host holds it unwrapped in memory only, so a restart locks the vault until the Password is given again.
_Avoid_: master key, vault key, vault (for the key itself)

**LLM Key**:
A secret a program may send with a request to the LLM address. It admits the program only to the Models it names.
_Avoid_: API key, token, key (alone)

### What a Capability hands out

**Resource**:
A thing a Capability owns and hands out, which a Program refers to later. A Resource has a State.
_Avoid_: object, entity, record, item

**Value**:
A thing a Capability makes fresh on Request and does not keep.
_Avoid_: result, output

**Request**:
One ask from a Program or the Owner: do this, or give me this.
_Avoid_: operation, call, action, method, query

**Result**:
What a Request gives back when it succeeds.
_Avoid_: output, response, answer

**Failure**:
A Request that Qgateway accepted, ran, and refused. A Failure says what to fix.
_Avoid_: error (for a Failure), rejection, exception

**Error**:
Qgateway's answer to a request it never accepted: unreadable, not allowed, or Qgateway's own fault.
_Avoid_: failure (for an Error), exception

### How a Program reaches a Capability

**Qgateway address**:
Where Qgateway answers on this machine: `http://127.0.0.1:<port>`. The Interface and the LLM address are paths under it.
_Avoid_: base URL (for this), host (alone)

**Interface**:
The Requests Qgateway answers under `/api` on this machine. This is what a Client uses.
_Avoid_: API, front, surface, endpoint (for a URL)

**LLM address**:
Where the LLM takes model requests: the Qgateway address plus `/v1`.
_Avoid_: gateway address, base URL (for this)

**Guard**:
The checks every request passes before Qgateway reads it: the `Host` must be this machine, a present `Origin` must be the Console's, and no request without an `Origin` may carry a session.
_Avoid_: middleware (for this), firewall, auth (for this)

**Command**:
A Request run from the terminal as `qgateway <capability> <action>`. A Command asks the running Host; it does not work without one.
_Avoid_: CLI, subcommand, verb

**Lifecycle command**:
A terminal command that controls the Host rather than a Capability: `qgateway init`, `start`, `stop`, `restart`, `status`, `update`, `reset-password`.
_Avoid_: command (alone, for these)

**Console**:
The page where the Owner runs any Request by hand. It sends the same Requests the Interface answers, allowed by the Owner's Session instead of a Client's access.
_Avoid_: playground, tester, try-it, workbench

### The browser

**Page**:
One screen in the browser, with its own address.
_Avoid_: screen, view, dashboard, panel, tab

**Menu**:
The left-hand list that opens Pages.
_Avoid_: sidebar, nav, navigation

**Session**:
The Owner's logged-in browser, carried by a cookie from login until logout, expiry, or a Password change.
_Avoid_: login (for the state), auth

### Running

**Host**:
The running Qgateway process on this machine: what `qgateway start` begins and `qgateway stop` ends.
_Avoid_: server, daemon, runtime, instance, service

**Dependency**:
A separate program Qgateway needs and installs only when you click. Each Proxy has a Kind, and each Kind needs one Dependency.
_Avoid_: engine, core (for a Dependency), helper, sidecar, binary

**Kind**:
What carries a Proxy's traffic: Mihomo for share links, WireGuard files, proxy URLs and WARP; the Psiphon client for Psiphon.
_Avoid_: engine, protocol, type

**State**:
Whether a Resource is Enabled or Disabled. Only the Owner changes it.
_Avoid_: status, mode

**Running**:
A Resource whose program is up right now. Running is a fact the Host reports, not something the Owner sets.
_Avoid_: serving, started, active, alive

**Check**:
One probe of a Resource, with a time and an outcome.
_Avoid_: test, health check, ping

**Ready**:
A Resource whose last Check passed.
_Avoid_: live, healthy, ok, working

**Unready**:
A Resource whose last Check failed.
_Avoid_: dead, down, broken

**Unchecked**:
A Resource that has not been checked yet.
_Avoid_: unknown, pending

**Enabled**:
A Resource the Owner has switched on and that Qgateway offers.
_Avoid_: active, on

**Disabled**:
A Resource the Owner switched off. It is kept, not deleted, and not offered.
_Avoid_: off, inactive, hidden, paused

**Job**:
Work Qgateway runs after a Request has returned: a deploy, a fetch, a Check. The Log records it.
_Avoid_: task, background work, queue item

**Log**:
The record of Requests and events, one line each.
_Avoid_: call log, history, audit

**Version**:
The build number of a Host, and the revision of Qgateway's code an Application is built from.
_Avoid_: release, build, tag

### Stored data

**Data folder**:
The folder the installer asks for. It holds the database, the Log, the Backups and the downloaded Dependencies. Qgateway writes nothing outside it.
_Avoid_: install folder, app data, storage

**Migration**:
A versioned change to Qgateway's stored data that runs when the Host starts. A Backup is made first.
_Avoid_: schema change, upgrade

**Backup**:
A copy of the database, made before anything changes it or whenever the Owner asks.
_Avoid_: export, snapshot, dump

**Restore**:
Putting a Backup back in place of the database.
_Avoid_: import, recover

### Mailbox

**Mailbox**:
The Capability that gives out Addresses on your Domains and holds the Email that arrives for them.
_Avoid_: mail, email, inbox, mail server

**Domain**:
A domain you own that Mailbox has onboarded to Cloudflare. Mail sent to any Address at the Domain reaches the Mail Worker.
_Avoid_: zone, site, host

**Mail Worker**:
The program Mailbox uploads to your Cloudflare account. It receives Email for a Domain and stores it. The word is Cloudflare's; a queue worker is a different thing.
_Avoid_: worker (alone), function, script, handler

**Address**:
An address on a Domain. Mailbox makes one on Request and does not track it.
_Avoid_: alias, email address (alone), mailbox, inbox

**Email**:
One message received for an Address.
_Avoid_: mail, message, mail item

### Proxies

**Proxies**:
The Capability that imports ways out to the internet and serves each one on its own Proxy address.
_Avoid_: egress, VPN, tunnels, exits

**Proxy**:
One way out to the internet that Proxies imported and can serve. One share link, one WireGuard file, one proxy URL, one Psiphon region, or one WARP connection is one Proxy.
_Avoid_: exit, config, node, server, tunnel, profile

**Subscription**:
A remote list that Proxies fetches and turns into Proxies.
_Avoid_: source, feed, provider

**Psiphon**:
A kind of Proxy whose way out is a Psiphon region.
_Avoid_: Psiphon core, tunnel core

**WARP**:
A kind of Proxy whose way out is Cloudflare WARP.
_Avoid_: Cloudflare VPN, 1.1.1.1

**Proxy address**:
The address on this machine where a Proxy is served. A Program points a browser or a request at it.
_Avoid_: endpoint, port (alone), bind, listener, local address (alone)

**Exit address**:
The public address a site sees when traffic leaves through a Proxy.
_Avoid_: exit IP, public IP, egress IP

**Exit**:
The Proxy an Endpoint's requests leave through. With no Exit, they leave directly.
_Avoid_: route, egress, upstream proxy

### Relays

**Relays**:
The Capability that deploys Relays to hosting platforms.
_Avoid_: edge functions, workers (for this)

**Relay**:
A program Relays deploys to your hosting account. It forwards a request that names its target in headers, if the target is on its Allowlist. A Relay is not a Proxy: a browser cannot use it as one. On Cloudflare it is deployed as a Worker, but it is not the Mail Worker.
_Avoid_: worker (for this), edge function, reverse proxy

**Allowlist**:
The hosts a Relay may forward to. A Relay forwards to nothing else.
_Avoid_: whitelist, permitted hosts

**Relay secret**:
The secret a Relay requires before it forwards. Relays sets it on the platform at deploy.
_Avoid_: token, key (alone)

### LLM

**LLM**:
The Capability that takes model requests on the LLM address and sends each one to the Endpoint that serves its Model.
_Avoid_: gateway, router, proxy (for this)

**Endpoint**:
One source of Models: a Base URL, a Credential, and the Shapes it speaks.
_Avoid_: provider, upstream, vendor

**Endpoint name**:
The short name the Owner gives an Endpoint. It is the part before the slash in a Model's name.
_Avoid_: slug, prefix, id

**Base URL**:
The web address of an Endpoint, which Qgateway adds a path to.
_Avoid_: address, host, server

**Shape**:
The request and response form an Endpoint speaks: OpenAI chat completions, OpenAI Responses, or Anthropic messages.
_Avoid_: format, dialect, protocol, API

**Model**:
One model on one Endpoint. A Program names it `<endpoint-name>/<model>`, and may add a Level after a colon.
_Avoid_: deployment, engine, LLM (for one Model)

**Level**:
How hard a Model thinks before it answers, written after a colon in a Model's name. The Levels a Model accepts are set on the Model by the Owner, never discovered.
_Avoid_: effort, thinking, reasoning, variant, suffix

**Credential**:
A secret Qgateway stores and presents to a remote service: an Endpoint, Cloudflare, or a hosting platform. It is shown once when saved and can be replaced.
_Avoid_: token, API key, secret

### Identity

**Identity**:
The Capability that makes up names, usernames and passwords on Request.
_Avoid_: generator, fake data, persona

**Generated Identity**:
A first name, a last name, a username and a password made on Request. It is a Value: Identity does not keep it.
_Avoid_: fake identity, persona, credential

### Settings

**Setting**:
One value the Owner can change. A Setting about one Capability lives on that Capability's page; a Setting about the whole Host lives in Home.
_Avoid_: config, preference, option, variable
