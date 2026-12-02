use std::path::{Path, PathBuf};

pub(super) const FILE: u8 = 1;
pub(super) const DIRECTORY: u8 = 2;

#[derive(Clone)]
enum Segment {
    Recursive,
    Component {
        matcher: Vec<Atom>,
        literal: Option<String>,
    },
}

#[derive(Clone)]
pub(super) struct Pattern {
    segments: Vec<Segment>,
    pub root: PathBuf,
    pub negative: bool,
    pub directory_only: bool,
    implicit: bool,
}

impl Pattern {
    pub fn parse(text: &str, workspace: &Path) -> Result<Self, String> {
        let mut text = text;
        let mut negative = false;
        while let Some(rest) = text.strip_prefix('!') {
            negative = !negative;
            text = trim(rest);
        }
        if text.is_empty() {
            return Err("hashFiles: glob pattern cannot be empty".into());
        }
        let text = if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text.into()
        };
        let directory_only = text.ends_with('/');
        let mut parts: Vec<_> = text.split('/').filter(|part| !part.is_empty()).collect();
        let rooted = Path::new(&text).is_absolute();
        let mut prefix = if rooted {
            PathBuf::from(std::path::MAIN_SEPARATOR_STR)
        } else {
            workspace.to_path_buf()
        };
        let mut removed_prefix = false;
        if !rooted && parts.first() == Some(&".") {
            removed_prefix = true;
            parts.remove(0);
        }
        if !rooted && parts.first() == Some(&"~") {
            removed_prefix = true;
            prefix = dirs::home_dir().ok_or("hashFiles: HOME directory is unavailable")?;
            parts.remove(0);
        }
        let mut segments = literal_segments(&prefix);
        let implicit = directory_only || parts.last() != Some(&"**");
        for (index, part) in parts.into_iter().enumerate() {
            let segment = compile_segment(part);
            if matches!(&segment, Segment::Component { literal: Some(literal), .. }
                if literal == ".." || (literal == "." && (rooted || removed_prefix || index != 0 || implicit)))
            {
                return Err(format!(
                    "hashFiles: relative path segments are not allowed in '{text}'"
                ));
            }
            segments.push(segment);
        }
        let mut root = PathBuf::from(std::path::MAIN_SEPARATOR_STR);
        for segment in &segments {
            match segment {
                Segment::Component {
                    literal: Some(literal),
                    ..
                } => root.push(literal),
                _ => break,
            }
        }
        Ok(Self {
            segments,
            root,
            negative,
            directory_only,
            implicit: false,
        })
    }

    pub fn descendants(&self) -> Option<Self> {
        if !self.directory_only && matches!(self.segments.last(), Some(Segment::Recursive)) {
            return None;
        }
        let mut pattern = self.clone();
        pattern.segments.push(Segment::Recursive);
        pattern.directory_only = false;
        pattern.implicit = true;
        Some(pattern)
    }

    /// Matching a prefix also keeps traversal alive. Exclusions only change the
    /// result, since a later inclusion can select a descendant again.
    pub fn matches(&self, path: &Path) -> (bool, bool) {
        let value = path.to_string_lossy();
        let value = if cfg!(windows) {
            value.replace('\\', "/")
        } else {
            value.into_owned()
        };
        let mut states = vec![false; self.segments.len() + 1];
        states[0] = true;
        for part in value.split('/').filter(|part| !part.is_empty()) {
            self.expand_recursive(&mut states);
            let mut next = vec![false; states.len()];
            let part: Vec<_> = part.encode_utf16().collect();
            for (index, segment) in self.segments.iter().enumerate() {
                if !states[index] {
                    continue;
                }
                match segment {
                    Segment::Recursive if part != [46] && part != [46, 46] => {
                        next[index] = true;
                        next[index + 1] = true;
                    }
                    Segment::Recursive => {}
                    Segment::Component { matcher, .. } => {
                        if matches_component(matcher, &part) {
                            next[index + 1] = true;
                        }
                    }
                }
            }
            states = next;
        }
        self.expand_recursive(&mut states);
        (
            states[self.segments.len()],
            states.iter().any(|active| *active),
        )
    }

    fn expand_recursive(&self, states: &mut [bool]) {
        for (index, segment) in self.segments.iter().enumerate() {
            if states[index]
                && matches!(segment, Segment::Recursive)
                && !(self.implicit && index + 1 == self.segments.len())
            {
                states[index + 1] = true;
            }
        }
    }
}

#[derive(Clone)]
enum Atom {
    Literal(u16),
    Any,
    Star,
    Class {
        negative: bool,
        ranges: Vec<(u16, u16)>,
    },
}

fn literal_segments(path: &Path) -> Vec<Segment> {
    let value = path.to_string_lossy();
    let value = if cfg!(windows) {
        value.replace('\\', "/")
    } else {
        value.into_owned()
    };
    value
        .split('/')
        .filter(|part| !part.is_empty())
        .map(|part| Segment::Component {
            matcher: part.encode_utf16().map(Atom::Literal).collect(),
            literal: Some(part.into()),
        })
        .collect()
}

fn compile_segment(segment: &str) -> Segment {
    if segment == "**" {
        return Segment::Recursive;
    }
    let units: Vec<_> = segment.encode_utf16().collect();
    let mut matcher = Vec::new();
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        match unit {
            92 if !cfg!(windows) && index + 1 < units.len() => {
                index += 1;
                matcher.push(Atom::Literal(units[index]));
            }
            42 => {
                if !matches!(matcher.last(), Some(Atom::Star)) {
                    matcher.push(Atom::Star);
                }
            }
            63 => matcher.push(Atom::Any),
            91 => {
                if let Some((end, class)) = character_class(&units, index) {
                    matcher.push(class);
                    index = end;
                } else {
                    matcher.push(Atom::Literal(unit));
                }
            }
            _ => matcher.push(Atom::Literal(unit)),
        }
        index += 1;
    }
    Segment::Component {
        matcher,
        literal: search_literal(&units),
    }
}

// Search roots use the toolkit's literal-prefix rules, which are distinct from
// matching. For example []a] is treated as a literal search path, while [ab] is not.
fn search_literal(units: &[u16]) -> Option<String> {
    let mut result = Vec::new();
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        match unit {
            92 if !cfg!(windows) && index + 1 < units.len() => {
                index += 1;
                result.push(units[index]);
            }
            42 | 63 => return None,
            91 if index + 1 < units.len() => {
                let mut set = Vec::new();
                let mut end = index + 1;
                while end < units.len() && units[end] != 93 {
                    if units[end] == 92 && !cfg!(windows) && end + 1 < units.len() {
                        end += 1;
                    }
                    set.push(units[end]);
                    end += 1;
                }
                if end < units.len() {
                    if set.len() > 1 {
                        return None;
                    }
                    if let Some(value) = set.first() {
                        result.push(*value);
                        index = end;
                    } else {
                        result.push(unit);
                    }
                } else {
                    result.push(unit);
                }
            }
            _ => result.push(unit),
        }
        index += 1;
    }
    String::from_utf16(&result).ok()
}

fn character_class(units: &[u16], start: usize) -> Option<(usize, Atom)> {
    let mut index = start + 1;
    let negative = matches!(units.get(index), Some(33 | 94));
    if negative {
        index += 1;
    }
    let mut members = Vec::new();
    while index < units.len() {
        if units[index] == 93 && index != start + 1 {
            break;
        }
        if units[index] == 92 && !cfg!(windows) && index + 1 < units.len() {
            index += 1;
            members.push((units[index], true));
        } else {
            members.push((units[index], false));
        }
        index += 1;
    }
    if index == units.len() {
        return None;
    }
    let end = index;
    let mut ranges = Vec::new();
    index = 0;
    while index < members.len() {
        if index + 2 < members.len() && members[index + 1] == (45, false) {
            let (low, high) = (members[index].0, members[index + 2].0);
            if low > high {
                return None;
            }
            ranges.push((low, high));
            index += 3;
        } else {
            ranges.push((members[index].0, members[index].0));
            index += 1;
        }
    }
    Some((end, Atom::Class { negative, ranges }))
}

fn matches_component(atoms: &[Atom], units: &[u16]) -> bool {
    // Minimatch guards magical segments with JavaScript's (?=.) assertion.
    let magical = cfg!(windows) || atoms.iter().any(|atom| !matches!(atom, Atom::Literal(_)));
    if magical && matches!(units.first(), Some(10 | 13 | 0x2028 | 0x2029)) {
        return false;
    }
    if matches!(
        atoms.first(),
        Some(Atom::Class { .. } | Atom::Any | Atom::Star)
    ) && (units == [46] || units == [46, 46])
    {
        return false;
    }
    let mut states = vec![false; atoms.len() + 1];
    states[0] = true;
    let expand = |states: &mut [bool]| {
        for (index, atom) in atoms.iter().enumerate() {
            if states[index] && matches!(atom, Atom::Star) {
                states[index + 1] = true;
            }
        }
    };
    for unit in units {
        expand(&mut states);
        let mut next = vec![false; states.len()];
        for (index, atom) in atoms.iter().enumerate() {
            if !states[index] {
                continue;
            }
            let matches = match atom {
                Atom::Star => {
                    next[index] = true;
                    false
                }
                Atom::Any => true,
                Atom::Literal(value) => unit_eq(*unit, *value),
                Atom::Class { negative, ranges } => {
                    let included = ranges.iter().any(|(low, high)| {
                        (*low..=*high).contains(unit)
                            || (cfg!(windows) && (unit_eq(*unit, *low) || unit_eq(*unit, *high)))
                    });
                    included != *negative
                }
            };
            if matches {
                next[index + 1] = true;
            }
        }
        states = next;
    }
    expand(&mut states);
    states[atoms.len()]
}

fn unit_eq(left: u16, right: u16) -> bool {
    left == right
        || (cfg!(windows)
            && left <= 127
            && right <= 127
            && (left as u8).eq_ignore_ascii_case(&(right as u8)))
}

pub(super) fn trim(value: &str) -> &str {
    value.trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}')
}

fn path_key(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/").to_ascii_uppercase()
    } else {
        path.into_owned()
    }
}

pub(super) fn path_eq(left: &Path, right: &Path) -> bool {
    path_key(left) == path_key(right)
}

pub(super) fn is_under(path: &Path, root: &Path) -> bool {
    let path = path_key(path);
    let root = path_key(root);
    path == root
        || path
            .strip_prefix(&root)
            .is_some_and(|rest| root.ends_with('/') || rest.starts_with('/'))
}
