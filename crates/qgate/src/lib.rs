//! The library half of the binary: argument dispatch, so a test can drive it.
//! The window, when it is written, is the one part of Qgate that links Rune,
//! and it lives here.

use std::ffi::OsString;
use std::process::ExitCode;

use qgate_core::Registry;
use qgate_fronts::serve::{self, Options};

/// Runs Qgate with the words that followed its name.
pub fn run(words: impl IntoIterator<Item = OsString>) -> ExitCode {
    let words: Vec<OsString> = words.into_iter().collect();
    match words.first().and_then(|word| word.to_str()) {
        None | Some("gui") => not_built("the window", "gui"),
        Some("serve") => serve(&words[1..]),
        Some(word @ ("mcp" | "list" | "help")) => not_built(&format!("`{word}`"), word),
        Some(word) => {
            eprintln!("qgate: `{word}` is not a command; the commands are: gui, serve");
            ExitCode::from(2)
        }
    }
}

fn serve(words: &[OsString]) -> ExitCode {
    let mut port = serve::DEFAULT_PORT;
    let mut pairs = words.iter();
    while let Some(word) = pairs.next() {
        match word.to_str() {
            Some("--port") => {
                let value = pairs
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(|value| value.parse().ok());
                port = match value {
                    Some(port) => port,
                    None => {
                        eprintln!("qgate serve --port needs a port number from 0 to 65535");
                        return ExitCode::from(2);
                    }
                };
            }
            Some("--stop") => {
                eprintln!("qgate serve: `qgate serve --stop` is not built yet");
                return ExitCode::from(2);
            }
            other => {
                eprintln!("qgate serve does not take `{}`", other.unwrap_or_default());
                return ExitCode::from(2);
            }
        }
    }

    let registry = match Registry::new(qgate_tools::tools(), qgate_tools::services()) {
        Ok(registry) => registry,
        Err(error) => {
            eprintln!("qgate serve: the build's own list is refused: {error}");
            return ExitCode::from(3);
        }
    };
    let options = match Options::from_environment() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    serve::run(registry, options.with_port(port))
}

fn not_built(thing: &str, word: &str) -> ExitCode {
    eprintln!("qgate {word}: {thing} is not built yet");
    ExitCode::from(2)
}
