//! A video that takes ffmpeg long must not keep others from the design.
#![cfg(unix)]

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{Duration, Instant};

use fig::design::{write_fig_with, Node};
use ponte_code::DesignSystemWorkspace;
use ponte_fig::LibraryIndex;
use ponte_mcp::{call_tool_content, McpOptions, McpState};
use serde_json::{json, Value};

/// How long the ffmpeg of the test takes.
const SECONDS: u64 = 4;
const CHILD: &str = "PONTE_TEST_SLOW_VIDEO";

#[test]
fn a_render_that_waits_for_a_video_lets_the_design_be_edited() {
    // ffmpeg is named in the environment, which only a process of its own can set safely.
    let Some(dir) = std::env::var_os(CHILD).map(std::path::PathBuf::from) else {
        let dir = std::env::temp_dir().join(format!("ponte-mcp-video-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ffmpeg = dir.join("ffmpeg");
        fs::write(&ffmpeg, format!("#!/bin/sh\nsleep {SECONDS}\nexit 1\n")).unwrap();
        fs::set_permissions(&ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_render_that_waits_for_a_video_lets_the_design_be_edited", "--nocapture"])
            .env(CHILD, &dir)
            .env("PONTE_FFMPEG", &ffmpeg)
            .status()
            .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(status.success());
        return;
    };

    write_fig_with(
        &dir.join("design.fig"),
        vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "FRAME").pair("size", 100.0, 40.0).video(b"\xab\xc1", "FILL"),
        ],
        &[("videos/abc1", b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom")],
    );
    let state = McpState::open(McpOptions {
        fig: dir.join("design.fig"),
        edits: Some(dir.join("design.ponte")),
        accept_new_export: false,
        code: None,
        libs: LibraryIndex::new(),
        ds: DesignSystemWorkspace::new(),
        export_dir: Some(dir.join("exports")),
        checkpoint_store: Some(dir.join("store")),
    })
    .unwrap();

    let start = Instant::now();
    std::thread::scope(|scope| {
        let render = scope.spawn(|| {
            let args = json!({ "node_id": "1:2", "return_base64": true });
            call_tool_content(&state, "ponte_render_image", &args).unwrap()
        });
        std::thread::sleep(Duration::from_secs(1));
        assert!(!render.is_finished(), "the video was not waited for");
        let edit = json!({ "reason": "Wider", "edits": [{ "op": "resize", "guid": "1:2", "width": 150, "height": 40 }] });
        let asked = Instant::now();
        call_tool_content(&state, "ponte_propose_edits", &edit).unwrap();
        assert!(asked.elapsed() < Duration::from_secs(1), "the edit waited {:?}", asked.elapsed());

        let content = render.join().unwrap();
        assert!(start.elapsed() >= Duration::from_secs(SECONDS));
        let meta: Value = serde_json::from_str(content[1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(meta["video_stand_ins"], 1);
    });
}
