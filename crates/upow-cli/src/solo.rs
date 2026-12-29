//! Standalone CPU worker. No node, listener, wallet keys or pool protocol.
mod remote;
use std::process::ExitCode;

const USAGE: &str = "upow-solo [--gateway https://HOST] --payout-address utn1... [--work-token-file PATH] [--cpu-duty 10..85] [--once]";

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_none() {
        println!("{USAGE}");
        return Ok(());
    }
    let mut flags = std::collections::HashMap::new();
    while let Some(flag) = args.next() {
        let value = match flag.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--once" => String::new(),
            "--gateway" | "--payout-address" | "--work-token-file" | "--cpu-duty" => {
                args.next().filter(|s| !s.starts_with("--")).ok_or(USAGE)?
            }
            _ => return Err(USAGE.into()),
        };
        if flags.insert(flag, value).is_some() {
            return Err("duplicate option".into());
        }
    }
    remote::run(
        flags.get("--gateway").map(String::as_str).or(option_env!("UPOW_GATEWAY")).ok_or(USAGE)?,
        flags.get("--payout-address").ok_or(USAGE)?,
        flags.get("--work-token-file").map(String::as_str).unwrap_or(""),
        flags.get("--cpu-duty").map(String::as_str).unwrap_or("50"),
        flags.contains_key("--once"),
    )
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
