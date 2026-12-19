//! Keyless web search through Parallel's public MCP server.
//!
//! Only the `parallel` Web Search provider reaches this module, so nothing is
//! sent to Parallel unless the user selects it in Settings.

use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{HeaderMap, ACCEPT, CONTENT_TYPE, RETRY_AFTER, USER_AGENT};
use serde_json::{json, Value};

pub const PARALLEL_MCP_URL: &str = "https://mcp.parallel.ai/mcp";
pub const PARALLEL_USER_AGENT: &str = concat!("llm-wiki/", env!("CARGO_PKG_VERSION"));

const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const SESSION_HEADER: &str = "mcp-session-id";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SNIPPET_CHARS: usize = 2_000;
const MAX_OBJECTIVE_CHARS: usize = 1_000;
const MAX_QUERY_WORDS: usize = 6;
const MIN_QUERY_WORDS: usize = 3;
const MAX_QUERIES: usize = 3;
// Retry a rate-limited call once only when the server asks for a short wait;
// longer waits surface to the user instead of stalling Deep Research.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5);
const DELETE_TIMEOUT: Duration = Duration::from_secs(5);

const NEUTRAL_FILLER: [&str; 2] = ["overview", "information"];
const STOPWORDS: &[&str] = &[
    "a", "about", "an", "and", "are", "as", "at", "be", "between", "by", "can", "could", "did",
    "do", "does", "explain", "find", "for", "from", "give", "how", "i", "in", "into", "is", "it",
    "its", "me", "my", "of", "on", "or", "our", "please", "should", "show", "tell", "than",
    "that", "the", "their", "there", "these", "this", "those", "to", "was", "we", "were", "what",
    "when", "where", "which", "who", "why", "will", "with", "would", "you", "your",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParallelSearchItem {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParallelSearchRequest {
    pub objective: String,
    pub search_queries: Vec<String>,
    pub sites: Vec<String>,
}

/// Turn a free-form web.search query into Parallel's `objective` plus 1-3
/// short keyword queries. `site:` filters are kept as bare domains and are
/// also enforced locally on the results.
pub fn build_request(query: &str) -> Result<ParallelSearchRequest, String> {
    let mut sites: Vec<String> = Vec::new();
    let mut objective_parts: Vec<&str> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    for raw in query.split_whitespace() {
        if let Some(rest) = strip_prefix_ignore_case(raw, "site:") {
            if let Some(domain) = bare_domain(rest) {
                if !sites.contains(&domain) {
                    sites.push(domain);
                }
            }
            continue;
        }
        objective_parts.push(raw);
        let word = raw.trim_matches(is_edge_punctuation);
        if word.starts_with('-') || word.contains(':') {
            continue;
        }
        if word.chars().any(char::is_alphanumeric) {
            words.push(word.to_string());
        }
    }
    if words.is_empty() && sites.is_empty() {
        return Err("Parallel Search needs a query with letters or numbers.".to_string());
    }

    let text = objective_parts.join(" ");
    let mut objective = if words.is_empty() {
        format!("Find pages from {}.", sites.join(" or "))
    } else if words.len() < MIN_QUERY_WORDS {
        format!("Find general information about {}.", text.trim())
    } else {
        text.trim().to_string()
    };
    if !words.is_empty() && !sites.is_empty() {
        objective.push_str(&format!(" Only use results from {}.", sites.join(" or ")));
    }
    let objective = truncate_chars(&objective, MAX_OBJECTIVE_CHARS);

    let keywords = select_keywords(&words);
    let per_query = MAX_QUERY_WORDS - usize::from(!sites.is_empty());
    let bodies = keyword_groups(&keywords, per_query);
    let mut search_queries: Vec<String> = Vec::new();
    if sites.len() > 1 {
        let body = bodies.first().cloned().unwrap_or_default();
        for site in sites.iter().take(MAX_QUERIES) {
            push_query(&mut search_queries, Some(site), &body);
        }
    } else {
        for body in &bodies {
            push_query(&mut search_queries, sites.first(), body);
        }
    }
    Ok(ParallelSearchRequest {
        objective,
        search_queries,
        sites,
    })
}

fn push_query(queries: &mut Vec<String>, site: Option<&String>, body: &[String]) {
    let mut parts: Vec<String> = Vec::new();
    if let Some(site) = site {
        parts.push(format!("site:{site}"));
    }
    parts.extend(body.iter().cloned());
    let has_non_ascii = body.iter().any(|w| !w.is_ascii());
    for filler in NEUTRAL_FILLER {
        if parts.len() >= MIN_QUERY_WORDS || has_non_ascii {
            break;
        }
        if !parts.iter().any(|p| p.eq_ignore_ascii_case(filler)) {
            parts.push(filler.to_string());
        }
    }
    let query = parts.join(" ");
    if !queries.iter().any(|q| q.eq_ignore_ascii_case(&query)) {
        queries.push(query);
    }
}

fn select_keywords(words: &[String]) -> Vec<String> {
    let long = words.len() > MAX_QUERY_WORDS;
    let mut out: Vec<String> = Vec::new();
    for word in words {
        let lower = word.to_lowercase();
        if long && STOPWORDS.contains(&lower.as_str()) {
            continue;
        }
        if !out.iter().any(|w| w.to_lowercase() == lower) {
            out.push(word.clone());
        }
    }
    if out.is_empty() {
        words.to_vec()
    } else {
        out
    }
}

fn keyword_groups(keywords: &[String], per_query: usize) -> Vec<Vec<String>> {
    if keywords.len() <= per_query {
        return vec![keywords.to_vec()];
    }
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut start = 0;
    while start < keywords.len() && groups.len() < MAX_QUERIES {
        let end = (start + per_query).min(keywords.len());
        let group = if end - start < MIN_QUERY_WORDS {
            keywords[keywords.len().saturating_sub(per_query)..].to_vec()
        } else {
            keywords[start..end].to_vec()
        };
        if !groups.contains(&group) {
            groups.push(group);
        }
        start = end;
    }
    groups
}

fn is_edge_punctuation(c: char) -> bool {
    matches!(
        c,
        '?' | '!' | ',' | '.' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\''
            | '\u{201c}' | '\u{201d}' | '\u{2018}' | '\u{2019}' | '\u{3002}' | '\u{ff0c}'
            | '\u{ff1f}' | '\u{ff01}' | '\u{00bf}' | '\u{00a1}'
    )
}

fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &value[prefix.len()..])
}

fn bare_domain(value: &str) -> Option<String> {
    let value = value.trim_matches(is_edge_punctuation);
    let value = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .unwrap_or(value);
    let host = value
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let valid = host.contains('.')
        && !host.starts_with('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    valid.then_some(host)
}

fn host_matches_site(url: &str, sites: &[String]) -> bool {
    let Some(host) = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
    else {
        return false;
    };
    sites.iter().any(|site| {
        let site = site.strip_prefix("www.").unwrap_or(site);
        host == site || host.ends_with(&format!(".{site}"))
    })
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        value.chars().take(max).collect()
    }
}

/// Run one Parallel `web_search` call against `endpoint`.
pub async fn search(
    endpoint: &str,
    query: &str,
    deadline: Duration,
) -> Result<Vec<ParallelSearchItem>, String> {
    let request = build_request(query)?;
    let client = crate::proxy::configure_http_client(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(deadline)
        .build()
        .map_err(|err| format!("Failed to build Parallel Search client: {err}"))?;
    let mut session = McpSession {
        client,
        endpoint: endpoint.to_string(),
        session_id: None,
        protocol_version: None,
    };
    let outcome = match tokio::time::timeout(deadline, session.run(&request)).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "Parallel Search timed out after {} seconds.",
            deadline.as_secs()
        )),
    };
    session.close().await;
    let items = outcome?;
    if request.sites.is_empty() {
        Ok(items)
    } else {
        Ok(items
            .into_iter()
            .filter(|item| host_matches_site(&item.url, &request.sites))
            .collect())
    }
}

enum CallError {
    RateLimited(Option<Duration>),
    Failed(String),
}

impl CallError {
    fn into_message(self) -> String {
        match self {
            CallError::RateLimited(Some(wait)) => format!(
                "Parallel Search is rate-limited (HTTP 429). Try again in {} seconds or choose another Web Search provider.",
                wait.as_secs().max(1)
            ),
            CallError::RateLimited(None) => "Parallel Search is rate-limited (HTTP 429). Try again later or choose another Web Search provider.".to_string(),
            CallError::Failed(message) => message,
        }
    }
}

struct McpSession {
    client: reqwest::Client,
    endpoint: String,
    session_id: Option<String>,
    protocol_version: Option<String>,
}

impl McpSession {
    async fn run(&mut self, request: &ParallelSearchRequest) -> Result<Vec<ParallelSearchItem>, String> {
        let init = self
            .call(
                1,
                "initialize",
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "llm-wiki", "version": env!("CARGO_PKG_VERSION") }
                }),
            )
            .await
            .map_err(CallError::into_message)?;
        self.protocol_version = Some(
            init.get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION)
                .to_string(),
        );
        self.notify("notifications/initialized")
            .await
            .map_err(CallError::into_message)?;
        let params = json!({
            "name": "web_search",
            "arguments": {
                "objective": request.objective,
                "search_queries": request.search_queries,
            }
        });
        let result = match self.call(2, "tools/call", params.clone()).await {
            Err(CallError::RateLimited(Some(wait))) if wait <= MAX_RETRY_AFTER => {
                tokio::time::sleep(wait).await;
                self.call(3, "tools/call", params).await
            }
            other => other,
        }
        .map_err(CallError::into_message)?;
        parse_tool_result(&result)
    }

    fn request(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        let mut builder = self
            .client
            .request(method, &self.endpoint)
            .header(USER_AGENT, PARALLEL_USER_AGENT);
        if let Some(id) = &self.session_id {
            builder = builder.header(SESSION_HEADER, id);
        }
        if let Some(version) = &self.protocol_version {
            builder = builder.header(PROTOCOL_HEADER, version);
        }
        builder
    }

    async fn post(&mut self, body: Value) -> Result<reqwest::Response, CallError> {
        let response = self
            .request(reqwest::Method::POST)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .json(&body)
            .send()
            .await
            .map_err(|err| CallError::Failed(format!("Network error reaching Parallel Search: {err}")))?;
        if self.session_id.is_none() {
            if let Some(id) = response
                .headers()
                .get(SESSION_HEADER)
                .and_then(|value| value.to_str().ok())
                .filter(|value| !value.is_empty())
            {
                self.session_id = Some(id.to_string());
            }
        }
        let status = response.status();
        if status.as_u16() == 429 {
            return Err(CallError::RateLimited(retry_after(response.headers())));
        }
        if status.is_redirection() {
            return Err(CallError::Failed(format!(
                "Parallel Search returned an unexpected redirect ({status}); it was not followed."
            )));
        }
        if !status.is_success() {
            let text = read_capped(response, 2_048).await.unwrap_or_default();
            return Err(CallError::Failed(format!(
                "Parallel Search failed ({status}): {}",
                truncate_chars(String::from_utf8_lossy(&text).trim(), 300)
            )));
        }
        Ok(response)
    }

    async fn notify(&mut self, method: &str) -> Result<(), CallError> {
        let response = self
            .post(json!({ "jsonrpc": "2.0", "method": method }))
            .await?;
        drop(response);
        Ok(())
    }

    async fn call(&mut self, id: u64, method: &str, params: Value) -> Result<Value, CallError> {
        let response = self
            .post(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        let is_sse = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.to_ascii_lowercase().starts_with("text/event-stream"));
        let message = if is_sse {
            read_sse_message(response, id).await?
        } else {
            read_json_message(response, id).await?
        };
        if let Some(error) = message.get("error") {
            let text = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(CallError::Failed(format!("Parallel Search error: {text}")));
        }
        message
            .get("result")
            .cloned()
            .ok_or_else(|| CallError::Failed("Parallel Search returned a response without a result.".to_string()))
    }

    async fn close(&mut self) {
        if let Some(id) = self.session_id.take() {
            let request = self.delete_request(&id);
            let _ = tokio::time::timeout(DELETE_TIMEOUT, request.send()).await;
        }
    }

    fn delete_request(&self, id: &str) -> reqwest::RequestBuilder {
        let mut builder = self
            .client
            .delete(&self.endpoint)
            .header(USER_AGENT, PARALLEL_USER_AGENT)
            .header(SESSION_HEADER, id);
        if let Some(version) = &self.protocol_version {
            builder = builder.header(PROTOCOL_HEADER, version);
        }
        builder
    }
}

impl Drop for McpSession {
    // A cancelled Agent turn drops the search future before `close` runs;
    // release the server session in the background in that case.
    fn drop(&mut self) {
        let Some(id) = self.session_id.take() else {
            return;
        };
        let request = self.delete_request(&id);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = tokio::time::timeout(DELETE_TIMEOUT, request.send()).await;
            });
        }
    }
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

async fn read_capped(response: reqwest::Response, max: usize) -> Result<Vec<u8>, CallError> {
    let mut stream = response.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|err| CallError::Failed(format!("Failed to read Parallel Search response: {err}")))?;
        let room = max.saturating_sub(out.len());
        out.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if out.len() >= max {
            break;
        }
    }
    Ok(out)
}

async fn read_json_message(response: reqwest::Response, id: u64) -> Result<Value, CallError> {
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|err| CallError::Failed(format!("Failed to read Parallel Search response: {err}")))?;
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&body)
        .map_err(|_| CallError::Failed("Parallel Search returned invalid JSON.".to_string()))?;
    find_response(value, id)
        .ok_or_else(|| CallError::Failed("Parallel Search returned no matching response.".to_string()))
}

async fn read_sse_message(response: reqwest::Response, id: u64) -> Result<Value, CallError> {
    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    let mut scanned = 0usize;
    let mut total = 0usize;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|err| CallError::Failed(format!("Failed to read Parallel Search response: {err}")))?;
        total += chunk.len();
        if total > MAX_RESPONSE_BYTES {
            return Err(too_large());
        }
        buffer.extend_from_slice(&chunk);
        while let Some((end, separator)) = event_boundary(&buffer, scanned) {
            let event: Vec<u8> = buffer.drain(..end + separator).collect();
            scanned = 0;
            if let Some(message) = parse_sse_event(&event[..end], id)? {
                return Ok(message);
            }
        }
        // A separator can straddle two chunks, so rescan the last few bytes.
        scanned = buffer.len().saturating_sub(3);
    }
    if let Some(message) = parse_sse_event(&buffer, id)? {
        return Ok(message);
    }
    Err(CallError::Failed(
        "Parallel Search closed the stream before answering.".to_string(),
    ))
}

fn too_large() -> CallError {
    CallError::Failed(format!(
        "Parallel Search response exceeded {} bytes.",
        MAX_RESPONSE_BYTES
    ))
}

fn event_boundary(buffer: &[u8], from: usize) -> Option<(usize, usize)> {
    (from..buffer.len()).find_map(|i| {
        if buffer[i..].starts_with(b"\r\n\r\n") {
            Some((i, 4))
        } else if buffer[i..].starts_with(b"\n\n") {
            Some((i, 2))
        } else {
            None
        }
    })
}

fn parse_sse_event(event: &[u8], id: u64) -> Result<Option<Value>, CallError> {
    let text = String::from_utf8_lossy(event);
    let data: Vec<&str> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect();
    if data.is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&data.join("\n")).map_err(|_| {
        CallError::Failed("Parallel Search sent a malformed stream event.".to_string())
    })?;
    Ok(find_response(value, id))
}

fn find_response(value: Value, id: u64) -> Option<Value> {
    let matches = |message: &Value| {
        message.get("id").and_then(Value::as_u64) == Some(id)
            && message.get("method").is_none()
            && (message.get("result").is_some() || message.get("error").is_some())
    };
    match value {
        Value::Array(items) => items.into_iter().find(|item| matches(item)),
        other if matches(&other) => Some(other),
        _ => None,
    }
}

fn parse_tool_result(result: &Value) -> Result<Vec<ParallelSearchItem>, String> {
    let text_content = result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>();
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let message = text_content.join(" ");
        return Err(format!(
            "Parallel Search failed: {}",
            truncate_chars(message.trim(), 300)
        ));
    }
    let payload = result
        .get("structuredContent")
        .filter(|value| value.get("results").is_some())
        .cloned()
        .or_else(|| {
            text_content
                .iter()
                .filter_map(|text| serde_json::from_str::<Value>(text).ok())
                .find(|value| value.get("results").is_some())
        })
        .ok_or_else(|| "Parallel Search returned an unexpected tool result.".to_string())?;
    Ok(payload
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let url = item.get("url").and_then(Value::as_str)?.trim().to_string();
            if url.is_empty() {
                return None;
            }
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or(&url)
                .to_string();
            let excerpts = item
                .get("excerpts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            Some(ParallelSearchItem {
                title,
                url,
                snippet: truncate_chars(&excerpts, MAX_SNIPPET_CHARS),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    #[derive(Debug, Clone)]
    struct Captured {
        method: String,
        headers: Vec<(String, String)>,
        body: Value,
    }

    impl Captured {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
        fn rpc_method(&self) -> String {
            match self.body.get("method").and_then(Value::as_str) {
                Some(method) => method.to_string(),
                None => self.method.clone(),
            }
        }
    }

    struct Reply {
        status: u16,
        headers: Vec<(&'static str, String)>,
        chunks: Vec<Vec<u8>>,
        hold_open: Duration,
    }

    fn reply(status: u16, content_type: &str, body: &str) -> Reply {
        Reply {
            status,
            headers: vec![("Content-Type", content_type.to_string())],
            chunks: vec![body.as_bytes().to_vec()],
            hold_open: Duration::ZERO,
        }
    }

    fn sse(body: &Value) -> String {
        format!("event: message\ndata: {body}\n\n")
    }

    type Handler = Arc<dyn Fn(&Captured, usize) -> Reply + Send + Sync>;

    struct Receiver {
        url: String,
        captured: Arc<Mutex<Vec<Captured>>>,
    }

    impl Receiver {
        fn start(handler: Handler) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let captured = Arc::new(Mutex::new(Vec::new()));
            let store = captured.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    let handler = handler.clone();
                    let store = store.clone();
                    std::thread::spawn(move || serve(stream, handler, store));
                }
            });
            Self { url, captured }
        }

        fn requests(&self) -> Vec<Captured> {
            self.captured.lock().unwrap().clone()
        }

        fn methods(&self) -> Vec<String> {
            self.requests().iter().map(Captured::rpc_method).collect()
        }
    }

    fn serve(mut stream: TcpStream, handler: Handler, store: Arc<Mutex<Vec<Captured>>>) {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let header_end = loop {
            let Ok(n) = stream.read(&mut buf) else { return };
            if n == 0 {
                return;
            }
            raw.extend_from_slice(&buf[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
        };
        let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let method = lines.next().unwrap_or("").split(' ').next().unwrap_or("").to_string();
        let headers: Vec<(String, String)> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        let length = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = raw[header_end + 4..].to_vec();
        while body.len() < length {
            let Ok(n) = stream.read(&mut buf) else { return };
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
        }
        let captured = Captured {
            method,
            headers,
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        };
        let index = {
            let mut guard = store.lock().unwrap();
            guard.push(captured.clone());
            guard.len() - 1
        };
        let reply = handler(&captured, index);
        let mut head = format!("HTTP/1.1 {} Test\r\nConnection: close\r\n", reply.status);
        for (key, value) in &reply.headers {
            head.push_str(&format!("{key}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        for chunk in &reply.chunks {
            let _ = stream.write_all(chunk);
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(reply.hold_open);
    }

    fn tool_result() -> Value {
        json!({
            "content": [{ "type": "text", "text": json!({
                "search_id": "search_1",
                "session_id": "session_1",
                "results": [
                    { "url": "https://example.com/a", "title": "Example A", "excerpts": ["First excerpt", "Second"] },
                    { "url": "https://other.org/b", "title": null, "excerpts": [] },
                    { "url": "", "title": "Dropped", "excerpts": ["x"] }
                ]
            }).to_string() }],
            "isError": false
        })
    }

    fn mcp_handler(tools_call: Arc<dyn Fn(usize) -> Reply + Send + Sync>) -> Handler {
        Arc::new(move |req, index| match req.rpc_method().as_str() {
            "initialize" => {
                let mut r = reply(
                    200,
                    "text/event-stream",
                    &sse(&json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": "2025-06-18", "capabilities": {} } })),
                );
                r.headers.push(("Mcp-Session-Id", "test-session".to_string()));
                r
            }
            "notifications/initialized" => reply(202, "text/plain", ""),
            "tools/call" => tools_call(index),
            "DELETE" => reply(200, "text/plain", ""),
            _ => reply(400, "text/plain", "unexpected"),
        })
    }

    fn assert_identity(receiver: &Receiver) {
        let requests = receiver.requests();
        assert!(!requests.is_empty());
        for req in &requests {
            assert_eq!(req.header("user-agent"), Some(PARALLEL_USER_AGENT));
            assert!(req.header("authorization").is_none());
            assert!(req.header("x-api-key").is_none());
        }
    }

    const DEADLINE: Duration = Duration::from_secs(10);

    #[test]
    fn user_agent_names_the_project_and_release() {
        assert_eq!(
            PARALLEL_USER_AGENT,
            format!("llm-wiki/{}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn builds_neutral_queries_for_short_inputs() {
        let one = build_request("rust").unwrap();
        assert_eq!(one.search_queries, vec!["rust overview information"]);
        assert_eq!(one.objective, "Find general information about rust.");

        let two = build_request("rust ownership").unwrap();
        assert_eq!(two.search_queries, vec!["rust ownership overview"]);
        assert_eq!(two.objective, "Find general information about rust ownership.");
        for request in [&one, &two] {
            let text = format!("{} {}", request.objective, request.search_queries.join(" "));
            for invented in ["news", "latest", "2026", "today", "recent"] {
                assert!(!text.to_lowercase().contains(invented), "{text}");
            }
        }
    }

    #[test]
    fn keeps_bare_site_filters_and_strips_paths() {
        let site_only = build_request("site:docs.rs").unwrap();
        assert_eq!(site_only.sites, vec!["docs.rs"]);
        assert_eq!(site_only.search_queries, vec!["site:docs.rs overview information"]);
        assert_eq!(site_only.objective, "Find pages from docs.rs.");

        let long = build_request(
            "site:https://Example.com/docs/page how do I configure the rust borrow checker lifetimes in async functions safely",
        )
        .unwrap();
        assert_eq!(long.sites, vec!["example.com"]);
        assert_eq!(
            long.search_queries,
            vec![
                "site:example.com configure rust borrow checker lifetimes",
                "site:example.com async functions safely",
            ]
        );
        assert!(long.objective.ends_with("Only use results from example.com."));
        for query in &long.search_queries {
            let words = query.split_whitespace().count();
            assert!((3..=6).contains(&words), "{query}");
            assert!(!query.contains('/'));
        }
    }

    #[test]
    fn keeps_full_questions_as_the_objective() {
        let request = build_request("What is the capital city of Australia?").unwrap();
        assert_eq!(request.objective, "What is the capital city of Australia?");
        assert_eq!(request.search_queries, vec!["capital city Australia"]);
        assert!(request.sites.is_empty());
    }

    #[test]
    fn keeps_non_latin_queries_without_english_filler() {
        let request = build_request("阿里巴巴 ESG 报告").unwrap();
        assert_eq!(request.search_queries, vec!["阿里巴巴 ESG 报告"]);
    }

    #[test]
    fn rejects_blank_and_punctuation_only_queries() {
        for query in ["", "   ", "?!", "\"\" ...", "site:notadomain"] {
            assert!(build_request(query).is_err(), "{query:?}");
        }
    }

    #[test]
    fn enforces_site_filters_locally() {
        let sites = vec!["example.com".to_string()];
        assert!(host_matches_site("https://example.com/a", &sites));
        assert!(host_matches_site("https://docs.example.com/a", &sites));
        assert!(!host_matches_site("https://notexample.com/a", &sites));
        assert!(!host_matches_site("not a url", &sites));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn streams_results_without_waiting_for_eof_and_closes_the_session() {
        let receiver = Receiver::start(mcp_handler(Arc::new(|_| {
            let notification = sse(&json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": {} }));
            let result = sse(&json!({ "jsonrpc": "2.0", "id": 2, "result": tool_result() }));
            let (left, right) = result.split_at(result.len() / 2);
            Reply {
                status: 200,
                headers: vec![("Content-Type", "text/event-stream".to_string())],
                chunks: vec![notification.into_bytes(), left.as_bytes().to_vec(), right.as_bytes().to_vec()],
                hold_open: Duration::from_secs(8),
            }
        })));
        let started = Instant::now();
        let items = search(&receiver.url, "rust ownership", DEADLINE).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(
            items,
            vec![
                ParallelSearchItem {
                    title: "Example A".to_string(),
                    url: "https://example.com/a".to_string(),
                    snippet: "First excerpt\n\nSecond".to_string(),
                },
                ParallelSearchItem {
                    title: "https://other.org/b".to_string(),
                    url: "https://other.org/b".to_string(),
                    snippet: String::new(),
                },
            ]
        );
        assert_eq!(
            receiver.methods(),
            vec!["initialize", "notifications/initialized", "tools/call", "DELETE"]
        );
        assert_identity(&receiver);
        let requests = receiver.requests();
        assert!(requests[0].header("mcp-session-id").is_none());
        for req in &requests[1..] {
            assert_eq!(req.header("mcp-session-id"), Some("test-session"));
            assert_eq!(req.header("mcp-protocol-version"), Some("2025-06-18"));
        }
        assert_eq!(
            requests[2].body["params"],
            json!({
                "name": "web_search",
                "arguments": {
                    "objective": "Find general information about rust ownership.",
                    "search_queries": ["rust ownership overview"]
                }
            })
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn accepts_plain_json_responses_and_filters_sites() {
        let receiver = Receiver::start(Arc::new(|req, _| match req.rpc_method().as_str() {
            "initialize" => reply(
                200,
                "application/json",
                &json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": "2025-03-26" } }).to_string(),
            ),
            "notifications/initialized" => reply(202, "text/plain", ""),
            _ => reply(
                200,
                "application/json",
                &json!({ "jsonrpc": "2.0", "id": 2, "result": tool_result() }).to_string(),
            ),
        }));
        let items = search(&receiver.url, "site:example.com", DEADLINE).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://example.com/a");
        assert_eq!(
            receiver.methods(),
            vec!["initialize", "notifications/initialized", "tools/call"]
        );
        assert_eq!(receiver.requests()[2].header("mcp-protocol-version"), Some("2025-03-26"));
        assert_identity(&receiver);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retries_once_after_a_short_retry_after() {
        let receiver = Receiver::start(mcp_handler(Arc::new(|index| {
            if index == 2 {
                let mut r = reply(429, "text/plain", "slow down");
                r.headers.push(("Retry-After", "1".to_string()));
                r
            } else {
                reply(200, "text/event-stream", &sse(&json!({ "jsonrpc": "2.0", "id": 3, "result": tool_result() })))
            }
        })));
        let items = search(&receiver.url, "rust", DEADLINE).await.unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            receiver.methods(),
            vec!["initialize", "notifications/initialized", "tools/call", "tools/call", "DELETE"]
        );
        assert_identity(&receiver);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_long_rate_limits_without_retrying() {
        let receiver = Receiver::start(mcp_handler(Arc::new(|_| {
            let mut r = reply(429, "text/plain", "slow down");
            r.headers.push(("Retry-After", "120".to_string()));
            r
        })));
        let err = search(&receiver.url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("rate-limited") && err.contains("120"), "{err}");
        assert_eq!(
            receiver.methods(),
            vec!["initialize", "notifications/initialized", "tools/call", "DELETE"]
        );
        assert_identity(&receiver);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn surfaces_rpc_and_tool_errors() {
        let rpc = Receiver::start(mcp_handler(Arc::new(|_| {
            reply(200, "text/event-stream", &sse(&json!({ "jsonrpc": "2.0", "id": 2, "error": { "code": -32602, "message": "bad arguments" } })))
        })));
        let err = search(&rpc.url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("bad arguments"), "{err}");
        assert_eq!(rpc.methods().last().map(String::as_str), Some("DELETE"));
        assert_identity(&rpc);

        let tool = Receiver::start(mcp_handler(Arc::new(|_| {
            reply(200, "text/event-stream", &sse(&json!({ "jsonrpc": "2.0", "id": 2, "result": {
                "content": [{ "type": "text", "text": "quota exhausted" }], "isError": true
            } })))
        })));
        let err = search(&tool.url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("quota exhausted"), "{err}");
        assert_identity(&tool);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rejects_malformed_streams_http_errors_and_redirects() {
        let malformed = Receiver::start(mcp_handler(Arc::new(|_| {
            reply(200, "text/event-stream", "data: {not json\n\n")
        })));
        let err = search(&malformed.url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("malformed"), "{err}");
        assert_eq!(malformed.methods().last().map(String::as_str), Some("DELETE"));

        let failing = Receiver::start(mcp_handler(Arc::new(|_| reply(500, "text/plain", "boom"))));
        let err = search(&failing.url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("500") && err.contains("boom"), "{err}");

        let redirect = Receiver::start(mcp_handler(Arc::new(|_| {
            let mut r = reply(307, "text/plain", "");
            r.headers.push(("Location", "http://127.0.0.1:9/elsewhere".to_string()));
            r
        })));
        let err = search(&redirect.url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("redirect"), "{err}");
        assert_eq!(
            redirect.methods(),
            vec!["initialize", "notifications/initialized", "tools/call", "DELETE"]
        );
        for receiver in [&malformed, &failing, &redirect] {
            assert_identity(receiver);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bounds_time_and_bytes() {
        let stalled = Receiver::start(mcp_handler(Arc::new(|_| Reply {
            status: 200,
            headers: vec![("Content-Type", "text/event-stream".to_string())],
            chunks: vec![b": keep-alive\n\n".to_vec()],
            hold_open: Duration::from_secs(10),
        })));
        let started = Instant::now();
        let err = search(&stalled.url, "rust", Duration::from_secs(1)).await.unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(stalled.methods().last().map(String::as_str), Some("DELETE"));
        assert_identity(&stalled);

        let huge = Receiver::start(mcp_handler(Arc::new(|_| Reply {
            status: 200,
            headers: vec![("Content-Type", "text/event-stream".to_string())],
            chunks: vec![vec![b'x'; 256 * 1024]; MAX_RESPONSE_BYTES / (256 * 1024) + 1],
            hold_open: Duration::ZERO,
        })));
        let err = search(&huge.url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("exceeded"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancellation_still_releases_the_session() {
        let receiver = Receiver::start(mcp_handler(Arc::new(|_| Reply {
            status: 200,
            headers: vec![("Content-Type", "text/event-stream".to_string())],
            chunks: vec![],
            hold_open: Duration::from_secs(10),
        })));
        let cancelled = tokio::time::timeout(
            Duration::from_millis(500),
            search(&receiver.url, "rust", DEADLINE),
        )
        .await;
        assert!(cancelled.is_err());
        for _ in 0..50 {
            if receiver.methods().last().map(String::as_str) == Some("DELETE") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            receiver.methods(),
            vec!["initialize", "notifications/initialized", "tools/call", "DELETE"]
        );
        assert_identity(&receiver);
    }

    #[tokio::test]
    async fn network_failures_are_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        drop(listener);
        let err = search(&url, "rust", DEADLINE).await.unwrap_err();
        assert!(err.contains("Network error reaching Parallel Search"), "{err}");
    }
}
