//! Limits on what is read from a repository that may be hostile.

use std::path::Path;

/// Source files larger than this are not parsed.
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
/// Brackets plus chained operators that one expression may open, as far as [`nesting`] sees it.
const MAX_NESTING: usize = 2_000;
/// Characters and words that can put one thing into another. The most in 12,702 files of npm
/// packages is 115,000, in a bundle.
const MAX_LEVELS: usize = 160_000;
/// `oxc_parser` recurses once per level. The most it was seen to use for one is 1.7 KB, or 6.6 KB
/// without optimization.
const STACK_BYTES_PER_LEVEL: usize = if cfg!(debug_assertions) { 10 * 1024 } else { 4 * 1024 };
/// For what is done with the result of the parser, on the same stack.
const STACK_BYTES: usize = 256 * 1024 * 1024;
/// Every name in `namespace a.b.c` is one in the one before. Dots are too common to limit them.
const STACK_BYTES_PER_DOT: usize = if cfg!(debug_assertions) { 2 * 1024 } else { 512 };

/// Whether `path`, with links followed, stays inside the already canonical `root`.
pub(crate) fn is_inside(root: &Path, path: &Path) -> bool {
    std::fs::canonicalize(path).is_ok_and(|p| p.starts_with(root))
}

/// Runs `parse` on a stack that fits `src`, or returns `None` for a source that is too large
/// or too deeply nested to parse safely.
pub(crate) fn parse_bounded<R: Send>(src: &str, parse: impl FnOnce() -> R + Send) -> Option<R> {
    if src.len() > MAX_SOURCE_BYTES {
        return None;
    }
    // Many brackets in each other take the parser very long.
    if nesting(src) > MAX_NESTING {
        return None;
    }
    parse_with_enough_stack(src, parse)
}

fn parse_with_enough_stack<R: Send>(src: &str, parse: impl FnOnce() -> R + Send) -> Option<R> {
    let levels = most_levels(src);
    if levels > MAX_LEVELS {
        return None;
    }
    let dots = src.bytes().filter(|b| *b == b'.').count();
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .stack_size(STACK_BYTES + levels * STACK_BYTES_PER_LEVEL + dots * STACK_BYTES_PER_DOT)
            .spawn_scoped(scope, parse)
            .ok()?;
        thread.join().ok()
    })
}

/// An estimate of how deep a JavaScript parser recurses: open brackets, plus operators
/// since the last `,` or `;`, each of which can open a level (`!!!x`, `a=>b=>c`, `<a><b>`).
///
/// Strings and comments are skipped. A quote only starts a string where an expression can
/// start, so an apostrophe in JSX text does not hide the code after it.
///
/// This only saves time. A file made on purpose can hide code from it, see [`most_levels`].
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
            b'!' | b'~' | b'-' | b'+' | b'?' | b':' | b'=' | b'<' | b'*' | b'&' | b'|' | b'^' => chain += 1,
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

/// More than a JavaScript parser can recurse: everything that could open a level, wherever it
/// stands. What is in a string, a comment, a regular expression or a text between tags counts, too,
/// because only the parser knows for sure what is one.
fn most_levels(src: &str) -> usize {
    let is_part = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$');
    let opens = |b: &&u8| b"([{<!~-+?:=*&|^@".contains(b);
    // Words that nest without punctuation, such as `typeof typeof x` or `class extends class`.
    let nests = |word: &&[u8]| {
        matches!(
            *word,
            b"typeof" | b"void" | b"delete" | b"await" | b"yield" | b"new" | b"else" | b"do" | b"class" | b"keyof" | b"readonly" | b"unique"
                | b"infer" | b"asserts" | b"is"
        )
    };
    let bytes = src.as_bytes();
    // A keyword can also be written as `typeo\u0066`.
    let escapes = src.matches("\\u").count();
    bytes.iter().filter(opens).count() + bytes.split(|b| !is_part(b)).filter(nests).count() + escapes
}

/// How to read a source file, by its name. A `.js` file can have elements, too.
pub(crate) fn source_type(path: &std::path::Path) -> oxc_span::SourceType {
    let found = oxc_span::SourceType::from_path(path).unwrap_or_default();
    if found.is_javascript() { found.with_jsx(true) } else { found }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parses(src: &str) -> bool {
        parse_bounded(src, parse(src)).is_some()
    }

    fn parse(src: &str) -> impl FnOnce() -> usize {
        || {
            let alloc = oxc_allocator::Allocator::default();
            let source_type = oxc_span::SourceType::from_path("a.tsx").unwrap_or_default();
            oxc_parser::Parser::new(&alloc, src, source_type).parse().program.body.len()
        }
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

    /// Each form as often as it is allowed, which is the deepest that it can get.
    #[test]
    fn the_parser_has_a_stack_for_every_source_that_is_not_refused() {
        for (open, middle, close) in [
            ("x=(", "a", ")"), ("x=[", "", "]"), ("x={a:", "1", "}"), ("!", "a", ""), ("typeof ", "a", ""), ("a=>", "a", ""),
            ("new ", "a", ""), ("a?a:", "a", ""), ("a=", "a", ""), ("a**", "a", ""), ("<a>", "", "</a>"), ("<a>{", "a", "}</a>"), ("{", "", "}"),
            ("if(a)", "a", ""), ("if(a){", "", "}"), ("()=>{", "", "}"), ("function a(){", "", "}"), ("`${", "a", "}`"), ("a(", "a", ")"),
            ("<a b={", "1", "}/>"), ("(a=", "1", ")=>1"), ("class A{a=", "1", "}"), ("x:", "a", ""), ("await ", "a", ""), ("- ", "a", ""),
            ("async()=>", "a", ""), ("a[", "a", "]"), ("if(a);else ", "a", ""), ("do ", "a", ";while(0)"), ("type A=(", "a", ")"),
            ("type A={a:", "a", "}"), ("type A=a<", "a", ">"), ("type A=a extends b?a:", "a", ""), ("type A=keyof ", "a", ""),
            ("type A=()=>", "a", ""), ("class extends ", "a", ""), ("typeo\\u0066 ", "a", ""), ("d\\u006f ", "a", ""),
            ("type A=()=>asserts a is ", "a", ""), ("@", " class A{}", ""), ("@a ", "class A{}", ""), ("let {a:", "a", "}"), ("let [", "a", "]"), ("for(;;)", "a", ""), ("try{", "", "}catch{}"), ("switch(a){case 1:", "", "}"),
        ] {
            // What only starts the first level is not repeated.
            let (start, open) = match open.split_once('=').filter(|(start, _)| start.starts_with("type ") || *start == "x") {
                Some((start, open)) => (format!("{start}="), open),
                None if open.starts_with("let ") => ("let ".to_string(), &open[4..]),
                None => (String::new(), open),
            };
            let end = if start == "let " { "=1" } else { "" };
            let build = |levels: usize| format!("{start}{}{middle}{}{end}", open.repeat(levels), close.repeat(levels));
            let per_level = most_levels(&build(2)) - most_levels(&build(1));
            // These take the parser very long.
            let most = if open == "(" { 20_000 } else { MAX_LEVELS - 100 };
            let levels = most / per_level.max(1);
            let src = build(levels.min((MAX_SOURCE_BYTES - 100) / (open.len() + close.len())));
            assert!(parse_with_enough_stack(&src, parse(&src)).is_some(), "{open}: {per_level} per level");
        }
    }

    #[test]
    fn dots_have_a_stack_too() {
        for (start, end) in [("namespace a", "{}"), ("module a", "{}"), ("x=a", ""), ("x=<a", "/>"), ("type A=a", ""), ("import x=a", "")] {
            assert!(parses(&format!("{start}{}{end}", ".b".repeat(MAX_SOURCE_BYTES / 2 - 100))), "{start}");
        }
    }

    #[test]
    fn nothing_hides_deep_nesting() {
        let deep = "(".repeat(MAX_LEVELS + 1);
        for (before, after) in [
            ("const r = /[/*]/; x = ", ""), ("x = <p>http://{", "}</p>"), ("x = <p>so: '{", "}'</p>"), ("const r = /='/; x = ", " // '"),
            ("x = `", "`"), ("// ", ""), ("x = (`)`", ""),
        ] {
            assert!(!parses(&format!("{before}{deep}{after}")), "{before}");
        }
        for word in ["typeof ", "typeof\t", "void\n", "new/**/", "class extends ", "asserts a is ", "typeo\\u0066 ", "@"] {
            assert!(!parses(&format!("x = {}a", word.repeat(MAX_LEVELS + 1))), "{word:?}");
        }
    }

    #[test]
    fn strings_comments_and_long_flat_files_are_not_nesting() {
        let data = "+/=".repeat(5_000);
        assert_eq!(nesting(&format!("const a = '{data}'; // {data}\n/* {data} */")), 1);
        assert!(nesting(&"export const A = { args: { a: 1, b: 2 } };\n".repeat(500)) < 20);
        // An apostrophe in JSX text must not hide what follows.
        assert!(nesting("<p>Don't {[[[[1]]]]}</p>") >= 5);
    }

    #[test]
    fn large_files_that_a_person_wrote_are_read() {
        for line in ["a.b().c;\n", "a.b(c.d, { e: f.g });\n", "f(() => { a.b(); });\n", "export const A = { args: { a: 1 } };\n"] {
            assert!(parses(&line.repeat(30_000)), "{line}");
        }
        assert!(parses(&format!("f(() => {{{}}})", "a.b.c(d.e);".repeat(30_000))));
        let data = "+/=".repeat(5_000);
        assert!(parses(&format!("const a = '{data}'; // {data}\n/* {data} */")));
        // Words that only look like one of those that nest.
        assert_eq!(most_levels("newest = doing.typeofs; renew$ do_it anew"), 1);
    }
}
