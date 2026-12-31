//! `ti-testhost replay <timeline.json> [--speed N] [--answer allow|deny]`
//!
//! Writes the timeline's `CoreEvent`s to stdout as NDJSON. `--speed 0` (the
//! default) plays with no delays. `--speed 1` plays in real time.

use std::path::PathBuf;
use std::process::ExitCode;

use ti_testhost::scripted::{self, Answer, ReplayOptions};

const USAGE: &str = "usage: ti-testhost replay <timeline.json> [--speed N] [--answer allow|deny]";

fn parse(args: &[String]) -> Result<(PathBuf, ReplayOptions), String> {
    let mut it = args.iter();
    match it.next().map(String::as_str) {
        Some("replay") => {}
        _ => return Err(USAGE.into()),
    }
    let mut path = None;
    let mut options = ReplayOptions::default();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--speed" => {
                let value = it.next().ok_or("--speed needs a number")?;
                options.speed = value
                    .parse()
                    .map_err(|_| format!("--speed: not a number: {value}"))?;
            }
            "--answer" => {
                options.answer = match it.next().map(String::as_str) {
                    Some("allow") => Answer::Allow,
                    Some("deny") => Answer::Deny,
                    _ => return Err("--answer is allow or deny".into()),
                };
            }
            other if path.is_none() && !other.starts_with("--") => path = Some(other.into()),
            other => return Err(format!("unexpected argument {other}\n{USAGE}")),
        }
    }
    Ok((path.ok_or(USAGE)?, options))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, options) = match parse(&args) {
        Ok(parsed) => parsed,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    let result = scripted::load(&path).and_then(|timeline| {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        scripted::replay(&timeline, options, &mut out)
    });
    match result {
        Ok(n) => {
            eprintln!("replayed {n} events");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
