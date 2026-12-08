use std::process::ExitCode;

fn main() -> ExitCode {
    qgate::run(std::env::args_os().skip(1))
}
