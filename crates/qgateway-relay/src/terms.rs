//! Platform terms warnings (PRODUCT.md, Relays): hosting platforms'
//! terms forbid or restrict proxying; Qgateway says so before every
//! deploy and leaves the decision to the Owner.

use serde::{Deserialize, Serialize};

use crate::allowlist::Platform;

/// Terms warning returned before deploying a Relay to a hosting platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermsWarning {
    pub platform: Platform,
    pub forbids_proxying: bool,
    pub summary: &'static str,
    pub notice: &'static str,
}

/// Return the terms warning for `platform`.
///
/// Cloudflare and Vercel terms forbid proxying; Netlify's acceptable-use
/// policy restricts general-purpose proxying. In all cases the decision
/// to deploy is the Owner's.
pub const fn terms_warning(platform: Platform) -> TermsWarning {
    match platform {
        Platform::Cloudflare => TermsWarning {
            platform: Platform::Cloudflare,
            forbids_proxying: true,
            summary: "Cloudflare terms forbid proxying",
            notice: "Cloudflare's terms of service forbid using Workers as a general proxy. \
                     A Relay forwards only requests carrying a valid Relay secret to hosts \
                     on its Allowlist, not arbitrary browser traffic, yet deploying one may \
                     still violate Cloudflare's terms and risk account action. The decision \
                     to deploy is the Owner's.",
        },
        Platform::Vercel => TermsWarning {
            platform: Platform::Vercel,
            forbids_proxying: true,
            summary: "Vercel terms forbid proxying",
            notice: "Vercel's terms of service and Fair Use Policy forbid using Edge \
                     Functions as a general proxy. A Relay forwards only requests carrying \
                     a valid Relay secret to hosts on its Allowlist, yet deploying one may \
                     still violate Vercel's terms and risk account action. The decision to \
                     deploy is the Owner's.",
        },
        Platform::Netlify => TermsWarning {
            platform: Platform::Netlify,
            forbids_proxying: false,
            summary: "Netlify acceptable-use notice restricts proxying",
            notice: "Netlify's Acceptable Use Policy restricts Edge Functions from acting \
                     as a general-purpose proxy or serving unrelated bulk traffic. A Relay \
                     forwards only requests carrying a valid Relay secret to hosts on its \
                     Allowlist, yet deploying one may still violate Netlify's acceptable-use \
                     policy. The decision to deploy is the Owner's.",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_warnings_state_platform_rules_and_owner_decision() {
        let cf = terms_warning(Platform::Cloudflare);
        assert!(cf.forbids_proxying);
        assert!(cf.summary.contains("forbid"));
        assert!(cf.notice.contains("Owner"));

        let vc = terms_warning(Platform::Vercel);
        assert!(vc.forbids_proxying);
        assert!(vc.summary.contains("forbid"));
        assert!(vc.notice.contains("Owner"));

        let nl = terms_warning(Platform::Netlify);
        assert!(nl.notice.contains("Acceptable Use"));
        assert!(nl.notice.contains("Owner"));
    }
}
