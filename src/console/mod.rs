mod init;
mod start;
mod status;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(_schedule: &mut Schedule) {}
