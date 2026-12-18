mod backup;
mod deps;
mod doctor;
mod identity_generate;
mod init;
mod llm_cmds;
mod mail_cmds;
mod proxy_cmds;
mod relay_cmds;
mod reset_password;
mod restart;
mod start;
mod status;
mod update;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(_schedule: &mut Schedule) {}
