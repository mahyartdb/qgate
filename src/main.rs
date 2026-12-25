use std::process::ExitCode;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    // Every Lifecycle command touches the install beside the program, and
    // its settings are the program's: the framework reads `.env` from the
    // current directory, so move there before anything is read. The Data
    // folder sits beside the program, wherever the person stood.
    let lifecycle = std::env::args_os().nth(1).is_some_and(|word| {
        matches!(
            word.as_os_str().to_str(),
            Some(
                "init"
                    | "start"
                    | "stop"
                    | "restart"
                    | "status"
                    | "update"
                    | "reset-password"
                    | "backup"
                    | "doctor"
                    | "deps"
                    | "identity:generate"
                    | "llm:endpoints"
                    | "llm:keys"
                    | "llm:requests"
                    | "mail:domains"
                    | "mail:messages"
                    | "mail:extract"
                    | "proxy:list"
                    | "proxy:import"
                    | "proxy:check"
                    | "relay:list"
                    | "relay:terms"
                    | "relay:deploy"
            )
        )
    });
    // SAFETY: this is the first thing `main` does, so the process has
    // started no other thread that could be reading the environment.
    let entered = lifecycle.then(|| unsafe { app::enter_program_folder() });
    if let Some(Err(error)) = entered {
        eprintln!("qgateway: {error}");
        return ExitCode::from(2);
    }

    if qgateway_version_requested() {
        println!("qgateway {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    app::configure().run()
}

fn qgateway_version_requested() -> bool {
    std::env::args()
        .nth(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V")
}
