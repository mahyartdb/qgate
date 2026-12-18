//! Deployable Relay program templates (GLOSSARY.md, Relay).
//!
//! One ES module template per hosting platform (`cloudflare`, `vercel`,
//! `netlify`). Every generated script enforces every cfrelay rule:
//!
//! 1. Constant-time `X-Relay-Secret` check against `env.RELAY_SECRET`
//!    (`401` on missing or wrong secret). The secret itself is NEVER
//!    embedded in the script; the platform provides it via `env.RELAY_SECRET`.
//! 2. Exact Allowlist check of `X-Relay-Target`'s hostname (`403` on fail;
//!    rejects non-`http`/`https` schemes, userinfo, and any host not on
//!    the baked Allowlist).
//! 3. `redirect: 'manual'` on the forwarded `fetch`: `3xx` responses are
//!    returned verbatim and NEVER followed.
//! 4. Strips `X-Relay-Secret`, `X-Relay-Target`, `Host`, and hop-by-hop
//!    headers before forwarding.

use crate::allowlist::Platform;

/// Request header carrying the Relay secret.
pub const SECRET_HEADER: &str = "X-Relay-Secret";
/// Request header naming the target URL the Relay forwards to.
pub const TARGET_HEADER: &str = "X-Relay-Target";

const RELAY_CORE: &str = r#"const SECRET_HEADER = "X-Relay-Secret";
const TARGET_HEADER = "X-Relay-Target";
const STRIPPED_HEADERS = new Set([
  "x-relay-secret",
  "x-relay-target",
  "host",
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
]);
const ALLOWED_HOSTS = new Set(
  "__ALLOWLIST__"
    .split(",")
    .map((h) => h.trim().toLowerCase())
    .filter(Boolean)
);

// Constant-time byte comparison over UTF-8 encodings so timing does not
// reveal how many leading bytes of a guess matched.
function constantTimeEqual(a, b) {
  const enc = new TextEncoder();
  const bytesA = enc.encode(a);
  const bytesB = enc.encode(b);
  const len = Math.max(bytesA.length, bytesB.length);
  let diff = bytesA.length ^ bytesB.length;
  for (let i = 0; i < len; i++) {
    const x = i < bytesA.length ? bytesA[i] : 0;
    const y = i < bytesB.length ? bytesB[i] : 0;
    diff |= x ^ y;
  }
  return diff === 0;
}

function json(status, body) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function isHopByHop(name) {
  return STRIPPED_HEADERS.has(name.toLowerCase());
}

export async function handleRelay(request, env) {
  const expected = (env && env.RELAY_SECRET) || "";
  const provided = request.headers.get(SECRET_HEADER) || "";
  if (!expected || !constantTimeEqual(provided, expected)) {
    return json(401, { error: "unauthorized" });
  }

  const target = request.headers.get(TARGET_HEADER) || "";
  if (!target) {
    return json(400, { error: "missing X-Relay-Target header" });
  }

  let url;
  try {
    url = new URL(target);
  } catch {
    return json(403, { error: "invalid target URL" });
  }

  if (url.protocol !== "http:" && url.protocol !== "https:") {
    return json(403, { error: "only http and https targets are allowed" });
  }
  if (url.username || url.password) {
    return json(403, { error: "target URL must not contain userinfo" });
  }

  const hostname = url.hostname.toLowerCase();
  if (!ALLOWED_HOSTS.has(hostname)) {
    return json(403, { error: "target host is not on the Allowlist" });
  }

  const connectionHeader = request.headers.get("connection") || "";
  const extraHopByHop = new Set(
    connectionHeader
      .split(",")
      .map((h) => h.trim().toLowerCase())
      .filter(Boolean)
  );

  const forwardHeaders = new Headers();
  request.headers.forEach((value, name) => {
    const lower = name.toLowerCase();
    if (!isHopByHop(lower) && !extraHopByHop.has(lower)) {
      forwardHeaders.set(name, value);
    }
  });

  const fetchInit = {
    method: request.method,
    headers: forwardHeaders,
    redirect: 'manual',
  };
  if (request.method !== "GET" && request.method !== "HEAD") {
    fetchInit.body = request.body;
  }

  const upstream = await fetch(url.toString(), fetchInit);

  const responseHeaders = new Headers();
  upstream.headers.forEach((value, name) => {
    if (!isHopByHop(name)) {
      responseHeaders.set(name, value);
    }
  });

  return new Response(upstream.body, {
    status: upstream.status,
    statusText: upstream.statusText,
    headers: responseHeaders,
  });
}
"#;

const CLOUDFLARE_TEMPLATE: &str = r#"// Qgateway Relay for Cloudflare Workers.
// Set RELAY_SECRET in your Worker secrets (`wrangler secret put RELAY_SECRET`).

export default {
  async fetch(request, env) {
    return handleRelay(request, env);
  },
};

__RELAY_CORE__
"#;

const VERCEL_TEMPLATE: &str = r#"// Qgateway Relay for Vercel Edge Functions.
// Set RELAY_SECRET in your Vercel project environment variables.

export const config = { runtime: 'edge' };

export default async function handler(request) {
  return handleRelay(request, process.env);
}

__RELAY_CORE__
"#;

const NETLIFY_TEMPLATE: &str = r#"// Qgateway Relay for Netlify Edge Functions.
// Set RELAY_SECRET in your Netlify site environment variables.

export default async (request, context) => {
  return handleRelay(request, context.env);
};

__RELAY_CORE__
"#;

/// Generate the Cloudflare Worker ES module for `allowlist`.
pub fn cloudflare_worker(allowlist: &[String]) -> String {
    render(CLOUDFLARE_TEMPLATE, allowlist)
}

/// Generate the Vercel Edge function for `allowlist`.
pub fn vercel_edge(allowlist: &[String]) -> String {
    render(VERCEL_TEMPLATE, allowlist)
}

/// Generate the Netlify Edge function for `allowlist`.
pub fn netlify_edge(allowlist: &[String]) -> String {
    render(NETLIFY_TEMPLATE, allowlist)
}

/// Generate the deployable script for `platform` with `allowlist` baked in.
///
/// The Relay secret itself is NEVER embedded: every template reads
/// `env.RELAY_SECRET` at runtime.
pub fn script_for(platform: Platform, allowlist: &[String]) -> String {
    match platform {
        Platform::Cloudflare => cloudflare_worker(allowlist),
        Platform::Vercel => vercel_edge(allowlist),
        Platform::Netlify => netlify_edge(allowlist),
    }
}

fn render(template: &str, allowlist: &[String]) -> String {
    let baked = allowlist.join(",");
    let core = RELAY_CORE.replace("__ALLOWLIST__", &baked);
    template.replace("__RELAY_CORE__", &core)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_allowlist() -> Vec<String> {
        vec!["api.example.com".to_owned(), "models.example.org".to_owned()]
    }

    fn assert_cfrelay_rules(script: &str, platform: Platform) {
        assert!(
            script.contains("redirect: 'manual'"),
            "{platform:?}: must enforce redirect: 'manual'"
        );
        assert!(!script.contains("follow"), "{platform:?}: must never follow redirects");
        assert!(
            script.contains("constantTimeEqual"),
            "{platform:?}: must check secret in constant time"
        );
        assert!(
            script.contains("env.RELAY_SECRET") || script.contains("env && env.RELAY_SECRET"),
            "{platform:?}: must read RELAY_SECRET from env"
        );
        assert!(script.contains("401"), "{platform:?}: must return 401 on auth failure");
        assert!(
            script.contains("403"),
            "{platform:?}: must return 403 on Allowlist failure"
        );
        assert!(
            script.contains(r#"url.protocol !== "http:" && url.protocol !== "https:""#),
            "{platform:?}: must reject non-http(s) schemes"
        );
        assert!(
            script.contains("url.username || url.password"),
            "{platform:?}: must reject userinfo"
        );
        for stripped in [
            "x-relay-secret",
            "x-relay-target",
            "host",
            "connection",
            "keep-alive",
            "transfer-encoding",
            "upgrade",
        ] {
            assert!(script.contains(stripped), "{platform:?}: must strip `{stripped}`");
        }
        assert!(script.contains("api.example.com,models.example.org"));
        assert!(!script.contains("__ALLOWLIST__"));
        assert!(!script.contains("__RELAY_CORE__"));
    }

    #[test]
    fn all_three_templates_enforce_cfrelay_rules() {
        let cf = cloudflare_worker(&sample_allowlist());
        assert!(cf.contains("export default {"));
        assert!(cf.contains("async fetch(request, env)"));
        assert_cfrelay_rules(&cf, Platform::Cloudflare);

        let vercel = vercel_edge(&sample_allowlist());
        assert!(vercel.contains("export const config = { runtime: 'edge' };"));
        assert!(vercel.contains("export default async function handler(request)"));
        assert_cfrelay_rules(&vercel, Platform::Vercel);

        let netlify = netlify_edge(&sample_allowlist());
        assert!(netlify.contains("export default async (request, context) =>"));
        assert!(netlify.contains("context.env"));
        assert_cfrelay_rules(&netlify, Platform::Netlify);
    }
}
