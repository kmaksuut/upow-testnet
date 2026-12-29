#![forbid(unsafe_code)]
//! Standalone pure-Rust CPU solo miner.
//! No embedded node, no SQLite/C dependencies, no listener, no wallet keys, no pool protocol.

mod remote;

use std::collections::HashMap;
use std::process::ExitCode;

const USAGE: &str = "upow-solo (U-PoW 1.0.3 · UPOW-TESTNET-2)\n\
Usage: upow-solo [--gateway https://HOST[,https://HOST2]] --payout-address ut21... [--work-token-file PATH] [--cpu-duty 10..85] [--once]";

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_none() {
        println!("{USAGE}");
        return Ok(());
    }
    let mut flags = HashMap::new();
    while let Some(flag) = args.next() {
        let value = match flag.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("upow-solo {}", env!("CARGO_PKG_VERSION"));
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
    let env_gw = std::env::var("UPOW_GATEWAY").ok();
    let gw = flags
        .get("--gateway")
        .map(String::as_str)
        .or(env_gw.as_deref().filter(|s| !s.trim().is_empty()))
        .or(option_env!("UPOW_GATEWAY"))
        .unwrap_or("https://193.35.154.178");
    remote::run(
        gw,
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
            eprintln!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}
