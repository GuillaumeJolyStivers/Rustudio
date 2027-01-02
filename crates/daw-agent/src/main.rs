use std::process::ExitCode;

fn main() -> ExitCode {
    if daw_agent::command_line(std::env::args().skip(1).collect()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
