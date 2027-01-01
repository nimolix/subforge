//! Settings: defaults, then the YAML file, then `SUBFORGE_*` variables, then command-line flags.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub log: Log,
    pub processing: Processing,
    pub transcription: Transcription,
    pub subtitles: Subtitles,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    pub level: String,
    /// `text` or `json`.
    pub format: String,
}

impl Default for Log {
    fn default() -> Self {
        Self { level: "info".into(), format: "text".into() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Processing {
    pub recursive: bool,
    pub concurrency: usize,
    pub overwrite: bool,
    /// Extra attempts after a temporary failure.
    pub retry_attempts: u32,
}

impl Default for Processing {
    fn default() -> Self {
        Self { recursive: false, concurrency: 2, overwrite: false, retry_attempts: 3 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Transcription {
    pub provider: String,
    pub language: String,
    pub providers: Providers,
}

impl Default for Transcription {
    fn default() -> Self {
        Self { provider: "tinyasr".into(), language: "en".into(), providers: Providers::default() }
    }
}

/// Settings of each engine, one section per engine.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Providers {
    pub tinyasr: TinyAsr,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TinyAsr {
    pub model_dir: PathBuf,
    pub threads: usize,
    /// Beam width: 1 is fastest, 4 is the model authors' default.
    pub beam: usize,
}

impl Default for TinyAsr {
    fn default() -> Self {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))
            .unwrap_or_else(std::env::temp_dir);
        Self { model_dir: cache.join("subforge/models"), threads: 4, beam: 4 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Subtitles {
    pub max_characters_per_line: usize,
    pub max_lines: usize,
    pub max_duration_seconds: f64,
    /// A silence at least this long always starts a new subtitle.
    pub split_pause_seconds: f64,
}

impl Default for Subtitles {
    fn default() -> Self {
        Self { max_characters_per_line: 42, max_lines: 2, max_duration_seconds: 7.0, split_pause_seconds: 0.8 }
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut config = match path {
            Some(p) => {
                let text = std::fs::read_to_string(p).with_context(|| format!("cannot read config {}", p.display()))?;
                Self::parse(&text).with_context(|| format!("invalid config {}", p.display()))?
            }
            None => Self::default(),
        };
        config.apply_env(|name| std::env::var(name).ok())?;
        Ok(config)
    }

    fn parse(text: &str) -> Result<Self> {
        // An empty or comment-only file is null in YAML, and means "all defaults".
        Ok(serde_yaml_ng::from_str::<Option<Self>>(text)?.unwrap_or_default())
    }

    fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) -> Result<()> {
        if let Some(v) = get("SUBFORGE_LOG_LEVEL") {
            self.log.level = v;
        }
        if let Some(v) = get("SUBFORGE_PROVIDER") {
            self.transcription.provider = v;
        }
        if let Some(v) = get("SUBFORGE_LANGUAGE") {
            self.transcription.language = v;
        }
        if let Some(v) = get("SUBFORGE_MODEL_DIR") {
            self.transcription.providers.tinyasr.model_dir = v.into();
        }
        if let Some(v) = get("SUBFORGE_CONCURRENCY") {
            self.processing.concurrency = v.parse().context("SUBFORGE_CONCURRENCY must be a whole number")?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.log.level.parse::<tracing::Level>().is_err() {
            bail!("log.level must be error, warn, info, debug or trace, not {:?}", self.log.level);
        }
        ensure!(matches!(self.log.format.as_str(), "text" | "json"), "log.format must be text or json");
        ensure!((1..=64).contains(&self.processing.concurrency), "processing.concurrency must be 1-64");
        ensure!(self.processing.retry_attempts <= 20, "processing.retry_attempts must be at most 20");
        let tiny = &self.transcription.providers.tinyasr;
        ensure!((1..=64).contains(&tiny.threads), "tinyasr.threads must be 1-64");
        ensure!((1..=32).contains(&tiny.beam), "tinyasr.beam must be 1-32");
        let s = &self.subtitles;
        ensure!(s.max_characters_per_line >= 10, "subtitles.max_characters_per_line must be at least 10");
        ensure!(s.max_lines >= 1, "subtitles.max_lines must be at least 1");
        ensure!(
            s.max_duration_seconds.is_finite() && s.max_duration_seconds >= 1.0,
            "subtitles.max_duration_seconds must be at least 1"
        );
        ensure!(
            s.split_pause_seconds.is_finite() && s.split_pause_seconds > 0.0,
            "subtitles.split_pause_seconds must be above 0"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_example_are_valid() {
        Config::default().validate().unwrap();
        Config::parse(include_str!("../config.example.yaml")).unwrap().validate().unwrap();
        Config::parse("# nothing\n").unwrap().validate().unwrap();
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c = Config::parse("processing:\n  concurrency: 5\n").unwrap();
        assert_eq!((c.processing.concurrency, c.processing.retry_attempts), (5, 3));
    }

    #[test]
    fn typos_and_bad_values_are_rejected() {
        assert!(Config::parse("processing:\n  concurency: 5\n").is_err());
        assert!(Config::parse("processing:\n  concurrency: 0\n").unwrap().validate().is_err());
        assert!(Config::parse("subtitles:\n  max_duration_seconds: .nan\n").unwrap().validate().is_err());
    }

    #[test]
    fn environment_overrides_file() {
        let mut c = Config::parse("transcription:\n  language: ru\n").unwrap();
        c.apply_env(|k| (k == "SUBFORGE_LANGUAGE").then(|| "en".into())).unwrap();
        assert_eq!(c.transcription.language, "en");
        assert!(c.apply_env(|k| (k == "SUBFORGE_CONCURRENCY").then(|| "x".into())).is_err());
    }
}
