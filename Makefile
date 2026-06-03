.PHONY: build
build:
	cargo build

.PHONY: fmt
fmt:
	cargo fmt --check

.PHONY: test
test:
	cargo test

.PHONY: fixtures
fixtures:
	bash test-data/run-all.sh

.PHONY: check
check: fmt test fixtures

.PHONY: run
run:
	cargo run

.PHONY: clean
clean:
	rm -f target/debug/charte-rs