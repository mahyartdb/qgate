//! `qgateway init` in the test harness.
//!
//! There is almost nothing to test here, and that is a fact about the
//! command, not about the tests: `init` writes beside the program and
//! starts the `migrate` child from there. In this harness the "program" is
//! the test binary, shared by every test running in parallel, so any
//! success path would write into a folder that belongs to the whole suite.
//! A fresh install is covered end to end in `init_fresh.rs`, against the
//! real binary, including both refusals.
//!
//! What the harness can hold is the one check that needs no program folder
//! at all.
use laravel::testing::prelude::*;

/// `init` with nothing must not panic and must not exit 0.
#[laravel::test]
async fn init_requires_to_be_told_where_the_data_goes(app: Application) {
    let result = app.command("init").await;

    result.assert_exit_code(2);
}
