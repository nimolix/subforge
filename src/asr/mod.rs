//! Speech recognition engines behind one trait. See README.md, "Adding an engine".

mod tinyasr;

use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, bail};

use crate::cancel::Cancel;
use crate::config::Transcription;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    /// Text with its punctuation.
    pub text: String,
    /// Seconds from the start of the audio.
    pub start: f64,
    pub end: f64,
    /// Written without a space before it (Chinese characters, Khmer syllables).
    pub join: bool,
}

pub struct Request<'a> {
    /// 16 kHz mono 16-bit WAV.
    pub audio: &'a Path,
    pub language: &'a str,
    pub cancel: &'a Cancel,
    /// Call with 0.0-1.0 as work advances.
    pub progress: &'a dyn Fn(f64),
}

#[derive(Debug, thiserror::Error)]
pub enum AsrError {
    #[error("cancelled")]
    Cancelled,
    /// Worth retrying: network trouble, rate limits.
    #[error("{0}")]
    Temporary(String),
    #[error("{0}")]
    Permanent(String),
}

/// A speech recognition engine. One instance is shared by all workers.
pub trait Transcriber: Send + Sync {
    fn name(&self) -> &str;

    /// Returns the words in order with real timings. An engine that cannot time its words must return an error
    /// rather than estimate them. No speech is an empty list.
    fn transcribe(&self, request: &Request) -> Result<Vec<Word>, AsrError>;
}

pub struct ProviderInfo {
    pub name: &'static str,
    pub available: bool,
    pub description: &'static str,
}

pub const PROVIDERS: &[ProviderInfo] = &[
    ProviderInfo { name: "tinyasr", available: true, description: "Telegram TinyASR, runs locally (default)" },
    ProviderInfo { name: "openai", available: false, description: "OpenAI transcription API, planned" },
];

pub fn create(config: &Transcription) -> Result<Arc<dyn Transcriber>> {
    match config.provider.as_str() {
        "tinyasr" => Ok(Arc::new(tinyasr::TinyAsr::new(&config.providers.tinyasr, &config.language)?)),
        other if PROVIDERS.iter().any(|p| p.name == other) => bail!("provider {other:?} is not implemented yet"),
        other => bail!("unknown provider {other:?}; run `subforge providers` for the list"),
    }
}

/// Rejects timings that would make a broken subtitle file.
pub fn check_timings(words: &[Word]) -> Result<(), AsrError> {
    let mut last = 0.0;
    for w in words {
        if !(w.start.is_finite() && w.end.is_finite() && w.start >= last && w.end >= w.start) {
            return Err(AsrError::Permanent(format!(
                "engine returned invalid timing for {:?}: {}-{} s after {last} s",
                w.text, w.start, w.end
            )));
        }
        last = w.start;
    }
    Ok(())
}
