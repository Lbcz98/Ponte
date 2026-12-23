/// How deep code may be nested, counting each operator of a chain such as `a + b + c`. The parser
/// and the drivers go through code recursively and would run out of stack.
const MAX_NESTING: usize = 400;
/// Declarations are followed recursively as well, from one to those it names.
const MAX_DECLARATIONS: usize = 400;

/// The statement, or the item of a list, being read.
#[derive(Default)]
struct Level {
    is_block: bool,
    operators: usize,
    /// The deepest part in brackets.
    inner: usize,
    /// The deepest item before this one.
    deepest: usize,
    /// A block has just ended here. Only `else` goes on with the same statement.
    after_block: bool,
}

impl Level {
    fn next_item(&mut self) {
        self.deepest = self.depth();
        (self.operators, self.inner, self.after_block) = (0, 0, false);
    }

    fn depth(&self) -> usize {
        self.deepest.max(self.operators + self.inner)
    }
}

/// Where the comment at `at` ends, if there is one.
pub(crate) fn after_comment(code: &[char], at: usize) -> Option<usize> {
    let is_newline = |c: &char| matches!(c, '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
    let mut open = 0;
    let mut i = at;
    loop {
        match code.get(i..)? {
            ['/', '/', line @ ..] if open == 0 => {
                return Some(line.iter().position(is_newline).map_or(code.len(), |n| i + 2 + n));
            }
            ['/', '*', ..] => (open, i) = (open + 1, i + 2),
            ['*', '/', ..] if open > 0 => (open, i) = (open - 1, i + 2),
            [_, ..] if open > 0 => i += 1,
            _ => return (i > at).then_some(i),
        }
        if open == 0 {
            return Some(i);
        }
    }
}

/// Why `source` is too deeply nested to be parsed, if it is. Counts too much rather than too little.
pub(crate) fn too_deep(source: &str) -> Option<String> {
    let code: Vec<char> = source.chars().collect();
    let mut levels = vec![Level { is_block: true, ..Level::default() }];
    let mut declarations = 0;
    let mut i = 0;
    while let Some(&c) = code.get(i) {
        if let Some(end) = after_comment(&code, i) {
            i = end;
            continue;
        }
        let start = i;
        let is_word = |c: &char| c.is_alphanumeric() || *c == '_';
        i += code[i..].iter().take_while(|c| is_word(c)).count().max(1);
        if c.is_whitespace() {
            continue;
        }

        let is_top = levels.len() == 1;
        let level = levels.last_mut()?;
        if level.after_block {
            if code[start..i] == ['e', 'l', 's', 'e'] {
                level.operators += 1;
                level.after_block = false;
            } else {
                level.next_item();
            }
        }
        match c {
            '(' | '[' | '{' => {
                level.operators += 1;
                levels.push(Level { is_block: c == '{', ..Level::default() });
            }
            ')' | ']' | '}' => {
                // Without its partner it is an error that the parser reports.
                let closed = if is_top { return None } else { levels.pop()? };
                let level = levels.last_mut()?;
                level.inner = level.inner.max(closed.depth());
                level.after_block = c == '}' && level.is_block;
                declarations += usize::from(levels.len() == 1 && c == '}');
            }
            ',' | ';' => {
                level.next_item();
                declarations += usize::from(is_top && c == ';');
            }
            '.' if code.get(i).is_some_and(char::is_ascii_digit) => {}
            '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '<' | '>' | '=' | '!' | '~' | '.' | '@' => {
                level.operators += 1;
            }
            _ => {}
        }
        if levels.len() > MAX_NESTING || levels.last()?.depth() > MAX_NESTING {
            return Some(format!("code is nested, or chained in one expression, at most {MAX_NESTING} deep"));
        }
        if declarations > MAX_DECLARATIONS {
            return Some(format!("a shader has at most {MAX_DECLARATIONS} declarations"));
        }
    }
    None
}
