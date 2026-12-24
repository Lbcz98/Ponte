use std::path::PathBuf;

use crate::error::{PonteError, Result};

/// `text` as one line that is safe to print: no control characters, which a terminal would obey,
/// and none that change the direction of the writing around them.
pub fn printable(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").chars().filter(|c| !is_hidden(*c)).collect()
}

/// The same for text with lines, such as code. What must not be printed is shown as `�`.
pub fn printable_lines(text: &str) -> String {
    text.replace("\r\n", "\n").chars().map(|c| if is_hidden(c) && !matches!(c, '\n' | '\t') { '\u{fffd}' } else { c }).collect()
}

/// The same for JSON, which stays equal: it can say any character inside its texts as `\u009b`.
pub fn printable_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if is_hidden(c) && c != '\n' {
            out += &format!("\\u{:04x}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether a line of WGSL ends here, and with it a comment.
pub fn starts_new_line(c: char) -> bool {
    matches!(c, '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn is_hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Where Ponte keeps its own files: `PONTE_DATA_DIR`, or the user's folder for app data.
pub fn data_dir() -> Result<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = |name| {
        var(name).ok_or_else(|| {
            PonteError::InvalidArgument(
                "no home folder is set: name a folder in PONTE_DATA_DIR".into(),
            )
        })
    };
    Ok(if let Some(dir) = var("PONTE_DATA_DIR") {
        // A relative one would mean another folder wherever Ponte is started.
        if !dir.is_absolute() {
            return Err(PonteError::InvalidArgument(
                "PONTE_DATA_DIR must be an absolute path".into(),
            ));
        }
        dir
    } else if cfg!(target_os = "macos") {
        home("HOME")?.join("Library/Application Support/Ponte")
    } else if cfg!(windows) {
        home("LOCALAPPDATA")?.join("Ponte")
    } else if let Some(dir) = var("XDG_DATA_HOME").filter(|d| d.is_absolute()) {
        dir.join("ponte")
    } else {
        home("HOME")?.join(".local/share/ponte")
    })
}
