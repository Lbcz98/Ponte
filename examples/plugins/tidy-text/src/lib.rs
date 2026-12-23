//! Takes extra spaces out of texts. An example of a plugin for Ponte.
//!
//! ```sh
//! rustup target add wasm32-unknown-unknown
//! cargo build --release --target wasm32-unknown-unknown
//! ponte plugin run target/wasm32-unknown-unknown/release/tidy_text.wasm \
//!   --fig design.fig --edits design.ponte --node 1:2
//! ```

use serde_json::{Value, json};

/// The work of the plugin.
fn answer(input: &Value) -> Value {
    let layers = input["layers"].as_array().map(Vec::as_slice).unwrap_or_default();
    let edits: Vec<Value> = layers
        .iter()
        .filter_map(|layer| {
            let text = layer["text"].as_str()?;
            let tidy = tidy(text);
            (tidy != text).then(|| json!({ "op": "text", "guid": layer["guid"], "text": tidy }))
        })
        .collect();
    json!({ "message": format!("{} texts have extra spaces", edits.len()), "edits": edits })
}

fn tidy(text: &str) -> String {
    let lines = text.split('\n').map(|line| line.split(' ').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" "));
    lines.collect::<Vec<_>>().join("\n")
}

// What follows is the same in every plugin.

/// Room for the input.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(size: usize) -> *mut u8 {
    Box::leak(vec![0; size].into_boxed_slice()).as_mut_ptr()
}

/// # Safety
/// Ponte passes what it got from `alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn run(at: *const u8, size: usize) -> u64 {
    let input = unsafe { std::slice::from_raw_parts(at, size) };
    let answer = match serde_json::from_slice(input) {
        Ok(input) => answer(&input),
        Err(e) => json!({ "error": e.to_string() }),
    };
    let answer = Box::leak(answer.to_string().into_bytes().into_boxed_slice());
    (answer.as_ptr() as u64) << 32 | answer.len() as u64
}
