.PHONY: build release test lint fmt fmt-check check clean

build:
	cargo build

release:
	cargo build --release

test:
	cargo test --all-targets

lint:
	cargo clippy --all-targets -- -D warnings

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

check: fmt-check lint test

clean:
	cargo clean
