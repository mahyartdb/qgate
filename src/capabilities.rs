//! The one table (DESIGN.md §2): every Capability, its Page, its API
//! prefix and its Command word. Adding a Capability is one row here, one
//! provider line, one page folder — the honest cost.

/// A Capability's place in the shell and on the wire.
pub struct CapabilityPage {
    /// The Capability's id: a kebab-case noun.
    pub id: &'static str,
    /// The Menu's word for it.
    pub title: &'static str,
    /// The page component, as `resources/js/pages/` names it.
    pub page: &'static str,
    /// The Menu's address for it.
    pub href: &'static str,
    /// The prefix its Requests answer under.
    pub api_prefix: &'static str,
    /// The first word of its Command.
    pub command: &'static str,
}

/// The Capabilities, in Menu order.
pub const PAGES: &[CapabilityPage] = &[
    CapabilityPage {
        id: "identity",
        title: "Identity",
        page: "Identity/Index",
        href: "/identity",
        api_prefix: "/api/identity",
        command: "identity",
    },
    CapabilityPage {
        id: "llm",
        title: "LLM",
        page: "Llm/Index",
        href: "/llm",
        api_prefix: "/api/llm",
        command: "llm",
    },
    CapabilityPage {
        id: "mail",
        title: "Mailbox",
        page: "Mail/Index",
        href: "/mail",
        api_prefix: "/api/mail",
        command: "mail",
    },
    CapabilityPage {
        id: "proxy",
        title: "Proxies",
        page: "Proxy/Index",
        href: "/proxy",
        api_prefix: "/api/proxy",
        command: "proxy",
    },
    CapabilityPage {
        id: "relay",
        title: "Relays",
        page: "Relay/Index",
        href: "/relay",
        api_prefix: "/api/relay",
        command: "relay",
    },
];
