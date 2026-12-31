//! `ti-mcp-files`: the built-in `ti-files` MCP server (spec 6.12), started by
//! Goose with `--root <project root>`, and, with `--sandbox-probe`, the macOS
//! launch self-test probe (spec 6.11).

mod probe;
mod server;
mod tools;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--sandbox-probe") => match probe::Options::parse(&args[1..]) {
            Ok(options) => {
                let report = probe::run(&options);
                println!("{}", serde_json::to_string(&report).unwrap_or_default());
                std::process::exit(0);
            }
            Err(message) => {
                eprintln!("ti-mcp-files: {message}");
                std::process::exit(2);
            }
        },
        Some("--root") if args.len() == 2 => {
            let root = match ti_pathguard::ProjectRoot::open(std::path::Path::new(&args[1])) {
                Ok(root) => root,
                Err(err) => {
                    eprintln!("ti-mcp-files: cannot open the project root: {err}");
                    std::process::exit(2);
                }
            };
            if let Err(err) = server::serve(&root) {
                eprintln!("ti-mcp-files: {err}");
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("usage: ti-mcp-files --root <project folder> | --sandbox-probe ...");
            std::process::exit(2);
        }
    }
}
