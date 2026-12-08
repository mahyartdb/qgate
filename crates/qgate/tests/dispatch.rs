//! The binary's own dispatch: the first word selects the Front, and a word
//! that selects nothing is a Usage error on stderr, before any Front runs.

use std::process::Command;

/// Runs the binary this test was built beside, with `words` after its name,
/// and returns what it wrote to stderr and how it exited.
///
/// The ban on `Command::new` exists so nothing in Qgate runs a program named
/// by configuration; this one is the build's own `qgate`.
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs the build's own binary, not a program named by configuration"
)]
fn qgate(words: &[&str]) -> (String, Option<i32>) {
    match Command::new(env!("CARGO_BIN_EXE_qgate"))
        .args(words)
        .output()
    {
        Ok(output) => (
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code(),
        ),
        Err(error) => panic!("cannot run the qgate binary: {error}"),
    }
}

#[test]
fn the_first_word_selects_the_front() {
    for (words, expected) in [
        (&["nonsense"][..], "`nonsense` is not a command"),
        (&["gui"][..], "the window is not built yet"),
        (&["mcp"][..], "`mcp` is not built yet"),
        (
            &["serve", "--port", "abc"][..],
            "qgate serve --port needs a port number",
        ),
        (
            &["serve", "--stop"][..],
            "`qgate serve --stop` is not built yet",
        ),
        (
            &["serve", "--other"][..],
            "qgate serve does not take `--other`",
        ),
    ] {
        let (stderr, code) = qgate(words);
        assert!(stderr.contains(expected), "{words:?} said: {stderr}");
        assert_eq!(code, Some(2), "{words:?} exited with {code:?}: {stderr}");
    }
}
