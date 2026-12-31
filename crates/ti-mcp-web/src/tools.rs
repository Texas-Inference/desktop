//! MCP tools exposed by `ti-mcp-web`: `ti-web__fetch_url` and `ti-web__search`.

use serde_json::{Value, json};
use url::Url;

use crate::html::{
    MAX_TEXT_OUTPUT_BYTES, SearchResult, html_to_readable_text, normalize_whitespace_and_cap,
    parse_ddg_lite_results, wrap_untrusted_web_content,
};
use crate::ssrf::{FetchError, check_no_secret_exfiltration, fetch_https};

pub const TOOL_FETCH_URL: &str = "ti-web__fetch_url";
pub const TOOL_SEARCH: &str = "ti-web__search";
const DEFAULT_MAX_RESULTS: usize = 5;
const MAX_SEARCH_RESULTS: usize = 8;
const MAX_QUERY_BYTES: usize = 512;

#[derive(Debug)]
pub enum ToolError {
    UnknownTool,
    InvalidArgs(String),
    Fetch(FetchError),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownTool => write!(f, "unknown tool"),
            Self::InvalidArgs(msg) => write!(f, "{msg}"),
            Self::Fetch(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ToolError {}

/// Tool schemas returned by MCP `tools/list`.
pub fn list() -> Value {
    json!([
        {
            "name": TOOL_FETCH_URL,
            "description": "Fetch an https:// web page locally with strict SSRF protection, returning sanitized readable text wrapped in untrusted content boundaries.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "Public https:// URL to fetch."
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }
        },
        {
            "name": TOOL_SEARCH,
            "description": "Search the public web locally via DuckDuckGo Lite (or Brave Search API if BRAVE_SEARCH_API_KEY is configured), returning structured { title, url, snippet } results.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query string."
                    },
                    "maxResults": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 8,
                        "description": "Number of results to return (default 5, max 8)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        }
    ])
}

/// Executes one MCP tool call.
pub async fn call(name: &str, args: &Value) -> Result<String, ToolError> {
    match name {
        TOOL_FETCH_URL => {
            let url = args
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolError::InvalidArgs("missing required string 'url'".into()))?;
            let fetched = fetch_https(url, &[]).await.map_err(ToolError::Fetch)?;
            let raw_text = String::from_utf8_lossy(&fetched.body);
            let media = fetched
                .content_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let clean = if media == "text/html" || media == "application/xhtml+xml" {
                html_to_readable_text(&raw_text)
            } else {
                normalize_whitespace_and_cap(&raw_text, MAX_TEXT_OUTPUT_BYTES)
            };
            Ok(wrap_untrusted_web_content(&fetched.final_url, &clean))
        }
        TOOL_SEARCH => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolError::InvalidArgs("missing required string 'query'".into()))?;
            if query.len() > MAX_QUERY_BYTES {
                return Err(ToolError::InvalidArgs(format!(
                    "query exceeds maximum length ({MAX_QUERY_BYTES} bytes)"
                )));
            }
            check_no_secret_exfiltration(query).map_err(ToolError::Fetch)?;
            let max_results = args
                .get("maxResults")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, MAX_SEARCH_RESULTS))
                .unwrap_or(DEFAULT_MAX_RESULTS);

            let (source, results) = if let Ok(brave_key) = std::env::var("BRAVE_SEARCH_API_KEY")
                && !brave_key.trim().is_empty()
            {
                let res = search_brave(query, max_results, brave_key.trim()).await?;
                ("https://api.search.brave.com/res/v1/web/search", res)
            } else {
                let res = search_ddg_lite(query, max_results).await?;
                ("https://lite.duckduckgo.com/lite/", res)
            };

            let encoded = serde_json::to_string_pretty(&json!({ "results": results }))
                .unwrap_or_else(|_| r#"{"results":[]}"#.into());
            Ok(wrap_untrusted_web_content(source, &encoded))
        }
        _ => Err(ToolError::UnknownTool),
    }
}

async fn search_ddg_lite(query: &str, max_results: usize) -> Result<Vec<SearchResult>, ToolError> {
    let mut url = Url::parse("https://lite.duckduckgo.com/lite/")
        .map_err(|e| ToolError::InvalidArgs(e.to_string()))?;
    url.query_pairs_mut().append_pair("q", query);
    let fetched = fetch_https(url.as_str(), &[])
        .await
        .map_err(ToolError::Fetch)?;
    let html = String::from_utf8_lossy(&fetched.body);
    Ok(parse_ddg_lite_results(&html, max_results))
}

async fn search_brave(
    query: &str,
    max_results: usize,
    api_key: &str,
) -> Result<Vec<SearchResult>, ToolError> {
    let mut url = Url::parse("https://api.search.brave.com/res/v1/web/search")
        .map_err(|e| ToolError::InvalidArgs(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("count", &max_results.to_string());
    let headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        ("X-Subscription-Token".to_string(), api_key.to_string()),
    ];
    let fetched = fetch_https(url.as_str(), &headers)
        .await
        .map_err(ToolError::Fetch)?;
    let parsed: Value = serde_json::from_slice(&fetched.body)
        .map_err(|e| ToolError::InvalidArgs(format!("invalid brave response json: {e}")))?;
    let mut out = Vec::new();
    if let Some(items) = parsed
        .get("web")
        .and_then(|w| w.get("results"))
        .and_then(Value::as_array)
    {
        for item in items.iter().take(max_results) {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(html_to_readable_text)
                .unwrap_or_default();
            let result_url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let snippet = item
                .get("description")
                .and_then(Value::as_str)
                .map(html_to_readable_text)
                .unwrap_or_default();
            if !title.is_empty()
                && (result_url.starts_with("https://") || result_url.starts_with("http://"))
            {
                out.push(SearchResult {
                    title,
                    url: result_url,
                    snippet,
                });
            }
        }
    }
    Ok(out)
}
