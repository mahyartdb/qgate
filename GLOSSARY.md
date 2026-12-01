# Qgate

Qgate is a toolbox: many small, unrelated developer **Tools** in one app, each usable from a window, a command line, or an AI agent, and able to pass results to each other.

## Language

### The pieces

**Qgate**:
The product: the one app that holds every **Tool**.
_Avoid_: the suite, the platform

**Tool**:
A named set of related **Operations** that a person adds, removes, or opens as one thing. It is what the sidebar lists, what the command line names first, and what prefixes its **Operations** for an agent.
_Avoid_: plugin, module, extension, add-on

**Operation**:
One transformation Qgate can run: it takes **Parameters**, returns one **Result**, and touches nothing else. Given the same **Parameters** and the same **Entropy**, it always returns the same **Result**. An agent sees each **Operation** as one MCP tool.
_Avoid_: command (as a noun for this), capability, verb

**Entropy**:
Unpredictable bytes that a **Front** supplies to an **Operation** which needs randomness, such as one that generates a password. It is not a **Parameter** and an agent never sees it as one.
_Avoid_: seed, nonce, random, salt

**Parameter**:
A named argument an **Operation** accepts, such as a length or an algorithm.

**Main input**:
The one **Parameter** holding what an **Operation** transforms. A **Hand-off** fills it; an **Operation** that only generates has none.
_Avoid_: stdin (as the name for it), payload, source

**Result**:
The value an **Operation** returns. It has one **Kind** and may be **Sensitive**.

**Kind**:
What a value is: text today; structured data and raw bytes arrive with the first **Tool** that needs them. A **Hand-off** works only when the receiving **Operation**'s **Main input** takes the sender's **Kind**.
_Avoid_: type (as the name for it), format, MIME type

**Front**:
One of the three ways of reaching the same **Operations**: the window, the command line, or MCP (the Model Context Protocol, how an AI agent's host calls tools). Every **Front** offers every **Tool** that is not **Disabled**.
_Avoid_: interface (as the name for it), surface, entry point, mode

**Hand-off**:
Giving one **Operation**'s **Result** to another as its **Main input**. A person does it from a menu; a script does it with a pipe. Each one moves one **Result** one step. In the window the menu's button reads "Send to…"; the concept, and the word in code and docs, is Hand-off.
_Avoid_: chain, wiring, workflow

### The window

**Shell**:
The part of the window that belongs to Qgate rather than to any **Tool**: the sidebar, the **Form**, the **Hand-off** menu.
_Avoid_: chrome, host, container

**Section**:
A named group of **Tools** in the sidebar. It is not a thing a person creates or edits: it exists exactly while at least one **Tool** declares it, and in no other case.
_Avoid_: category, folder, tab

**Form**:
The standard screen Qgate draws for a **Tool** from its **Operations**' **Parameters**: a control per **Parameter**, a way to run, and a place for the **Result**.
_Avoid_: generated view, generic UI

**Panel**:
A custom screen a **Tool** gets instead of a **Form** when the **Form** is not enough.
_Avoid_: custom view, widget

### Values and outcomes

**Sensitive**:
Marked as something Qgate must never store, remember, or log, such as a generated password. A **Result** computed from a **Sensitive** value is **Sensitive** too.
_Avoid_: secret, private, masked

**Error**:
Why a run produced no **Result**. Qgate distinguishes three kinds because each one asks a different person to act.

**Usage error**:
An **Error** where the request itself is malformed: an unknown Tool, a missing **Parameter**, a value of the wrong shape. Fix the request.
_Avoid_: invalid request, bad arguments

**Failure**:
An **Error** where the **Operation** ran and rejected its input, such as text that is not valid JSON. Fix the input. Bytes that cannot be decoded at all never reach an **Operation**, so they are a **Usage error** instead.

**Internal error**:
An **Error** where Qgate itself is broken. Report it.

**Disable**:
To switch off a **Tool** that is part of the build, so that no **Front** lists it or can run it. Not in v1.
_Avoid_: remove (that deletes the crate), hide, uninstall
