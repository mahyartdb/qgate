use laravel::inertia::{self, Page, props};
use serde::Serialize;

/// One Request entry rendered on the Console page (`ConsoleProps` in
/// `resources/js/lib/schema.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConsoleRequest {
    pub capability: &'static str,
    pub name: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    pub description: &'static str,
}

/// Every Capability Request advertised on the Console page (J8).
///
/// Each entry matches the exact Interface route and payload contract of its
/// Capability so the Owner can run any Request by hand with their Session.
pub fn registered_requests() -> Vec<ConsoleRequest> {
    vec![
        ConsoleRequest {
            capability: "identity",
            name: "generate",
            method: "POST",
            path: "/api/identity/generate",
            description: "Generate a fresh random first name, last name, username, and password.",
        },
        ConsoleRequest {
            capability: "settings",
            name: "update",
            method: "POST",
            path: "/api/settings",
            description: "Save an editable Setting as `{ \"key\": \"...\", \"value\": \"...\" }`.",
        },
        ConsoleRequest {
            capability: "llm",
            name: "endpoints",
            method: "GET",
            path: "/api/llm/endpoints",
            description: "List configured LLM Endpoints and their declared Models and Levels.",
        },
        ConsoleRequest {
            capability: "llm",
            name: "keys",
            method: "GET",
            path: "/api/llm/keys",
            description: "List LLM Keys (prefixes and status only; raw keys are never returned).",
        },
        ConsoleRequest {
            capability: "llm",
            name: "requests",
            method: "GET",
            path: "/api/llm/requests",
            description: "List recent LLM traffic records (tokens, latency, status, outcome).",
        },
        ConsoleRequest {
            capability: "mail",
            name: "domains",
            method: "GET",
            path: "/api/mail/domains",
            description: "List onboarded Mailbox Domains and whether each is enabled.",
        },
        ConsoleRequest {
            capability: "mail",
            name: "messages",
            method: "GET",
            path: "/api/mail/messages",
            description: "List stored Emails for an Address (`?address=<local@domain>`).",
        },
        ConsoleRequest {
            capability: "mail",
            name: "extract",
            method: "POST",
            path: "/api/mail/extract",
            description: "Extract verification codes, links, and sanitized HTML from an Email body.",
        },
        ConsoleRequest {
            capability: "proxy",
            name: "list",
            method: "GET",
            path: "/api/proxy",
            description: "List every imported Proxy, its loopback listener address, and last check status.",
        },
        ConsoleRequest {
            capability: "proxy",
            name: "import",
            method: "POST",
            path: "/api/proxy/import",
            description: "Import and validate a Proxy (share link, WireGuard, URL, OpenVPN, Psiphon, WARP, or chain).",
        },
        ConsoleRequest {
            capability: "proxy",
            name: "subscriptions",
            method: "GET",
            path: "/api/proxy/subscriptions",
            description: "List configured Proxy Subscriptions and node counts.",
        },
        ConsoleRequest {
            capability: "proxy",
            name: "mihomo_preview",
            method: "GET",
            path: "/api/proxy/mihomo/preview",
            description: "Preview the generated loopback-only mihomo YAML with all credentials redacted.",
        },
        ConsoleRequest {
            capability: "relay",
            name: "list",
            method: "GET",
            path: "/api/relay",
            description: "List deployed forwarding Relays and their Allowlists (secrets omitted).",
        },
        ConsoleRequest {
            capability: "relay",
            name: "terms",
            method: "GET",
            path: "/api/relay/terms",
            description: "Read platform Terms of Service warnings (`?platform=cloudflare|vercel|netlify`).",
        },
        ConsoleRequest {
            capability: "relay",
            name: "deploy",
            method: "POST",
            path: "/api/relay/deploy",
            description: "Deploy a forwarding Relay with its Allowlist and platform Credential.",
        },
    ]
}

/// `GET /console`: render the Console page with every registered Request
/// across all Capabilities (J8).
pub async fn show() -> Page {
    inertia::render("Console", props! { requests => registered_requests() })
}
