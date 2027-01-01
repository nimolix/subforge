//! Finding videos and working through them.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use crate::asr::{AsrError, Request, Transcriber, check_timings};
use crate::cancel::Cancel;
use crate::config::Config;
use crate::media::{self, MediaError};
use crate::subtitle;

const PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done {
        subtitles: usize,
    },
    /// Already has subtitles.
    Skipped,
    /// Nothing was said, so no file is written.
    NoSpeech,
    Failed(String),
    Cancelled,
}

#[derive(Debug)]
pub struct Report {
    pub video: PathBuf,
    pub outcome: Outcome,
}

/// Lists videos in a folder in name order. Hidden files are ignored, including macOS `._` companions.
pub fn find_videos(dir: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    ensure!(dir.is_dir(), "{} is not a folder", dir.display());
    let depth = if recursive { usize::MAX } else { 1 };
    let visible = |e: &walkdir::DirEntry| e.depth() == 0 || !e.file_name().as_encoded_bytes().starts_with(b".");
    let mut found = Vec::new();
    for entry in walkdir::WalkDir::new(dir).max_depth(depth).sort_by_file_name().into_iter().filter_entry(visible) {
        match entry {
            Ok(e) if e.file_type().is_file() && media::is_video(e.path()) => found.push(e.into_path()),
            Ok(_) => {}
            Err(e) if e.depth() == 0 => return Err(e).context("cannot read input folder"),
            Err(e) => tracing::warn!(error = %e, "skipping unreadable folder"),
        }
    }
    Ok(found)
}

pub struct Processor {
    config: Config,
    engine: Arc<dyn Transcriber>,
    cancel: Cancel,
    retry_delay: Duration,
}

enum Failure {
    Cancelled,
    Temporary(String),
    Permanent(String),
}

impl From<AsrError> for Failure {
    fn from(e: AsrError) -> Self {
        match e {
            AsrError::Cancelled => Self::Cancelled,
            AsrError::Temporary(m) => Self::Temporary(m),
            AsrError::Permanent(m) => Self::Permanent(m),
        }
    }
}

impl From<MediaError> for Failure {
    fn from(e: MediaError) -> Self {
        match e {
            MediaError::Cancelled => Self::Cancelled,
            e => Self::Permanent(e.to_string()),
        }
    }
}

fn io_failure(what: &str) -> impl Fn(std::io::Error) -> Failure {
    move |e| Failure::Permanent(format!("{what}: {e}"))
}

impl Processor {
    pub fn new(config: Config, engine: Arc<dyn Transcriber>, cancel: Cancel) -> Self {
        Self { config, engine, cancel, retry_delay: Duration::from_secs(1) }
    }

    /// Delay before the first retry; it doubles each time.
    pub fn with_retry_delay(mut self, delay: Duration) -> Self {
        self.retry_delay = delay;
        self
    }

    /// Processes every video. One failure never stops the others. Reports are in input order.
    pub fn run(&self, videos: &[PathBuf]) -> Vec<Report> {
        // Two videos that differ only in extension would write the same subtitle file. Case is ignored because
        // macOS and Windows disks usually ignore it.
        let key = |v: &PathBuf| v.with_extension("srt").to_string_lossy().to_lowercase();
        let mut targets: HashMap<String, usize> = HashMap::new();
        for v in videos {
            *targets.entry(key(v)).or_default() += 1;
        }

        let next = AtomicUsize::new(0);
        let reports = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..self.config.processing.concurrency.min(videos.len()) {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(video) = videos.get(i) else { break };
                        let outcome = if self.cancel.is_cancelled() {
                            Outcome::Cancelled
                        } else if targets[&key(video)] > 1 {
                            Outcome::Failed("another video in this folder has the same name, so both would write the same .srt; rename one".into())
                        } else {
                            self.process(video)
                        };
                        log_outcome(video, &outcome);
                        reports.lock().unwrap().push((i, Report { video: video.clone(), outcome }));
                    }
                });
            }
        });
        let mut reports = reports.into_inner().unwrap();
        reports.sort_by_key(|(i, _)| *i);
        reports.into_iter().map(|(_, r)| r).collect()
    }

    fn process(&self, video: &Path) -> Outcome {
        let srt = video.with_extension("srt");
        if !self.config.processing.overwrite {
            match std::fs::read(&srt) {
                Ok(old) if subtitle::looks_like_srt(&old) => return Outcome::Skipped,
                Ok(old) if !old.is_empty() => {
                    return Outcome::Failed(format!(
                        "{} exists but is not a valid subtitle file; use --overwrite to replace it",
                        srt.display()
                    ));
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Outcome::Failed(format!("cannot read {}: {e}", srt.display()));
                }
                _ => {}
            }
        }
        match self.generate(video, &srt) {
            Ok(0) => Outcome::NoSpeech,
            Ok(subtitles) => Outcome::Done { subtitles },
            Err(Failure::Cancelled) => Outcome::Cancelled,
            Err(Failure::Temporary(e) | Failure::Permanent(e)) => Outcome::Failed(e),
        }
    }

    fn generate(&self, video: &Path, srt: &Path) -> Result<usize, Failure> {
        let started = Instant::now();
        tracing::info!(video = %video.display(), "extracting audio");
        let track = media::probe(video)?;
        // Removed when dropped, on every way out of this function.
        let work = tempfile::Builder::new().prefix("subforge-").tempdir().map_err(io_failure("temporary folder"))?;
        let wav = work.path().join("audio.wav");
        media::extract_audio(video, &track, &wav, &self.cancel)?;

        tracing::info!(video = %video.display(), engine = self.engine.name(), "transcribing");
        let words = self.transcribe(video, &wav)?;
        check_timings(&words)?;
        let cues = subtitle::segment(&words, &self.config.subtitles);
        if cues.is_empty() {
            return Ok(0);
        }
        if self.cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        subtitle::write_atomic(srt, &subtitle::to_srt(&cues), self.config.processing.overwrite)
            .map_err(io_failure("cannot write subtitles"))?;
        tracing::debug!(video = %video.display(), seconds = started.elapsed().as_secs_f64(), "finished");
        Ok(cues.len())
    }

    fn transcribe(&self, video: &Path, wav: &Path) -> Result<Vec<crate::asr::Word>, Failure> {
        let logged = Cell::new(Instant::now());
        let progress = |done: f64| {
            if logged.get().elapsed() >= PROGRESS_INTERVAL {
                logged.set(Instant::now());
                tracing::info!(video = %video.display(), percent = (done * 100.0) as u32, "progress");
            }
        };
        let request = Request {
            audio: wav,
            language: &self.config.transcription.language,
            cancel: &self.cancel,
            progress: &progress,
        };
        let mut attempt = 0;
        loop {
            match self.engine.transcribe(&request) {
                Err(AsrError::Temporary(error)) if attempt < self.config.processing.retry_attempts => {
                    let delay = self.retry_delay * 2u32.pow(attempt.min(6));
                    attempt += 1;
                    tracing::warn!(video = %video.display(), %error, attempt, ?delay, "temporary failure, retrying");
                    self.cancel.sleep(delay);
                    if self.cancel.is_cancelled() {
                        return Err(Failure::Cancelled);
                    }
                }
                other => return Ok(other?),
            }
        }
    }
}

fn log_outcome(video: &Path, outcome: &Outcome) {
    let video = video.display();
    match outcome {
        Outcome::Done { subtitles } => tracing::info!(%video, subtitles, "done"),
        Outcome::Skipped => tracing::info!(%video, "skipped: already has subtitles"),
        Outcome::NoSpeech => tracing::warn!(%video, "no speech found, nothing written"),
        Outcome::Failed(error) => tracing::error!(%video, %error, "failed"),
        Outcome::Cancelled => tracing::debug!(%video, "cancelled"),
    }
}
