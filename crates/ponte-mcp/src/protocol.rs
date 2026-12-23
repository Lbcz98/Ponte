use serde_json::{json, Value};

use crate::state::McpState;
use crate::tools::{call_tool_content, tool_definitions};

pub const PROTOCOL_VERSION: &str = "2025-03-26";

const INSTRUCTIONS: &str = "Ponte serves offline .fig design files linked with design-system tokens, Storybook stories, and platform CSS baseline rules. Start with ponte_workspace_overview, then ponte_get_outline, then ponte_get_node_spec or ponte_render_image on specific GUIDs.";
const EDIT_INSTRUCTIONS: &str = " To change the design, read ponte_get_design_system once, check the edits with ponte_propose_edits, then make them with ponte_apply_edits. ponte_undo_edits takes them back.";

const CODE_INSTRUCTIONS: &str = " To bring the source code in line with the design, call ponte_propose_code_change, show the diff to the user, then call ponte_write_code_change. ponte_undo_code_change takes it back.";

fn invalid_request(id: Value, msg: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32600, "message": msg }
    })
}

/// Dispatch an MCP JSON-RPC 2.0 request or batch array. Returns `None` for notifications only.
pub fn handle_jsonrpc(state: &McpState, req: &Value) -> Option<Value> {
    if let Value::Array(items) = req {
        if items.is_empty() {
            return Some(invalid_request(Value::Null, "Invalid Request: empty batch"));
        }
        let resps: Vec<Value> = items
            .iter()
            .filter_map(|item| handle_single(state, item))
            .collect();
        return if resps.is_empty() {
            None
        } else {
            Some(Value::Array(resps))
        };
    }
    handle_single(state, req)
}

fn handle_single(state: &McpState, req: &Value) -> Option<Value> {
    if !req.is_object() {
        return Some(invalid_request(
            Value::Null,
            "Invalid Request: expected JSON object",
        ));
    }
    if req.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(invalid_request(
            Value::Null,
            "Invalid Request: jsonrpc must be '2.0'",
        ));
    }
    let id_opt = req.get("id");
    if let Some(id_val) = id_opt
        && !(id_val.is_string() || id_val.is_number() || id_val.is_null())
    {
        return Some(invalid_request(
            Value::Null,
            "Invalid Request: id must be string, number, or null",
        ));
    }
    // Notifications carry no `id` and expect no response frame.
    let id = id_opt.cloned()?;
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return Some(invalid_request(id, "Invalid Request: missing method"));
    };
    let params = req.get("params").unwrap_or(&Value::Null);

    let mut instructions = INSTRUCTIONS.to_string();
    if state.can_edit() {
        instructions.push_str(EDIT_INSTRUCTIONS);
    }
    if state.can_write_code() {
        instructions.push_str(CODE_INSTRUCTIONS);
    }
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "ponte-mcp",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": instructions
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions(state) })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !tool_definitions(state).iter().any(|t| t["name"] == name) {
                Err((-32602, format!("Invalid params: unknown tool '{name}'")))
            } else {
                let args = params.get("arguments").unwrap_or(&Value::Null);
                match call_tool_content(state, name, args) {
                    Ok(content) => Ok(json!({
                        "content": content,
                        "isError": false
                    })),
                    Err(err) => {
                        let text = if let Some(hint) = err.hint() {
                            format!("error [{}]: {}\nhint: {hint}", err.code(), err)
                        } else {
                            format!("error [{}]: {}", err.code(), err)
                        };
                        Ok(json!({
                            "content": [{
                                "type": "text",
                                "text": text
                            }],
                            "isError": true
                        }))
                    }
                }
            }
        }
        other => Err((-32601, format!("Method not found: {other}"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, msg)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": msg }
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ponte_code::DesignSystemWorkspace;
    use ponte_core::{DesignNode, Guid};
    use ponte_fig::{FigDocument, FigMeta, LibraryIndex, LoadTimings, MediaStats, VariableTable};
    use std::collections::HashMap;

    fn sample_state() -> std::sync::Arc<McpState> {
        let mut page = DesignNode::empty(Guid::new(0, 1), "CANVAS");
        page.name = "Home".into();
        page.children = vec![Guid::new(1, 2)];
        let mut btn = DesignNode::empty(Guid::new(1, 2), "FRAME");
        btn.name = "Primary Button".into();
        btn.parent = Some(Guid::new(0, 1));
        btn.width = 240.0;
        btn.height = 48.0;
        btn.text = Some("Watch now".into());

        let nodes = vec![page, btn];
        let guid_to_idx = HashMap::from([(Guid::new(0, 1), 0), (Guid::new(1, 2), 1)]);
        let doc = FigDocument {
            path: "sample.fig".into(),
            meta: FigMeta {
                file_name: Some("Sample".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: Vec::new(),
            pages: vec![0],
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        };
        McpState::new(doc, None, LibraryIndex::new(), DesignSystemWorkspace::new())
    }

    #[test]
    fn mcp_jsonrpc_roundtrip() {
        let state = sample_state();
        let init = handle_jsonrpc(
            &state,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);

        let list = handle_jsonrpc(
            &state,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 11);

        let spec = handle_jsonrpc(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "ponte_get_node_spec",
                    "arguments": { "node_id": "1:2" }
                }
            }),
        )
        .unwrap();
        assert_eq!(spec["result"]["isError"], false);
        assert!(spec["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Primary Button"));

        let render = handle_jsonrpc(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "ponte_render_image",
                    "arguments": { "node_id": "1:2", "return_base64": true }
                }
            }),
        )
        .unwrap();
        assert_eq!(render["result"]["isError"], false);
        assert_eq!(render["result"]["content"][0]["type"], "image");
        assert_eq!(render["result"]["content"][0]["mimeType"], "image/png");
    }

    #[test]
    fn batch_and_invalid_request_handling() {
        let state = sample_state();

        let batch = handle_jsonrpc(
            &state,
            &json!([
                { "jsonrpc": "2.0", "id": 10, "method": "ping" },
                { "jsonrpc": "2.0", "method": "notifications/initialized" }
            ]),
        )
        .unwrap();
        let arr = batch.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["id"], 10);
        assert_eq!(arr[0]["result"], json!({}));

        let empty = handle_jsonrpc(&state, &json!([])).unwrap();
        assert_eq!(empty["error"]["code"], -32600);

        let scalar = handle_jsonrpc(&state, &json!(42)).unwrap();
        assert_eq!(scalar["error"]["code"], -32600);

        let unknown_tool = handle_jsonrpc(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": { "name": "nonexistent", "arguments": {} }
            }),
        )
        .unwrap();
        assert_eq!(unknown_tool["error"]["code"], -32602);
        assert!(unknown_tool.get("result").is_none());
    }

    #[test]
    fn tool_errors_forward_hints_and_validate_args() {
        let state = sample_state();

        let missing_spec = handle_jsonrpc(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "ponte_get_node_spec",
                    "arguments": { "node_id": "999:999" }
                }
            }),
        )
        .unwrap();
        assert_eq!(missing_spec["result"]["isError"], true);
        let msg = missing_spec["result"]["content"][0]["text"].as_str().unwrap();
        assert!(msg.contains("PONTE_NODE_NOT_FOUND"));
        assert!(msg.contains("hint:"));

        let missing_diff = handle_jsonrpc(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "ponte_get_design_diff",
                    "arguments": { "from_node_id": "999:999", "to_node_id": "1:2" }
                }
            }),
        )
        .unwrap();
        assert_eq!(missing_diff["result"]["isError"], true);
        assert!(missing_diff["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PONTE_NODE_NOT_FOUND"));

        let bad_fmt = handle_jsonrpc(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 22,
                "method": "tools/call",
                "params": {
                    "name": "ponte_export_asset",
                    "arguments": { "node_id": "1:2", "format": "png" }
                }
            }),
        )
        .unwrap();
        assert_eq!(bad_fmt["result"]["isError"], true);
        assert!(bad_fmt["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PONTE_INVALID_ARGUMENT"));
    }
}
