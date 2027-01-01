# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS dev
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg && rm -rf /var/lib/apt/lists/* \
 && rustup component add clippy rustfmt
WORKDIR /src

FROM dev AS build
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/subforge /subforge \
 && scripts/collect-licenses /licenses

FROM debian:bookworm-slim
LABEL org.opencontainers.image.source=https://github.com/nimolix/subforge \
      org.opencontainers.image.description="Batch SRT subtitles with local speech recognition"
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg && rm -rf /var/lib/apt/lists/*
COPY --from=build /subforge /usr/local/bin/subforge
COPY --from=build /licenses /usr/share/doc/subforge
COPY LICENSE THIRD_PARTY_NOTICES.md /usr/share/doc/subforge/
# World-writable so the container can run as any host user; a new named volume inherits this.
RUN mkdir -p /models && chmod 1777 /models
ENV SUBFORGE_MODEL_DIR=/models
VOLUME /models
ENTRYPOINT ["subforge"]
