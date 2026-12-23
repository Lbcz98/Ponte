//! The parser copies a constant wherever its name stands, and writes out empty values. A few lines
//! can so take gigabytes before there is a module to look at. This counts it from the text.

use std::collections::HashMap;

use crate::nesting::after_comment;

/// The words and signs of a shader, with every named constant and type written out.
const MAX_WORDS: u32 = 100_000;
/// As many as fit in the largest type.
const MAX_ITEMS: u32 = 1024;

fn words(source: &str) -> Vec<String> {
    let code: Vec<char> = source.chars().collect();
    let mut words = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if let Some(end) = after_comment(&code, i) {
            i = end;
            continue;
        }
        let length = code[i..].iter().take_while(|c| c.is_alphanumeric() || **c == '_').count().max(1);
        if !code[i].is_whitespace() {
            words.push(code[i..i + length].iter().collect());
        }
        i += length;
    }
    words
}

/// What a name stands for. Names that are declared twice, in different functions, count together.
#[derive(Default)]
struct Declared<'a> {
    parts: Vec<&'a str>,
    /// The largest number that it is, if it is always just a number.
    number: Option<u32>,
    size: Size,
}

#[derive(Clone, Copy, Default)]
enum Size {
    #[default]
    Unknown,
    Counting,
    Known(u32),
}

struct Names<'a>(HashMap<&'a str, Declared<'a>>);

impl<'a> Names<'a> {
    fn of(words: &'a [String]) -> Self {
        let mut names: HashMap<&str, Declared> = HashMap::new();
        for (i, word) in words.iter().enumerate() {
            let is_struct = word == "struct";
            if !is_struct && !matches!(word.as_str(), "const" | "override" | "alias") {
                continue;
            }
            let Some(name) = words.get(i + 1) else { break };
            let end = if is_struct { "}" } else { ";" };
            let body = &words[i + 2..];
            let body = &body[..body.iter().position(|w| w == end).unwrap_or(body.len())];
            let is_new = !names.contains_key(name.as_str());
            let declared = names.entry(name).or_default();
            let number = match body.iter().position(|w| w == "=").map(|at| &body[at + 1..]) {
                Some([value]) => number(value),
                _ => None,
            };
            declared.number = if is_new { number } else { declared.number.zip(number).map(|(a, b)| a.max(b)) };
            // The name of a member is not a use of a constant with that name.
            let is_member = |at: usize| is_struct && body.get(at + 1).is_some_and(|next| next == ":");
            declared.parts.extend(body.iter().enumerate().filter(|(at, _)| !is_member(*at)).map(|(_, w)| w.as_str()));
        }
        Self(names)
    }

    /// How many words `parts` are when they are written out.
    fn size(&mut self, parts: &[&'a str]) -> Result<u32, String> {
        let mut size = 0u32;
        for (i, word) in parts.iter().enumerate() {
            let is_member = i > 0 && parts[i - 1] == ".";
            let written = match self.0.get_mut(word) {
                Some(declared) if !is_member => match declared.size {
                    Size::Known(size) => size,
                    Size::Counting => return Err(format!("`{word}` is made from something of the same name")),
                    Size::Unknown => {
                        declared.size = Size::Counting;
                        let own = std::mem::take(&mut declared.parts);
                        let size = self.size(&own)?.max(1);
                        self.0.entry(word).or_default().size = Size::Known(size);
                        size
                    }
                },
                _ => 1,
            };
            let items = if *word == "array" { self.items(&parts[i + 1..])? } else { 0 };
            size = size.saturating_add(written).saturating_add(items);
        }
        Ok(size)
    }

    /// The length in `<item, length>`, or 0 without one.
    fn items(&self, after: &[&str]) -> Result<u32, String> {
        if after.first() != Some(&"<") {
            return Ok(0);
        }
        let mut open = 0;
        let mut start = None;
        for (i, word) in after.iter().enumerate() {
            match *word {
                ";" => break,
                "<" | "(" | "[" => open += 1,
                ">" | ")" | "]" => open -= 1,
                "," if open == 1 && start.is_none() => start = Some(i + 1),
                _ => {}
            }
            if open > 0 {
                continue;
            }
            let Some(start) = start else { return Ok(0) };
            let length = after[start..i].strip_suffix(&[","]).unwrap_or(&after[start..i]);
            let length = match length {
                [word] => number(word).or_else(|| self.0.get(word)?.number),
                _ => None,
            };
            return length.filter(|n| *n <= MAX_ITEMS).ok_or_else(|| {
                format!("the length of an array is a number up to {MAX_ITEMS}, or the name of a constant that is one")
            });
        }
        Ok(0)
    }
}

fn number(word: &str) -> Option<u32> {
    let digits = word.strip_suffix(['u', 'i']).unwrap_or(word);
    match digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => digits.parse().ok(),
    }
}

/// The names that `source` gives to anything but its values in functions.
pub(crate) fn declared(source: &str) -> Vec<String> {
    let words = words(source);
    let is_declaration = |w: &str| matches!(w, "fn" | "struct" | "alias" | "const" | "override");
    let after = |pair: &[String]| is_declaration(&pair[0]).then(|| pair[1].clone());
    let variables = words.windows(5).filter(|w| w[0] == "var" && w[1] == "<" && w[3] == ">").map(|w| w[4].clone());
    words.windows(2).filter_map(after).chain(variables).collect()
}

/// Why `source` would take too much memory to parse, if it would. Counts too much rather than too little.
pub(crate) fn too_large(source: &str) -> Option<String> {
    let words = words(source);
    let mut names = Names::of(&words);
    let all: Vec<&str> = words.iter().map(String::as_str).collect();
    match names.size(&all) {
        Ok(size) if size > MAX_WORDS => Some("its constants are too large, counting every use".into()),
        Ok(_) => None,
        Err(why) => Some(why),
    }
}
