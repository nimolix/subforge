//! Turning timed words into readable subtitles, and reading and writing SRT files.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use unicode_width::UnicodeWidthChar;

use crate::asr::Word;
use crate::config::Subtitles;

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub lines: Vec<String>,
}

/// A sentence ending sooner than this shares its subtitle with the next one, so it does not just flash by.
const MIN_SENTENCE_SECONDS: f64 = 1.0;

/// Groups words into subtitles: one per sentence where possible. All times come from the words themselves.
pub fn segment(words: &[Word], limits: &Subtitles) -> Vec<Cue> {
    let words: Vec<&Word> = words.iter().filter(|w| !w.text.trim().is_empty()).collect();
    let mut groups = Vec::new();
    for sentence in sentences(&words, limits) {
        split_to_fit(sentence, limits, &mut groups);
    }
    let mut cues = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        let start = group[0].start;
        let end = group.iter().map(|w| w.end).fold(start, f64::max).min(start + limits.max_duration_seconds);
        // Overlapping words must not make overlapping subtitles.
        let end = groups.get(i + 1).map_or(end, |next| end.min(next[0].start));
        cues.push(Cue { start, end, lines: wrap(group, limits.max_characters_per_line) });
    }
    cues
}

/// Cuts at sentence ends and long pauses, then joins very short sentences to the next one if both fit.
fn sentences<'a, 'w>(words: &'a [&'w Word], limits: &Subtitles) -> Vec<&'a [&'w Word]> {
    let pause = |k: usize| words[k].start - words[k - 1].end >= limits.split_pause_seconds;
    let mut out = Vec::new();
    let (mut from, mut last_end) = (0, 0);
    for k in 1..=words.len() {
        let at_pause = k == words.len() || pause(k);
        if !at_pause && !ends_with(words[k - 1], SENTENCE_ENDS) {
            continue;
        }
        // words[from..last_end] is a short sentence waiting for company; words[last_end..k] is the new one.
        if last_end > from && !fits(&words[from..k], limits) {
            out.push(&words[from..last_end]);
            from = last_end;
        }
        last_end = k;
        if at_pause || words[k - 1].end - words[from].start >= MIN_SENTENCE_SECONDS {
            out.push(&words[from..k]);
            from = k;
        }
    }
    out
}

fn fits(words: &[&Word], limits: &Subtitles) -> bool {
    words[words.len() - 1].end - words[0].start <= limits.max_duration_seconds
        && wrap_at(words, limits.max_characters_per_line).len() <= limits.max_lines
}

/// Halves a sentence until its parts fit, near the middle and preferably after a comma or similar.
fn split_to_fit<'a, 'w>(words: &'a [&'w Word], limits: &Subtitles, out: &mut Vec<&'a [&'w Word]>) {
    if words.len() == 1 || fits(words, limits) {
        out.push(words);
        return;
    }
    let total: usize = words.iter().map(|w| width(&w.text)).sum();
    let (mut before, mut best, mut best_cost) = (0, 1, f64::INFINITY);
    for k in 1..words.len() {
        before += width(&words[k - 1].text);
        let off_centre = (before as f64 / total.max(1) as f64 - 0.5).abs();
        let cost = if ends_with(words[k - 1], CLAUSE_ENDS) { off_centre - 0.2 } else { off_centre };
        if cost < best_cost {
            (best, best_cost) = (k, cost);
        }
    }
    split_to_fit(&words[..best], limits, out);
    split_to_fit(&words[best..], limits, out);
}

const SENTENCE_ENDS: &[char] = &['.', '?', '!', '…', '؟', '۔', '。', '？', '！', '।'];
const CLAUSE_ENDS: &[char] = &[',', ';', ':', '،', '؛', '，', '、', '；', '：', '—'];

fn ends_with(word: &Word, marks: &[char]) -> bool {
    word.text.trim_end().trim_end_matches(['"', '\'', '”', '’', '»', ')', ']']).ends_with(marks)
}

/// Visible characters: combining marks and zero-width joiners take no room.
fn width(s: &str) -> usize {
    s.chars().filter(|c| c.width().unwrap_or(0) > 0).count()
}

fn wrap(words: &[&Word], max: usize) -> Vec<String> {
    let lines = wrap_at(words, max);
    // The narrowest width that needs no extra line gives evenly filled lines.
    let widest = lines.iter().map(|l| width(l)).max().unwrap_or(0);
    let (mut low, mut high) = (1, widest);
    while low < high {
        let mid = (low + high) / 2;
        if wrap_at(words, mid).len() <= lines.len() { high = mid } else { low = mid + 1 }
    }
    wrap_at(words, high)
}

fn wrap_at(words: &[&Word], max: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for w in words {
        let text = w.text.trim();
        match lines.last_mut() {
            Some(line) => {
                let space = usize::from(!w.join);
                if width(line) + space + width(text) <= max {
                    line.push_str(&" "[..space]);
                    line.push_str(text);
                } else {
                    lines.push(text.into());
                }
            }
            None => lines.push(text.into()),
        }
    }
    lines
}

fn timestamp(ms: u64) -> String {
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn to_srt(cues: &[Cue]) -> String {
    let ms = |s: f64| (s * 1000.0).round() as u64;
    let mut out = String::new();
    for (i, cue) in cues.iter().enumerate() {
        // Players may reject a zero-length subtitle; one millisecond is within rounding.
        let (start, end) = (ms(cue.start), ms(cue.end).max(ms(cue.start) + 1));
        out += &format!("{}\n{} --> {}\n{}\n\n", i + 1, timestamp(start), timestamp(end), cue.lines.join("\n"));
    }
    out
}

/// Whether a file has at least one SRT timing line. Works on bytes, because older subtitles are often not UTF-8.
pub fn looks_like_srt(bytes: &[u8]) -> bool {
    let ascii: String =
        bytes.iter().filter(|b| **b != 0).map(|b| if b.is_ascii() { *b as char } else { '?' }).collect();
    ascii.lines().any(|l| {
        l.split_once("-->")
            .is_some_and(|(a, b)| is_timestamp(a.trim()) && b.split_whitespace().next().is_some_and(is_timestamp))
    })
}

fn is_timestamp(s: &str) -> bool {
    let parts: Vec<_> = s.split([':', ',', '.']).collect();
    parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Writes the whole file or nothing. Without `overwrite`, an existing non-empty file is never replaced.
pub fn write_atomic(path: &Path, text: &str, overwrite: bool) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new().prefix(".subforge-").suffix(".tmp").tempfile_in(dir)?;
    tmp.write_all(text.as_bytes())?;
    make_readable(tmp.as_file())?;
    tmp.as_file().sync_all()?;
    let replace = overwrite || std::fs::metadata(path).is_ok_and(|m| m.len() == 0);
    if replace { tmp.persist(path) } else { tmp.persist_noclobber(path) }.map(drop).map_err(|e| e.error)
}

/// Temporary files are private to their owner; results should have ordinary permissions.
pub fn make_readable(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(std::fs::Permissions::from_mode(0o644))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words of 0.3 s, 0.4 s apart.
    fn words(text: &str) -> Vec<Word> {
        let at = |i: usize| i as f64 * 0.4;
        text.split(' ')
            .enumerate()
            .map(|(i, t)| Word { text: t.into(), start: at(i), end: at(i) + 0.3, join: false })
            .collect()
    }

    #[test]
    fn formats_srt() {
        let cue = |start, end, l: &str| Cue { start, end, lines: vec![l.into()] };
        assert_eq!(
            to_srt(&[cue(1.2, 4.5, "Welcome."), cue(3661.0004, 3661.0004, "سلام دنیا")]),
            "1\n00:00:01,200 --> 00:00:04,500\nWelcome.\n\n2\n01:01:01,000 --> 01:01:01,001\nسلام دنیا\n\n"
        );
        assert_eq!(timestamp(59_999), "00:00:59,999");
        assert_eq!(timestamp(360_000_000), "100:00:00,000");
    }

    #[test]
    fn long_speech_respects_limits_and_loses_nothing() {
        let limits = Subtitles::default();
        for text in [
            "one two, three four five six seven eight nine ten ".repeat(30),
            "این یک جمله‌ی آزمایشی است، که باید به چند زیرنویس تقسیم شود ".repeat(30),
        ] {
            let input = words(text.trim());
            let cues = segment(&input, &limits);
            assert!(cues.len() > 10);
            for c in &cues {
                assert!(c.lines.len() <= 2 && c.lines.iter().all(|l| width(l) <= 42), "{c:?}");
                assert!(c.end > c.start && c.end - c.start <= 7.0, "{c:?}");
            }
            assert!(cues.windows(2).all(|p| p[0].end <= p[1].start));
            let joined: Vec<_> = cues.iter().flat_map(|c| c.lines.clone()).collect();
            assert_eq!(joined.join(" "), text.trim());
        }
    }

    #[test]
    fn splits_at_sentences_and_pauses() {
        let mut w = words("This is one sentence. Here is more after a pause");
        for x in &mut w[7..] {
            x.start += 2.0;
            x.end += 2.0;
        }
        let text: Vec<_> = segment(&w, &Subtitles::default()).iter().map(|c| c.lines.join("|")).collect();
        assert_eq!(text, ["This is one sentence.", "Here is more", "after a pause"]);
    }

    #[test]
    fn keeps_sentences_whole() {
        let text = |t: &str| -> Vec<String> {
            segment(&words(t), &Subtitles::default()).iter().map(|c| c.lines.join(" ")).collect()
        };
        assert_eq!(
            text(
                "Many believe that thousands of species are still waiting somewhere out there to be discovered. Today we follow a team."
            ),
            [
                "Many believe that thousands of species are still",
                "waiting somewhere out there to be discovered.",
                "Today we follow a team."
            ]
        );
        // Too short to stand alone, so it joins the next sentence, unless they do not fit together.
        assert_eq!(text("Oh no. We are late again."), ["Oh no. We are late again."]);
        let long = "We are extraordinarily late again because of unbelievable traffic conditions downtown everywhere.";
        assert_eq!(text(&format!("Oh no. {long}"))[0], "Oh no.");
    }

    #[test]
    fn cue_times_are_word_times() {
        let cues = segment(&words("Hello there everyone."), &Subtitles::default());
        assert_eq!((cues[0].start, cues[0].end), (0.0, 2.0 * 0.4 + 0.3));
    }

    #[test]
    fn lines_are_balanced_and_joined_scripts_have_no_spaces() {
        let w = words("aaaa bbbb cccc dddd");
        assert_eq!(wrap(&w.iter().collect::<Vec<_>>(), 15), ["aaaa bbbb", "cccc dddd"]);
        let mut zh = words("你 好 吗");
        zh.iter_mut().for_each(|w| w.join = true);
        assert_eq!(wrap(&zh.iter().collect::<Vec<_>>(), 42), ["你好吗"]);
    }

    #[test]
    fn overlong_word_and_empty_input() {
        let limits = Subtitles::default();
        assert!(segment(&[], &limits).is_empty());
        assert_eq!(segment(&words(&"x".repeat(100)), &limits).len(), 1);
    }

    #[test]
    fn recognises_existing_subtitles_in_any_encoding() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,000\r\nسلام\r\n";
        assert!(looks_like_srt(srt.as_bytes()));
        assert!(looks_like_srt(&srt.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()));
        assert!(looks_like_srt(b"1\n00:00:01,000 --> 00:00:02,000\n\xd3\xe1\xc7\xe3\n"));
        for bad in ["", "hello", "a --> b", "1\n00:00:01,000 -->\n"] {
            assert!(!looks_like_srt(bad.as_bytes()), "{bad:?}");
        }
    }

    #[test]
    fn writing_never_clobbers_unless_asked() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.srt");
        write_atomic(&p, "one", false).unwrap();
        assert!(write_atomic(&p, "two", false).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one");
        write_atomic(&p, "two", true).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "temporary files left behind");
    }
}
