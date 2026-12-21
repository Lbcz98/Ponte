use serde_json::{json, Value};

use crate::state::McpState;
use crate::tools::{call_tool_content, tool_definitions};

pub const PROTOCOL_VERSION: &str = "2025-03-26";

/// Dispatch a single MCP JSON-RPC 2.0 request. Returns `None` for notifications.
pub fn handle_jsonrpc(state: &McpState, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").unwrap_or(&Value::Null);

    // Notifications carry no `id` and expect no response frame.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap_or(Value::Null);

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "ponte-mcp",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": "Ponte serves offline .fig design files linked with design-system tokens, Storybook stories, and platform CSS baseline rules. Start with ponte_workspace_overview, then ponte_get_outline, then ponte_get_node_spec or ponte_render_image on specific GUIDs."
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            match call_tool_content(state, name, args) {
                Ok(content) => Ok(json!({
                    "content": content,
                    "isError": false
                })),
                Err(err) => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": format!("error [{}]: {}", err.code(), err)
                    }],
                    "isError": true
                })),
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
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 10);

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
}
