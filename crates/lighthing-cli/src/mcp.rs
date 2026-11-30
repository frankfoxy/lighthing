use std::io::{self, BufRead, Write};
use std::path::Path;

use lighthing_core::{HybridEngine, ProcessMem, SearchOptions, SortKey, StorageMode};
use lighthing_ipc::{IpcClient, IpcRequest, IpcResponse, DEFAULT_PIPE_NAME};
use serde_json::{json, Value};

fn compose_query_string(args: &Value) -> String {
    let mut parts = Vec::new();
    if args.get("files_only").and_then(Value::as_bool).unwrap_or(false) {
        parts.push("file:".to_string());
    }
    if args.get("dirs_only").and_then(Value::as_bool).unwrap_or(false) {
        parts.push("folder:".to_string());
    }
    if let Some(ext) = args.get("ext").and_then(Value::as_str) {
        let cleaned = ext.trim().replace(',', ";");
        if !cleaned.is_empty() {
            parts.push(format!("ext:{cleaned}"));
        }
    }
    if let Some(in_dir) = args.get("in_dir").and_then(Value::as_str) {
        let d = in_dir.trim();
        if !d.is_empty() {
            parts.push(format!("path:{d}"));
        }
    }
    if let Some(min_sz) = args.get("min_size").and_then(Value::as_str) {
        let s = min_sz.trim();
        if !s.is_empty() {
            parts.push(format!("size:>={s}"));
        }
    }
    if let Some(max_sz) = args.get("max_size").and_then(Value::as_str) {
        let s = max_sz.trim();
        if !s.is_empty() {
            parts.push(format!("size:<={s}"));
        }
    }
    if let Some(q) = args.get("query").and_then(Value::as_str) {
        let q = q.trim();
        if !q.is_empty() {
            parts.push(q.to_string());
        }
    }
    parts.join(" ")
}

fn build_search_opts(args: &Value, default_limit: usize, compute_total_size: bool) -> SearchOptions {
    let sort = match args.get("sort").and_then(Value::as_str).unwrap_or("name") {
        "path" => SortKey::Path,
        "size" => SortKey::Size,
        "modified" | "dm" => SortKey::Modified,
        _ => SortKey::Name,
    };
    let desc = args.get("desc").and_then(Value::as_bool).unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(default_limit, |v| (v as usize).min(1000));
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    SearchOptions {
        query: compose_query_string(args),
        limit,
        offset,
        sort,
        ascending: !desc,
        folders_first: args
            .get("folders_first")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        match_case: args
            .get("match_case")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        whole_word: args
            .get("whole_word")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        whole_name: args
            .get("whole_name")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        match_path: args
            .get("match_path")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        regex: args.get("regex").and_then(Value::as_bool).unwrap_or(false),
        pinyin: args.get("pinyin").and_then(Value::as_bool).unwrap_or(false),
        compute_total_size,
        ..Default::default()
    }
}

fn ensure_engine<'a>(
    slot: &'a mut Option<HybridEngine>,
    index_path: &Path,
    mode: StorageMode,
) -> Result<&'a HybridEngine, String> {
    if slot.is_none() {
        let eng = HybridEngine::open(index_path, mode)
            .map_err(|e| format!("failed to open {}: {e}", index_path.display()))?;
        *slot = Some(eng);
    }
    Ok(slot.as_ref().unwrap())
}

fn run_search(
    opts: SearchOptions,
    slot: &mut Option<HybridEngine>,
    index_path: &Path,
    mode: StorageMode,
) -> Result<Value, String> {
    if let Ok(IpcResponse::Search(sr)) = IpcClient::request(DEFAULT_PIPE_NAME, &IpcRequest::Search(opts.clone())) {
        let hits: Vec<Value> = sr
            .hits
            .into_iter()
            .map(|h| {
                let full_path = if h.path.is_empty() {
                    h.name.clone()
                } else {
                    format!("{}\\{}", h.path, h.name)
                };
                json!({
                    "name": h.name,
                    "path": h.path,
                    "full_path": full_path,
                    "size": h.size,
                    "mtime": h.mtime_sec,
                    "is_dir": h.is_dir,
                })
            })
            .collect();
        return Ok(json!({
            "source": "ipc",
            "total": sr.total,
            "returned": sr.returned,
            "truncated": sr.truncated,
            "total_size_bytes": sr.total_size_bytes,
            "took_ms": sr.took_ms,
            "mode": sr.mode,
            "hits": hits,
        }));
    }

    let eng = ensure_engine(slot, index_path, mode)?;
    let st = eng.search(&opts, None);
    let returned = st.hits.len();
    let hits: Vec<Value> = st
        .hits
        .into_iter()
        .map(|h| {
            let full_path = if h.path.is_empty() {
                h.name.clone()
            } else {
                format!("{}\\{}", h.path, h.name)
            };
            json!({
                "name": h.name,
                "path": h.path,
                "full_path": full_path,
                "size": h.size,
                "mtime": h.mtime_sec,
                "is_dir": h.is_dir,
            })
        })
        .collect();
    Ok(json!({
        "source": "local",
        "total": st.total_hits,
        "returned": returned,
        "truncated": opts.offset + returned < st.total_hits,
        "total_size_bytes": st.total_size_bytes,
        "took_ms": st.elapsed_ms,
        "mode": eng.mode(),
        "hits": hits,
    }))
}

pub fn run_mcp_server(index_path: &Path, mode: StorageMode) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut local_eng: Option<HybridEngine> = None;

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");

        // Notifications without `id` do not receive a JSON-RPC response
        let Some(req_id) = id else {
            continue;
        };

        let result_val = match method {
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "lighthing-mcp", "version": env!("CARGO_PKG_VERSION") }
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({
                "tools": [
                    {
                        "name": "search_files",
                        "description": "Search indexed Windows files and folders using Everything-compatible syntax or structured filters.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string", "description": "Search query (supports space=AND, |=OR, !=NOT, ext:, path:, size:, dm:, natural dates like today/yesterday/今天/10/25/10月25)" },
                                "ext": { "type": "string", "description": "Comma or semicolon separated extensions, e.g. 'rs,toml' or 'v;sv'" },
                                "in_dir": { "type": "string", "description": "Filter entries whose path contains this substring" },
                                "files_only": { "type": "boolean" },
                                "dirs_only": { "type": "boolean" },
                                "min_size": { "type": "string", "description": "Minimum size, e.g. '1mb'" },
                                "max_size": { "type": "string", "description": "Maximum size, e.g. '100mb'" },
                                "sort": { "type": "string", "enum": ["name", "path", "size", "modified"] },
                                "desc": { "type": "boolean" },
                                "limit": { "type": "integer", "default": 50 },
                                "offset": { "type": "integer", "default": 0 },
                                "match_case": { "type": "boolean" },
                                "match_path": { "type": "boolean" },
                                "regex": { "type": "boolean" },
                                "pinyin": { "type": "boolean", "description": "Enable Chinese Pinyin + English mixed matching" }
                            }
                        }
                    },
                    {
                        "name": "count_files",
                        "description": "Count matching files/folders and compute total byte size without returning individual hits.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string" },
                                "ext": { "type": "string" },
                                "in_dir": { "type": "string" },
                                "files_only": { "type": "boolean" },
                                "dirs_only": { "type": "boolean" },
                                "pinyin": { "type": "boolean", "description": "Enable Chinese Pinyin + English mixed matching" }
                            }
                        }
                    },
                    {
                        "name": "index_status",
                        "description": "Return Lighthing index status, storage mode, entry count, and memory usage.",
                        "inputSchema": { "type": "object", "properties": {} }
                    }
                ]
            })),
            "tools/call" => {
                let params = req.get("params").unwrap_or(&Value::Null);
                let tool = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").unwrap_or(&Value::Null);
                match tool {
                    "search_files" => {
                        let opts = build_search_opts(args, 50, false);
                        match run_search(opts, &mut local_eng, index_path, mode) {
                            Ok(v) => Ok(json!({
                                "content": [{ "type": "text", "text": serde_json::to_string(&v).unwrap() }]
                            })),
                            Err(e) => Ok(json!({
                                "isError": true,
                                "content": [{ "type": "text", "text": e }]
                            })),
                        }
                    }
                    "count_files" => {
                        let mut opts = build_search_opts(args, 0, true);
                        opts.limit = 0;
                        match run_search(opts, &mut local_eng, index_path, mode) {
                            Ok(v) => Ok(json!({
                                "content": [{
                                    "type": "text",
                                    "text": serde_json::to_string(&json!({
                                        "total": v["total"],
                                        "total_size_bytes": v["total_size_bytes"],
                                        "took_ms": v["took_ms"],
                                        "source": v["source"],
                                    })).unwrap()
                                }]
                            })),
                            Err(e) => Ok(json!({
                                "isError": true,
                                "content": [{ "type": "text", "text": e }]
                            })),
                        }
                    }
                    "index_status" => {
                        let status_res = if let Ok(IpcResponse::Status(s)) =
                            IpcClient::request(DEFAULT_PIPE_NAME, &IpcRequest::Status)
                        {
                            Ok(json!({
                                "source": "ipc",
                                "entries": s.entries,
                                "mode": s.mode,
                                "private_ram_mib": s.private_ram_mib,
                                "working_set_mib": s.working_set_mib,
                                "uptime_ms": s.uptime_ms,
                                "index_path": s.index_path,
                            }))
                        } else {
                            ensure_engine(&mut local_eng, index_path, mode).map(|eng| {
                                let mem = ProcessMem::current();
                                json!({
                                    "source": "local",
                                    "entries": eng.total_entries(),
                                    "mode": eng.mode(),
                                    "private_ram_mib": mem.private_mib(),
                                    "working_set_mib": mem.working_set_mib(),
                                    "index_path": index_path.display().to_string(),
                                })
                            })
                        };
                        match status_res {
                            Ok(v) => Ok(json!({
                                "content": [{ "type": "text", "text": serde_json::to_string(&v).unwrap() }]
                            })),
                            Err(e) => Ok(json!({
                                "isError": true,
                                "content": [{ "type": "text", "text": e }]
                            })),
                        }
                    }
                    _ => Err((-32601, format!("unknown tool: {tool}"))),
                }
            }
            _ => Err((-32601, format!("method not found: {method}"))),
        };

        let resp = match result_val {
            Ok(res) => json!({ "jsonrpc": "2.0", "id": req_id, "result": res }),
            Err((code, msg)) => json!({ "jsonrpc": "2.0", "id": req_id, "error": { "code": code, "message": msg } }),
        };
        writeln!(out, "{}", serde_json::to_string(&resp).unwrap())?;
        out.flush()?;
    }
    Ok(())
}
