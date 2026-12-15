mod backup;
mod identity_generate;
mod init;
mod reset_password;
mod start;
mod status;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(_schedule: &mut Schedule) {}
