use std::io::{self, IsTerminal};
use transaction::Database;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let [open, path] = args.as_slice() else {
        return Err("usage: tinydb open DIRECTORY".into());
    };
    if open != "open" {
        return Err("usage: tinydb open DIRECTORY".into());
    }
    let db = Database::open(path)?;
    let stdin = io::stdin();
    cli::run(&db, stdin.lock(), io::stdout().lock(), stdin.is_terminal())?;
    Ok(())
}
