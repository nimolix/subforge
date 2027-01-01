# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, settings and options may still change.

## 0.1.0

First version.

- Creates `.srt` subtitles for one video or a folder of them (MP4, MKV, AVI, MOV, WEBM, M4V).
- Local speech recognition with Telegram TinyASR; tested with English only.
- Parallel processing, retries, and skipping of videos that already have subtitles.
- Subtitles split by sentence, pause, line length and duration.
- Docker image for Intel/AMD (x86-64) and a wrapper script.
