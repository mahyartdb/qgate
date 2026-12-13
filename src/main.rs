use std::process::ExitCode;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    // `qgateway start` may be run from any folder, but its settings are the
    // program's: the framework reads `.env` from the current directory, so
    // move there before anything is read. The Host is started from the same
    // folder, for the same reason. No other command moves: `init` takes a
    // path the person typed relative to where they stand.
    let is_start = std::env::args_os().nth(1).is_some_and(|word| word == "start");
    // SAFETY: this is the first thing `main` does, so the process has
    // started no other thread that could be reading the environment.
    let entered = is_start.then(|| unsafe { app::enter_program_folder() });
    if let Some(Err(error)) = entered {
        eprintln!("qgateway start: {error}");
        return ExitCode::from(2);
    }

    app::configure().run()
}
