.PHONY: build release test lint fmt fmt-check check demo demo-merge clean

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

demo: release
	./scripts/demo.sh target/release/vault

demo-merge: release
	./scripts/demo_merge.sh target/release/vault

clean:
	cargo clean
