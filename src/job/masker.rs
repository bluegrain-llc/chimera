mod encoders;
mod manifest;

use super::regex::PatternRegex;
use anyhow::Result;
use memchr::memmem::Finder;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Clones share registrations across every publication channel of one job.
#[derive(Clone)]
pub struct SecretMasker {
    state: Arc<RwLock<State>>,
}

struct State {
    originals: HashSet<String>,
    values: Vec<Finder<'static>>,
    regexes: Vec<(String, PatternRegex)>,
    culture: String,
}

impl Default for SecretMasker {
    fn default() -> Self {
        let culture = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|value| !value.is_empty())
            .unwrap_or_default();
        Self::with_culture(&culture)
    }
}

impl SecretMasker {
    pub fn new<S: AsRef<str>>(secrets: impl IntoIterator<Item = S>) -> Self {
        let masker = Self::default();
        for secret in secrets {
            masker.add_variable(secret.as_ref());
        }
        masker
    }

    pub(crate) fn with_culture(culture: &str) -> Self {
        Self {
            state: Arc::new(RwLock::new(State {
                originals: HashSet::new(),
                values: Vec::new(),
                regexes: Vec::new(),
                culture: culture.to_owned(),
            })),
        }
    }

    /// Endpoints register exact values. Multiline splitting belongs to the worker
    /// variable and add-mask command contracts.
    pub fn add(&self, secret: &str) {
        if secret.is_empty()
            || self
                .state
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .originals
                .contains(secret)
        {
            return;
        }
        let encoded = encoders::values(secret);
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.originals.insert(secret.to_owned());
        for value in std::iter::once(secret.encode_utf16().collect()).chain(encoded) {
            let bytes: Vec<_> = value.into_iter().flat_map(u16::to_le_bytes).collect();
            if !bytes.is_empty() && !state.values.iter().any(|known| known.needle() == bytes) {
                state.values.push(Finder::new(&bytes).into_owned());
            }
        }
    }

    pub fn add_regex(&self, pattern: &str) -> Result<()> {
        if pattern.is_empty() {
            return Ok(());
        }
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.regexes.iter().any(|(known, _)| known == pattern) {
            return Ok(());
        }
        let regex = PatternRegex::for_mask(pattern, &state.culture)?;
        drop(state);
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !state.regexes.iter().any(|(known, _)| known == pattern) {
            state.regexes.push((pattern.to_owned(), regex));
        }
        Ok(())
    }

    pub(crate) fn add_variable(&self, secret: &str) {
        self.add_multiline(secret.trim());
    }

    pub(crate) fn add_multiline(&self, secret: &str) {
        if secret.trim().is_empty() {
            return;
        }
        self.add(secret);
        for line in secret.split(['\r', '\n']).map(str::trim) {
            self.add(line);
        }
    }

    pub fn mask(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        match mask_diagnostics(text, std::slice::from_ref(self)) {
            Ok(masked) => masked,
            Err(_) => {
                tracing::error!(
                    "Secret mask regex exceeded its execution limits; suppressing the entire publication"
                );
                "***".into()
            }
        }
    }

    fn ranges(&self, text: &str, bytes: &[u8]) -> Result<Vec<Range<usize>>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut ranges = Vec::new();
        for secret in &state.values {
            let mut offset = 0;
            while let Some(found) = secret.find(&bytes[offset..]) {
                let start = offset + found;
                if start % 2 == 0 {
                    ranges.push(start / 2..(start + secret.needle().len()) / 2);
                }
                // UTF-16 matches begin on unit boundaries. Advance one unit
                // after aligned matches to retain overlapping occurrences.
                offset = start + 2 - start % 2;
            }
        }
        for (_, regex) in &state.regexes {
            ranges.extend(regex.overlapping_ranges(text, Duration::from_secs(1))?);
        }
        Ok(ranges)
    }

    pub fn reveals_secret(&self, text: &str) -> bool {
        self.mask(text) != text
    }
}

/// Diagnostic formatting must not emit another tracing event on a regex failure.
/// Merge all active jobs' ranges before replacement so overlapping credentials
/// in concurrent jobs cannot leave part of another job's secret visible.
pub(crate) fn mask_diagnostics(text: &str, maskers: &[SecretMasker]) -> Result<String> {
    if maskers.is_empty() || text.is_empty() {
        return Ok(text.to_owned());
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let bytes: Vec<_> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    let mut ranges = Vec::new();
    for masker in maskers {
        ranges.extend(masker.ranges(text, &bytes)?);
    }
    Ok(replace_ranges(&units, ranges))
}

fn replace_ranges(text: &[u16], mut ranges: Vec<Range<usize>>) -> String {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(previous) = merged.last_mut()
            && range.start <= previous.end
        {
            previous.end = previous.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    let mut result = Vec::new();
    let mut start = 0;
    for range in merged {
        result.extend_from_slice(&text[start..range.start]);
        result.extend_from_slice(&[42, 42, 42]);
        start = range.end;
    }
    result.extend_from_slice(&text[start..]);
    String::from_utf16_lossy(&result)
}

#[cfg(test)]
#[path = "masker_test.rs"]
mod masker_test;
