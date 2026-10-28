.PHONY: build release test lint fmt fmt-check check demo demo-merge demo-storage demo-remote bench-pack bench clean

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

demo-storage: release
	./scripts/demo_storage.sh target/release/vault

demo-remote: release
	./scripts/demo_remote.sh target/release/vault

bench: release
	./scripts/bench.sh target/release/vault

bench-pack: release
	./scripts/bench_pack.sh 400 30

clean:
	cargo clean
