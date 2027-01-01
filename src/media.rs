//! FFmpeg and FFprobe: inspecting videos and extracting their audio.

use std::fs::File;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Deserialize;

use crate::cancel::Cancel;

const EXTENSIONS: &[&str] = &["mp4", "mkv", "avi", "mov", "webm", "m4v"];

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("cancelled")]
    Cancelled,
    #[error("no audio track")]
    NoAudio,
    #[error("no video track")]
    NoVideo,
    #[error("corrupt or incomplete video: {0}")]
    Corrupt(String),
    #[error("{0}")]
    Io(String),
}

pub fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

#[derive(Debug, PartialEq)]
pub struct AudioTrack {
    pub index: u32,
    /// The length the file claims for this track, if it says.
    pub duration: Option<f64>,
}

#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    streams: Vec<Stream>,
}

#[derive(Deserialize)]
struct Stream {
    index: u32,
    codec_type: Option<String>,
    duration: Option<String>,
    #[serde(default)]
    disposition: Disposition,
    #[serde(default)]
    tags: Tags,
}

#[derive(Default, Deserialize)]
struct Disposition {
    #[serde(default)]
    default: u8,
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Default, Deserialize)]
struct Tags {
    /// Where Matroska keeps a track's length, as HH:MM:SS.fraction.
    #[serde(rename = "DURATION")]
    duration: Option<String>,
}

fn clock_seconds(s: &str) -> Option<f64> {
    s.split(':').try_fold(0.0, |total, part| Some(total * 60.0 + part.trim().parse::<f64>().ok()?))
}

/// Finds the audio track to transcribe: the one marked default, else the first.
pub fn probe(video: &Path) -> Result<AudioTrack, MediaError> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(file_url(video))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| MediaError::Io(format!("cannot run ffprobe: {e}")))?;
    if !out.status.success() {
        return Err(MediaError::Corrupt(tail(&out.stderr)));
    }
    let probe: Probe =
        serde_json::from_slice(&out.stdout).map_err(|e| MediaError::Io(format!("unexpected ffprobe output: {e}")))?;
    pick_track(&probe)
}

fn pick_track(probe: &Probe) -> Result<AudioTrack, MediaError> {
    let of = |kind: &'static str| probe.streams.iter().filter(move |s| s.codec_type.as_deref() == Some(kind));
    // Cover art counts as a video stream.
    if !of("video").any(|s| s.disposition.attached_pic == 0) {
        return Err(MediaError::NoVideo);
    }
    let track =
        of("audio").find(|s| s.disposition.default == 1).or_else(|| of("audio").next()).ok_or(MediaError::NoAudio)?;
    let duration = track.duration.as_deref().or(track.tags.duration.as_deref()).and_then(clock_seconds);
    Ok(AudioTrack { index: track.index, duration })
}

/// Writes a track as 16 kHz mono 16-bit WAV, aligned with the video's own timeline.
pub fn extract_audio(video: &Path, track: &AudioTrack, wav: &Path, cancel: &Cancel) -> Result<(), MediaError> {
    let io = |e: std::io::Error| MediaError::Io(format!("cannot run ffmpeg: {e}"));
    // Stderr goes to a file: a badly damaged video can log more than a pipe holds, which would block ffmpeg.
    let mut log = tempfile::tempfile().map_err(io)?;
    let mut child = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-i"])
        .arg(file_url(video))
        .args(["-map", &format!("0:{}", track.index)])
        // Pads a late start and fills gaps with silence; otherwise all later subtitles would be early.
        .args(["-af", "aresample=async=1:first_pts=0"])
        .args(["-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le", "-f", "wav"])
        .arg(wav)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log.try_clone().map_err(io)?)
        .spawn()
        .map_err(io)?;
    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MediaError::Cancelled);
        }
        match child.try_wait().map_err(io)? {
            Some(status) => break status,
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled); // Ctrl-C reaches ffmpeg directly too, so this is not its failure
    }
    let messages = read_log(&mut log);
    if !status.success() {
        return Err(MediaError::Corrupt(messages));
    }
    if !messages.is_empty() {
        tracing::warn!(video = %video.display(), %messages, "ffmpeg reported problems");
    }

    let reader = hound::WavReader::open(wav).map_err(|e| MediaError::Corrupt(format!("no usable audio: {e}")))?;
    let got = f64::from(reader.duration()) / 16_000.0;
    // ffmpeg reads a truncated file as far as it can and still succeeds.
    if let Some(expected) = track.duration
        && expected - got > (expected * 0.01).max(2.0)
    {
        return Err(MediaError::Corrupt(format!("only {got:.1} of {expected:.1} s of audio could be read")));
    }
    Ok(())
}

/// Stops ffmpeg from reading a name such as `a:b.mp4` as a protocol, or `-x.mp4` as an option.
fn file_url(path: &Path) -> std::ffi::OsString {
    let mut s = std::ffi::OsString::from("file:");
    s.push(path);
    s
}

fn read_log(log: &mut File) -> String {
    use std::io::{Read, Seek};
    let mut bytes = Vec::new();
    let _ = log.rewind();
    let _ = log.take(1 << 20).read_to_end(&mut bytes);
    tail(&bytes)
}

fn tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<_> = text.lines().rev().filter(|l| !l.trim().is_empty()).take(3).collect();
    lines.reverse();
    lines.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_video_names() {
        for ok in ["a.mp4", "a.MKV", "a.b.avi", "x.mov", "x.webm", "x.M4V", "فیلم.mp4"] {
            assert!(is_video(Path::new(ok)), "{ok}");
        }
        for no in ["a.srt", "mp4", "a.mp3", "a"] {
            assert!(!is_video(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn picks_default_audio_and_ignores_cover_art() {
        let p = |s: &str| pick_track(&serde_json::from_str(s).unwrap());
        let t = p(r#"{"streams":[{"index":0,"codec_type":"video"},{"index":1,"codec_type":"audio"},
            {"index":2,"codec_type":"audio","disposition":{"default":1},"tags":{"DURATION":"01:00:02.500000000"}}]}"#);
        assert_eq!(t.unwrap(), AudioTrack { index: 2, duration: Some(3602.5) });
        assert!(matches!(p(r#"{"streams":[{"index":0,"codec_type":"video"}]}"#), Err(MediaError::NoAudio)));
        let art = r#"{"streams":[{"index":0,"codec_type":"audio"},
            {"index":1,"codec_type":"video","disposition":{"attached_pic":1}}]}"#;
        assert!(matches!(p(art), Err(MediaError::NoVideo)));
    }
}
