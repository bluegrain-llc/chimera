use std::ops::Range;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ParseError {
    #[error("Invalid format '{0}'")]
    InvalidFormat(String),
    #[error("Invalid format '{0}'. Name must not be empty and delimiter must not be empty")]
    EmptyHeredoc(String),
    #[error("Invalid value. Matching delimiter not found '{0}'")]
    UnmatchedDelimiter(String),
    #[error("Invalid value. EOF marker missing new line.")]
    MissingNewline,
}

/// Yield assignments as the native parser does, including those before an error.
pub(crate) struct Pairs {
    text: String,
    position: usize,
    finished: bool,
}

impl Pairs {
    pub(crate) fn new(text: String) -> Self {
        Self {
            text,
            position: 0,
            finished: false,
        }
    }

    fn read_line(&mut self) -> Option<(Range<usize>, bool)> {
        let start = self.position;
        if start >= self.text.len() {
            return None;
        }
        match self.text[start..].find('\n') {
            Some(length) => {
                self.position = start + length + 1;
                Some((start..start + length, true))
            }
            None => {
                self.position = self.text.len();
                Some((start..self.position, false))
            }
        }
    }

    fn assignment(&mut self) -> Result<Option<(String, String)>, ParseError> {
        while let Some((range, _)) = self.read_line() {
            let line = &self.text[range];
            if line.is_empty() {
                continue;
            }
            let equals = line.find('=');
            let heredoc = line.find("<<");
            if let Some(equals) = equals.filter(|equals| heredoc.is_none_or(|pos| *equals < pos)) {
                // v2.338.2 accepts an empty normal-style key; heredocs reject it.
                return Ok(Some((line[..equals].into(), line[equals + 1..].into())));
            }
            let Some(heredoc) = heredoc.filter(|heredoc| equals.is_none_or(|pos| *heredoc < pos))
            else {
                return Err(ParseError::InvalidFormat(line.into()));
            };
            let key = line[..heredoc].to_string();
            let delimiter = line[heredoc + 2..].to_string();
            if key.is_empty() || delimiter.is_empty() {
                return Err(ParseError::EmptyHeredoc(line.into()));
            }
            let start = self.position;
            let mut end = start;
            loop {
                let Some((range, newline)) = self.read_line() else {
                    return Err(ParseError::UnmatchedDelimiter(delimiter));
                };
                if self.text[range.clone()] == delimiter {
                    break;
                }
                if !newline {
                    return Err(ParseError::MissingNewline);
                }
                end = range.end;
            }
            return Ok(Some((key, self.text[start..end].into())));
        }
        Ok(None)
    }
}

impl Iterator for Pairs {
    type Item = Result<(String, String), ParseError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        match self.assignment() {
            Ok(Some(pair)) => Some(Ok(pair)),
            result => {
                self.finished = true;
                result.err().map(Err)
            }
        }
    }
}

#[cfg(test)]
#[path = "env_file_test.rs"]
mod env_file_test;
