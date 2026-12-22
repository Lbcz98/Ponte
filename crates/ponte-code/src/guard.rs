//! Limits on what is read from a repository that may be hostile.

use std::path::Path;

/// Source files larger than this are not parsed.
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
/// Brackets plus chained operators that one expression may open.
const MAX_NESTING: usize = 2_000;
/// `oxc_parser` recurses once per level, so give it far more than `MAX_NESTING` needs.
const PARSER_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Whether `path`, with links followed, stays inside the already canonical `root`.
pub(crate) fn is_inside(root: &Path, path: &Path) -> bool {
    std::fs::canonicalize(path).is_ok_and(|p| p.starts_with(root))
}

/// Runs `parse` on a stack that fits `src`, or returns `None` for a source that is too large
/// or too deeply nested to parse safely.
pub(crate) fn parse_bounded<R: Send>(src: &str, parse: impl FnOnce() -> R + Send) -> Option<R> {
    if src.len() > MAX_SOURCE_BYTES || nesting(src) > MAX_NESTING {
        return None;
    }
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .stack_size(PARSER_STACK_BYTES)
            .spawn_scoped(scope, parse)
            .ok()?;
        thread.join().ok()
    })
}

/// An upper estimate of how deep a JavaScript parser recurses: open brackets, plus operators
/// since the last `,` or `;`, each of which can open a level (`!!!x`, `a=>b=>c`, `<a><b>`).
///
/// Strings and comments are skipped. A quote only starts a string where an expression can
/// start, so an apostrophe in JSX text does not hide the code after it.
fn nesting(src: &str) -> usize {
    let bytes = src.as_bytes();
    let (mut depth, mut chain, mut deepest) = (0usize, 0usize, 0usize);
    let mut previous = b';';
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = src[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| i + 2 + end + 2);
                continue;
            }
            b'"' | b'\'' if b"=([{,:?+|&;".contains(&previous) => {
                if let Some(end) = string_end(bytes, i) {
                    previous = b'a';
                    i = end + 1;
                    continue;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                depth = depth.saturating_sub(1);
                chain = 0;
            }
            b',' | b';' => chain = 0,
            b'!' | b'~' | b'-' | b'+' | b'?' | b':' | b'=' | b'<' | b'*' | b'&' | b'|' | b'^' => {
                chain += 1;
            }
            // Keywords that nest without punctuation.
            b' ' | b'\n' => {
                let head = &bytes[..i];
                if [
                    &b"typeof"[..],
                    b"void",
                    b"delete",
                    b"await",
                    b"new",
                    b"else",
                ]
                .iter()
                .any(|word| head.ends_with(word))
                {
                    chain += 1;
                }
            }
            _ => {}
        }
        deepest = deepest.max(depth + chain);
        if !b.is_ascii_whitespace() {
            previous = b;
        }
        i += 1;
    }
    deepest
}

/// The closing quote of the string that starts at `from`, if it closes on the same line.
fn string_end(bytes: &[u8], from: usize) -> Option<usize> {
    let quote = bytes[from];
    let mut i = from + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'\n' => return None,
            b if b == quote => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parses(src: &str) -> bool {
        parse_bounded(src, || {
            let alloc = oxc_allocator::Allocator::default();
            let source_type = oxc_span::SourceType::from_path("a.tsx").unwrap_or_default();
            oxc_parser::Parser::new(&alloc, src, source_type).parse().program.body.len()
        })
        .is_some()
    }

    #[test]
    fn deep_nesting_is_refused_and_the_limit_is_safe_to_parse() {
        for (open, close) in [
            ("[", "]"),
            ("(", ")"),
            ("{a:", "}"),
            ("!", ""),
            ("typeof ", ""),
            ("a=>", ""),
            ("new ", ""),
            ("a?b:", ""),
            ("<a>", "</a>"),
        ] {
            let build = |levels: usize| {
                format!("x = {}1{}", open.repeat(levels), close.repeat(levels))
            };
            assert!(!parses(&build(200_000)), "{open}");
            // Close to the limit: must parse without overflowing the stack.
            assert!(parses(&build(600)), "{open}");
        }
        assert!(parses(&format!("x = {}1{}", "[".repeat(1_990), "]".repeat(1_990))));
    }

    #[test]
    fn strings_comments_and_long_flat_files_are_not_nesting() {
        let data = "+/=".repeat(5_000);
        assert_eq!(nesting(&format!("const a = '{data}'; // {data}\n/* {data} */")), 1);
        assert!(nesting(&"export const A = { args: { a: 1, b: 2 } };\n".repeat(500)) < 20);
        // An apostrophe in JSX text must not hide what follows.
        assert!(nesting("<p>Don't {[[[[1]]]]}</p>") >= 5);
    }
}
