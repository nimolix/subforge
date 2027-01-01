# Third-party software

subforge itself is licensed under Apache-2.0 (see `LICENSE`). It uses:

| Component | Licence | Where |
|---|---|---|
| [TinyASR](https://github.com/dkaraush/tinyasr) library | Apache-2.0 | Source in `third_party/tinyasr`, compiled into the program |
| [TinyASR models](https://huggingface.co/TelegramMessenger/TinyASR) | Apache-2.0 | Downloaded on first use; not in this repository or the image |
| [Silero VAD](https://github.com/snakers4/silero-vad) model | MIT | Downloaded on first use; not in this repository or the image |
| Rust libraries listed in `Cargo.lock` | Mostly MIT or Apache-2.0 | Compiled into the program |
| [FFmpeg](https://ffmpeg.org) | GPL-2.0-or-later, as built by Debian | In the Docker image, run as a separate program |
| Debian packages | Various | In the Docker image |

In the Docker image, licence texts of the Rust libraries are in `/usr/share/doc/subforge/`, and those of FFmpeg and
other Debian packages in `/usr/share/doc/*/copyright`. The packages are unmodified; their source is available from
[Debian](https://packages.debian.org/source/bookworm/ffmpeg).
