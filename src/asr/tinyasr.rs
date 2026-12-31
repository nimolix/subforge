//! Telegram TinyASR, run in-process. Models are downloaded once, from a pinned revision with known checksums.

use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use tinyasr::{Models, Transcription};

use super::{AsrError, Request, Transcriber, Word};
use crate::cancel::Cancel;
use crate::config::TinyAsr as Settings;

const BASE_URL: &str =
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models";

struct ModelFile {
    name: &'static str,
    /// Of the compressed download.
    sha256: &'static str,
}

const VAD: ModelFile =
    ModelFile { name: "silero_vad.onnx", sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13" };

const PACKS: &[(&[&str], ModelFile)] = &[
    (
        &["en", "ru", "uk"],
        ModelFile { name: "en-ru-uk.tzf", sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53" },
    ),
    (&["fa"], ModelFile { name: "fa.tzf", sha256: "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f" }),
];

pub struct TinyAsr {
    settings: Settings,
    pack: &'static ModelFile,
    /// Loaded on first use and shared by all workers.
    models: Mutex<Option<Arc<Models>>>,
}

impl TinyAsr {
    pub fn new(settings: &Settings, language: &str) -> Result<Self> {
        let Some((_, pack)) = PACKS.iter().find(|(langs, _)| langs.contains(&language)) else {
            let known: Vec<_> = PACKS.iter().flat_map(|(langs, _)| langs.iter().copied()).collect();
            bail!("tinyasr: language {language:?} is not set up; available: {}", known.join(", "));
        };
        Ok(Self { settings: settings.clone(), pack, models: Mutex::new(None) })
    }

    fn models(&self, cancel: &Cancel) -> Result<Arc<Models>, AsrError> {
        let mut slot = self.models.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(m) = &*slot {
            return Ok(m.clone());
        }
        let asr = fetch(self.pack, &self.settings.model_dir, cancel)?;
        let vad = fetch(&VAD, &self.settings.model_dir, cancel)?;
        let mut models = Models::load_file(&asr, &vad)
            .map_err(|e| AsrError::Permanent(format!("cannot load model {}: {e}", asr.display())))?;
        models.set_threads(self.settings.threads);
        Ok(slot.insert(Arc::new(models)).clone())
    }

    fn run(&self, models: &Models, req: &Request) -> Result<Vec<Word>, AsrError> {
        let bad_audio = |e: hound::Error| AsrError::Permanent(format!("cannot read extracted audio: {e}"));
        let mut wav = hound::WavReader::open(req.audio).map_err(bad_audio)?;
        let total = f64::from(wav.duration().max(1));
        let mut samples = wav.samples::<i16>();
        let mut job = Transcription::new(models, req.language, self.settings.beam).map_err(AsrError::Permanent)?;
        let mut words = Vec::new();
        let mut fed = 0.0;
        let mut chunk = Vec::with_capacity(16_000);
        loop {
            chunk.clear();
            for s in samples.by_ref().take(16_000) {
                chunk.push(f32::from(s.map_err(bad_audio)?) / 32_768.0);
            }
            if chunk.is_empty() {
                job.finish();
            } else {
                job.push(&chunk);
            }
            // None means "needs more audio", or after finish(), "done".
            loop {
                if req.cancel.is_cancelled() {
                    return Err(AsrError::Cancelled);
                }
                let Some(piece) = job.next() else { break };
                words.extend(piece.into_iter().map(|w| Word {
                    text: w.text,
                    start: w.start.into(),
                    end: w.end.into(),
                    join: w.join,
                }));
            }
            if chunk.is_empty() {
                return Ok(words);
            }
            fed += chunk.len() as f64;
            (req.progress)(fed / total);
        }
    }
}

impl Transcriber for TinyAsr {
    fn name(&self) -> &str {
        "tinyasr"
    }

    fn transcribe(&self, req: &Request) -> Result<Vec<Word>, AsrError> {
        let models = self.models(req.cancel)?;
        catch_unwind(AssertUnwindSafe(|| self.run(&models, req))).unwrap_or_else(|_| {
            // Its thread pool may be left in a bad state, so the next video gets a fresh instance.
            *self.models.lock().unwrap_or_else(PoisonError::into_inner) = None;
            Err(AsrError::Permanent("tinyasr crashed on this audio".into()))
        })
    }
}

/// Returns the unpacked model's path, downloading it if it is not there yet.
fn fetch(file: &ModelFile, dir: &Path, cancel: &Cancel) -> Result<PathBuf, AsrError> {
    // The checksum in the name keeps files of different revisions apart.
    let path = dir.join(format!("{}-{}", &file.sha256[..12], file.name));
    if path.exists() {
        return Ok(path);
    }
    let disk = |e: std::io::Error| AsrError::Permanent(format!("cannot store model in {}: {e}", dir.display()));
    std::fs::create_dir_all(dir).map_err(disk)?;

    let url = format!("{BASE_URL}/{}.gz", file.name);
    tracing::info!(model = file.name, "downloading model");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(900)))
        .build()
        .into();
    let mut response = agent.get(&url).call().map_err(|e| match e {
        ureq::Error::StatusCode(c) if c < 500 && c != 429 && c != 408 => {
            AsrError::Permanent(format!("model download failed: HTTP {c} for {url}"))
        }
        e => AsrError::Temporary(format!("model download failed: {e}")),
    })?;

    let mut body = response.body_mut().as_reader();
    let mut packed = tempfile::tempfile_in(dir).map_err(disk)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(AsrError::Cancelled);
        }
        let n = body.read(&mut buf).map_err(|e| AsrError::Temporary(format!("model download interrupted: {e}")))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        packed.write_all(&buf[..n]).map_err(disk)?;
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != file.sha256 {
        return Err(AsrError::Temporary(format!("model {} has the wrong checksum: {got}", file.name)));
    }

    std::io::Seek::rewind(&mut packed).map_err(disk)?;
    let mut unpacked = tempfile::NamedTempFile::new_in(dir).map_err(disk)?;
    std::io::copy(&mut flate2::read::GzDecoder::new(packed), &mut unpacked).map_err(disk)?;
    crate::subtitle::make_readable(unpacked.as_file()).map_err(disk)?;
    unpacked.persist(&path).map_err(|e| disk(e.error))?;
    Ok(path)
}
