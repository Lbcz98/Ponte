//! The parser copies a constant wherever its name stands, and writes out empty values. A few lines
//! can so take gigabytes before there is a module to look at. This counts it from the text.

use std::collections::HashMap;

use crate::nesting::{after_comment, is_space, is_word};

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
        let length = code[i..].iter().take_while(|c| is_word(**c)).count().max(1);
        if !is_space(code[i]) {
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
    size: Size,
    is_type: bool,
    /// What it is set to, by each declaration.
    values: Vec<&'a [String]>,
    /// No more than this, if that is known.
    most: Size,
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
            let declared = names.entry(name).or_default();
            declared.is_type |= is_struct || word == "alias";
            declared.values.push(body.iter().position(|w| w == "=").map_or(&[], |at| &body[at + 1..]));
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
            // Only a type can be called, so this is a function: `const step = step(0.0, x);`.
            let is_called = parts.get(i + 1) == Some(&"(");
            let written = match self.0.get_mut(word) {
                Some(declared) if !is_member && (declared.is_type || !is_called) => match declared.size {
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
    fn items(&mut self, after: &[&str]) -> Result<u32, String> {
        if after.first() != Some(&"<") {
            return Ok(0);
        }
        let refused = || {
            format!("the length of an array is at most {MAX_ITEMS}, made of numbers and constants with + and *")
        };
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
            return self.at_most(length).filter(|n| *n <= MAX_ITEMS).ok_or_else(refused);
        }
        // It ends somewhere else than it seems to, as with `<<` in the length.
        Err(refused())
    }

    /// A number that a sum or product is not above. For numbers from 2 on, the product is not below
    /// the sum either.
    fn at_most(&mut self, value: &[&str]) -> Option<u32> {
        if let [word] = value {
            return self.word_at_most(word);
        }
        // What a function returns is not known, whatever its name also stands for.
        let is_name = |word: &str| word.starts_with(is_word);
        if value.windows(2).any(|pair| is_name(pair[0]) && pair[1] == "(") {
            return None;
        }
        let mut most = None;
        for word in value.iter().filter(|w| !matches!(**w, "+" | "*" | "(" | ")")) {
            most = Some(self.word_at_most(word)?.max(2).saturating_mul(most.unwrap_or(1)));
        }
        most
    }

    fn word_at_most(&mut self, word: &str) -> Option<u32> {
        if let Some(number) = number(word) {
            return Some(number);
        }
        let declared = self.0.get_mut(word)?;
        match declared.most {
            Size::Known(most) => return Some(most),
            Size::Counting => return None,
            Size::Unknown => declared.most = Size::Counting,
        }
        // Without an answer it stays as it is, which gives none again.
        let mut most = 0;
        for value in std::mem::take(&mut declared.values) {
            let value: Vec<&str> = value.iter().map(String::as_str).collect();
            most = most.max(self.at_most(&value)?);
        }
        self.0.get_mut(word)?.most = Size::Known(most);
        Some(most)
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
