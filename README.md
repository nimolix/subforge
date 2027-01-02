# subforge

[![CI](https://github.com/nimolix/subforge/actions/workflows/ci.yml/badge.svg)](https://github.com/nimolix/subforge/actions/workflows/ci.yml)

Creates `.srt` subtitles for a folder of videos. Speech recognition runs locally with
[Telegram TinyASR](https://huggingface.co/TelegramMessenger/TinyASR): no API key, and no audio leaves your computer.
The videos are never modified.

![subforge creating subtitles for a folder of videos, then a talk playing with them](docs/demo.gif)

## Install

You need Docker, and nothing else. From this folder:

```bash
docker build -t subforge .      # or: make build
```

The first build takes a few minutes; later ones reuse the cache. Run it again after changing the code.

Or skip the build and use the published image, available from v0.1.0 (x86-64; not tested on Apple Silicon):

```bash
docker pull ghcr.io/nimolix/subforge
docker tag ghcr.io/nimolix/subforge subforge
```

To type `subforge` from anywhere, put the wrapper script on your PATH (optional; otherwise use `scripts/subforge`):

```bash
sudo ln -s "$PWD/scripts/subforge" /usr/local/bin/subforge
```

The first run downloads the speech model (about 35 MB) into the Docker volume `subforge-models`.
Later runs work offline.

## Quick example

```console
$ ls ~/Movies/talks
interview.mov  movie1.mp4

$ scripts/subforge process --input ~/Movies/talks
2 done, 0 skipped, 0 without speech, 0 failed, 0 cancelled

$ ls ~/Movies/talks
interview.mov  interview.srt  movie1.mp4  movie1.srt
```

(Progress messages are left out here.)

## Use

```bash
subforge process --input ./videos                # every video in a folder
subforge process --input ./videos --recursive    # and its subfolders
subforge process --file ./videos/movie.mp4       # one video
subforge process --input ./videos --overwrite    # replace existing subtitles
subforge process --input ./videos --language ru  # spoken language (default: en)
subforge process --input ./videos --concurrency 1
subforge providers                               # list engines
subforge config                                  # show the settings in effect
```

`scripts/subforge` runs the image and mounts only the folders you name. MP4, MKV, AVI, MOV, WEBM and M4V are supported.

### Without the wrapper

The same thing with plain Docker. Mount your videos at `/videos`, and use paths inside the container:

```bash
docker run --rm -it --init \
  --user "$(id -u):$(id -g)" \
  -v "$HOME/Movies/talks":/videos \
  -v subforge-models:/models \
  subforge process --input /videos --recursive
```

- `--user` makes the subtitle files belong to you.
- `-v subforge-models:/models` keeps the speech model between runs.
- For your own settings, add `-v "$PWD/subforge.yaml":/config.yaml:ro` before `subforge`, and `--config /config.yaml`
  at the end.

What happens to each video:

- One that already has subtitles is skipped. An existing `.srt` that is not a subtitle file is left alone and reported.
- One that fails, for example because it is damaged, is reported and the rest continue.
- One without speech gets no file.
- Two in the same folder with the same name (`a.mp4`, `a.mkv`) are both reported, as they would share `a.srt`.
- Ctrl-C stops cleanly: subtitle files are written whole or not at all. Press it again to force.

Exit codes: 0 success, 1 some videos failed, 2 wrong usage or settings, 130 cancelled.

## Configure

Copy `config.example.yaml` to `subforge.yaml` in the folder you run from, or pass `--config FILE`.
Flags override environment variables (`SUBFORGE_LOG_LEVEL`, `SUBFORGE_PROVIDER`, `SUBFORGE_LANGUAGE`,
`SUBFORGE_CONCURRENCY`), which override the file. `SUBFORGE_MODEL_DIR` also exists, for running without the wrapper.

## Languages

English is the tested language. Russian, Ukrainian (same model) and Persian (`fa`, its own model) are set up but
**not tested here yet**. TinyASR recognises one language per video; automatic detection is not implemented.
It has models for many more languages: add one to `PACKS` in `src/asr/tinyasr.rs` with its SHA-256.

## Adding an engine

1. Implement `Transcriber` (`src/asr/mod.rs`) in a new file under `src/asr/`. It gets a 16 kHz mono WAV and returns
   words with real start and end times. An engine that cannot time words must return an error, not estimates.
   Return `Temporary` for errors worth retrying. Upload limits and rate limits belong inside the engine.
2. Add its settings to `Providers` in `src/config.rs`. Read API keys from the environment only.
3. Add it to `PROVIDERS` and `create` in `src/asr/mod.rs`.

Nothing else changes.

## Develop

`make test`, `make lint` and `make fmt` run in Docker. TinyASR's source is in `third_party/` (Apache-2.0).

## Release

1. On `develop`, set the version in `Cargo.toml`, run `make lock` to update `Cargo.lock`, and add a section to
   `CHANGELOG.md`.
2. Open a pull request from `develop` to `main` and merge it with a merge commit.
3. Tag `main`: `git switch main && git pull && git tag v0.1.0 && git push origin v0.1.0`

GitHub Actions then tests the tag, publishes `ghcr.io/nimolix/subforge` and creates the release. It stops if the tag,
`Cargo.toml` and `CHANGELOG.md` disagree.

## Licence

[Apache-2.0](LICENSE). Other software it uses is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
