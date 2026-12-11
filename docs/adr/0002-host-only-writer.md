# The Host is the only writer; Commands are HTTP clients

Only the running Host and `qgateway init` open the database. `qgateway start` detaches and reports the Qgateway address; `status`, `stop`, `restart` and `reset-password` are Lifecycle commands that run without a Host. Every other Command sends its Request to the Host over the Interface, so authorization, validation and the Log's one row per Request happen in one place. A Command written as an in-process call instead becomes a second database writer that races migrations and settings, and log rows that authors forget.

The cost is that a Command with the Host stopped cannot do its work. It says so and exits 2.

## Considered options

- **In-process Commands calling the same handlers.** Rejected in review: two SQLite writers, no session, no Guard, and a test seam where the command path is exercised without proving the HTTP path.
- **Commands run inside the Host only as a simulation.** Rejected: the terminal is the point of a Command.
