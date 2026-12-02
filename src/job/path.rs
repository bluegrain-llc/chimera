use anyhow::{Context, Result};
use icu_collator::{
    Collator, CollatorBorrowed, CollatorPreferences,
    options::{CollatorOptions, Strength},
};
use icu_locale_core::Locale;

pub(crate) struct PathComparison {
    collator: CollatorBorrowed<'static>,
}

impl PathComparison {
    pub(crate) fn new(culture: Option<&str>) -> Result<Self> {
        let name = culture_name(culture, |key| std::env::var(key).ok());
        let locale = Locale::try_from_str(&name)
            .with_context(|| format!("invalid PATH comparison culture '{name}'"))?;
        let preferences = CollatorPreferences::from(locale);
        let mut options = CollatorOptions::default();
        options.strength = Some(Strength::Tertiary);
        let collator =
            Collator::try_new(preferences, options).context("initializing PATH collation")?;
        Ok(Self { collator })
    }

    pub(crate) fn equals(&self, left: &str, right: &str) -> bool {
        self.collator.compare(left, right).is_eq()
    }
}

fn culture_name(culture: Option<&str>, environment: impl Fn(&str) -> Option<String>) -> String {
    let name = culture.map(str::to_string).unwrap_or_else(|| {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|key| environment(key).filter(|value| !value.is_empty()))
            .unwrap_or_default()
    });
    let name = name.split('.').next().unwrap_or_default();
    if name.is_empty() || name == "C" || name == "POSIX" {
        return "und".into();
    }
    name.replace('_', "-")
}

#[cfg(test)]
#[path = "path_test.rs"]
mod path_test;
