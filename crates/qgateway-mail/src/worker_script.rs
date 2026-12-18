//! Cloudflare Email Worker script generator (GLOSSARY.md, Mail Worker).
//!
//! Generates a standalone ES module (`export default { email }`) for one
//! onboarded Domain. The Mail Worker verifies the shared secret header
//! (`X-Qgateway-Mail-Secret`) in constant time, enforces Cloudflare Email
//! Routing size and CPU guard rails, and forwards the raw RFC 5322 message
//! payload to Qgateway's ingest endpoint (or returns structured JSON for
//! local / custom routing).

/// Maximum message size enforced by the Mail Worker (10 MiB guard rail).
pub const MAX_MESSAGE_BYTES: usize = 10 * 1024 * 1024;

/// Cloudflare Email Routing header carrying the shared worker secret.
pub const SECRET_HEADER: &str = "X-Qgateway-Mail-Secret";

/// Generate a complete Cloudflare Email Worker ES module for `domain`.
///
/// `ingest_url` is the target URL where the Mail Worker POSTs incoming Email
/// (for example a tunnel reaching Qgateway's `/api/mail/ingest`). When
/// `ingest_url` is `None`, the script defaults to a placeholder local tunnel
/// URL that the Owner can configure via `env.QGATEWAY_INGEST_URL`.
///
/// Note: the shared secret itself is NEVER embedded in the generated script —
/// the Worker reads it from `env.QGATEWAY_MAIL_SECRET` (a Cloudflare Worker
/// Secret binding).
pub fn generate_worker_script(domain: &str, ingest_url: Option<&str>) -> String {
    let domain_lower = domain.to_ascii_lowercase();
    let default_ingest = ingest_url.unwrap_or("http://127.0.0.1:8000/api/mail/ingest");

    format!(
        r#"// Qgateway Mail Worker for domain: {domain_lower}
//
// Cloudflare Email Routing limits & guard rails (DESIGN.md §12):
// - Cloudflare Email Routing accepts messages up to 25 MiB on paid plans and
//   enforces stricter routing/Worker memory limits (1 MiB – 10 MiB practical
//   ceiling depending on plan and parsing overhead).
// - Workers enforce a strict per-invocation CPU time cap (10 ms free / 50 ms
//   paid). This worker avoids heavy MIME parsing on the edge and forwards the
//   raw RFC 5322 bytes (or structured JSON) directly to Qgateway.
// - Set the shared secret as a Cloudflare Worker Secret named
//   `QGATEWAY_MAIL_SECRET` (never hardcode it in source).

const EXPECTED_DOMAIN = "{domain_lower}";
const DEFAULT_INGEST_URL = "{default_ingest}";
const SECRET_HEADER = "{SECRET_HEADER}";
const MAX_MESSAGE_BYTES = {MAX_MESSAGE_BYTES}; // 10 MiB hard guard rail

/**
 * Constant-time string comparison to avoid timing leaks on the shared secret.
 * Uses a fixed-length byte XOR loop over UTF-8 encodings.
 */
function constantTimeEqual(a, b) {{
  const enc = new TextEncoder();
  const bytesA = enc.encode(a);
  const bytesB = enc.encode(b);
  const len = Math.max(bytesA.length, bytesB.length);
  let diff = bytesA.length ^ bytesB.length;
  for (let i = 0; i < len; i++) {{
    const x = i < bytesA.length ? bytesA[i] : 0;
    const y = i < bytesB.length ? bytesB[i] : 0;
    diff |= x ^ y;
  }}
  return diff === 0;
}}

/**
 * Read the raw RFC 5322 message stream while enforcing MAX_MESSAGE_BYTES.
 */
async function readBoundedRaw(message, maxBytes) {{
  if (typeof message.rawSize === "number" && message.rawSize > maxBytes) {{
    return {{ oversized: true, size: message.rawSize }};
  }}
  const reader = message.raw.getReader();
  const chunks = [];
  let total = 0;
  while (true) {{
    const {{ done, value }} = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > maxBytes) {{
      await reader.cancel();
      return {{ oversized: true, size: total }};
    }}
    chunks.push(value);
  }}
  const combined = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {{
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }}
  return {{ oversized: false, size: total, bytes: combined }};
}}

/**
 * Build the structured JSON payload Qgateway's ingest route accepts.
 */
function buildPayload(toAddress, fromAddress, rawSize, rawRfc5322) {{
  return {{
    to: toAddress,
    from: fromAddress,
    domain: EXPECTED_DOMAIN,
    raw_size: rawSize,
    raw_rfc5322: rawRfc5322,
  }};
}}

export default {{
  /**
   * Cloudflare Email Routing entry point.
   *
   * @param {{ to: string, from: string, raw: ReadableStream, rawSize: number, headers: Map<string, string> }} message
   * @param {{ QGATEWAY_MAIL_SECRET?: string, QGATEWAY_INGEST_URL?: string }} env
   * @param {{ExecutionContext}} ctx
   */
  async email(message, env, ctx) {{
    const expectedSecret = env.QGATEWAY_MAIL_SECRET || "";
    const providedSecret =
      (message.headers && typeof message.headers.get === "function"
        ? message.headers.get(SECRET_HEADER)
        : "") || "";

    if (!expectedSecret || !constantTimeEqual(providedSecret, expectedSecret)) {{
      // Reject silently without leaking secret details.
      return;
    }}

    const toAddress = String(message.to || "").toLowerCase();
    const atIdx = toAddress.lastIndexOf("@");
    const recipientDomain = atIdx >= 0 ? toAddress.slice(atIdx + 1) : "";
    if (recipientDomain !== EXPECTED_DOMAIN) {{
      return;
    }}

    const bounded = await readBoundedRaw(message, MAX_MESSAGE_BYTES);
    if (bounded.oversized) {{
      // Message exceeds 10 MiB guard rail; reject cleanly to stay under Worker CPU/RAM caps.
      return;
    }}

    const rawRfc5322 = new TextDecoder("utf-8", {{ fatal: false }}).decode(bounded.bytes);
    const payload = buildPayload(toAddress, String(message.from || ""), bounded.size, rawRfc5322);

    const ingestUrl = env.QGATEWAY_INGEST_URL || DEFAULT_INGEST_URL;
    const sendPromise = fetch(ingestUrl, {{
      method: "POST",
      headers: {{
        "Content-Type": "application/json",
        [SECRET_HEADER]: expectedSecret,
      }},
      body: JSON.stringify(payload),
    }});

    if (ctx && typeof ctx.waitUntil === "function") {{
      ctx.waitUntil(sendPromise);
    }} else {{
      await sendPromise;
    }}
  }},
}};
"#
    )
}
