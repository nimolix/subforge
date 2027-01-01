# Everything runs in Docker; no local Rust or FFmpeg is needed.
DEV = docker run --rm -v "$(CURDIR)":/src -v subforge-cargo:/usr/local/cargo/registry \
	-v subforge-target:/target -e CARGO_TARGET_DIR=/target subforge-dev

.PHONY: build dev test lint fmt lock
build: ; docker build -t subforge .
dev: ; docker build --target dev -t subforge-dev .
test: dev ; $(DEV) cargo test --locked
lint: dev ; $(DEV) sh -c "cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings"
fmt: dev ; $(DEV) cargo fmt
lock: dev ; $(DEV) cargo update --workspace
