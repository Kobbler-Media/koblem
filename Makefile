.PHONY: all quick web cli fmt fmt-api fmt-web fmt-cli lint lint-api lint-web lint-cli check check-web sqlx-check sqlx-prepare sqlx-migrate build build-api build-web build-cli test test-api test-cli test-web test-db-up test-db-down docker-push docker-push-koblem docker-push-llama docker-push-web

all: fmt lint check build test

# Quick pass — skips slow tests
quick: fmt lint check build

# Web-only checks — for frontend-only changes
web: fmt-web lint-web check-web build-web

# CLI-only checks — for kob CLI changes
cli: fmt-cli lint-cli build-cli

fmt: fmt-api fmt-web fmt-cli
lint: lint-api lint-web lint-cli
check: check-web sqlx-check
build: build-api build-web build-cli
test: test-api test-cli test-web

fmt-api:
	cargo fmt --manifest-path api/Cargo.toml

# No RUSTFLAGS on cargo steps: they replace .cargo/config rustflags (mold, cfgs) and fork the
# whole dependency build. Clippy's -D warnings already denies rustc warnings.
lint-api:
	SQLX_OFFLINE=true cargo clippy --manifest-path api/Cargo.toml --all-targets -- -D warnings

build-api:
	SQLX_OFFLINE=true cargo build --manifest-path api/Cargo.toml

# `--all` records koblibs' nats-jobs job_status queries too, but only when cargo recompiles
# that dep (it is not a workspace member, so sqlx won't force it). Touching it makes every
# run emit them; otherwise the check fails or prepare drops them depending on cargo's cache.
NATS_JOBS_SRC := ../koblibs/nats-jobs/src/db.rs

# Verify api/.sqlx cache matches code. If stale, run: make sqlx-prepare
sqlx-check: test-db-up sqlx-migrate
	touch $(NATS_JOBS_SRC)
	cd api && DATABASE_URL=postgres://koblem:koblem@localhost:5435/koblem_test cargo sqlx prepare --all --check -- --all-targets

# Regenerate api/.sqlx cache from current code + DB schema
sqlx-prepare: test-db-up sqlx-migrate
	touch $(NATS_JOBS_SRC)
	cd api && DATABASE_URL=postgres://koblem:koblem@localhost:5435/koblem_test cargo sqlx prepare --all -- --all-targets

# Apply migrations to the test database
sqlx-migrate: test-db-up
	DATABASE_URL=postgres://koblem:koblem@localhost:5435/koblem_test cargo sqlx migrate run --source api/migrations

fmt-cli:
	cargo fmt --manifest-path cli/Cargo.toml

lint-cli:
	cargo clippy --manifest-path cli/Cargo.toml --all-targets -- -D warnings

build-cli:
	cargo build --manifest-path cli/Cargo.toml

fmt-web:
	npm --prefix web run format

lint-web:
	npm --prefix web run lint

check-web:
	npm --prefix web run check

build-web:
	cd web && npm install && npm run build

test-db-up:
	docker compose -f docker-compose.test.yml up -d --wait

test-db-down:
	docker compose -f docker-compose.test.yml down

test-api: test-db-up sqlx-migrate
	SQLX_OFFLINE=true \
	DATABASE_URL=postgres://koblem:koblem@localhost:5435/koblem_test \
	cargo test --manifest-path api/Cargo.toml -- --test-threads=4

test-cli:
	cargo test --manifest-path cli/Cargo.toml

test-web:
	npm --prefix web test

# docker-push-llama omitted from default: building llama.cpp (vanilla upstream
# @ pinned SHA + kobbler patch series, CUDA 13.4) takes ~15 minutes and the
# image rarely changes. Run `make docker-push-llama` ad-hoc.
REGISTRY ?= ghcr.io/kobbler-media
TAG ?= latest

docker-push: docker-push-koblem docker-push-web

docker-push-koblem:
	cd api && cargo update -p koblem-client -p kob-providers
	docker build --build-context koblibs=../koblibs -t $(REGISTRY)/koblem:$(TAG) .
	docker push $(REGISTRY)/koblem:$(TAG)

docker-push-llama:
	docker build --build-arg CACHEBUST=$$(date +%s) -t $(REGISTRY)/koblem-llama:latest docker/llama-server/
	docker push $(REGISTRY)/koblem-llama:latest

docker-push-web:
	docker build --build-context koblibs=../koblibs --target prod -t $(REGISTRY)/koblem-web:$(TAG) web/
	docker push $(REGISTRY)/koblem-web:$(TAG)
