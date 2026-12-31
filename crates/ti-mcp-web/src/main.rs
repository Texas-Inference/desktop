//! `ti-mcp-web`: local SSRF-hardened web search and fetch MCP server.

mod html;
mod server;
mod ssrf;
mod tools;

#[tokio::main]
async fn main() {
    if let Err(err) = server::serve().await {
        eprintln!("ti-mcp-web: {err}");
        std::process::exit(1);
    }
}
