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
pub const PAGES: &[CapabilityPage] = &[CapabilityPage {
    id: "identity",
    title: "Identity",
    page: "Identity/Index",
    href: "/identity",
    api_prefix: "/api/identity",
    command: "identity",
}];
