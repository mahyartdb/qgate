import { Schema as S } from 'effect';

/**
 * The shared props every page carries (DESIGN.md §2): the Menu reads
 * them. `username` is set when an Owner is logged in; a guest gets
 * `undefined` and the Menu shows nothing in their place. The
 * Capabilities come from the Host's one table, in Menu order.
 */
export class Capability extends S.Class<Capability>('Capability')({
    href: S.String,
    title: S.String,
}) {}

export class SharedProps extends S.Class<SharedProps>('SharedProps')({
    username: S.optional(S.String),
    capabilities: S.optional(S.Array(Capability)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}

/**
 * The shape the Rust Host sends with the welcome page. One Schema drives
 * both the page's types and runtime decoding, so a payload the Host changed
 * under us fails here, visibly, instead of rendering undefined text.
 */
export class WelcomeProps extends S.Class<WelcomeProps>('WelcomeProps')({
    qgateVersion: S.String,
}) {}

export class ErrorProps extends S.Class<ErrorProps>('ErrorProps')({
    error: S.Struct({
        status: S.Number,
        message: S.String,
    }),
}) {}

/**
 * The login page takes no props of its own: only the shared ones every
 * page has, `errors` and `status`. They arrive as `undefined` when there
 * are none, so the page reads them as optional.
 */
export class LoginProps extends S.Class<LoginProps>('LoginProps')({
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}

/**
 * The settings page: the rows of the `settings` table, read when the
 * page was rendered, plus the shared ones.
 */
export class Setting extends S.Class<Setting>('Setting')({
    key: S.String,
    value: S.String,
}) {}

/**
 * A Client Key as `GET /api/client-keys` lists it: the display prefix
 * and never the hash or the plaintext, which is shown once at creation.
 */
export class ClientKey extends S.Class<ClientKey>('ClientKey')({
    id: S.Number,
    name: S.String,
    prefix: S.String,
}) {}

export class SettingsProps extends S.Class<SettingsProps>('SettingsProps')({
    settings: S.optional(S.Array(Setting)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
    require_key: S.optional(S.Boolean),
    retention_days: S.optional(S.Number),
    client_keys: S.optional(S.Array(ClientKey)),
}) {}

/**
 * The log page: the Owner's actions, newest first. A row says what was
 * done and from which surface, never what was in it.
 */
export class LoggedAction extends S.Class<LoggedAction>('LoggedAction')({
    action: S.String,
    surface: S.String,
    at: S.String,
}) {}

export class LogProps extends S.Class<LogProps>('LogProps')({
    actions: S.optional(S.Array(LoggedAction)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}

/**
 * The Identity page: the latest Generated Identity the Console asked
 * for, if any was made in this visit. Identity keeps nothing on the
 * server, so nothing older is ever shown.
 */
export class GeneratedIdentity extends S.Class<GeneratedIdentity>('GeneratedIdentity')({
    firstName: S.String,
    lastName: S.String,
    username: S.String,
    password: S.String,
}) {}

export class IdentityProps extends S.Class<IdentityProps>('IdentityProps')({
    latest: S.optional(GeneratedIdentity),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
    result: S.optional(S.NullOr(GeneratedIdentity)),
}) {}

/**
 * The Console page (J8): the Requests the Host has registered, one row
 * each, so the Owner can run any of them by hand. A row names the
 * Capability, the Request and the route the Interface answers.
 */
export class ConsoleRequest extends S.Class<ConsoleRequest>('ConsoleRequest')({
    capability: S.String,
    name: S.String,
    method: S.String,
    path: S.String,
    description: S.String,
}) {}

export class ConsoleProps extends S.Class<ConsoleProps>('ConsoleProps')({
    requests: S.optional(S.Array(ConsoleRequest)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}

/**
 * The LLM page: the Endpoints and LLM Keys. A Credential shows only its
 * last four characters, never the secret itself.
 */
export class LlmEndpoint extends S.Class<LlmEndpoint>('LlmEndpoint')({
    name: S.String,
    base_url: S.String,
    shape: S.String,
    credential_last4: S.optional(S.NullOr(S.String)),
    exit_name: S.optional(S.NullOr(S.String)),
    enabled: S.Boolean,
    models: S.optional(S.Array(S.Struct({ model_id: S.String }))),
}) {}

export class LlmKey extends S.Class<LlmKey>('LlmKey')({
    id: S.Number,
    name: S.String,
    prefix: S.String,
    disabled: S.Boolean,
    allowed_models: S.optional(S.NullOr(S.Array(S.String))),
    expires_at: S.optional(S.NullOr(S.Union([S.String, S.Number]))),
}) {}

export class LlmProps extends S.Class<LlmProps>('LlmProps')({
    endpoints: S.optional(S.Array(LlmEndpoint)),
    keys: S.optional(S.Array(LlmKey)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}

/**
 * The Mailbox page: the Domains. Both secrets show only their last four
 * characters, never the secret itself.
 */
export class MailDomain extends S.Class<MailDomain>('MailDomain')({
    domain: S.String,
    enabled: S.Boolean,
    worker_secret_last4: S.optional(S.NullOr(S.String)),
    cf_credential_last4: S.optional(S.NullOr(S.String)),
}) {}

export class MailProps extends S.Class<MailProps>('MailProps')({
    domains: S.optional(S.Array(MailDomain)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}

/**
 * The Proxies page: one row per Proxy. `ready` says its listener is up;
 * a Proxy that is not ready says why in `last_error`.
 */
export class ProxyCheck extends S.Class<ProxyCheck>('ProxyCheck')({
    ok: S.Boolean,
    latency_ms: S.optional(S.NullOr(S.Number)),
    error: S.optional(S.NullOr(S.String)),
}) {}

export class ProxyItem extends S.Class<ProxyItem>('ProxyItem')({
    name: S.String,
    kind: S.String,
    enabled: S.Boolean,
    ready: S.Boolean,
    address: S.optional(S.NullOr(S.String)),
    region: S.optional(S.NullOr(S.String)),
    last_error: S.optional(S.NullOr(S.String)),
    last_check: S.optional(S.NullOr(ProxyCheck)),
}) {}

export class ProxyProps extends S.Class<ProxyProps>('ProxyProps')({
    proxies: S.optional(S.Array(ProxyItem)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}

/**
 * The Relays page: one row per Relay. `allowlist` names the programs
 * allowed to use it.
 */
export class RelayItem extends S.Class<RelayItem>('RelayItem')({
    name: S.String,
    platform: S.String,
    endpoint_url: S.String,
    allowlist: S.Array(S.String),
    secret_last4: S.optional(S.NullOr(S.String)),
    enabled: S.Boolean,
}) {}

export class RelayProps extends S.Class<RelayProps>('RelayProps')({
    relays: S.optional(S.Array(RelayItem)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
}) {}
