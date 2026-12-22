use serde_json::{json, Value};
use tauri::AppHandle;

use crate::api_server::{
    self, ApiResponse,
};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "llm_wiki_status",
            "description": "Check LLM Wiki desktop server status, version, and current project.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_projects",
            "description": "List all registered LLM Wiki knowledge bases and identify the active project.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_files",
            "description": "List wiki or source files in a project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "root": { "type": "string", "enum": ["wiki", "sources", "all"], "description": "Tree root to list. Defaults to 'wiki'." },
                    "recursive": { "type": "boolean", "description": "Whether to list recursively. Defaults to true." },
                    "max_files": { "type": "number", "description": "Maximum files to return (max 10000)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_read_file",
            "description": "Read a Markdown/text file from a project (under wiki/ or raw/sources/).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "path": { "type": "string", "description": "Project-relative file path, e.g. wiki/index.md." }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_search",
            "description": "Hybrid search (Tantivy inverted index + SQLite vector embeddings + 1-hop graph expansion) within one project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "query": { "type": "string", "description": "Search query (supports CJK and hyphenated part numbers)." },
                    "top_k": { "type": "number", "description": "Maximum results to return (1-50, default 10)." },
                    "include_content": { "type": "boolean", "description": "Include full Markdown page content in each hit." }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_search_all",
            "description": "Fast hybrid search across ALL registered LLM Wiki projects in a single call, returning ranked hits tagged with projectId and projectName.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query across all knowledge bases." },
                    "top_k": { "type": "number", "description": "Maximum total results to return (1-50, default 12)." },
                    "include_content": { "type": "boolean", "description": "Include full Markdown page content in each hit." }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_graph",
            "description": "Query the project knowledge graph nodes and edges.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "q": { "type": "string", "description": "Optional text filter." },
                    "node_type": { "type": "string", "description": "Optional node type filter." },
                    "limit": { "type": "number", "description": "Maximum nodes." },
                    "offset": { "type": "number", "description": "Zero-based offset." },
                    "edge_scope": { "type": "string", "enum": ["page", "filtered"] }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_reviews",
            "description": "List Review items from a project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "status": { "type": "string", "enum": ["unresolved", "resolved", "all"] },
                    "type": { "type": "string" },
                    "limit": { "type": "number" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_rescan_sources",
            "description": "Trigger source folder rescan for a project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_embed_page",
            "description": "Create or replace vector embeddings for one Markdown page under wiki/ (requires API token).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "path": { "type": "string", "description": "Project-relative Markdown path under wiki/." },
                    "force": { "type": "boolean", "description": "Force re-embedding even if unchanged." }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_write_page",
            "description": "Create or overwrite a Markdown page under wiki/ (requires API token).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "path": { "type": "string", "description": "Project-relative Markdown path under wiki/." },
                    "content": { "type": "string", "description": "Exact UTF-8 Markdown content." },
                    "allow_overwrite": { "type": "boolean", "description": "Must be true to overwrite an existing page." }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }
        },
        {
            "name": "llm_wiki_chat",
            "description": "Ask the LLM Wiki backend Agent a question about a project (requires API token).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID, path, or 'current'. Defaults to 'current'." },
                    "message": { "type": "string", "description": "User question." },
                    "session_id": { "type": "string" },
                    "mode": { "type": "string", "enum": ["fast", "standard", "deep", "local_first"] },
                    "top_k": { "type": "number" },
                    "include_content": { "type": "boolean" },
                    "wiki": { "type": "boolean" },
                    "web": { "type": "boolean" },
                    "anytxt": { "type": "boolean" },
                    "skills": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["message"],
                "additionalProperties": false
            }
        }
    ])
}

fn jsonrpc_ok(id: Value, result: Value) -> ApiResponse {
    ApiResponse {
        status: 200,
        body: json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }),
    }
}

fn jsonrpc_accepted_empty() -> ApiResponse {
    ApiResponse {
        status: 202,
        body: Value::Null,
    }
}

fn jsonrpc_err(id: Value, code: i64, message: impl Into<String>) -> ApiResponse {
    ApiResponse {
        status: 200,
        body: json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message.into(),
            },
        }),
    }
}

fn tool_text_result(id: Value, payload: Value, is_error: bool) -> ApiResponse {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    jsonrpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "structuredContent": payload,
            "isError": is_error,
        }),
    )
}

fn encode_query_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    out
}

fn build_query_string(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode_query_component(k), encode_query_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn accepts_sse_stream(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("accept")
            && value
                .split(',')
                .filter_map(|part| part.trim().split(';').next())
                .any(|media_type| media_type.trim().eq_ignore_ascii_case("text/event-stream"))
    })
}

pub fn handle_mcp_info(app: &AppHandle, headers: &[(String, String)]) -> ApiResponse {
    if accepts_sse_stream(headers) {
        return ApiResponse {
            status: 405,
            body: json!({
                "ok": false,
                "error": "Method not allowed: standalone SSE stream is not offered on GET /mcp; use POST /mcp"
            }),
        };
    }
    ApiResponse {
        status: 200,
        body: json!({
            "ok": true,
            "protocol": "mcp-streamable-http",
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "server": "llm-wiki-native",
            "version": env!("CARGO_PKG_VERSION"),
            "enabled": api_server::is_api_enabled(app),
            "mcpEnabled": api_server::is_mcp_enabled(app),
            "endpoint": "/mcp",
        }),
    }
}

fn validate_jsonrpc_envelope(parsed: &Value) -> Result<(Option<Value>, &str), ApiResponse> {
    let Some(obj) = parsed.as_object() else {
        return Err(jsonrpc_err(
            Value::Null,
            -32600,
            "Invalid JSON-RPC request: expected JSON object",
        ));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj
        .get("method")
        .and_then(Value::as_str)
        .filter(|m| !m.trim().is_empty())
    else {
        return Err(jsonrpc_err(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid JSON-RPC request: missing method",
        ));
    };
    Ok((id, method))
}

pub fn handle_mcp_rpc(
    app: &AppHandle,
    body: &str,
    query: &str,
    headers: &[(String, String)],
) -> ApiResponse {
    let parsed: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => return jsonrpc_err(Value::Null, -32700, format!("Parse error: {e}")),
    };

    let (maybe_id, method) = match validate_jsonrpc_envelope(&parsed) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    // Per JSON-RPC 2.0 and MCP 2025-03-26 Streamable HTTP specification,
    // notifications (valid request objects with a method and without an `id` field)
    // MUST NOT receive a JSON-RPC response payload; return 202 Accepted with an empty body.
    let Some(id) = maybe_id else {
        return jsonrpc_accepted_empty();
    };

    match method {
        "initialize" => jsonrpc_ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "llm-wiki-native",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }),
        ),
        "notifications/initialized" | "initialized" => jsonrpc_ok(id, json!({})),
        "ping" => jsonrpc_ok(id, json!({})),
        "tools/list" => jsonrpc_ok(id, json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let params = parsed.get("params").cloned().unwrap_or_else(|| json!({}));
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return jsonrpc_err(id, -32602, "Missing tool name");
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            dispatch_tool_call(app, id, name, &args, query, headers)
        }
        _ => jsonrpc_err(id, -32601, format!("Method not found: {method}")),
    }
}

fn dispatch_tool_call(
    app: &AppHandle,
    id: Value,
    name: &str,
    args: &Value,
    query: &str,
    headers: &[(String, String)],
) -> ApiResponse {
    // Enforce the same token requirement for mutating/LLM tools as REST /api/v1.
    let requires_token = matches!(
        name,
        "llm_wiki_write_page" | "llm_wiki_embed_page" | "llm_wiki_chat"
    );
    if requires_token && !api_server::is_token_authorized(app, query, headers) {
        return tool_text_result(
            id,
            json!({ "ok": false, "error": "Unauthorized: API token required for this tool" }),
            true,
        );
    }

    let project_id = str_arg(args, "project_id").unwrap_or("current");
    let resp = match name {
        "llm_wiki_status" => {
            let projects_resp = api_server::mcp_list_projects(app);
            ApiResponse {
                status: 200,
                body: json!({
                    "ok": true,
                    "status": api_server::get_api_status(),
                    "version": env!("CARGO_PKG_VERSION"),
                    "protocol": "mcp-streamable-http",
                    "projects": projects_resp.body.get("projects").cloned().unwrap_or_else(|| json!([])),
                    "currentProject": projects_resp.body.get("currentProject").cloned().unwrap_or(Value::Null),
                }),
            }
        }
        "llm_wiki_projects" => api_server::mcp_list_projects(app),
        "llm_wiki_files" => {
            let mut pairs = Vec::new();
            if let Some(root) = str_arg(args, "root") {
                pairs.push(("root", root.to_string()));
            }
            if let Some(recursive) = args.get("recursive").and_then(Value::as_bool) {
                pairs.push(("recursive", recursive.to_string()));
            }
            if let Some(max_files) = args.get("max_files").and_then(Value::as_u64) {
                pairs.push(("maxFiles", max_files.to_string()));
            }
            let qs = build_query_string(&pairs);
            api_server::mcp_list_files(app, project_id, &qs)
        }
        "llm_wiki_read_file" => {
            let Some(path) = str_arg(args, "path") else {
                return jsonrpc_err(id, -32602, "Missing required argument: path");
            };
            let qs = build_query_string(&[("path", path.to_string())]);
            api_server::mcp_read_file(app, project_id, &qs)
        }
        "llm_wiki_search" => {
            let Some(search_query) = str_arg(args, "query") else {
                return jsonrpc_err(id, -32602, "Missing required argument: query");
            };
            let body = json!({
                "query": search_query,
                "topK": args.get("top_k").and_then(Value::as_u64).unwrap_or(10),
                "includeContent": args.get("include_content").and_then(Value::as_bool).unwrap_or(false),
            });
            api_server::mcp_search_project(app, project_id, &body.to_string())
        }
        "llm_wiki_search_all" => {
            let Some(search_query) = str_arg(args, "query") else {
                return jsonrpc_err(id, -32602, "Missing required argument: query");
            };
            let top_k = args
                .get("top_k")
                .and_then(Value::as_u64)
                .unwrap_or(12)
                .clamp(1, 50) as usize;
            let include_content = args
                .get("include_content")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            api_server::mcp_search_all_projects(app, search_query, top_k, include_content)
        }
        "llm_wiki_graph" => {
            let mut pairs = Vec::new();
            if let Some(q) = str_arg(args, "q") {
                pairs.push(("q", q.to_string()));
            }
            if let Some(t) = str_arg(args, "node_type") {
                pairs.push(("type", t.to_string()));
            }
            if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
                pairs.push(("limit", limit.to_string()));
            }
            if let Some(offset) = args.get("offset").and_then(Value::as_u64) {
                pairs.push(("offset", offset.to_string()));
            }
            if let Some(scope) = str_arg(args, "edge_scope") {
                pairs.push(("edgeScope", scope.to_string()));
            }
            let qs = build_query_string(&pairs);
            api_server::mcp_graph(app, project_id, &qs)
        }
        "llm_wiki_reviews" => {
            let mut pairs = Vec::new();
            if let Some(status) = str_arg(args, "status") {
                pairs.push(("status", status.to_string()));
            }
            if let Some(t) = str_arg(args, "type") {
                pairs.push(("type", t.to_string()));
            }
            if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
                pairs.push(("limit", limit.to_string()));
            }
            let qs = build_query_string(&pairs);
            api_server::mcp_reviews(app, project_id, &qs)
        }
        "llm_wiki_rescan_sources" => api_server::mcp_rescan(app, project_id),
        "llm_wiki_embed_page" => {
            let Some(path) = str_arg(args, "path") else {
                return jsonrpc_err(id, -32602, "Missing required argument: path");
            };
            let body = json!({
                "path": path,
                "force": args.get("force").and_then(Value::as_bool).unwrap_or(false),
            });
            api_server::mcp_embed_page(app, project_id, &body.to_string())
        }
        "llm_wiki_write_page" => {
            let Some(path) = str_arg(args, "path") else {
                return jsonrpc_err(id, -32602, "Missing required argument: path");
            };
            let Some(content) = args.get("content").and_then(Value::as_str) else {
                return jsonrpc_err(id, -32602, "Missing required argument: content");
            };
            let body = json!({
                "path": path,
                "content": content,
                "allowOverwrite": args.get("allow_overwrite").and_then(Value::as_bool).unwrap_or(false),
            });
            api_server::mcp_write_page(app, project_id, &body.to_string())
        }
        "llm_wiki_chat" => {
            let Some(message) = str_arg(args, "message") else {
                return jsonrpc_err(id, -32602, "Missing required argument: message");
            };
            let body = json!({
                "message": message,
                "sessionId": str_arg(args, "session_id"),
                "mode": str_arg(args, "mode").unwrap_or("standard"),
                "topK": args.get("top_k").and_then(Value::as_u64),
                "includeContent": args.get("include_content").and_then(Value::as_bool).unwrap_or(false),
                "tools": {
                    "wiki": args.get("wiki").and_then(Value::as_bool).unwrap_or(true),
                    "web": args.get("web").and_then(Value::as_bool).unwrap_or(false),
                    "anytxt": args.get("anytxt").and_then(Value::as_bool).unwrap_or(false),
                },
                "skills": args.get("skills").cloned().unwrap_or_else(|| json!([])),
            });
            api_server::mcp_chat(app, project_id, &body.to_string())
        }
        other => return jsonrpc_err(id, -32601, format!("Unknown tool: {other}")),
    };

    let is_error = resp.status >= 400 || resp.body.get("ok") == Some(&Value::Bool(false));
    tool_text_result(id, resp.body, is_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_definitions_cover_core_and_cross_project_search() {
        let defs = tool_definitions();
        let arr = defs.as_array().expect("tools array");
        let names: Vec<&str> = arr
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert!(names.contains(&"llm_wiki_search"));
        assert!(names.contains(&"llm_wiki_search_all"));
        assert!(names.contains(&"llm_wiki_read_file"));
        assert!(names.contains(&"llm_wiki_projects"));
        assert!(names.contains(&"llm_wiki_write_page"));
    }

    #[test]
    fn query_string_percent_encodes_spaces_and_cjk() {
        let qs = build_query_string(&[("path", "wiki/芯片 手册.md".to_string())]);
        assert!(qs.starts_with("path=wiki%2F"));
        assert!(qs.contains("%20"));
    }

    #[test]
    fn accepts_sse_stream_detects_event_stream_accept_header() {
        assert!(accepts_sse_stream(&[(
            "Accept".to_string(),
            "text/event-stream, application/json".to_string(),
        )]));
        assert!(!accepts_sse_stream(&[(
            "Accept".to_string(),
            "application/json".to_string(),
        )]));
    }

    #[test]
    fn jsonrpc_notification_response_is_202_empty() {
        let resp = jsonrpc_accepted_empty();
        assert_eq!(resp.status, 202);
        assert!(resp.body.is_null());
    }

    #[test]
    fn jsonrpc_envelope_rejects_arrays_and_missing_method_without_id() {
        let arr = json!([{"jsonrpc": "2.0", "method": "ping", "id": 1}]);
        let err_arr = validate_jsonrpc_envelope(&arr).unwrap_err();
        assert_eq!(err_arr.status, 200);
        assert_eq!(err_arr.body["error"]["code"], -32600);

        let no_method = json!({"jsonrpc": "2.0"});
        let err_missing = validate_jsonrpc_envelope(&no_method).unwrap_err();
        assert_eq!(err_missing.status, 200);
        assert_eq!(err_missing.body["error"]["code"], -32600);

        let notif = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let (id, method) = validate_jsonrpc_envelope(&notif).unwrap();
        assert!(id.is_none());
        assert_eq!(method, "notifications/initialized");
    }
}
