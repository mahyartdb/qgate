//! The live [`DeployTransport`] over the hosting platforms' own APIs
//! (DESIGN.md §8, C9).
//!
//! Every call goes to the platform's API host only, over TLS, and follows
//! no redirect: a `3xx` is a failure, because the Credential in the
//! `Authorization` header must never be replayed to whatever the
//! `Location` names. Each API host is a base URL on the transport so an
//! offline test can point one at a local mock; the defaults are the real
//! hosts.

use std::time::Duration;

use laravel::http::Method;
use laravel::http::client::{self, Client, Response};
use serde_json::{Value, json};
use url::Url;

use crate::allowlist::Platform;
use crate::seam::{BoxFuture, DeployError, DeployOutcome, DeployTransport};

/// Longest slice of a platform's error body kept for the Owner. The body
/// may echo the request, so it is cut rather than kept whole.
const BODY_EXCERPT_CHARS: usize = 300;

/// The Workers API takes a module Worker only as `multipart/form-data`, and
/// reads an ES module part only as `application/javascript+module`. The
/// framework's client cannot name a part's content type, so the body is
/// assembled by hand.
const CLOUDFLARE_MAIN_MODULE: &str = "relay.js";
const CLOUDFLARE_BOUNDARY: &str = "qgateway-relay-7f3a9c1e5b";
const MULTIPART_CONTENT_TYPE: &str = concat!("multipart/form-data; boundary=", "qgateway-relay-7f3a9c1e5b");

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Netlify Edge Functions reach the API only as a bundle Netlify's own Deno
/// bundler emits (`eszip2`, declared in a `manifest.json` under
/// `.netlify/internal/edge-functions/`), which Qgateway cannot produce. The
/// Netlify CLI, not Qgateway, makes one.
const NETLIFY_UNSUPPORTED: &str = "netlify: Netlify deploys Edge Functions only as a bundle its own Deno bundler emits, which Qgateway cannot produce. Deploy the generated script yourself with the Netlify CLI (`netlify deploy`) with RELAY_SECRET set as an environment variable \u{2014} the script is on the Relay page.";

/// Talks to the real Cloudflare, Vercel and Netlify APIs.
#[derive(Debug, Clone)]
pub struct HttpDeployTransport {
    cloudflare: Url,
    vercel: Url,
    netlify: Url,
    client: Client,
}

impl Default for HttpDeployTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpDeployTransport {
    /// A transport for the real API hosts, with a 60 second limit per call.
    pub fn new() -> Self {
        Self::with_base_urls(
            "https://api.cloudflare.com/client/v4",
            "https://api.vercel.com",
            "https://api.netlify.com/api/v1",
        )
        .expect("the platforms' API hosts are valid base URLs")
    }

    /// A transport for three API base URLs.
    ///
    /// # Errors
    ///
    /// Fails when a base URL is not an `http` or `https` URL without
    /// userinfo, a query or a fragment.
    pub fn with_base_urls(cloudflare: &str, vercel: &str, netlify: &str) -> Result<Self, DeployError> {
        Ok(Self {
            cloudflare: parse_base_url(cloudflare)?,
            vercel: parse_base_url(vercel)?,
            netlify: parse_base_url(netlify)?,
            client: platform_client(DEFAULT_TIMEOUT),
        })
    }

    /// Send `platform`'s calls to `url` instead of its real API.
    ///
    /// # Errors
    ///
    /// Fails as [`with_base_urls`](Self::with_base_urls) does.
    pub fn with_base_url(mut self, platform: Platform, url: &str) -> Result<Self, DeployError> {
        *self.base_mut(platform) = parse_base_url(url)?;
        Ok(self)
    }

    /// Wait this long for each platform call.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.client = platform_client(timeout);
        self
    }

    /// The API base URL `platform`'s calls are sent to.
    #[must_use]
    pub fn base_url_for(&self, platform: Platform) -> &str {
        self.base(platform).as_str()
    }

    fn base(&self, platform: Platform) -> &Url {
        match platform {
            Platform::Cloudflare => &self.cloudflare,
            Platform::Vercel => &self.vercel,
            Platform::Netlify => &self.netlify,
        }
    }

    fn base_mut(&mut self, platform: Platform) -> &mut Url {
        match platform {
            Platform::Cloudflare => &mut self.cloudflare,
            Platform::Vercel => &mut self.vercel,
            Platform::Netlify => &mut self.netlify,
        }
    }

    /// Send one call to `platform`'s API and return its `2xx` answer.
    async fn send(&self, platform: Platform, call: ApiCall) -> Result<Response, DeployError> {
        let url = join(self.base(platform), &call.path);
        // The Credential leaves this process only in this header, to this host.
        let request = self
            .client
            .request(call.method, url.as_str())
            .header("authorization", format!("Bearer {}", call.credential))
            .accept_json();
        let request = match call.body {
            Some((bytes, content_type)) => request.body(bytes, content_type),
            None => request,
        };

        let host = self.base(platform).host_str().unwrap_or("no host").to_owned();
        let response = request.send().await.map_err(|error| {
            DeployError::new(format!(
                "{}: could not reach the platform API at {host}: {error}",
                platform.as_str()
            ))
        })?;

        let status = response.status();
        match status.as_u16() {
            200..=299 => Ok(response),
            401 | 403 => Err(DeployError::new(format!(
                "{}: the platform refused the Credential ({}). Check that it is a current token allowed to deploy",
                platform.as_str(),
                status
            ))),
            404 => Err(DeployError::new(format!(
                "{}: the platform has no such resource (404). Check that the token's account can see it",
                platform.as_str()
            ))),
            300..=399 => Err(DeployError::new(format!(
                "{}: the platform API answered with a redirect ({status}), which Qgateway does not follow, so the Credential is never sent to another host",
                platform.as_str()
            ))),
            _ => Err(DeployError::new(format!(
                "{}: the platform API answered {status} {}",
                platform.as_str(),
                body_excerpt(&response.text())
            ))),
        }
    }

    async fn cloudflare_account_id(&self, credential: &str) -> Result<String, DeployError> {
        // Every Workers path sits under an account, and a token may reach
        // more than one: the account is asked for, and exactly one is
        // required, so a Relay never lands in an account by a guess.
        let accounts = Self::cloudflare_result(
            self.send(
                Platform::Cloudflare,
                ApiCall::new(Method::GET, "/accounts", None, credential),
            )
            .await?,
        )?;
        match accounts.as_array().map(Vec::as_slice) {
            Some([only]) if only["id"].is_string() => Ok(only["id"].as_str().expect("checked").to_owned()),
            _ => Err(DeployError::new(
                "cloudflare: the Credential reaches no account, or more than one; use a token scoped to one account",
            )),
        }
    }

    /// Cloudflare wraps every answer in an envelope that says whether the
    /// call succeeded, so a `200` can still be a failure.
    fn cloudflare_result(response: Response) -> Result<Value, DeployError> {
        let mut body: Value = serde_json::from_slice(response.bytes()).unwrap_or(Value::Null);
        if body["success"] == Value::Bool(true) {
            return Ok(body["result"].take());
        }
        let message = body["errors"]
            .as_array()
            .and_then(|errors| errors.first())
            .and_then(|error| error["message"].as_str())
            .unwrap_or("the platform answered without a message");
        Err(DeployError::new(format!("cloudflare: {message}")))
    }

    /// Vercel's error bodies are `{ "error": { "code", "message" } }`.
    fn vercel_json(&self, response: Response) -> Result<Value, DeployError> {
        let body: Value = serde_json::from_slice(response.bytes()).map_err(|_| {
            DeployError::new(format!(
                "vercel: the platform's answer was not JSON: {}",
                body_excerpt(&response.text())
            ))
        })?;
        if let Some(message) = body["error"]["message"].as_str() {
            return Err(DeployError::new(format!("vercel: {message}")));
        }
        Ok(body)
    }

    async fn deploy_cloudflare(
        &self,
        name: &str,
        script: &str,
        relay_secret: &str,
        credential: &str,
    ) -> Result<DeployOutcome, DeployError> {
        let account_id = self.cloudflare_account_id(credential).await?;
        let scripts = format!("/accounts/{account_id}/workers/scripts/{name}");

        let metadata = json!({
            "main_module": CLOUDFLARE_MAIN_MODULE,
            "compatibility_date": "2024-09-23",
            "bindings": [{ "type": "secret_text", "name": "RELAY_SECRET", "text": relay_secret }],
        });
        let body = cloudflare_multipart_body(&metadata, script);

        let upload = self
            .send(
                Platform::Cloudflare,
                ApiCall::new(
                    Method::PUT,
                    scripts.clone(),
                    Some((body, MULTIPART_CONTENT_TYPE)),
                    credential,
                ),
            )
            .await?;
        Self::cloudflare_result(upload)?;

        // A Worker answers on `<name>.<account subdomain>.workers.dev` only
        // while its workers.dev route is on, so the route is switched on and
        // the subdomain read back, never invented.
        let enable =
            serde_json::to_vec(&json!({ "enabled": true, "previews_enabled": false })).expect("JSON serializes");
        let enabled = self
            .send(
                Platform::Cloudflare,
                ApiCall::new(
                    Method::POST,
                    format!("{scripts}/subdomain"),
                    Some((enable, "application/json")),
                    credential,
                ),
            )
            .await?;
        Self::cloudflare_result(enabled)?;

        let subdomain = self
            .send(
                Platform::Cloudflare,
                ApiCall::new(
                    Method::GET,
                    format!("/accounts/{account_id}/workers/subdomain"),
                    None,
                    credential,
                ),
            )
            .await
            .and_then(Self::cloudflare_result)?;
        let subdomain = subdomain["subdomain"].as_str().filter(|value| !value.is_empty()).ok_or_else(|| {
            DeployError::new(
                "cloudflare: the Worker is uploaded, but the account has no workers.dev subdomain. Enable workers.dev on the account (Workers & Pages, next to Your subdomain) and deploy again",
            )
        })?;

        Ok(DeployOutcome {
            endpoint_url: format!("https://{name}.{subdomain}.workers.dev"),
            platform_resource_id: None,
        })
    }

    async fn deploy_vercel(
        &self,
        name: &str,
        script: &str,
        relay_secret: &str,
        credential: &str,
    ) -> Result<DeployOutcome, DeployError> {
        // Environment variables are set on a project, so a new project must
        // exist before the first env call (409 means it already exists).
        self.ensure_vercel_project(name, credential).await?;

        // `POST /v13/deployments` takes no environment variables, so the
        // Relay secret is set on the project first, encrypted, for
        // production only. `upsert` covers a later deploy of the same name.
        let env = serde_json::to_vec(&json!({
            "key": "RELAY_SECRET",
            "value": relay_secret,
            "type": "encrypted",
            "target": ["production"],
        }))
        .expect("JSON serializes");
        let env = self
            .send(
                Platform::Vercel,
                ApiCall::new(
                    Method::POST,
                    format!("/v10/projects/{name}/env?upsert=true"),
                    Some((env, "application/json")),
                    credential,
                ),
            )
            .await
            .and_then(|response| self.vercel_json(response))?;
        if let Some(message) = env["failed"]
            .as_array()
            .and_then(|failed| failed.first())
            .and_then(|failed| failed["error"]["message"].as_str())
        {
            return Err(DeployError::new(format!(
                "vercel: the platform refused the RELAY_SECRET environment variable: {message}"
            )));
        }

        // Edge Functions are found by path, `api/<file>.js` with a `config`
        // export, and a project without a framework needs `"type": "module"`
        // for the ES module syntax the script uses.
        let files = [
            json!({ "file": "api/relay.js", "data": script, "encoding": "utf-8" }),
            json!({ "file": "package.json", "data": "{\"type\":\"module\",\"private\":true}", "encoding": "utf-8" }),
        ];
        let deploy = serde_json::to_vec(&json!({
            "name": name,
            "files": files,
            "projectSettings": { "framework": null },
            "target": "production",
        }))
        .expect("JSON serializes");
        let deployed = self
            .send(
                Platform::Vercel,
                ApiCall::new(
                    Method::POST,
                    "/v13/deployments",
                    Some((deploy, "application/json")),
                    credential,
                ),
            )
            .await
            .and_then(|response| self.vercel_json(response))?;

        let id = deployed["id"].as_str().filter(|value| !value.is_empty()).ok_or_else(|| {
            DeployError::new("vercel: the deployment was accepted but its answer carried no deployment id, so the Relay could not be removed later")
        })?;

        // The deployment's own `url` is ready as soon as it is built; a
        // production alias can lag behind a deleted-and-recreated project, so
        // it is only a fallback. The Edge Function is served under
        // `/api/relay` (the file is `api/relay.js`), so the endpoint URL
        // carries that path.
        let host = deployed["url"]
            .as_str()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                deployed["alias"]
                    .as_array()
                    .and_then(|aliases| aliases.iter().find_map(Value::as_str))
            })
            .filter(|value| !value.is_empty())
            .ok_or_else(|| DeployError::new("vercel: the deployment was accepted but its answer carried no URL"))?;
        let base_url = if host.contains("://") {
            host.trim_end_matches('/').to_owned()
        } else {
            format!("https://{}", host.trim_end_matches('/'))
        };
        let endpoint_url = format!("{base_url}/api/relay");

        match deployed["readyState"].as_str() {
            Some("ERROR" | "CANCELED") => {
                let reason = deployed["errorMessage"].as_str().unwrap_or("no error message");
                Err(DeployError::new(format!(
                    "vercel: the deployment failed (readyState ERROR): {reason}"
                )))
            }
            _ => Ok(DeployOutcome {
                endpoint_url,
                platform_resource_id: Some(id.to_owned()),
            }),
        }
    }

    /// Create the Vercel project named `name`; an existing project (409) is
    /// fine because the caller only needs it to exist before setting env.
    async fn ensure_vercel_project(&self, name: &str, credential: &str) -> Result<(), DeployError> {
        let body = serde_json::to_vec(&json!({ "name": name, "framework": null })).expect("JSON serializes");
        let url = join(self.base(Platform::Vercel), "/v11/projects");
        let host = self.base(Platform::Vercel).host_str().unwrap_or("no host").to_owned();
        let response = self
            .client
            .request(Method::POST, url.as_str())
            .header("authorization", format!("Bearer {credential}"))
            .accept_json()
            .body(body, "application/json")
            .send()
            .await
            .map_err(|error| {
                DeployError::new(format!("vercel: could not reach the platform API at {host}: {error}"))
            })?;
        let status = response.status().as_u16();
        match status {
            200..=299 | 409 => {}
            401 | 403 => {
                return Err(DeployError::new(format!(
                    "vercel: the platform refused the Credential ({status}). Check that it is a current token allowed to deploy"
                )));
            }
            300..=399 => {
                return Err(DeployError::new(format!(
                    "vercel: the platform API answered with a redirect ({status}), which Qgateway does not follow, so the Credential is never sent to another host"
                )));
            }
            _ => {
                return Err(DeployError::new(format!(
                    "vercel: the platform API answered {status} {}",
                    body_excerpt(&response.text())
                )));
            }
        }
        self.disable_vercel_sso_protection(name, credential).await
    }

    /// Turn off Vercel Authentication for the project: a Relay must answer
    /// the public internet without a Vercel login, and the account default
    /// protects new projects.
    async fn disable_vercel_sso_protection(&self, name: &str, credential: &str) -> Result<(), DeployError> {
        let body = serde_json::to_vec(&json!({ "ssoProtection": null })).expect("JSON serializes");
        let url = join(self.base(Platform::Vercel), &format!("/v9/projects/{name}"));
        let host = self.base(Platform::Vercel).host_str().unwrap_or("no host").to_owned();
        let response = self
            .client
            .request(Method::PATCH, url.as_str())
            .header("authorization", format!("Bearer {credential}"))
            .accept_json()
            .body(body, "application/json")
            .send()
            .await
            .map_err(|error| {
                DeployError::new(format!("vercel: could not reach the platform API at {host}: {error}"))
            })?;
        let status = response.status().as_u16();
        match status {
            200..=299 => Ok(()),
            401 | 403 => Err(DeployError::new(format!(
                "vercel: the platform refused the Credential ({status}). Check that it is a current token allowed to deploy"
            ))),
            300..=399 => Err(DeployError::new(format!(
                "vercel: the platform API answered with a redirect ({status}), which Qgateway does not follow, so the Credential is never sent to another host"
            ))),
            _ => Err(DeployError::new(format!(
                "vercel: the platform API answered {status} {}",
                body_excerpt(&response.text())
            ))),
        }
    }

    async fn remove_cloudflare(&self, name: &str, credential: &str) -> Result<(), DeployError> {
        let account_id = self.cloudflare_account_id(credential).await?;
        let removed = self
            .send(
                Platform::Cloudflare,
                ApiCall::new(
                    Method::DELETE,
                    format!("/accounts/{account_id}/workers/scripts/{name}"),
                    None,
                    credential,
                ),
            )
            .await?;
        Self::cloudflare_result(removed).map(|_| ())
    }

    /// Deleting the project removes its deployments and its environment
    /// variables together, which is the only way the secret leaves too.
    async fn remove_vercel(&self, name: &str, credential: &str) -> Result<(), DeployError> {
        self.send(
            Platform::Vercel,
            ApiCall::new(Method::DELETE, format!("/v9/projects/{name}"), None, credential),
        )
        .await
        .map(|_| ())
    }
}

impl DeployTransport for HttpDeployTransport {
    fn deploy<'a>(
        &'a self,
        platform: Platform,
        name: &'a str,
        script: &'a str,
        relay_secret: &'a str,
        platform_credential: &'a str,
    ) -> BoxFuture<'a, Result<DeployOutcome, DeployError>> {
        Box::pin(async move {
            match platform {
                Platform::Cloudflare => {
                    self.deploy_cloudflare(name, script, relay_secret, platform_credential)
                        .await
                }
                Platform::Vercel => {
                    self.deploy_vercel(name, script, relay_secret, platform_credential)
                        .await
                }
                Platform::Netlify => Err(DeployError::new(NETLIFY_UNSUPPORTED)),
            }
        })
    }

    fn remove<'a>(
        &'a self,
        platform: Platform,
        name: &'a str,
        platform_resource_id: Option<&'a str>,
        platform_credential: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), DeployError>> {
        Box::pin(async move {
            // Removal reaches each platform by the Relay's name: a Cloudflare
            // Worker is deleted by script name, and a Vercel project by
            // project name. The stored resource id is kept for the Owner and
            // a future transport that removes a single deployment.
            let _ = platform_resource_id;
            let Some(credential) = platform_credential.filter(|value| !value.trim().is_empty()) else {
                // Without the Credential nothing on the platform can be
                // reached; saying so beats reporting a removal that did not
                // happen and leaving a Worker or project behind.
                return Err(DeployError::new(format!(
                    "{}: the platform Credential is not available, so nothing was removed on the platform; remove it there by hand",
                    platform.as_str()
                )));
            };
            match platform {
                Platform::Cloudflare => self.remove_cloudflare(name, credential).await,
                Platform::Vercel => self.remove_vercel(name, credential).await,
                Platform::Netlify => Err(DeployError::new(NETLIFY_UNSUPPORTED)),
            }
        })
    }
}

/// What one platform API call carries.
struct ApiCall {
    method: Method,
    path: String,
    /// The body and its content type, or none for a request without one.
    body: Option<(Vec<u8>, &'static str)>,
    credential: String,
}

impl ApiCall {
    fn new(method: Method, path: impl Into<String>, body: Option<(Vec<u8>, &'static str)>, credential: &str) -> Self {
        Self {
            method,
            path: path.into(),
            body,
            credential: credential.to_owned(),
        }
    }
}

/// The client every call goes through. The framework's client otherwise
/// leaves reqwest's defaults: follow up to ten redirects, and read proxies
/// from the environment. Either one would send the Credential to a host
/// that is not the platform.
fn platform_client(timeout: Duration) -> Client {
    Client::new().timeout(timeout).configure_transport(|transport| {
        transport
            .redirect(client::reqwest::redirect::Policy::none())
            .retry(client::reqwest::retry::never())
            .no_proxy()
    })
}

/// The multipart body that uploads `script` as a module Worker, with
/// `metadata` as its configuration part.
fn cloudflare_multipart_body(metadata: &Value, script: &str) -> Vec<u8> {
    let mut body = Vec::new();
    let metadata_json = serde_json::to_string(metadata).expect("JSON serializes");
    let parts: [(&str, &str, &str, Option<&str>); 2] = [
        ("metadata", &metadata_json, "application/json", None),
        (
            CLOUDFLARE_MAIN_MODULE,
            script,
            "application/javascript+module",
            Some(CLOUDFLARE_MAIN_MODULE),
        ),
    ];
    for (name, value, content_type, filename) in parts {
        let disposition = match filename {
            Some(filename) => format!("form-data; name=\"{name}\"; filename=\"{filename}\""),
            None => format!("form-data; name=\"{name}\""),
        };
        body.extend_from_slice(
            format!(
                "--{CLOUDFLARE_BOUNDARY}\r\nContent-Disposition: {disposition}\r\nContent-Type: {content_type}\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{CLOUDFLARE_BOUNDARY}--\r\n").as_bytes());
    body
}

/// Cut a platform's error body to a length the Owner can read.
fn body_excerpt(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "(no body)".to_owned();
    }
    match text.char_indices().nth(BODY_EXCERPT_CHARS) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

/// Append `path` to a base URL, keeping its slashes: a base URL may end in
/// a path of its own, such as Netlify's `/api/v1`. A `?query` in `path`
/// stays a query rather than being encoded into the path.
fn join(base: &Url, path: &str) -> Url {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let mut url = base.clone();
    url.set_path(&format!("{}{}", base.path().trim_end_matches('/'), path));
    url.set_query((!query.is_empty()).then_some(query));
    url
}

/// A base URL must be an `http` or `https` URL without userinfo, a query or
/// a fragment: the Credential is sent to whatever host it names.
fn parse_base_url(raw: &str) -> Result<Url, DeployError> {
    let url = Url::parse(raw.trim()).map_err(|_| DeployError::new("a platform API base URL is not a URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(DeployError::new("a platform API base URL must use http or https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(DeployError::new("a platform API base URL must not contain userinfo"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(DeployError::new(
            "a platform API base URL must not contain a query or a fragment",
        ));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_are_validated_and_joined_without_escaping() {
        assert!(parse_base_url("ftp://api.example.com").is_err());
        assert!(parse_base_url("https://user:pass@api.example.com").is_err());
        assert!(parse_base_url("https://api.example.com/?x=1").is_err());
        assert!(parse_base_url("not a url").is_err());

        let base = parse_base_url("https://api.example.com/api/v1/").unwrap();
        assert_eq!(
            join(&base, "/sites/abc/deploys").as_str(),
            "https://api.example.com/api/v1/sites/abc/deploys"
        );
        assert_eq!(
            join(&base, "/projects/relay/env?upsert=true").as_str(),
            "https://api.example.com/api/v1/projects/relay/env?upsert=true"
        );
    }

    #[test]
    fn worker_upload_is_multipart_with_a_secret_text_binding() {
        let metadata = json!({ "main_module": "relay.js", "bindings": [{ "type": "secret_text", "name": "RELAY_SECRET", "text": "qgr_test" }] });
        let body = cloudflare_multipart_body(&metadata, "export default {}");
        let text = String::from_utf8(body).unwrap();
        assert!(text.starts_with(&format!(
            "--{CLOUDFLARE_BOUNDARY}\r\nContent-Disposition: form-data; name=\"metadata\""
        )));
        assert!(text.contains("\"type\":\"secret_text\""));
        assert!(text.contains("Content-Type: application/javascript+module\r\n\r\nexport default {}\r\n"));
        assert!(text.ends_with(&format!("--{CLOUDFLARE_BOUNDARY}--\r\n")));
    }

    #[test]
    fn error_bodies_are_cut_to_an_excerpt() {
        assert_eq!(body_excerpt("  "), "(no body)");
        assert_eq!(body_excerpt("short"), "short");
        let long = "x".repeat(BODY_EXCERPT_CHARS + 50);
        let cut = body_excerpt(&long);
        assert_eq!(cut.chars().count(), BODY_EXCERPT_CHARS + 3);
        assert!(cut.ends_with("..."));
    }
}
