export PATH := $(HOME)/.cargo/bin:$(PATH)

STATIC_SCRIPTS := check-comments check-hook-events check-conversation-stop \
	check-db-migration-inserts check-client-english check-client-protocol-docs \
	check-boundaries check-use-effect-async check-ui-ux-guardrails check-version-sync contract-version

.PHONY: install generate check-contract check-static check-fast check-static-suite check-renderer-boundary
.PHONY: check-ci check-backend check-repo-static build-client check-client-build check-client-test check-hc layout-check-built
.PHONY: check-rustfmt check-lint check-types check-shell
.PHONY: probe-cli check-python check check-suite bench-terminal layout-check bench-relay bench-board
install:
	cargo fetch --locked
	npm ci

include $(wildcard scripts/*.mk)
.PHONY: $(STATIC_SCRIPTS)

generate:
	bash scripts/contract.sh generate

check-contract:
	bash scripts/contract.sh check

check-static:
	$(MAKE) $(if $(filter -j%,$(MAKEFLAGS)),,-j4) check-static-suite CACHE_FLAG=--cache

check-static-suite: check-repo-static check-rustfmt

check-repo-static: check-lint check-types check-renderer-boundary check-shell $(STATIC_SCRIPTS)

check-types check-renderer-boundary: $(if $(CACHE_FLAG),check-lint check-boundaries)

check-shell: SHELL := /bin/bash
check-shell:
	set -o pipefail; git ls-files --cached --others --exclude-standard -z -- '*.sh' | \
		xargs -0 -n1 sh -c 'if [ -f "$$1" ]; then shellcheck --norc -- "$$1"; fi' sh

check-renderer-boundary:
	node scripts/check-renderer-boundary.mjs $(CACHE_FLAG)

$(STATIC_SCRIPTS): %: scripts/%.mjs
	node $<

check-rustfmt:
	MAKEFLAGS= cargo fmt --all -- --check

check-lint:
	npm run lint -w @troupe/client

check-types:
	npm run typecheck -w @troupe/client $(if $(CACHE_FLAG),-- $(CACHE_FLAG))

check-python:
	python3.11 -m unittest crates/testkit/supervise_test.py scripts/check_hc_leaks_test.py scripts/run_rust_tests_test.py scripts/ci_scope_test.py scripts/ci_backend_slot_test.py scripts/probe_contract_test.py scripts/probe_cli_test.py

probe-cli:
	python3.11 scripts/probe_cli.py $(PROBE_ARGS)

check-fast: check-static check-contract check-python
	node --test client/tests/openrpc.test.cjs client/tests/boundary-debt.test.cjs client/tests/ui-ux-guardrails.test.cjs client/tests/use-effect-async.test.cjs

check check-ci:
	exec bash scripts/run-check.sh $@ "$(MAKE)"

check-suite: override CACHE_FLAG :=
check-suite: check-repo-static check-backend
	$(MAKE) check-client-build
	$(MAKE) check-client-test
	$(MAKE) check-hc

check-backend: check-contract check-rustfmt check-python
	cargo clippy --workspace --all-targets --locked --features trp/test-support -- -D warnings
	cargo build --workspace --locked
	exec python3.11 scripts/run-rust-tests.py

check-client-build:
	rm -rf client/dist
	$(MAKE) build-client

build-client:
	npm run build -w @troupe/client

check-client-test:
	npm test -w @troupe/client

check-hc:
	TP_HC_FIXTURE_CREATOR='client/tests/hc/*.test.ts' cargo run --locked -q -p troupe-testkit --bin with-hc -- --remote worker --remote spare -- sh -c 'node --test --test-concurrency=1 client/dist/tests/hc/*.test.js'

LAYOUT_SCRIPTS := flow-layout.js history-loading-layout.js control-layout.js pane-layout.js project-home-layout.js attachment-layout.js \
	board-nav-layout.js roles-layout.js sidebar-rail-layout.js efficiency-layout.js \
	form-validation-layout.js right-split-browser-layout.js board-pcb-layout.js project-terminal-layout.js right-sidebar-explorer-layout.js \
	offline-layout.js skill-layout.js plugin-layout.js settings-layout.js appearance-layout.js find-in-page-layout.js ui-baseline-layout.js

layout-check: build-client
	$(MAKE) layout-check-built

layout-check-built:
	node scripts/run-layout-check.mjs $(addprefix client/dist/tests/layout/,$(LAYOUT_SCRIPTS)) -- $(LAYOUT_ARGS)

bench-terminal:
	npm run build -w @troupe/client
	TP_HC_FIXTURE_CREATOR=client/bench/terminal.ts cargo run --locked -q -p troupe-testkit --bin with-hc -- node --expose-gc client/dist/bench/terminal.js

bench-relay:
	npm run build -w @troupe/client
	node client/dist/bench/relay.js

bench-board:
	npm run build -w @troupe/client
	node client/dist/bench/board.js --out client/dist/bench/board-window
