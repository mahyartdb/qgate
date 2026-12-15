//! The one Request (DESIGN.md §3): a struct plus one `run`, declared
//! once. Every surface reaches this.

/// One Request: generate a usable identity for one signup.
///
/// No input: the caller wants a fresh identity, and the names are this
/// crate's own. The Result is the Value, returned as JSON; the one
/// way this Request goes wrong is Qgateway's own fault (the name pool
/// is compiled in), which makes it an Error, not a Failure.
#[derive(Debug)]
pub struct GenerateIdentity;

impl GenerateIdentity {
    pub async fn run() -> laravel::Result<Identity> {
        let first = pick(crate::names::FIRST).to_owned();
        let last = pick(crate::names::LAST).to_owned();

        Ok(Identity::new(first, last))
    }
}

/// One name from a pool, by the same randomness the framework's
/// generators use. An empty pool is Qgateway's own fault, so it is an
/// Error and not a Failure.
fn pick(pool: &[&'static str]) -> &'static str {
    let mut byte = [0_u8; 1];
    getrandom::fill(&mut byte).expect("the operating system's randomness source is there");
    pool[usize::from(byte[0]) % pool.len()]
}

/// A Generated Identity: the Value a Program stores itself.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    pub first_name: String,
    pub last_name: String,
    pub username: String,
    pub password: String,
}

impl Identity {
    /// Make one identity from a name. The username is the names joined
    /// with a dot and a number, so two runs rarely collide on a site
    /// that keeps usernames unique; the password is the framework's own
    /// generator, whose alphabet nothing here makes easier.
    fn new(first: String, last: String) -> Self {
        let mut bytes = [0_u8; 2];
        getrandom::fill(&mut bytes).expect("the operating system's randomness source is there");
        let number = u16::from_le_bytes(bytes) % 10_000;
        Self {
            username: format!("{first}.{last}.{number}").to_lowercase(),
            first_name: first,
            last_name: last,
            password: laravel::str::password(20),
        }
    }
}
