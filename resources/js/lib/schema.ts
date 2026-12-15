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

export class SettingsProps extends S.Class<SettingsProps>('SettingsProps')({
    settings: S.optional(S.Array(Setting)),
    errors: S.optional(S.Record(S.String, S.String)),
    status: S.optional(S.NullOr(S.String)),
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
}) {}
