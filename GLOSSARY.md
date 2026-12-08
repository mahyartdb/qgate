# Qgate

Qgate is a foundation: one local host that holds many small, unrelated developer **Tools** and **Services**, offers every one of them to a person in a window, in a terminal, or to a program over a local API, and lets one tool's result pass to another. Other applications are built on it instead of rebuilding its parts.

## Language

### The pieces

**Qgate**:
The product: the one app that holds every **Tool** and **Service**.
_Avoid_: the suite, the platform

**Tool**:
A named set of related **Operations** that a person adds, removes, or opens as one thing. It is what the sidebar lists, what the command line names first, and what prefixes its **Operations** for an agent. A Tool is pure: nothing in it touches anything.
_Avoid_: plugin, module, extension, add-on

**Operation**:
One transformation a Tool can run: it takes **Parameters**, returns one **Result**, and touches nothing else. Given the same **Parameters** and the same **Entropy**, it always returns the same **Result**. An agent sees each **Operation** as one MCP tool.
_Avoid_: command (as a noun for this), capability, verb

**Service**:
A named set of related **Calls** that may touch the network, the filesystem, a process, or the clock, and that holds state between calls. A Service is where the Cloudflare account, the **Domain** list, the **Exit** pool, and the **Provider** registry live. It is what a **Module** asks when it needs something done rather than computed.
_Avoid_: integration, connector, backend

**Call**:
One transformation a Service offers. A Call has the same shape as an **Operation** — Parameters, a Main input, a Result — and additionally declares its **Effects**. A Call that spends money, deploys, or waits is still one Call.
_Avoid_: action, method, endpoint

**Effects**:
What a Call is allowed to touch, declared on the Call and drawn from a fixed set: `net`, `fs`, `proc`, `clock`. An **Operation** declares none, and the registry refuses a Tool whose Operation declares any.
_Avoid_: permissions, capabilities, scopes

**Entropy**:
Unpredictable bytes that a **Front** supplies to an **Operation** or **Call** which needs randomness, such as one that generates a password. It is not a **Parameter** and an agent never sees it as one.
_Avoid_: seed, nonce, random, salt

**Parameter**:
A named argument an **Operation** or **Call** accepts, such as a length or an algorithm.

**Main input**:
The one **Parameter** holding what an **Operation** or **Call** transforms. A **Hand-off** fills it; one that only generates has none.
_Avoid_: stdin (as the name for it), payload, source

**Result**:
The value an **Operation** or **Call** returns. It has one **Kind** and may be **Sensitive**.

**Kind**:
What a value is: text today; structured data and raw bytes arrive with the first **Tool** that needs them. A **Hand-off** works only when the receiving **Main input** takes the sender's **Kind**.
_Avoid_: type (as the name for it), format, MIME type

**Front**:
One of the ways of reaching the same **Operations** and **Calls**: the window, the command line, the local API, or MCP. Every **Front** offers every **Tool** and **Service**.
_Avoid_: interface (as the name for it), surface, entry point, mode

**Hand-off**:
Giving one **Result** to another **Operation** or **Call** as its **Main input**. A person does it from a menu; a script does it with a pipe; a **Module** does it by passing the value. Each one moves one **Result** one step. In the window the menu's button reads "Send to…"; the concept, and the word in code and docs, is Hand-off.
_Avoid_: chain, wiring, workflow

### The host and what is built on it

**Host**:
The running `qgate serve` process: the one place a **Module** reaches, and the one process that owns the **Services**' state, credentials, and rate-limit budget. It is not a new kind of thing in the contract; it is the process that runs the local API **Front**.
_Avoid_: server, daemon, runtime

**Module**:
A program a person runs that calls Qgate over the local API. It is written in any language, lives in its own process, keeps its own state, and is never loaded, linked, or supervised by Qgate. A Module is a caller, not a thing compiled in.
_Avoid_: plugin, add-on, extension

**Alias**:
A generated address on an onboarded **Domain**, such as `k7f2x9q1@example.com`. Nothing provisions it: the **Domain**'s catch-all rule delivers mail for any local part.
_Avoid_: address (as the name for the generated one), mailbox, inbox

**Domain**:
A name the **Mailbox** Service has onboarded to Cloudflare Email Routing. Each Domain is its own Cloudflare zone, may be switched on and off, and takes its turn in the round-robin that hands out **Aliases**.
_Avoid_: zone, site, host

**Mailbox**:
The **Service** that owns the Cloudflare side of mail: the **Domains**, the deployed Worker, the D1 database, the catch-all rules, and the reading of stored messages.
_Avoid_: mail server, inbox

**Exit**:
One configured way out to the internet — an imported VPN configuration, a proxy URL, or a **Relay**. The **egress** Service turns an Exit into a local proxy URL a **Module** can use.
_Avoid_: proxy (as the name for the configured thing), tunnel, VPN

**Relay**:
A small program deployed to a hosting platform that forwards one HTTP request to a named target and returns the answer, so the caller appears to come from the platform's address. A Relay is an **Exit** that Qgate may deploy.
_Avoid_: worker (as the name for it), edge function, reverse proxy

**Provider**:
A model endpoint a **Module** registers with the host: a base URL, a credential, and a dialect. The **Router** lists and forwards to registered Providers.
_Avoid_: model (as the name for the endpoint), upstream, vendor

**Router**:
The host's `/v1` HTTP surface, which lists the registered **Providers** and forwards a request to the one that serves a named model. It translates nothing.
_Avoid_: gateway, proxy (as the name for it), aggregator

### The window

**Shell**:
The part of the window that belongs to Qgate rather than to any **Tool** or **Service**: the sidebar, the **Form**, the **Hand-off** menu.
_Avoid_: chrome, host, container

**Section**:
A named group in the sidebar. It is not a thing a person creates or edits: it exists exactly while at least one **Tool** or **Service** declares it, and in no other case.
_Avoid_: category, folder, tab

**Form**:
The standard screen Qgate draws for a **Tool** or **Service** from its **Parameters**: a control per **Parameter**, a way to run, and a place for the **Result**.
_Avoid_: generated view, generic UI

**Panel**:
A custom screen a **Tool** or **Service** gets instead of a **Form** when the **Form** is not enough.
_Avoid_: custom view, widget

### Values and outcomes

**Sensitive**:
Marked as something Qgate must never store, remember, or log, such as a generated password or an extracted verification link. A **Result** computed from a **Sensitive** value is **Sensitive** too.
_Avoid_: secret, private, masked

**Error**:
Why a run produced no **Result**. Qgate distinguishes three kinds because each one asks a different person to act.

**Usage error**:
An **Error** where the request itself is malformed: an unknown Tool, a missing **Parameter**, a value of the wrong shape. Fix the request.
_Avoid_: invalid request, bad arguments

**Failure**:
An **Error** where the **Operation** or **Call** ran and rejected its input, such as text that is not valid JSON. Fix the input. Bytes that cannot be decoded at all never reach an **Operation**, so they are a **Usage error** instead.
_Avoid_: rejection, bad input

**Internal error**:
An **Error** where Qgate itself is broken. Report it.

**Disable**:
To switch off a **Tool** or **Service** that is part of the build, so that no **Front** lists it or can run it. Not in v1.
_Avoid_: remove (that deletes the crate), hide, uninstall
