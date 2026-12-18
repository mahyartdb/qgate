use laravel::console::{Console, command};

use crate::console::start;
use crate::console::status::{self, Found};
use crate::host::{data_folder, process, program_folder};

/// Stop the running Host (if any), wait up to 10 seconds for its port to
/// close, and start the Host again.
#[command("restart")]
pub async fn restart(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// The port to listen on, instead of the running Host's port or `.env`.
    #[arg(long, value_name = "PORT")]
    port: Option<u16>,
    console: &mut Console,
) -> laravel::Result<u8> {
    if process::NOT_BUILT_ON {
        console.error(
            "qgateway restart is not built for this system yet. Stop `qgateway serve` and \
             run it again in its terminal instead.",
        );
        return Ok(3);
    }

    let data = match data_folder(&data_dir) {
        Ok(data) => data,
        Err(error) => {
            console.error(format!("qgateway restart: {error}"));
            return Ok(2);
        }
    };

    let mut target_port = port;
    if let Found::Host(running) = status::find(&data) {
        if target_port.is_none() {
            target_port = running
                .address
                .rsplit_once(':')
                .and_then(|(_, raw)| raw.parse::<u16>().ok());
        }
        let stopped = status::stop_host(&data, console).await?;
        if stopped != 0 {
            return Ok(stopped);
        }
    }

    let port = target_port.unwrap_or(laravel::config().server.port);
    let program = program_folder()?;

    match start::launch(&program, &data, port).await {
        Ok(launched) => {
            console.line(format!("Qgateway is running at http://{}", launched.address));
            console.line(format!("  pid:    {}", launched.pid));
            console.line(format!("  log:    {}", launched.log_path.display()));
            console.error("  stop:   qgateway stop\n  status: qgateway status");
            Ok(0)
        }
        Err((code, message)) => {
            console.error(message);
            Ok(code)
        }
    }
}
