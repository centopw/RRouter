use super::config_file::EnvLookup;
use super::config_file::FileLayer;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Default,
    File,
    Env,
}

#[derive(Debug, Clone)]
pub(super) struct Raw {
    value: String,
    origin: Origin,
    head: String,
}

impl Raw {
    pub(super) fn env(name: &str, value: String) -> Self {
        Self {
            value,
            origin: Origin::Env,
            head: name.to_string(),
        }
    }

    pub(super) fn file(path: &Path, field: &str, value: &str) -> Self {
        Self {
            value: value.to_string(),
            origin: Origin::File,
            head: format!("config file {}: field {field:?}", path.display()),
        }
    }

    pub(super) fn describe(&self) -> String {
        match self.origin {
            Origin::Env => format!("{}={:?}", self.head, self.value),
            _ => format!("{} = {:?}", self.head, self.value),
        }
    }

    pub(super) fn head(&self) -> &str {
        &self.head
    }

    pub(super) fn text(&self) -> &str {
        self.value.trim()
    }

    pub(super) fn untrimmed(&self) -> &str {
        &self.value
    }

    pub(super) fn owned(&self) -> String {
        self.text().to_string()
    }

    pub(super) fn into_owned(self) -> String {
        self.value
    }

    pub(super) fn path(&self) -> PathBuf {
        PathBuf::from(&self.value)
    }

    pub(super) fn list(&self, separator: char) -> impl Iterator<Item = &str> {
        self.value.split(separator)
    }

    pub(super) fn number<T: std::str::FromStr>(
        &self,
        problems: &mut Vec<String>,
        expected: &str,
    ) -> Option<T> {
        match self.value.parse::<T>() {
            Ok(value) => Some(value),
            Err(_) => {
                problems.push(format!("{} {expected}", self.describe()));
                None
            }
        }
    }

    pub(super) fn flag(&self, problems: &mut Vec<String>, fallback: bool) -> bool {
        parse_bool(&self.value).unwrap_or_else(|| {
            problems.push(format!(
                "{} is not a boolean; use true or false (also accepted: 1, 0, yes, no, on, off)",
                self.describe()
            ));
            fallback
        })
    }

    pub(super) fn count(&self, problems: &mut Vec<String>, fallback: usize) -> usize {
        self.number(problems, "is not a non-negative integer")
            .unwrap_or(fallback)
    }

    pub(super) fn secs(&self, problems: &mut Vec<String>, allow_zero: bool, fallback: u64) -> u64 {
        match self.value.parse::<u64>() {
            Ok(seconds) if seconds > 0 || (allow_zero && seconds == 0) => seconds,
            _ => {
                problems.push(if allow_zero {
                    format!(
                        "{}={:?} is not a number of seconds (0 disables the wait); use whole \
                         seconds, for example 300",
                        self.head, self.value
                    )
                } else {
                    format!(
                        "{}={:?} is not a positive number of seconds; use whole seconds, for \
                         example 300",
                        self.head, self.value
                    )
                });
                fallback
            }
        }
    }

    pub(super) fn secret(&self, problems: &mut Vec<String>, bytes: usize) -> String {
        let characters = bytes * 2;
        if self.value.len() != characters || !self.value.bytes().all(|b| b.is_ascii_hexdigit()) {
            problems.push(format!(
                "{} must be {characters} hex characters ({bytes} bytes); generate one with `openssl rand -hex {bytes}`",
                self.head
            ));
        }
        self.value.clone()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(transparent)]
pub struct SourceMap(BTreeMap<&'static str, Origin>);

impl SourceMap {
    pub fn origin(&self, field: &str) -> Option<Origin> {
        self.0.get(field).copied()
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for origin in self.0.values() {
            match origin {
                Origin::Env => counts.0 += 1,
                Origin::File => counts.1 += 1,
                Origin::Default => counts.2 += 1,
            }
        }
        counts
    }
}

pub(super) struct Source<'a> {
    env: EnvLookup<'a>,
    file: Option<&'a FileLayer>,
    sources: SourceMap,
}

impl<'a> Source<'a> {
    pub(super) fn new(env: EnvLookup<'a>, file: Option<&'a FileLayer>) -> Self {
        Self {
            env,
            file,
            sources: SourceMap::default(),
        }
    }

    pub(super) fn into_sources(self) -> SourceMap {
        self.sources
    }

    pub(super) fn raw(&mut self, field: &'static str, env_name: &str) -> Option<Raw> {
        self.pick(field, env_name, true)
    }

    pub(super) fn raw_set(&mut self, field: &'static str, env_name: &str) -> Option<Raw> {
        self.pick(field, env_name, false)
    }

    #[cfg_attr(not(feature = "otel"), allow(dead_code))]
    pub(super) fn present(&self, field: &str, env_name: &str) -> bool {
        let usable = |value: String| !value.is_empty();
        (self.env)(env_name).is_some_and(usable)
            || self
                .file
                .and_then(|file| file.get(field))
                .is_some_and(|value| usable(value.to_string()))
    }

    fn pick(&mut self, field: &'static str, env_name: &str, allow_empty: bool) -> Option<Raw> {
        let usable = |value: String| {
            if allow_empty || !value.is_empty() {
                Some(value)
            } else {
                None
            }
        };
        if let Some(value) = (self.env)(env_name).and_then(usable) {
            self.sources.0.insert(field, Origin::Env);
            return Some(Raw::env(env_name, value));
        }
        if let Some(file) = self.file {
            if let Some(value) = file.get(field).and_then(|v| usable(v.to_string())) {
                self.sources.0.insert(field, Origin::File);
                return Some(Raw::file(&file.path, field, &value));
            }
        }
        self.sources.0.insert(field, Origin::Default);
        None
    }
}

pub(super) fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_bool;

    #[test]
    fn parses_booleans_and_rejects_garbage() {
        assert_eq!(parse_bool("TRUE"), Some(true));
        assert_eq!(parse_bool("0"), Some(false));
        assert_eq!(parse_bool("maybe"), None);
    }
}
