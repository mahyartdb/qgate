import { Schema as S } from 'effect';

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
