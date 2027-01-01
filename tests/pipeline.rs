//! The whole pipeline with real FFmpeg and a fake engine. Needs ffmpeg and ffprobe on the PATH.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use subforge::asr::{AsrError, Request, Transcriber, Word};
use subforge::cancel::Cancel;
use subforge::config::Config;
use subforge::media::{self, MediaError};
use subforge::processor::{Outcome, Processor, find_videos};

type Reply = dyn Fn(usize, &Request) -> Result<Vec<Word>, AsrError> + Send + Sync;

struct Fake {
    calls: AtomicUsize,
    running: AtomicUsize,
    peak: AtomicUsize,
    reply: Box<Reply>,
}

impl Transcriber for Fake {
    fn name(&self) -> &str {
        "fake"
    }
    fn transcribe(&self, r: &Request) -> Result<Vec<Word>, AsrError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        let out = (self.reply)(call, r);
        self.running.fetch_sub(1, Ordering::SeqCst);
        out
    }
}

fn fake(reply: impl Fn(usize, &Request) -> Result<Vec<Word>, AsrError> + Send + Sync + 'static) -> Arc<Fake> {
    Arc::new(Fake { calls: 0.into(), running: 0.into(), peak: 0.into(), reply: Box::new(reply) })
}

fn hello() -> Vec<Word> {
    let w = |text: &str, start, end| Word { text: text.into(), start, end, join: false };
    vec![w("Hello", 0.1, 0.4), w("سلام.", 0.5, 0.9)]
}

fn ffmpeg(args: &[&str], out: &Path) {
    let ok = Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(out).status().unwrap();
    assert!(ok.success(), "ffmpeg {args:?}");
}

const PICTURE: [&str; 4] = ["-f", "lavfi", "-i", "color=black:s=64x64:r=10:d=1"];
const TONE: [&str; 4] = ["-f", "lavfi", "-i", "sine=d=1"];

fn video(path: &Path) {
    ffmpeg(&[&PICTURE[..], &TONE[..]].concat(), path);
}

fn run(engine: Arc<Fake>, videos: &[PathBuf], edit: impl Fn(&mut Config)) -> Vec<Outcome> {
    let mut config = Config::default();
    edit(&mut config);
    let p = Processor::new(config, engine, Cancel::default()).with_retry_delay(Duration::from_millis(1));
    p.run(videos).into_iter().map(|r| r.outcome).collect()
}

const DONE: Outcome = Outcome::Done { subtitles: 1 };

#[test]
fn every_format_gets_subtitles_and_the_video_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    for ext in ["mp4", "mkv", "avi", "mov", "webm", "m4v"] {
        video(&dir.path().join(format!("clip {ext} فیلم.{ext}")));
    }
    let videos = find_videos(dir.path(), false).unwrap();
    assert_eq!(videos.len(), 6);
    let before: Vec<_> = videos.iter().map(|v| std::fs::read(v).unwrap()).collect();
    let engine = fake(|_, r| {
        let wav = hound::WavReader::open(r.audio).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.spec().channels, wav.spec().bits_per_sample), (16_000, 1, 16));
        assert!((wav.duration() as f64 / 16_000.0 - 1.0).abs() < 0.15, "{}", wav.duration());
        Ok(hello())
    });
    assert!(run(engine, &videos, |_| {}).iter().all(|o| *o == DONE));
    for (v, old) in videos.iter().zip(before) {
        assert!(std::fs::read(v).unwrap() == old);
        let srt = std::fs::read_to_string(v.with_extension("srt")).unwrap();
        assert_eq!(srt, "1\n00:00:00,100 --> 00:00:00,900\nHello سلام.\n\n");
    }
}

#[test]
fn one_bad_video_does_not_stop_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let p = |n: &str| dir.path().join(n);
    video(&p("a.mp4"));
    std::fs::write(p("b.mp4"), "not a video").unwrap();
    ffmpeg(&PICTURE, &p("c.mp4"));
    video(&p("d.mp4"));
    let out = run(fake(|_, _| Ok(hello())), &find_videos(dir.path(), false).unwrap(), |_| {});
    assert_eq!((&out[0], &out[3]), (&DONE, &DONE));
    assert!(matches!(&out[1], Outcome::Failed(e) if e.contains("corrupt")), "{:?}", out[1]);
    assert!(matches!(&out[2], Outcome::Failed(e) if e.contains("no audio")), "{:?}", out[2]);
}

#[test]
fn truncated_video_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let (whole, cut) = (dir.path().join("whole.mp4"), dir.path().join("cut.mp4"));
    let args = ["-f", "lavfi", "-i", "testsrc=s=320x240:r=10:d=20", "-f", "lavfi", "-i", "sine=d=20"];
    ffmpeg(&[&args[..], &["-movflags", "+faststart"]].concat(), &whole);
    let bytes = std::fs::read(&whole).unwrap();
    std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
    let out = run(fake(|_, _| Ok(hello())), &[cut], |_| {});
    assert!(matches!(&out[0], Outcome::Failed(e) if e.contains("incomplete")), "{:?}", out[0]);
}

#[test]
fn late_audio_keeps_its_place_on_the_timeline() {
    let dir = tempfile::tempdir().unwrap();
    let (v, wav) = (dir.path().join("late.mkv"), dir.path().join("a.wav"));
    ffmpeg(
        &["-f", "lavfi", "-i", "color=black:s=64x64:r=10:d=4", "-itsoffset", "2", "-f", "lavfi", "-i", "sine=d=1"],
        &v,
    );
    media::extract_audio(&v, &media::probe(&v).unwrap(), &wav, &Cancel::default()).unwrap();
    let samples: Vec<i16> = hound::WavReader::open(&wav).unwrap().into_samples().map(Result::unwrap).collect();
    let first = samples.iter().position(|s| s.abs() > 500).unwrap() as f64 / 16_000.0;
    assert!((first - 2.0).abs() < 0.1, "tone starts at {first}");
}

#[test]
fn existing_subtitles_are_kept_unless_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path().join("a.mp4");
    let srt = dir.path().join("a.srt");
    video(&v);
    let good = "1\n00:00:00,000 --> 00:00:01,000\nMine\n";
    let try_with = |content: &str, overwrite| {
        std::fs::write(&srt, content).unwrap();
        let out = run(fake(|_, _| Ok(hello())), std::slice::from_ref(&v), |c| c.processing.overwrite = overwrite);
        (out.into_iter().next().unwrap(), std::fs::read_to_string(&srt).unwrap())
    };
    assert_eq!(try_with(good, false), (Outcome::Skipped, good.into()));
    assert_eq!(try_with("", false).0, DONE);
    let (out, content) = try_with("my notes", false);
    assert!(matches!(out, Outcome::Failed(_)) && content == "my notes");
    assert!(try_with(good, true).1.contains("Hello"));
}

#[test]
fn only_temporary_errors_are_retried() {
    let dir = tempfile::tempdir().unwrap();
    let v = [dir.path().join("a.mp4")];
    video(&v[0]);
    let flaky = fake(|n, _| if n < 2 { Err(AsrError::Temporary("busy".into())) } else { Ok(hello()) });
    assert_eq!(run(flaky.clone(), &v, |_| {}), [DONE]);
    assert_eq!(flaky.calls.load(Ordering::SeqCst), 3);

    std::fs::remove_file(v[0].with_extension("srt")).unwrap();
    let down = fake(|_, _| Err(AsrError::Temporary("busy".into())));
    assert_eq!(run(down.clone(), &v, |c| c.processing.retry_attempts = 1), [Outcome::Failed("busy".into())]);
    assert_eq!(down.calls.load(Ordering::SeqCst), 2);

    let broken = fake(|_, _| Err(AsrError::Permanent("bad key".into())));
    assert_eq!(run(broken.clone(), &v, |_| {}), [Outcome::Failed("bad key".into())]);
    assert_eq!(broken.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn no_speech_and_bad_timings_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let v = [dir.path().join("a.mp4")];
    video(&v[0]);
    assert_eq!(run(fake(|_, _| Ok(vec![])), &v, |_| {}), [Outcome::NoSpeech]);
    let backwards = fake(|_, _| Ok(hello().into_iter().rev().collect()));
    assert!(matches!(&run(backwards, &v, |_| {})[0], Outcome::Failed(e) if e.contains("invalid timing")));
    assert!(!v[0].with_extension("srt").exists());
}

#[test]
fn concurrency_is_used_and_limited() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..6 {
        video(&dir.path().join(format!("{i}.mp4")));
    }
    let engine = fake(|_, _| {
        std::thread::sleep(Duration::from_millis(500));
        Ok(hello())
    });
    let out = run(engine.clone(), &find_videos(dir.path(), false).unwrap(), |c| c.processing.concurrency = 3);
    assert!(out.iter().all(|o| *o == DONE));
    assert_eq!(engine.peak.load(Ordering::SeqCst), 3);
}

#[test]
fn cancelling_stops_the_batch() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..3 {
        video(&dir.path().join(format!("{i}.mp4")));
    }
    let engine = fake(|_, r| {
        r.cancel.cancel();
        Err(AsrError::Cancelled)
    });
    let out = run(engine.clone(), &find_videos(dir.path(), false).unwrap(), |c| c.processing.concurrency = 1);
    assert!(out.iter().all(|o| *o == Outcome::Cancelled));
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn cancelled_extraction_stops() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path().join("a.mp4");
    video(&v);
    let cancel = Cancel::default();
    cancel.cancel();
    let out = media::extract_audio(&v, &media::probe(&v).unwrap(), &dir.path().join("a.wav"), &cancel);
    assert!(matches!(out, Err(MediaError::Cancelled)));
}

#[test]
fn scanning_and_name_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let p = |n: &str| dir.path().join(n);
    std::fs::create_dir(p("sub")).unwrap();
    for n in ["a.mp4", "A.mkv", "notes.txt", "._a.mp4", "sub/c.mov"] {
        std::fs::write(p(n), "").unwrap();
    }
    assert_eq!(find_videos(dir.path(), false).unwrap(), [p("A.mkv"), p("a.mp4")]);
    assert_eq!(find_videos(dir.path(), true).unwrap().len(), 3);
    assert!(find_videos(&p("missing"), true).is_err());
    let engine = fake(|_, _| Ok(hello()));
    let out = run(engine.clone(), &[p("A.mkv"), p("a.mp4")], |_| {});
    assert!(out.iter().all(|o| matches!(o, Outcome::Failed(e) if e.contains("same name"))));
    assert_eq!(engine.calls.load(Ordering::SeqCst), 0);
}
