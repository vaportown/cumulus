//! Regular expression compiler and matcher for `ignore:` exemptions, including lookarounds.

use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Compiled `ignore:` regular expression.
///
/// Patterns supported directly by the `regex` crate run on its DFA/PikeVM.
/// Patterns using lookarounds (`(?=...)`, `(?!...)`, `(?<=...)`, `(?<!...)`) use a
/// lookaround-stripped `regex::Regex` SIMD prefilter combined with a sparse-memoized
/// NFA bytecode interpreter (compiling lookbehinds in reverse so lookbehind checks never
/// scan backwards across the line).
#[derive(Clone, Debug)]
pub enum IgnorePattern {
    Standard(Regex),
    Lookaround(LookaroundRegex),
}

impl IgnorePattern {
    pub fn compile(pattern: &str) -> Result<Self, String> {
        match Regex::new(pattern) {
            Ok(re) => Ok(Self::Standard(re)),
            Err(std_err) => match LookaroundRegex::compile(pattern) {
                Ok(Some(la)) => Ok(Self::Lookaround(la)),
                Ok(None) => Err(std_err.to_string()),
                Err(la_err) => Err(la_err),
            },
        }
    }

    /// Return all non-empty match byte spans `(start, end)` in `text`.
    pub fn find_nonempty_spans(&self, text: &str) -> Vec<(usize, usize)> {
        self.find_nonempty_spans_with_work(text).0
    }

    /// Return all non-empty match byte spans `(start, end)` in `text` together with the
    /// deterministic NFA step and prefilter-call count (for complexity verification without
    /// wall-clock timing).
    pub fn find_nonempty_spans_with_work(&self, text: &str) -> (Vec<(usize, usize)>, usize) {
        match self {
            Self::Standard(re) => {
                let mut work = 1usize;
                let spans = re
                    .find_iter(text)
                    .filter_map(|m| {
                        work += 1;
                        (m.end() > m.start()).then_some((m.start(), m.end()))
                    })
                    .collect();
                (spans, work)
            }
            Self::Lookaround(la) => la.find_nonempty_spans_with_work(text),
        }
    }
}

/// True when any match of `patterns` in `text` covers `text[a..b]`.
pub fn inside_match(patterns: &[IgnorePattern], text: &str, a: usize, b: usize) -> bool {
    for pat in patterns {
        for (ms, me) in pat.find_nonempty_spans(text) {
            if ms <= a && b <= me {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Copy, Debug, Default)]
struct Flags {
    icase: bool,
    multiline: bool,
    dotall: bool,
}

#[derive(Clone, Copy, Debug)]
enum AnchorKind {
    StartLine,
    EndLine,
    StartText,
    EndText,
    WordBoundary,
    NotWordBoundary,
}

#[derive(Clone, Debug)]
enum ClassItem {
    Single(char),
    Range(char, char),
    Word,
    NotWord,
    Digit,
    NotDigit,
    Space,
    NotSpace,
}

#[derive(Clone, Debug)]
enum Ast {
    Empty,
    Literal {
        ch: char,
        icase: bool,
    },
    Dot {
        dotall: bool,
    },
    Class {
        negated: bool,
        icase: bool,
        items: Vec<ClassItem>,
    },
    Anchor(AnchorKind),
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        sub: Box<Ast>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
    Lookahead {
        positive: bool,
        sub: Box<Ast>,
    },
    Lookbehind {
        positive: bool,
        sub: Box<Ast>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
    Forward,
    Backward,
}

#[derive(Clone, Debug)]
enum Inst {
    Match,
    Char {
        ch: char,
        icase: bool,
        dir: Dir,
    },
    Dot {
        dotall: bool,
        dir: Dir,
    },
    Class {
        negated: bool,
        icase: bool,
        items: Vec<ClassItem>,
        dir: Dir,
    },
    Anchor(AnchorKind),
    Split(usize, usize),
    Jump(usize),
    Lookahead {
        positive: bool,
        sub_entry: usize,
    },
    Lookbehind {
        positive: bool,
        sub_entry: usize,
    },
}

#[derive(Clone, Debug)]
pub struct LookaroundRegex {
    insts: Vec<Inst>,
    /// Lookaround-stripped superset regex: every match of `self` is also a match of
    /// `prefilter`, so `prefilter.find_at(text, pos)` safely skips non-matching spans
    /// in SIMD/DFA linear time.
    prefilter: Option<Regex>,
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    raw: &'a str,
    depth: usize,
    look_depth: usize,
    has_lookaround: bool,
}

const MAX_REPEAT: usize = 1024;
const MAX_GROUP_DEPTH: usize = 32;
const MAX_LOOK_DEPTH: usize = 16;

impl<'a> Parser<'a> {
    fn new(raw: &'a str) -> Self {
        Self {
            chars: raw.chars().collect(),
            pos: 0,
            raw,
            depth: 0,
            look_depth: 0,
            has_lookaround: false,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_top(&mut self) -> Result<Ast, String> {
        let mut flags = Flags::default();
        let ast = self.parse_alt(&mut flags)?;
        if self.pos < self.chars.len() {
            return Err(format!("unbalanced parenthesis in {:?}", self.raw));
        }
        Ok(ast)
    }

    fn parse_alt(&mut self, flags: &mut Flags) -> Result<Ast, String> {
        let mut branches = vec![self.parse_seq(flags)?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq(flags)?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_seq(&mut self, flags: &mut Flags) -> Result<Ast, String> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            if matches!(ch, '*' | '+' | '?') {
                return Err(format!("nothing to repeat at position {}", self.pos));
            }
            if ch == '{' && self.try_parse_counted_repeat()?.is_some() {
                return Err(format!("nothing to repeat at position {}", self.pos));
            }
            let Some(atom) = self.parse_atom(flags)? else {
                continue;
            };
            let atom = self.parse_quantifier(atom)?;
            items.push(atom);
        }
        Ok(match items.len() {
            0 => Ast::Empty,
            1 => items.pop().unwrap(),
            _ => Ast::Seq(items),
        })
    }

    fn parse_quantifier(&mut self, mut atom: Ast) -> Result<Ast, String> {
        let repeat = match self.peek() {
            Some('*') => {
                self.pos += 1;
                Some((0, None))
            }
            Some('+') => {
                self.pos += 1;
                Some((1, None))
            }
            Some('?') => {
                self.pos += 1;
                Some((0, Some(1)))
            }
            Some('{') => self.try_parse_counted_repeat()?,
            _ => None,
        };
        if let Some((min, max)) = repeat {
            if matches!(
                atom,
                Ast::Anchor(_) | Ast::Lookahead { .. } | Ast::Lookbehind { .. }
            ) {
                return Err("cannot quantify an anchor or lookaround".to_owned());
            }
            let greedy = if self.peek() == Some('?') {
                self.pos += 1;
                false
            } else {
                true
            };
            if matches!(self.peek(), Some('*' | '+' | '?')) {
                return Err("multiple repeat quantifiers".to_owned());
            }
            atom = Ast::Repeat {
                sub: Box::new(atom),
                min,
                max,
                greedy,
            };
        }
        Ok(atom)
    }

    fn try_parse_counted_repeat(&mut self) -> Result<Option<(usize, Option<usize>)>, String> {
        let saved = self.pos;
        if self.next() != Some('{') {
            self.pos = saved;
            return Ok(None);
        }
        let Some(min_str) = self.take_digits() else {
            self.pos = saved;
            return Ok(None);
        };
        let min: usize = min_str
            .parse()
            .map_err(|_| "invalid repetition count".to_owned())?;
        let max = if self.peek() == Some(',') {
            self.pos += 1;
            if self.peek() == Some('}') {
                None
            } else if let Some(max_str) = self.take_digits() {
                let m: usize = max_str
                    .parse()
                    .map_err(|_| "invalid repetition count".to_owned())?;
                Some(m)
            } else {
                self.pos = saved;
                return Ok(None);
            }
        } else {
            Some(min)
        };
        if self.peek() != Some('}') {
            self.pos = saved;
            return Ok(None);
        }
        self.pos += 1;
        if min > MAX_REPEAT || max.is_some_and(|m| m > MAX_REPEAT) {
            return Err("repetition count exceeds limit".to_owned());
        }
        if let Some(m) = max
            && m < min
        {
            return Err("min repeat greater than max repeat".to_owned());
        }
        Ok(Some((min, max)))
    }

    fn take_digits(&mut self) -> Option<String> {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                s.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        (!s.is_empty()).then_some(s)
    }

    fn parse_atom(&mut self, flags: &mut Flags) -> Result<Option<Ast>, String> {
        let ch = self
            .next()
            .ok_or_else(|| "unexpected end of pattern".to_owned())?;
        match ch {
            '.' => Ok(Some(Ast::Dot {
                dotall: flags.dotall,
            })),
            '^' => Ok(Some(Ast::Anchor(if flags.multiline {
                AnchorKind::StartLine
            } else {
                AnchorKind::StartText
            }))),
            '$' => Ok(Some(Ast::Anchor(if flags.multiline {
                AnchorKind::EndLine
            } else {
                AnchorKind::EndText
            }))),
            '[' => Ok(Some(self.parse_class(*flags)?)),
            '(' => self.parse_group(flags),
            '\\' => Ok(Some(self.parse_escape(*flags)?)),
            other => Ok(Some(Ast::Literal {
                ch: other,
                icase: flags.icase,
            })),
        }
    }

    fn parse_group(&mut self, flags: &mut Flags) -> Result<Option<Ast>, String> {
        self.depth += 1;
        if self.depth > MAX_GROUP_DEPTH {
            return Err("group nesting exceeds limit".to_owned());
        }
        let res = if self.peek() == Some('?') {
            self.pos += 1;
            match self.peek() {
                Some(':') => {
                    self.pos += 1;
                    let mut sub_flags = *flags;
                    let inner = self.parse_alt(&mut sub_flags)?;
                    self.expect_close_paren()?;
                    Ok(Some(inner))
                }
                Some('=') | Some('!') => {
                    let positive = self.next() == Some('=');
                    self.has_lookaround = true;
                    self.look_depth += 1;
                    if self.look_depth > MAX_LOOK_DEPTH {
                        return Err("lookaround nesting exceeds limit".to_owned());
                    }
                    let mut sub_flags = *flags;
                    let inner = self.parse_alt(&mut sub_flags)?;
                    self.look_depth -= 1;
                    self.expect_close_paren()?;
                    Ok(Some(Ast::Lookahead {
                        positive,
                        sub: Box::new(inner),
                    }))
                }
                Some('<') => {
                    self.pos += 1;
                    match self.peek() {
                        Some('=') | Some('!') => {
                            let positive = self.next() == Some('=');
                            self.has_lookaround = true;
                            self.look_depth += 1;
                            if self.look_depth > MAX_LOOK_DEPTH {
                                return Err("lookaround nesting exceeds limit".to_owned());
                            }
                            let mut sub_flags = *flags;
                            let inner = self.parse_alt(&mut sub_flags)?;
                            self.look_depth -= 1;
                            self.expect_close_paren()?;
                            Ok(Some(Ast::Lookbehind {
                                positive,
                                sub: Box::new(inner),
                            }))
                        }
                        _ => {
                            let name = self.take_group_name()?;
                            if name.is_empty() {
                                return Err("empty group name".to_owned());
                            }
                            let mut sub_flags = *flags;
                            let inner = self.parse_alt(&mut sub_flags)?;
                            self.expect_close_paren()?;
                            Ok(Some(inner))
                        }
                    }
                }
                Some('P') => {
                    self.pos += 1;
                    if self.next() != Some('<') {
                        return Err("unsupported (?P...) construct".to_owned());
                    }
                    let name = self.take_group_name()?;
                    if name.is_empty() {
                        return Err("empty group name".to_owned());
                    }
                    let mut sub_flags = *flags;
                    let inner = self.parse_alt(&mut sub_flags)?;
                    self.expect_close_paren()?;
                    Ok(Some(inner))
                }
                _ => {
                    let mut sub_flags = *flags;
                    self.parse_inline_flags(&mut sub_flags)?;
                    match self.next() {
                        Some(')') => {
                            *flags = sub_flags;
                            Ok(None)
                        }
                        Some(':') => {
                            let inner = self.parse_alt(&mut sub_flags)?;
                            self.expect_close_paren()?;
                            Ok(Some(inner))
                        }
                        _ => Err("invalid inline flag group".to_owned()),
                    }
                }
            }
        } else {
            let mut sub_flags = *flags;
            let inner = self.parse_alt(&mut sub_flags)?;
            self.expect_close_paren()?;
            Ok(Some(inner))
        };
        self.depth -= 1;
        res
    }

    fn take_group_name(&mut self) -> Result<String, String> {
        let mut name = String::new();
        while let Some(c) = self.next() {
            if c == '>' {
                return Ok(name);
            }
            if c.is_alphanumeric() || c == '_' {
                name.push(c);
            } else {
                return Err("invalid character in group name".to_owned());
            }
        }
        Err("unclosed group name".to_owned())
    }

    fn parse_inline_flags(&mut self, flags: &mut Flags) -> Result<(), String> {
        let mut value = true;
        let mut saw_any = false;
        while let Some(c) = self.peek() {
            if c == ')' || c == ':' {
                break;
            }
            self.pos += 1;
            saw_any = true;
            match c {
                '-' => value = false,
                'i' => flags.icase = value,
                'm' => flags.multiline = value,
                's' => flags.dotall = value,
                'u' => {}
                _ => return Err(format!("unsupported inline flag {c:?}")),
            }
        }
        if !saw_any {
            return Err("empty (?...) flag specifier".to_owned());
        }
        Ok(())
    }

    fn expect_close_paren(&mut self) -> Result<(), String> {
        if self.next() == Some(')') {
            Ok(())
        } else {
            Err("unclosed group '('".to_owned())
        }
    }

    fn parse_escape(&mut self, flags: Flags) -> Result<Ast, String> {
        let ch = self
            .next()
            .ok_or_else(|| "trailing backslash in pattern".to_owned())?;
        Ok(match ch {
            'b' => Ast::Anchor(AnchorKind::WordBoundary),
            'B' => Ast::Anchor(AnchorKind::NotWordBoundary),
            'A' => Ast::Anchor(AnchorKind::StartText),
            'Z' | 'z' => Ast::Anchor(AnchorKind::EndText),
            'w' => Ast::Class {
                negated: false,
                icase: false,
                items: vec![ClassItem::Word],
            },
            'W' => Ast::Class {
                negated: false,
                icase: false,
                items: vec![ClassItem::NotWord],
            },
            'd' => Ast::Class {
                negated: false,
                icase: false,
                items: vec![ClassItem::Digit],
            },
            'D' => Ast::Class {
                negated: false,
                icase: false,
                items: vec![ClassItem::NotDigit],
            },
            's' => Ast::Class {
                negated: false,
                icase: false,
                items: vec![ClassItem::Space],
            },
            'S' => Ast::Class {
                negated: false,
                icase: false,
                items: vec![ClassItem::NotSpace],
            },
            'n' => Ast::Literal {
                ch: '\n',
                icase: false,
            },
            'r' => Ast::Literal {
                ch: '\r',
                icase: false,
            },
            't' => Ast::Literal {
                ch: '\t',
                icase: false,
            },
            'x' => Ast::Literal {
                ch: self.parse_hex_char(2)?,
                icase: flags.icase,
            },
            'u' => Ast::Literal {
                ch: self.parse_hex_char(4)?,
                icase: flags.icase,
            },
            c if c.is_ascii_alphanumeric() => {
                return Err(format!("unsupported escape \\{c}"));
            }
            lit => Ast::Literal {
                ch: lit,
                icase: flags.icase,
            },
        })
    }

    fn parse_hex_char(&mut self, digits: usize) -> Result<char, String> {
        let mut hex = String::with_capacity(digits);
        for _ in 0..digits {
            let c = self
                .next()
                .ok_or_else(|| "incomplete hex escape".to_owned())?;
            if !c.is_ascii_hexdigit() {
                return Err("invalid hex escape".to_owned());
            }
            hex.push(c);
        }
        let code = u32::from_str_radix(&hex, 16).map_err(|_| "invalid hex escape".to_owned())?;
        char::from_u32(code).ok_or_else(|| "invalid Unicode scalar value".to_owned())
    }

    fn parse_class(&mut self, flags: Flags) -> Result<Ast, String> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        while let Some(c) = self.peek() {
            if c == ']' && !first {
                self.pos += 1;
                return Ok(Ast::Class {
                    negated,
                    icase: flags.icase,
                    items,
                });
            }
            first = false;
            let item = self.parse_class_atom()?;
            if let ClassItem::Single(lo) = item
                && self.peek() == Some('-')
                && self.chars.get(self.pos + 1) != Some(&']')
            {
                self.pos += 1;
                let next_item = self.parse_class_atom()?;
                let ClassItem::Single(hi) = next_item else {
                    return Err("invalid character class range".to_owned());
                };
                if lo > hi {
                    return Err("reversed character class range".to_owned());
                }
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(item);
            }
        }
        Err("unclosed character class '['".to_owned())
    }

    fn parse_class_atom(&mut self) -> Result<ClassItem, String> {
        let c = self
            .next()
            .ok_or_else(|| "unclosed character class '['".to_owned())?;
        if c != '\\' {
            return Ok(ClassItem::Single(c));
        }
        let esc = self
            .next()
            .ok_or_else(|| "trailing backslash in character class".to_owned())?;
        Ok(match esc {
            'w' => ClassItem::Word,
            'W' => ClassItem::NotWord,
            'd' => ClassItem::Digit,
            'D' => ClassItem::NotDigit,
            's' => ClassItem::Space,
            'S' => ClassItem::NotSpace,
            'n' => ClassItem::Single('\n'),
            'r' => ClassItem::Single('\r'),
            't' => ClassItem::Single('\t'),
            'x' => ClassItem::Single(self.parse_hex_char(2)?),
            'u' => ClassItem::Single(self.parse_hex_char(4)?),
            other if other.is_ascii_alphanumeric() => {
                return Err(format!("unsupported class escape \\{other}"));
            }
            lit => ClassItem::Single(lit),
        })
    }
}

/// Render `ast` as a standard `regex::Regex` pattern with all lookarounds erased.
fn ast_to_prefilter(ast: &Ast, out: &mut String) {
    match ast {
        Ast::Empty | Ast::Lookahead { .. } | Ast::Lookbehind { .. } => {}
        Ast::Literal { ch, icase } => {
            if *icase && ch.is_alphabetic() {
                out.push_str("(?i:");
                out.push_str(&regex::escape(&ch.to_string()));
                out.push(')');
            } else {
                out.push_str(&regex::escape(&ch.to_string()));
            }
        }
        Ast::Dot { dotall } => {
            if *dotall {
                out.push_str("(?s:.)");
            } else {
                out.push('.');
            }
        }
        Ast::Class {
            negated,
            icase,
            items,
        } => {
            if *icase {
                out.push_str("(?i:");
            }
            out.push('[');
            if *negated {
                out.push('^');
            }
            for item in items {
                match *item {
                    ClassItem::Single(c) => out.push_str(&escape_class_char(c)),
                    ClassItem::Range(lo, hi) => {
                        out.push_str(&escape_class_char(lo));
                        out.push('-');
                        out.push_str(&escape_class_char(hi));
                    }
                    ClassItem::Word => out.push_str(r"\w"),
                    ClassItem::NotWord => out.push_str(r"\W"),
                    ClassItem::Digit => out.push_str(r"\d"),
                    ClassItem::NotDigit => out.push_str(r"\D"),
                    ClassItem::Space => out.push_str(r"\s"),
                    ClassItem::NotSpace => out.push_str(r"\S"),
                }
            }
            out.push(']');
            if *icase {
                out.push(')');
            }
        }
        Ast::Anchor(kind) => match kind {
            AnchorKind::StartText => out.push_str(r"\A"),
            AnchorKind::EndText => out.push_str(r"\z"),
            AnchorKind::StartLine => out.push_str("(?m:^)"),
            AnchorKind::EndLine => out.push_str("(?m:$)"),
            AnchorKind::WordBoundary => out.push_str(r"\b"),
            AnchorKind::NotWordBoundary => out.push_str(r"\B"),
        },
        Ast::Seq(parts) => {
            for p in parts {
                ast_to_prefilter(p, out);
            }
        }
        Ast::Alt(branches) => {
            out.push_str("(?:");
            for (i, b) in branches.iter().enumerate() {
                if i > 0 {
                    out.push('|');
                }
                ast_to_prefilter(b, out);
            }
            out.push(')');
        }
        Ast::Repeat {
            sub,
            min,
            max,
            greedy,
        } => {
            let mut inner = String::new();
            ast_to_prefilter(sub, &mut inner);
            if inner.is_empty() {
                return;
            }
            out.push_str("(?:");
            out.push_str(&inner);
            out.push(')');
            match (*min, *max) {
                (0, None) => out.push('*'),
                (1, None) => out.push('+'),
                (0, Some(1)) => out.push('?'),
                (n, Some(m)) if n == m => out.push_str(&format!("{{{n}}}")),
                (n, None) => out.push_str(&format!("{{{n},}}")),
                (n, Some(m)) => out.push_str(&format!("{{{n},{m}}}")),
            }
            if !*greedy {
                out.push('?');
            }
        }
    }
}

fn escape_class_char(c: char) -> String {
    match c {
        '\\' | '[' | ']' | '-' | '^' | '&' | '~' => format!("\\{c}"),
        '\n' => r"\n".to_owned(),
        '\r' => r"\r".to_owned(),
        '\t' => r"\t".to_owned(),
        other => other.to_string(),
    }
}

const MAX_INSTS: usize = 16_384;

fn push_inst(insts: &mut Vec<Inst>, inst: Inst) -> Result<usize, String> {
    if insts.len() >= MAX_INSTS {
        return Err(format!(
            "compiled pattern exceeds {MAX_INSTS}-instruction limit"
        ));
    }
    let pc = insts.len();
    insts.push(inst);
    Ok(pc)
}

#[derive(Clone, Copy)]
enum FrameStep {
    Enter,
    AfterSingle,
    AfterSplitFirst { second_pc: usize },
    AfterSplitSecond,
    AfterLookaround { positive: bool },
}

struct Frame {
    pc: usize,
    pos: usize,
    step: FrameStep,
    cycle_depth: Option<usize>,
}

fn merge_cycle(a: Option<usize>, b: Option<usize>, depth: usize) -> Option<usize> {
    let fa = a.filter(|&d| d < depth);
    let fb = b.filter(|&d| d < depth);
    match (fa, fb) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

enum MemoStore {
    Dense {
        stride: usize,
        memo: Vec<u32>,
        in_progress: Vec<u32>,
    },
    Sparse {
        memo: HashMap<(usize, usize), Option<usize>>,
        in_progress: HashMap<(usize, usize), usize>,
    },
}

const MAX_DENSE_STATES: usize = 2_097_152;

impl MemoStore {
    fn new(num_insts: usize, text_len: usize) -> Self {
        let stride = text_len.saturating_add(1);
        if text_len < (u32::MAX as usize - 2)
            && let Some(total) = num_insts.checked_mul(stride)
            && total <= MAX_DENSE_STATES
        {
            Self::Dense {
                stride,
                memo: vec![0; total],
                in_progress: vec![0; total],
            }
        } else {
            Self::Sparse {
                memo: HashMap::new(),
                in_progress: HashMap::new(),
            }
        }
    }

    #[inline]
    fn get_memo(&self, pc: usize, pos: usize) -> Option<Option<usize>> {
        match self {
            Self::Dense { stride, memo, .. } => match memo[pc * stride + pos] {
                0 => None,
                1 => Some(None),
                v => Some(Some((v - 2) as usize)),
            },
            Self::Sparse { memo, .. } => memo.get(&(pc, pos)).copied(),
        }
    }

    #[inline]
    fn set_memo(&mut self, pc: usize, pos: usize, val: Option<usize>) {
        match self {
            Self::Dense { stride, memo, .. } => {
                memo[pc * *stride + pos] = match val {
                    None => 1,
                    Some(end) => (end as u32) + 2,
                };
            }
            Self::Sparse { memo, .. } => {
                memo.insert((pc, pos), val);
            }
        }
    }

    #[inline]
    fn get_in_progress(&self, pc: usize, pos: usize) -> Option<usize> {
        match self {
            Self::Dense {
                stride,
                in_progress,
                ..
            } => match in_progress[pc * stride + pos] {
                0 => None,
                v => Some((v - 1) as usize),
            },
            Self::Sparse { in_progress, .. } => in_progress.get(&(pc, pos)).copied(),
        }
    }

    #[inline]
    fn insert_in_progress(&mut self, pc: usize, pos: usize, depth: usize) {
        match self {
            Self::Dense {
                stride,
                in_progress,
                ..
            } => {
                in_progress[pc * *stride + pos] = (depth as u32) + 1;
            }
            Self::Sparse { in_progress, .. } => {
                in_progress.insert((pc, pos), depth);
            }
        }
    }

    #[inline]
    fn remove_in_progress(&mut self, pc: usize, pos: usize) {
        match self {
            Self::Dense {
                stride,
                in_progress,
                ..
            } => {
                in_progress[pc * *stride + pos] = 0;
            }
            Self::Sparse { in_progress, .. } => {
                in_progress.remove(&(pc, pos));
            }
        }
    }
}

impl LookaroundRegex {
    fn compile(pattern: &str) -> Result<Option<Self>, String> {
        let mut parser = Parser::new(pattern);
        let ast = parser.parse_top()?;
        if !parser.has_lookaround {
            return Ok(None);
        }
        let mut insts = Vec::new();
        Self::emit_ast(&ast, &mut insts, Dir::Forward)?;
        push_inst(&mut insts, Inst::Match)?;

        let mut pre_str = String::new();
        ast_to_prefilter(&ast, &mut pre_str);
        let prefilter = (!pre_str.is_empty())
            .then(|| Regex::new(&pre_str).ok())
            .flatten()
            .filter(|re| !re.is_match(""));

        Ok(Some(Self { insts, prefilter }))
    }

    fn emit_ast(ast: &Ast, insts: &mut Vec<Inst>, dir: Dir) -> Result<(), String> {
        match ast {
            Ast::Empty => {}
            Ast::Literal { ch, icase } => {
                push_inst(
                    insts,
                    Inst::Char {
                        ch: *ch,
                        icase: *icase,
                        dir,
                    },
                )?;
            }
            Ast::Dot { dotall } => {
                push_inst(
                    insts,
                    Inst::Dot {
                        dotall: *dotall,
                        dir,
                    },
                )?;
            }
            Ast::Class {
                negated,
                icase,
                items,
            } => {
                push_inst(
                    insts,
                    Inst::Class {
                        negated: *negated,
                        icase: *icase,
                        items: items.clone(),
                        dir,
                    },
                )?;
            }
            Ast::Anchor(kind) => {
                push_inst(insts, Inst::Anchor(*kind))?;
            }
            Ast::Seq(parts) => {
                if dir == Dir::Forward {
                    for p in parts {
                        Self::emit_ast(p, insts, dir)?;
                    }
                } else {
                    for p in parts.iter().rev() {
                        Self::emit_ast(p, insts, dir)?;
                    }
                }
            }
            Ast::Alt(branches) => {
                let mut end_jumps = Vec::with_capacity(branches.len());
                for (i, branch) in branches.iter().enumerate() {
                    if i + 1 < branches.len() {
                        let split_pc = push_inst(insts, Inst::Split(0, 0))?;
                        let branch_pc = insts.len();
                        Self::emit_ast(branch, insts, dir)?;
                        let jump_pc = push_inst(insts, Inst::Jump(0))?;
                        end_jumps.push(jump_pc);
                        let next_pc = insts.len();
                        insts[split_pc] = Inst::Split(branch_pc, next_pc);
                    } else {
                        Self::emit_ast(branch, insts, dir)?;
                    }
                }
                let after = insts.len();
                for j in end_jumps {
                    insts[j] = Inst::Jump(after);
                }
            }
            Ast::Repeat {
                sub,
                min,
                max,
                greedy,
            } => {
                for _ in 0..*min {
                    Self::emit_ast(sub, insts, dir)?;
                }
                match max {
                    Some(m) if *m == *min => {}
                    Some(m) => {
                        for _ in *min..*m {
                            let split_pc = push_inst(insts, Inst::Split(0, 0))?;
                            let body_pc = insts.len();
                            Self::emit_ast(sub, insts, dir)?;
                            let after_pc = insts.len();
                            insts[split_pc] = if *greedy {
                                Inst::Split(body_pc, after_pc)
                            } else {
                                Inst::Split(after_pc, body_pc)
                            };
                        }
                    }
                    None => {
                        let loop_pc = push_inst(insts, Inst::Split(0, 0))?;
                        let body_pc = insts.len();
                        Self::emit_ast(sub, insts, dir)?;
                        push_inst(insts, Inst::Jump(loop_pc))?;
                        let after_pc = insts.len();
                        insts[loop_pc] = if *greedy {
                            Inst::Split(body_pc, after_pc)
                        } else {
                            Inst::Split(after_pc, body_pc)
                        };
                    }
                }
            }
            Ast::Lookahead { positive, sub } => {
                let jump_over = push_inst(insts, Inst::Jump(0))?;
                let sub_entry = insts.len();
                Self::emit_ast(sub, insts, Dir::Forward)?;
                push_inst(insts, Inst::Match)?;
                let after = insts.len();
                insts[jump_over] = Inst::Jump(after);
                push_inst(
                    insts,
                    Inst::Lookahead {
                        positive: *positive,
                        sub_entry,
                    },
                )?;
            }
            Ast::Lookbehind { positive, sub } => {
                let jump_over = push_inst(insts, Inst::Jump(0))?;
                let sub_entry = insts.len();
                // Compile lookbehind in reverse so matching starts at `pos` and walks backwards!
                Self::emit_ast(sub, insts, Dir::Backward)?;
                push_inst(insts, Inst::Match)?;
                let after = insts.len();
                insts[jump_over] = Inst::Jump(after);
                push_inst(
                    insts,
                    Inst::Lookbehind {
                        positive: *positive,
                        sub_entry,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub fn find_nonempty_spans_with_work(&self, text: &str) -> (Vec<(usize, usize)>, usize) {
        let mut out = Vec::new();
        let mut work = 0usize;
        // Lazily allocated line-wide memoization table `(pc, byte_offset) -> Option<match_end>`.
        // Because the NFA is stateless (no captures or backreferences), every `(pc, pos)`
        // outcome is invariant across all candidate start positions on `text`, bounding
        // total work across the entire line to `O(|insts| * text.len())`.
        let mut store: Option<MemoStore> = None;
        let mut stack: Vec<Frame> = Vec::new();
        let mut prefilter_covered_until = 0usize;
        let mut pos = 0;
        while pos <= text.len() {
            work += 1;
            if let Some(ref pre) = self.prefilter
                && pos >= prefilter_covered_until
            {
                work += 1;
                let Some(cand) = pre.find_at(text, pos) else {
                    break;
                };
                if cand.start() > pos {
                    pos = cand.start();
                }
                prefilter_covered_until = cand.end().max(pos + 1);
            }
            let memo_store =
                store.get_or_insert_with(|| MemoStore::new(self.insts.len(), text.len()));
            if let Some(end) = self.eval_at(0, text, pos, memo_store, &mut stack, &mut work)
                && end > pos
            {
                out.push((pos, end));
                pos = end;
                continue;
            }
            let Some(next_ch) = text[pos..].chars().next() else {
                break;
            };
            pos += next_ch.len_utf8();
        }
        (out, work)
    }

    fn eval_at(
        &self,
        entry_pc: usize,
        text: &str,
        start_pos: usize,
        store: &mut MemoStore,
        stack: &mut Vec<Frame>,
        work: &mut usize,
    ) -> Option<usize> {
        *work += 1;
        if let Some(cached) = store.get_memo(entry_pc, start_pos) {
            return cached;
        }
        stack.clear();
        stack.push(Frame {
            pc: entry_pc,
            pos: start_pos,
            step: FrameStep::Enter,
            cycle_depth: None,
        });
        let mut last_res: Option<usize> = None;
        let mut last_cycle: Option<usize> = None;

        while let Some(depth) = stack.len().checked_sub(1) {
            *work += 1;
            let pc = stack[depth].pc;
            let pos = stack[depth].pos;
            let step = stack[depth].step;

            match step {
                FrameStep::Enter => {
                    if let Some(cached) = store.get_memo(pc, pos) {
                        last_res = cached;
                        last_cycle = None;
                        stack.pop();
                        continue;
                    }
                    if let Some(anc_depth) = store.get_in_progress(pc, pos) {
                        last_res = None;
                        last_cycle = Some(anc_depth);
                        stack.pop();
                        continue;
                    }
                    store.insert_in_progress(pc, pos, depth);
                    match &self.insts[pc] {
                        Inst::Match => {
                            store.remove_in_progress(pc, pos);
                            store.set_memo(pc, pos, Some(pos));
                            last_res = Some(pos);
                            last_cycle = None;
                            stack.pop();
                        }
                        Inst::Jump(target) => {
                            stack[depth].step = FrameStep::AfterSingle;
                            stack.push(Frame {
                                pc: *target,
                                pos,
                                step: FrameStep::Enter,
                                cycle_depth: None,
                            });
                        }
                        Inst::Split(first, second) => {
                            stack[depth].step = FrameStep::AfterSplitFirst { second_pc: *second };
                            stack.push(Frame {
                                pc: *first,
                                pos,
                                step: FrameStep::Enter,
                                cycle_depth: None,
                            });
                        }
                        Inst::Char { ch, icase, dir } => {
                            let next_pos = if *dir == Dir::Forward {
                                text[pos..]
                                    .chars()
                                    .next()
                                    .filter(|&c| chars_equal(c, *ch, *icase))
                                    .map(|c| pos + c.len_utf8())
                            } else {
                                text[..pos]
                                    .chars()
                                    .next_back()
                                    .filter(|&c| chars_equal(c, *ch, *icase))
                                    .map(|c| pos - c.len_utf8())
                            };
                            if let Some(np) = next_pos {
                                stack[depth].step = FrameStep::AfterSingle;
                                stack.push(Frame {
                                    pc: pc + 1,
                                    pos: np,
                                    step: FrameStep::Enter,
                                    cycle_depth: None,
                                });
                            } else {
                                store.remove_in_progress(pc, pos);
                                store.set_memo(pc, pos, None);
                                last_res = None;
                                last_cycle = None;
                                stack.pop();
                            }
                        }
                        Inst::Dot { dotall, dir } => {
                            let next_pos = if *dir == Dir::Forward {
                                text[pos..]
                                    .chars()
                                    .next()
                                    .filter(|&c| *dotall || c != '\n')
                                    .map(|c| pos + c.len_utf8())
                            } else {
                                text[..pos]
                                    .chars()
                                    .next_back()
                                    .filter(|&c| *dotall || c != '\n')
                                    .map(|c| pos - c.len_utf8())
                            };
                            if let Some(np) = next_pos {
                                stack[depth].step = FrameStep::AfterSingle;
                                stack.push(Frame {
                                    pc: pc + 1,
                                    pos: np,
                                    step: FrameStep::Enter,
                                    cycle_depth: None,
                                });
                            } else {
                                store.remove_in_progress(pc, pos);
                                store.set_memo(pc, pos, None);
                                last_res = None;
                                last_cycle = None;
                                stack.pop();
                            }
                        }
                        Inst::Class {
                            negated,
                            icase,
                            items,
                            dir,
                        } => {
                            let next_pos = if *dir == Dir::Forward {
                                text[pos..]
                                    .chars()
                                    .next()
                                    .filter(|&c| {
                                        items.iter().any(|it| class_item_matches(it, c, *icase))
                                            != *negated
                                    })
                                    .map(|c| pos + c.len_utf8())
                            } else {
                                text[..pos]
                                    .chars()
                                    .next_back()
                                    .filter(|&c| {
                                        items.iter().any(|it| class_item_matches(it, c, *icase))
                                            != *negated
                                    })
                                    .map(|c| pos - c.len_utf8())
                            };
                            if let Some(np) = next_pos {
                                stack[depth].step = FrameStep::AfterSingle;
                                stack.push(Frame {
                                    pc: pc + 1,
                                    pos: np,
                                    step: FrameStep::Enter,
                                    cycle_depth: None,
                                });
                            } else {
                                store.remove_in_progress(pc, pos);
                                store.set_memo(pc, pos, None);
                                last_res = None;
                                last_cycle = None;
                                stack.pop();
                            }
                        }
                        Inst::Anchor(kind) => {
                            if anchor_holds(*kind, text, pos) {
                                stack[depth].step = FrameStep::AfterSingle;
                                stack.push(Frame {
                                    pc: pc + 1,
                                    pos,
                                    step: FrameStep::Enter,
                                    cycle_depth: None,
                                });
                            } else {
                                store.remove_in_progress(pc, pos);
                                store.set_memo(pc, pos, None);
                                last_res = None;
                                last_cycle = None;
                                stack.pop();
                            }
                        }
                        Inst::Lookahead {
                            positive,
                            sub_entry,
                        }
                        | Inst::Lookbehind {
                            positive,
                            sub_entry,
                        } => {
                            stack[depth].step = FrameStep::AfterLookaround {
                                positive: *positive,
                            };
                            stack.push(Frame {
                                pc: *sub_entry,
                                pos,
                                step: FrameStep::Enter,
                                cycle_depth: None,
                            });
                        }
                    }
                }
                FrameStep::AfterSingle => {
                    let cyc = merge_cycle(stack[depth].cycle_depth, last_cycle, depth);
                    store.remove_in_progress(pc, pos);
                    if last_res.is_some() || cyc.is_none() {
                        store.set_memo(pc, pos, last_res);
                    }
                    last_cycle = cyc;
                    stack.pop();
                }
                FrameStep::AfterSplitFirst { second_pc } => {
                    let cyc = merge_cycle(stack[depth].cycle_depth, last_cycle, depth);
                    stack[depth].cycle_depth = cyc;
                    if last_res.is_some() {
                        store.remove_in_progress(pc, pos);
                        store.set_memo(pc, pos, last_res);
                        last_cycle = cyc;
                        stack.pop();
                    } else {
                        stack[depth].step = FrameStep::AfterSplitSecond;
                        stack.push(Frame {
                            pc: second_pc,
                            pos,
                            step: FrameStep::Enter,
                            cycle_depth: None,
                        });
                    }
                }
                FrameStep::AfterSplitSecond => {
                    let cyc = merge_cycle(stack[depth].cycle_depth, last_cycle, depth);
                    store.remove_in_progress(pc, pos);
                    if last_res.is_some() || cyc.is_none() {
                        store.set_memo(pc, pos, last_res);
                    }
                    last_cycle = cyc;
                    stack.pop();
                }
                FrameStep::AfterLookaround { positive } => {
                    let cyc = merge_cycle(stack[depth].cycle_depth, last_cycle, depth);
                    stack[depth].cycle_depth = cyc;
                    let hit = last_res.is_some();
                    if hit == positive {
                        stack[depth].step = FrameStep::AfterSingle;
                        stack.push(Frame {
                            pc: pc + 1,
                            pos,
                            step: FrameStep::Enter,
                            cycle_depth: None,
                        });
                    } else {
                        store.remove_in_progress(pc, pos);
                        if cyc.is_none() {
                            store.set_memo(pc, pos, None);
                        }
                        last_res = None;
                        last_cycle = cyc;
                        stack.pop();
                    }
                }
            }
        }
        last_res
    }
}

static WORD_CHAR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\w$").unwrap());
static DECIMAL_DIGIT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d$").unwrap());

fn is_word_char(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_alphanumeric() || ch == '_'
    } else {
        WORD_CHAR_RE.is_match(ch.encode_utf8(&mut [0; 4]))
    }
}

fn is_decimal_digit(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_digit()
    } else {
        DECIMAL_DIGIT_RE.is_match(ch.encode_utf8(&mut [0; 4]))
    }
}

fn chars_equal(a: char, b: char, icase: bool) -> bool {
    if a == b {
        return true;
    }
    if !icase {
        return false;
    }
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(&b)
    } else {
        a.to_lowercase().eq(b.to_lowercase())
    }
}

fn class_item_matches(item: &ClassItem, ch: char, icase: bool) -> bool {
    match *item {
        ClassItem::Single(target) => chars_equal(ch, target, icase),
        ClassItem::Range(lo, hi) => {
            if (lo..=hi).contains(&ch) {
                return true;
            }
            if !icase {
                return false;
            }
            ch.to_lowercase().any(|lc| (lo..=hi).contains(&lc))
                || ch.to_uppercase().any(|uc| (lo..=hi).contains(&uc))
        }
        ClassItem::Word => is_word_char(ch),
        ClassItem::NotWord => !is_word_char(ch),
        ClassItem::Digit => is_decimal_digit(ch),
        ClassItem::NotDigit => !is_decimal_digit(ch),
        ClassItem::Space => ch.is_whitespace(),
        ClassItem::NotSpace => !ch.is_whitespace(),
    }
}

fn anchor_holds(kind: AnchorKind, text: &str, pos: usize) -> bool {
    let prev = text[..pos].chars().next_back();
    let next = text[pos..].chars().next();
    match kind {
        AnchorKind::StartText => pos == 0,
        AnchorKind::EndText => pos == text.len(),
        AnchorKind::StartLine => pos == 0 || prev == Some('\n'),
        AnchorKind::EndLine => pos == text.len() || next == Some('\n'),
        AnchorKind::WordBoundary => {
            prev.is_some_and(is_word_char) != next.is_some_and(is_word_char)
        }
        AnchorKind::NotWordBoundary => {
            prev.is_some_and(is_word_char) == next.is_some_and(is_word_char)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::words::{matches, words};

    fn count_unignored(line: &str, retired: &str, patterns: &[IgnorePattern]) -> usize {
        words(line)
            .into_iter()
            .filter(|(w, a, b)| matches(w, retired) && !inside_match(patterns, line, *a, *b))
            .count()
    }

    #[test]
    fn real_glossary_patterns_match_reference_trial() {
        let harness_patterns: Vec<_> = [
            r"(?i)vapor\.town account",
            r"(?i)(?<![-\w])(?:billing|cloud|user|github|stripe|apple|google|openai|anthropic) accounts?\b",
            r"\baccount/(?:read|rateLimits|rateLimitResetCredit|login|logout|updated)\b",
        ]
        .into_iter()
        .map(|p| IgnorePattern::compile(p).unwrap())
        .collect();

        let session_patterns: Vec<_> = [
            r"\bTask(?=\s*[{<(.@])",
            r"\bTask(?:Group|Local|Priority|Handle)\b|\bwith(?:Throwing)?TaskGroup\b|\bwithTaskCancellationHandler\b|\baddTask\b|\bBG\w*Task\w*|\bdataTask\b",
            r"\b[a-z]\w*Task(?=\s*[?!]?\s*(?:\.cancel\(|\.value\b|==?\s*nil\b|=\s*Task\b|:\s*Task\b))",
            r"\btask(?=\s*:\s*Task\b)",
            r"^\s*\.task\s*[{(]",
            r"\btokio::task\b|\btask::(?:spawn\w*|yield_now|JoinHandle|block_in_place|JoinSet|LocalSet)\b",
            r"(?i)\bforum[ _]+(?:active[ _])?tasks?\b|forum_+(?:active_)?tasks?\w*|\bForumTasks?\w*|\btask[ _-]claims?\b",
            r"\btask[-_](?:notification|complete)\b",
            r"(?i)\btask[- ]list[- ]items?\b|\bmd-task\w*",
        ]
        .into_iter()
        .map(|p| IgnorePattern::compile(p).unwrap())
        .collect();

        let cases = [
            ("let id = resp.task.id;", "task", 1),
            ("Task { await store.focusTask(task) }", "task", 2),
            ("    .task { await load() }", "task", 0),
            ("reaperTask?.cancel()", "task", 0),
            ("indexTask = nil", "task", 0),
            ("tokio::task::spawn(async move {})", "task", 0),
            ("for t in forum_tasks {", "task", 0),
            ("let rows = ForumTask::list();", "task", 0),
            (
                "settle those before anything reads the task list",
                "task",
                1,
            ),
            ("handle the task-notification event", "task", 0),
            (
                "try await withThrowingTaskGroup(of: Int.self) { group in",
                "task",
                0,
            ),
            (
                "Selects the best fallback tier for a cross-provider account",
                "account",
                1,
            ),
            ("an eligible provider account", "account", 1),
            ("the codex account/read method", "account", 0),
            ("sign in to the vapor.town account", "account", 0),
            ("Two account records", "account", 1),
            ("sign in to your GitHub account", "account", 0),
            ("a non-billing account", "account", 1),
        ];

        for (line, name, want) in cases {
            let pats = if name == "account" {
                &harness_patterns
            } else {
                &session_patterns
            };
            assert_eq!(count_unignored(line, name, pats), want, "{line}");
        }
    }

    #[test]
    fn rejects_invalid_patterns_and_scans_large_single_line_json_in_milliseconds() {
        for bad in [
            "(unclosed",
            "[unclosed",
            "*leading",
            "a\\",
            "(?=",
            "(?<=a",
            "(?=a)(((b{1024}){1024}){1024})",
        ] {
            assert!(
                IgnorePattern::compile(bad).is_err(),
                "expected error for {bad}"
            );
        }
        // Pathological nested quantifier with lookahead finishes in linear O(|insts| * N) steps via memoization.
        let pat = IgnorePattern::compile(r"(a+)+b(?=!)").unwrap();
        let line = format!("{}c!", "a".repeat(200));
        let (nested_spans, nested_work) = pat.find_nonempty_spans_with_work(&line);
        assert!(nested_spans.is_empty());
        assert!(
            nested_work <= 40 * line.len(),
            "nested quantifier took {nested_work} NFA steps on {} bytes",
            line.len()
        );

        // Pathological lookahead `(?=.*z)b*` and `(?=.*z)b+` across a 50 KB single line stay strictly linear O(N).
        let pat_50k = IgnorePattern::compile(r"(?=.*z)b*").unwrap();
        let pat_50k_plus = IgnorePattern::compile(r"(?=.*z)b+").unwrap();
        let line_50k = format!("old {}", "b".repeat(50_000));
        let (spans_star, work_star) = pat_50k.find_nonempty_spans_with_work(&line_50k);
        let (spans_plus, work_plus) = pat_50k_plus.find_nonempty_spans_with_work(&line_50k);
        assert!(spans_star.is_empty());
        assert!(spans_plus.is_empty());
        assert!(
            work_star <= 25 * line_50k.len(),
            "50 KB lookahead b* took {work_star} NFA steps (expected linear <= {})",
            25 * line_50k.len()
        );
        assert!(
            work_plus <= 25 * line_50k.len(),
            "50 KB lookahead b+ took {work_plus} NFA steps (expected linear <= {})",
            25 * line_50k.len()
        );

        // Multi-character lookbehind works in reverse order.
        let multi_lb = IgnorePattern::compile(r"(?<=github )account").unwrap();
        assert_eq!(
            multi_lb.find_nonempty_spans("my github account"),
            vec![(10, 17)]
        );
        assert!(multi_lb.find_nonempty_spans("my gitlab account").is_empty());

        // 250 KB single-line JSON fixture with negative lookbehind + positive lookahead skips non-matching bytes via SIMD prefilter.
        let lookbehind = IgnorePattern::compile(
            r"(?i)(?<![-\w])(?:billing|cloud|user|github|stripe|apple|google|openai|anthropic) accounts?\b",
        )
        .unwrap();
        let lookahead = IgnorePattern::compile(
            r"\b[a-z]\w*Task(?=\s*[?!]?\s*(?:\.cancel\(|\.value\b|==?\s*nil\b|=\s*Task\b|:\s*Task\b))",
        )
        .unwrap();
        let mut huge_json = "{\"entries\":[".to_owned();
        for i in 0..7000 {
            huge_json.push_str(&format!(
                "{{\"id\":{i},\"payload\":\"alpha_beta_gamma_delta\"}},"
            ));
        }
        huge_json
            .push_str("{\"note\":\"github account and account_id and reaperTask?.cancel()\"}]}");
        assert!(huge_json.len() > 250_000);

        let (lb_hits, lb_work) = lookbehind.find_nonempty_spans_with_work(&huge_json);
        let (la_hits, la_work) = lookahead.find_nonempty_spans_with_work(&huge_json);
        assert_eq!(lb_hits.len(), 1);
        assert_eq!(la_hits.len(), 1);
        assert!(
            lb_work < 1_000 && la_work < 1_000,
            "expected prefilter to bound NFA steps (< 1000), got lb={lb_work}, la={la_work}"
        );
    }
}
