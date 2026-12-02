mod case_folding;
mod engine;
mod unicode_blocks;
mod unicode_categories;

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

/// The runner consumes UTF-16 units. Reversible scalars let the UTF-8 backend
/// retain the native meaning of dots, quantifiers and captured substrings.
pub(crate) struct PatternRegex {
    regex: engine::Engine,
    groups: Vec<Option<usize>>,
}

#[derive(Clone)]
struct CaptureGroup {
    backend: usize,
    name: Option<String>,
    position: usize,
    balance: Option<String>,
}

impl PatternRegex {
    pub fn new(pattern: &str) -> Result<Self> {
        Self::compile(pattern, true, CaseMode::Invariant)
    }

    pub fn for_mask(pattern: &str, culture: &str) -> Result<Self> {
        Self::compile(pattern, false, CaseMode::from_culture(culture))
    }

    fn compile(pattern: &str, ecmascript: bool, case: CaseMode) -> Result<Self> {
        let Translation {
            pattern,
            layout,
            captures,
        } = Translator::new(pattern, ecmascript, case).translate()?;
        let mut backend_slots = vec![engine::GroupAction::default(); captures.len()];
        let mut slots = BTreeMap::new();
        for (slot, (name, captures)) in layout.iter().enumerate() {
            slots.insert(name.clone(), slot);
            for capture in captures {
                backend_slots[capture.backend].capture = Some(slot);
            }
        }
        for capture in &captures {
            if let Some(name) = &capture.balance {
                let groups = find_capture(&layout, name).context("undefined balancing capture")?;
                backend_slots[capture.backend].balance = backend_slots[groups[0].backend].capture;
            }
        }
        let regex = engine::Engine::new(&pattern, &backend_slots, layout.len(), ecmascript, case)?;
        let groups = (0..layout.len())
            .map(|index| slots.get(&index.to_string()).copied())
            .collect();
        Ok(Self { regex, groups })
    }

    pub fn overlapping_ranges(&self, text: &str, timeout: Duration) -> Result<Vec<Range<usize>>> {
        let text = encode_units(text);
        let units = text.chars().count();
        let started = Instant::now();
        let mut start = 0;
        let mut ranges = Vec::new();
        while start < units {
            let remaining = timeout
                .checked_sub(started.elapsed())
                .context("secret mask regular expression timed out")?;
            let Some(captures) = self.regex.capture_ranges(&text, start, remaining)? else {
                break;
            };
            let range = captures[self.groups[0].context("missing whole-match capture")?]
                .clone()
                .context("missing whole-match range")?;
            start = range.start + 1;
            ranges.push(range);
        }
        Ok(ranges)
    }

    pub fn captures_len(&self) -> usize {
        self.groups.len()
    }

    #[cfg(test)]
    pub fn captures(&self, line: &str) -> Result<Option<Vec<String>>> {
        self.captures_with_timeout(line, std::time::Duration::from_secs(1))
    }

    pub fn captures_with_timeout(
        &self,
        line: &str,
        timeout: std::time::Duration,
    ) -> Result<Option<Vec<String>>> {
        let line = encode_units(line);
        self.regex.captures(&line, timeout).map(|result| {
            result.map(|captures| {
                self.groups
                    .iter()
                    .map(|slot| {
                        slot.and_then(|slot| captures[slot].as_deref())
                            .map(decode_units)
                            .unwrap_or_default()
                    })
                    .collect()
            })
        })
    }
}

fn unit_char(unit: u16) -> char {
    char::from_u32(if (0xd800..=0xdfff).contains(&unit) {
        0xf0000 + u32::from(unit - 0xd800)
    } else {
        u32::from(unit)
    })
    .unwrap_or(char::REPLACEMENT_CHARACTER)
}

fn encode_units(value: &str) -> String {
    value.encode_utf16().map(unit_char).collect()
}

fn decode_units(value: &str) -> String {
    let units: Vec<u16> = value
        .chars()
        .map(|character| {
            let value = u32::from(character);
            if (0xf0000..=0xf07ff).contains(&value) {
                (value - 0xf0000 + 0xd800) as u16
            } else {
                value as u16
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

#[derive(Clone, Copy, PartialEq)]
enum CaseMode {
    Invariant,
    Ordinary,
    Turkic,
}

impl CaseMode {
    fn from_culture(culture: &str) -> Self {
        let language = culture.split(['-', '_', '.']).next().unwrap_or_default();
        if language.is_empty()
            || language.eq_ignore_ascii_case("c")
            || language.eq_ignore_ascii_case("posix")
        {
            Self::Invariant
        } else if language.eq_ignore_ascii_case("tr") || language.eq_ignore_ascii_case("az") {
            Self::Turkic
        } else {
            Self::Ordinary
        }
    }

    fn groups(self) -> impl Iterator<Item = &'static [u16]> {
        let special: &[&[u16]] = match self {
            Self::Invariant => &[],
            Self::Ordinary => &[&[73, 105, 304]],
            Self::Turkic => &[&[73, 305], &[105, 304]],
        };
        case_folding::EQUIVALENTS
            .iter()
            .copied()
            .filter(move |group| self == Self::Invariant || !group.contains(&73))
            .chain(special.iter().copied())
    }
}

const WORD: &str = "[a-zA-Z0-9_İ]";

#[derive(Clone, Copy, Default)]
struct Options {
    multiline: bool,
    ignore_case: bool,
    explicit_capture: bool,
    whitespace: bool,
}

enum Part {
    Text(String),
    Reference {
        name: String,
        position: usize,
        numeric: bool,
        ignore_case: bool,
    },
    Conditional(String),
}

struct Translation {
    pattern: String,
    layout: BTreeMap<String, Vec<CaptureGroup>>,
    captures: Vec<CaptureGroup>,
}

struct Translator {
    chars: Vec<char>,
    cursor: usize,
    parts: Vec<Part>,
    captures: Vec<CaptureGroup>,
    options: Options,
    ecmascript: bool,
    case: CaseMode,
    scopes: Vec<Options>,
}

impl Translator {
    fn new(pattern: &str, ecmascript: bool, case: CaseMode) -> Self {
        Self {
            chars: pattern.chars().collect(),
            cursor: 0,
            parts: Vec::new(),
            captures: vec![CaptureGroup {
                backend: 0,
                name: Some("0".into()),
                position: 0,
                balance: None,
            }],
            options: Options::default(),
            ecmascript,
            case,
            scopes: Vec::new(),
        }
    }

    fn text(&mut self, value: impl Into<String>) {
        let value = value.into();
        if let Some(Part::Text(previous)) = self.parts.last_mut() {
            previous.push_str(&value);
        } else {
            self.parts.push(Part::Text(value));
        }
    }

    fn take(&mut self) -> Result<char> {
        let character = self
            .chars
            .get(self.cursor)
            .copied()
            .context("incomplete matcher pattern")?;
        self.cursor += 1;
        Ok(character)
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.cursor).copied()
    }

    fn translate(mut self) -> Result<Translation> {
        while self.cursor < self.chars.len() {
            let character = self.take()?;
            match character {
                '\\' => self.escape(false)?,
                '[' => {
                    let class = self.character_class()?;
                    self.text(class);
                }
                '(' => self.group()?,
                ')' => {
                    self.options = self.scopes.pop().context("unmatched closing parenthesis")?;
                    self.text(")");
                }
                '$' => self.text(if self.options.multiline {
                    "(?=\\n|\\z)"
                } else {
                    "(?=\\n?\\z)"
                }),
                '#' if self.options.whitespace => {
                    while self.peek().is_some_and(|character| character != '\n') {
                        self.cursor += 1;
                    }
                }
                character
                    if self.options.whitespace
                        && matches!(character, ' ' | '\t' | '\r' | '\n' | '\x0c') => {}
                character => self.text(self.literal(character)),
            }
        }
        ensure!(self.scopes.is_empty(), "unterminated matcher group");
        let layout = self.capture_layout()?;
        let mut output = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => output.push_str(text),
                Part::Reference {
                    name,
                    position,
                    numeric,
                    ignore_case,
                } => {
                    let reference = self.reference(&layout, name, *position, *numeric)?;
                    output.push_str(&if *ignore_case {
                        format!("(?i:{reference})")
                    } else {
                        reference
                    });
                }
                Part::Conditional(name) => {
                    let groups = layout
                        .get(name)
                        .or_else(|| {
                            layout.values().find(|groups| {
                                groups
                                    .iter()
                                    .any(|group| group.name.as_deref() == Some(name))
                            })
                        })
                        .context("unknown conditional capture")?;
                    let condition = format!("(?({})", groups[0].backend);
                    output.push_str(&condition);
                }
            }
        }
        Ok(Translation {
            pattern: output,
            layout,
            captures: self.captures,
        })
    }

    fn capture_layout(&self) -> Result<BTreeMap<String, Vec<CaptureGroup>>> {
        let mut layout: BTreeMap<String, Vec<CaptureGroup>> = BTreeMap::new();
        let mut unnamed = 1;
        for capture in &self.captures {
            if capture.balance.is_some() && capture.name.is_none() {
                continue;
            }
            let number = match &capture.name {
                None => {
                    let number = unnamed;
                    unnamed += 1;
                    number.to_string()
                }
                Some(name) if name.chars().all(|character| character.is_ascii_digit()) => {
                    let number = name.parse::<usize>().context("invalid capture number")?;
                    ensure!(
                        (number > 0 || capture.backend == 0) && number <= i32::MAX as usize,
                        "capture zero cannot be redefined"
                    );
                    number.to_string()
                }
                Some(_) => continue,
            };
            layout.entry(number).or_default().push(capture.clone());
        }
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        for capture in &self.captures {
            let Some(name) = &capture.name else {
                continue;
            };
            if name.chars().all(|character| character.is_ascii_digit()) {
                continue;
            }
            let number = if let Some(number) = names.get(name) {
                number.clone()
            } else {
                while layout.contains_key(&unnamed.to_string()) {
                    unnamed += 1;
                }
                let number = unnamed.to_string();
                unnamed += 1;
                names.insert(name.clone(), number.clone());
                number
            };
            layout.entry(number).or_default().push(capture.clone());
        }
        Ok(layout)
    }

    fn group(&mut self) -> Result<()> {
        let previous = self.options;
        let position = self.cursor - 1;
        let mut name = None;
        let mut capture = !self.options.explicit_capture;
        if self.peek() == Some('?') {
            self.cursor += 1;
            match self.peek() {
                Some('#') => {
                    self.cursor += 1;
                    while self.take()? != ')' {}
                    return Ok(());
                }
                Some('<') if !matches!(self.chars.get(self.cursor + 1), Some('=' | '!')) => {
                    self.cursor += 1;
                    name = Some(self.until('>')?);
                    capture = true;
                }
                Some('\'') => {
                    self.cursor += 1;
                    name = Some(self.until('\'')?);
                    capture = true;
                }
                Some('(') => {
                    self.cursor += 1;
                    let name = self.until(')')?;
                    self.parts.push(Part::Conditional(name));
                    self.scopes.push(previous);
                    return Ok(());
                }
                Some('i' | 'm' | 'n' | 's' | 'x' | '-') => {
                    let mut flags = String::new();
                    let mut enabled = true;
                    while let Some(flag @ ('i' | 'm' | 'n' | 's' | 'x' | '-')) = self.peek() {
                        self.cursor += 1;
                        match flag {
                            '-' => enabled = false,
                            'm' => self.options.multiline = enabled,
                            'i' => self.options.ignore_case = enabled,
                            'n' => self.options.explicit_capture = enabled,
                            'x' => self.options.whitespace = enabled,
                            _ => {}
                        }
                        if !matches!(flag, 'n' | 'i') {
                            flags.push(flag);
                        }
                    }
                    let flags = flags.trim_end_matches('-');
                    match self.take()? {
                        ')' => {
                            if !flags.is_empty() {
                                self.text(format!("(?{flags})"));
                            }
                        }
                        ':' => {
                            self.text(if flags.is_empty() {
                                "(?:".into()
                            } else {
                                format!("(?{flags}:")
                            });
                            self.scopes.push(previous);
                        }
                        _ => bail!("invalid matcher options"),
                    }
                    return Ok(());
                }
                _ => {
                    self.text("(?");
                    self.scopes.push(previous);
                    return Ok(());
                }
            }
        }
        let balance = if let Some((destination, source)) =
            name.as_deref().and_then(|name| name.split_once('-'))
        {
            validate_name(source)?;
            let source = source.to_string();
            name = (!destination.is_empty()).then(|| destination.to_string());
            Some(source)
        } else {
            None
        };
        if let Some(name) = &name {
            validate_name(name)?;
        }
        if capture {
            let index = self.captures.len();
            self.captures.push(CaptureGroup {
                backend: index,
                name,
                position,
                balance,
            });
            self.text("(");
        } else {
            self.text("(?:");
        }
        self.scopes.push(previous);
        Ok(())
    }

    fn until(&mut self, end: char) -> Result<String> {
        let mut result = String::new();
        loop {
            let character = self.take()?;
            if character == end {
                return Ok(result);
            }
            result.push(character);
        }
    }

    fn escape(&mut self, in_class: bool) -> Result<()> {
        let escape = self.take()?;
        if !in_class && escape.is_ascii_digit() && escape != '0' {
            let mut name = escape.to_string();
            let position = self.cursor - 2;
            while self
                .peek()
                .is_some_and(|character| character.is_ascii_digit())
            {
                name.push(self.take()?);
            }
            self.parts.push(Part::Reference {
                name,
                position,
                numeric: true,
                ignore_case: self.options.ignore_case,
            });
            return Ok(());
        }
        if !in_class && escape == 'k' && matches!(self.peek(), Some('<' | '\'')) {
            let end = if self.take()? == '<' { '>' } else { '\'' };
            let name = self.until(end)?;
            self.parts.push(Part::Reference {
                name,
                position: self.cursor,
                numeric: false,
                ignore_case: self.options.ignore_case,
            });
            return Ok(());
        }
        let text = self.escape_text(escape, in_class)?;
        self.text(text);
        Ok(())
    }

    fn escape_text(&mut self, escape: char, in_class: bool) -> Result<String> {
        Ok(match escape {
            'w' if !self.ecmascript => self.standard_word()?,
            'W' if !self.ecmascript => format!("[^{}]", self.standard_word()?),
            'd' if !self.ecmascript => self.property("Nd", false)?,
            'D' if !self.ecmascript => self.property("Nd", true)?,
            's' if !self.ecmascript => format!(r"[\x09-\x0d\x85{}]", self.property("Z", false)?),
            'S' if !self.ecmascript => format!(r"[^\x09-\x0d\x85{}]", self.property("Z", false)?),
            'w' => WORD.into(),
            'W' => "[^a-zA-Z0-9_İ]".into(),
            'd' => "[0-9]".into(),
            'D' => "[^0-9]".into(),
            's' => "[\\x09-\\x0d ]".into(),
            'S' => "[^\\x09-\\x0d ]".into(),
            'b' | 'B' if !in_class => {
                let word = if self.ecmascript {
                    WORD.to_owned()
                } else {
                    format!(r"[{}\u200c\u200d]", self.standard_word()?)
                };
                let boundary = format!("(?:(?<={word})(?!{word})|(?<!{word})(?={word}))");
                if escape == 'b' {
                    boundary
                } else {
                    format!("(?!{boundary})")
                }
            }
            'b' => "\\x08".into(),
            'u' | 'x' => {
                let length = if escape == 'u' { 4 } else { 2 };
                let digits: String = (0..length).map(|_| self.take()).collect::<Result<_>>()?;
                let unit = u16::from_str_radix(&digits, 16)
                    .context("invalid hexadecimal matcher escape")?;
                self.unit(unit)
            }
            'c' => {
                let character = self.take()?.to_ascii_uppercase();
                ensure!(
                    ('@'..='_').contains(&character),
                    "invalid control character escape"
                );
                format!("\\x{{{:x}}}", u32::from(character) - 64)
            }
            'p' | 'P' if self.peek() == Some('{') => {
                self.cursor += 1;
                let category = self.until('}')?;
                self.property(&category, escape == 'P')?
            }
            '0'..='7' => self.octal(&escape.to_string()).0,
            'A' | 'Z' | 'z' | 'G' | 'a' | 'e' | 'f' | 'n' | 'r' | 't' | 'v' => {
                format!("\\{escape}")
            }
            character => {
                ensure!(
                    self.ecmascript || !is_boundary_word(character),
                    "unrecognized regular expression escape"
                );
                if self.ecmascript && (character.is_alphanumeric() || character == '_') {
                    self.literal(character)
                } else {
                    fancy_regex::escape(&encode_units(&character.to_string())).into_owned()
                }
            }
        })
    }

    fn standard_word(&self) -> Result<String> {
        Ok(format!(
            "[{}{}{}{}]",
            self.property("L", false)?,
            self.property("Mn", false)?,
            self.property("Nd", false)?,
            self.property("Pc", false)?
        ))
    }

    fn property(&self, name: &str, negative: bool) -> Result<String> {
        if unicode_blocks::CATEGORIES.contains(&name) {
            let folded_letter = self.options.ignore_case && matches!(name, "Lu" | "Ll" | "Lt");
            let mut contents = String::new();
            for (category, ranges) in unicode_categories::CATEGORIES {
                if (folded_letter && matches!(*category, "Lu" | "Ll" | "Lt"))
                    || (!folded_letter
                        && (name == *category || (name.len() == 1 && category.starts_with(name))))
                {
                    for (start, end) in *ranges {
                        contents.push_str(&unit_range(*start, (end - 1) as u16)?);
                    }
                }
            }
            return Ok(format!("[{}{contents}]", if negative { "^" } else { "" }));
        }

        if let Some((_, ranges)) = unicode_blocks::PROPERTIES
            .iter()
            .find(|(property, _)| *property == name)
        {
            let mut contents = String::new();
            for (start, end) in *ranges {
                contents.push_str(&unit_range(*start, (end - 1) as u16)?);
            }
            return self.fold_set(format!("[{}{contents}]", if negative { "^" } else { "" }));
        }
        bail!("unknown matcher Unicode property")
    }

    fn octal(&mut self, prefix: &str) -> (String, usize) {
        let mut digits = prefix.to_string();
        let limit = if !self.ecmascript
            || digits.starts_with(|character| ('0'..='3').contains(&character))
        {
            3
        } else {
            2
        };
        while digits.len() < limit
            && self
                .peek()
                .is_some_and(|character| ('0'..='7').contains(&character))
        {
            if let Some(character) = self.peek() {
                digits.push(character);
                self.cursor += 1;
            }
        }
        let value = u16::from_str_radix(&digits, 8).unwrap_or_default();
        let value = if self.ecmascript { value } else { value & 255 };
        (format!("\\x{{{value:x}}}"), digits.len())
    }

    fn reference(
        &self,
        layout: &BTreeMap<String, Vec<CaptureGroup>>,
        name: &str,
        position: usize,
        numeric: bool,
    ) -> Result<String> {
        let mut length = name.len();
        let groups = loop {
            let candidate = if numeric || name.chars().all(|character| character.is_ascii_digit()) {
                layout.get(&name[..length])
            } else {
                layout.values().find(|groups| {
                    groups
                        .iter()
                        .any(|group| group.name.as_deref() == Some(name))
                })
            };
            if let Some(groups) = candidate {
                let groups: Vec<_> = groups
                    .iter()
                    .filter(|group| !numeric || !self.ecmascript || group.position < position)
                    .collect();
                if !groups.is_empty() {
                    break Some(groups);
                }
            }
            if !numeric || !self.ecmascript || length == 1 {
                break None;
            }
            length -= 1;
        };
        if let Some(groups) = groups {
            let text = format!("(?:\\{}){}", groups[0].backend, &name[length..]);
            return Ok(text);
        }
        ensure!(numeric, "undefined matcher backreference");
        ensure!(
            self.ecmascript || name.len() > 1,
            "undefined regular expression backreference"
        );
        let mut chars = name.chars();
        let first = chars.next().context("empty matcher backreference")?;
        if !('0'..='7').contains(&first) {
            ensure!(self.ecmascript, "invalid regular expression octal escape");
            return Ok(name.into());
        }
        let limit = if !self.ecmascript || first <= '3' {
            3
        } else {
            2
        };
        let digits: String = name
            .chars()
            .take(limit)
            .take_while(|character| ('0'..='7').contains(character))
            .collect();
        let value = u16::from_str_radix(&digits, 8).context("invalid octal matcher escape")?;
        let value = if self.ecmascript { value } else { value & 255 };
        Ok(format!("\\x{{{value:x}}}{}", &name[digits.len()..]))
    }

    fn literal(&self, character: char) -> String {
        if self.options.ignore_case && u32::from(character) <= 0xffff {
            let unit = character as u16;
            if let Some(group) = self.case.groups().find(|group| group.contains(&unit)) {
                return format!(
                    "[{}]",
                    group
                        .iter()
                        .map(|unit| escaped_unit(*unit))
                        .collect::<String>()
                );
            }
        }
        encode_units(&character.to_string())
    }

    fn unit(&self, unit: u16) -> String {
        if self.options.ignore_case
            && let Some(group) = self.case.groups().find(|group| group.contains(&unit))
        {
            return format!(
                "[{}]",
                group
                    .iter()
                    .map(|unit| escaped_unit(*unit))
                    .collect::<String>()
            );
        }
        escaped_unit(unit)
    }

    fn class_atom(&mut self) -> Result<ClassAtom> {
        let character = self.take()?;
        if character != '\\' {
            return Ok(ClassAtom::Units(
                character.encode_utf16(&mut [0; 2]).to_vec(),
            ));
        }
        let escape = self.take()?;
        let unit = match escape {
            'u' | 'x' => {
                let length = if escape == 'u' { 4 } else { 2 };
                let digits: String = (0..length).map(|_| self.take()).collect::<Result<_>>()?;
                u16::from_str_radix(&digits, 16).context("invalid hexadecimal matcher escape")?
            }
            'b' => 8,
            'a' => 7,
            'e' => 27,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'v' => 11,
            'c' => {
                let character = self.take()?.to_ascii_uppercase();
                ensure!(
                    ('@'..='_').contains(&character),
                    "invalid control character escape"
                );
                character as u16 - 64
            }
            '0'..='7' => {
                let mut digits = escape.to_string();
                let limit = if !self.ecmascript || escape <= '3' {
                    3
                } else {
                    2
                };
                while digits.len() < limit
                    && self
                        .peek()
                        .is_some_and(|character| ('0'..='7').contains(&character))
                {
                    digits.push(self.take()?);
                }
                let value =
                    u16::from_str_radix(&digits, 8).context("invalid octal matcher escape")?;
                if self.ecmascript { value } else { value & 255 }
            }
            'w' | 'W' | 'd' | 'D' | 's' | 'S' | 'p' | 'P' => {
                let set = self.escape_text(escape, true)?;
                return Ok(ClassAtom::Set(self.fold_set(set)?));
            }

            character => {
                ensure!(
                    self.ecmascript || !is_boundary_word(character),
                    "unrecognized regular expression class escape"
                );
                return Ok(ClassAtom::Units(
                    character.encode_utf16(&mut [0; 2]).to_vec(),
                ));
            }
        };
        Ok(ClassAtom::Units(vec![unit]))
    }

    fn fold_set(&self, set: String) -> Result<String> {
        if !self.options.ignore_case {
            return Ok(set);
        }
        let regex = fancy_regex::Regex::new(&format!(r"\A(?:{set})\z"))?;
        let mut additions = String::new();
        for group in self.case.groups() {
            let mut matched = false;
            for unit in group {
                if regex.is_match(unit_char(*unit).encode_utf8(&mut [0; 4]))? {
                    matched = true;
                    break;
                }
            }
            if matched {
                for unit in group {
                    additions.push_str(&escaped_unit(*unit));
                }
            }
        }
        Ok(format!("[{set}{additions}]"))
    }

    fn range(&self, start: u16, end: u16) -> Result<String> {
        let mut result = unit_range(start, end)?;
        if self.options.ignore_case {
            for group in self.case.groups() {
                if group.iter().any(|unit| (start..=end).contains(unit)) {
                    for unit in group {
                        result.push_str(&escaped_unit(*unit));
                    }
                }
            }
        }
        Ok(result)
    }

    fn character_class(&mut self) -> Result<String> {
        let negative = self.peek() == Some('^');
        if negative {
            self.cursor += 1;
        }
        let mut contents = String::new();
        if self.peek() == Some(']') {
            self.cursor += 1;
            if negative {
                return Ok("[\\x{0}-\\x{10ffff}]".into());
            }
            contents.push_str("\\]");
        }
        loop {
            if self.peek() == Some(']') {
                self.cursor += 1;
                return Ok(format!("[{}{contents}]", if negative { "^" } else { "" }));
            }
            let atom = self.class_atom()?;
            match atom {
                ClassAtom::Units(units) => {
                    for (index, unit) in units.iter().enumerate() {
                        if index + 1 == units.len()
                            && self.peek() == Some('-')
                            && !matches!(self.chars.get(self.cursor + 1), Some(']' | '['))
                        {
                            self.cursor += 1;
                            let ClassAtom::Units(end) = self.class_atom()? else {
                                bail!("invalid matcher character range");
                            };
                            ensure!(end.len() == 1, "invalid matcher character range");
                            contents.push_str(&self.range(*unit, end[0])?);
                        } else {
                            contents.push_str(&self.unit(*unit));
                        }
                    }
                }
                ClassAtom::Set(set) => contents.push_str(&set),
            }
            if self.peek() == Some('-') && self.chars.get(self.cursor + 1) == Some(&'[') {
                self.cursor += 2;
                let base = format!("[{}{contents}]", if negative { "^" } else { "" });
                let subtract = self.character_class()?;
                ensure!(self.take()? == ']', "class subtraction must be last");
                return Ok(format!("[{base}--{subtract}]"));
            }
        }
    }
}

fn is_boundary_word(character: char) -> bool {
    let unit = u32::from(character);
    if matches!(unit, 0x200c | 0x200d) {
        return true;
    }
    unicode_categories::CATEGORIES
        .iter()
        .any(|(category, ranges)| {
            matches!(
                *category,
                "Lu" | "Ll" | "Lt" | "Lm" | "Lo" | "Mn" | "Nd" | "Pc"
            ) && ranges
                .iter()
                .any(|(start, end)| u32::from(*start) <= unit && unit < *end)
        })
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name
                .chars()
                .all(|character| character.is_alphanumeric() || character == '_'),
        "invalid matcher capture name"
    );
    ensure!(
        !name.starts_with(|character: char| character.is_ascii_digit())
            || name.chars().all(|character| character.is_ascii_digit()),
        "invalid matcher capture name"
    );
    if name.chars().all(|character| character.is_ascii_digit()) {
        let _: i32 = name.parse().context("invalid capture number")?;
    }
    Ok(())
}

fn find_capture<'a>(
    layout: &'a BTreeMap<String, Vec<CaptureGroup>>,
    name: &str,
) -> Option<&'a Vec<CaptureGroup>> {
    if name.chars().all(|character| character.is_ascii_digit()) {
        return layout.get(&name.parse::<u32>().ok()?.to_string());
    }
    layout.values().find(|groups| {
        groups
            .iter()
            .any(|group| group.name.as_deref() == Some(name))
    })
}

enum ClassAtom {
    Units(Vec<u16>),
    Set(String),
}

fn unit_range(start: u16, end: u16) -> Result<String> {
    ensure!(start <= end, "reversed matcher character range");
    let mut result = String::new();
    for (low, high) in [(0, 0xd7ff), (0xd800, 0xdfff), (0xe000, 0xffff)] {
        let low = start.max(low);
        let high = end.min(high);
        if low <= high {
            result.push_str(&format!("{}-{}", escaped_unit(low), escaped_unit(high)));
        }
    }
    Ok(result)
}

fn escaped_unit(unit: u16) -> String {
    format!("\\x{{{:x}}}", u32::from(unit_char(unit)))
}

#[cfg(test)]
#[path = "regex_test.rs"]
mod regex_test;
