//! Prints the reference of all commands for `docs/commands.md`.
#![forbid(unsafe_code)]

fn main() {
    print!("{}", kiln_command_line::command_reference());
}
