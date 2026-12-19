SHELL := /bin/bash
# images, push and deploy need explicit targets: REGISTRY, and for deploy KUBE_CONTEXT
# (plus INGRESS_HOST with the default values.yaml). The scripts refuse to run without them.
REGISTRY ?=
TAG ?= $(shell awk '/^appVersion:/ {gsub(/[",]/, "", $$2); print $$2; exit}' deploy/helm/orbit/Chart.yaml)
NAMESPACE ?= orbit
KUBE_CONTEXT ?=
INGRESS_HOST ?=
VALUES ?= deploy/helm/orbit/values.yaml
API_URL ?= http://localhost:8080

.PHONY: help dev-infra compose-up compose-down compose-logs compose-reset compose-env \
        worker-opencode worker-docker worker-pi compose-build-opencode api worker web test \
        test-db fmt clippy typecheck build-web api-client helm-lint helm-template images push \
        deploy smoke-k8s harnesses-up harnesses-down harnesses-logs fakes-up fakes-down \
        fakes-requests k8s-up k8s-smoke k8s-status k8s-down k8s-stop

# The full Compose stack needs .env (ORBIT_WORKER_TOKEN and secrets); see docs/development/local.md.
COMPOSE := docker compose --env-file .env -f deploy/compose/compose.yaml

help:
	@echo "ORBIT targets"
	@echo "  dev-infra      Start Postgres + NATS only (native development)"
	@echo "  compose-up     Full local stack via Docker Compose"
	@echo "  compose-logs   Follow api/worker/web logs"
	@echo "  compose-reset  Remove containers AND data volumes"
	@echo "  worker-opencode Run host OpenCode worker against the compose stack"
	@echo "  worker-docker  Spawn a Docker container per OpenCode execution (host dispatcher)"
	@echo "  worker-pi      Run a host Pi worker (Pi CLI + auth)"
	@echo "  compose-build-opencode Build the local OpenCode worker image"
	@echo "  api/worker     Run Rust services against the dev stack"
	@echo "  web            Run Next.js (API proxy to localhost:8080)"
	@echo "  test           Rust tests (DB tests skip without ORBIT_TEST_DATABASE_URL)"
	@echo "  test-db        Rust tests including PostgreSQL integration tests"
	@echo "  fmt/clippy     Rust formatting and lint gate"
	@echo "  typecheck      TypeScript typecheck for the web app"
	@echo "  images         Build linux/amd64 images: REGISTRY=<registry> [TAG=$(TAG)]"
	@echo "  push           Push images: REGISTRY=<registry> [TAG=$(TAG)]"
	@echo "  deploy         helm upgrade orbit: KUBE_CONTEXT=<context> REGISTRY=<registry> INGRESS_HOST=<host> ($(NAMESPACE), $(VALUES))"
	@echo "  helm-lint      helm lint + template validation"
	@echo "  smoke-k8s      End-to-end smoke test against $(API_URL)"
	@echo "OrbStack test environment (docs/development/orbstack.md)"
	@echo "  harnesses-up   OpenCode + Pi workers in containers next to the Compose stack"
	@echo "  fakes-up       Fake GitHub/GitLab/Telegram/X/webhook service; fakes-requests lists calls"
	@echo "  k8s-up         ORBIT on OrbStack's Kubernetes (local images); k8s-smoke, k8s-down, k8s-stop"

dev-infra:
	docker compose -f deploy/compose/compose.dev.yaml up -d

# The launcher bind-mounts .orbit-auth-export.json; Docker would create a missing source
# as a root-owned directory. An empty file is enough for the mock worker (as in
# scripts/start-local.py).
compose-env:
	@test -f .env || { echo "Missing .env: copy .env.example to .env and follow docs/development/local.md"; exit 1; }
	@if [ -L .orbit-auth-export.json ] || { [ -e .orbit-auth-export.json ] && [ ! -f .orbit-auth-export.json ]; }; then \
	  echo "Expected a regular file at .orbit-auth-export.json. Move it aside and retry."; exit 1; \
	fi
	@[ -e .orbit-auth-export.json ] || (umask 077 && : > .orbit-auth-export.json)

compose-up: compose-env
	$(COMPOSE) up --build

compose-down: compose-env
	$(COMPOSE) down

compose-logs: compose-env
	$(COMPOSE) logs -f --tail=100 api worker web

compose-reset: compose-env
	$(COMPOSE) down -v

worker-opencode:
	./scripts/dev-worker-opencode.sh

worker-docker:
	./scripts/dev-worker-docker.sh

worker-pi:
	./scripts/dev-worker-pi.sh

compose-build-opencode:
	docker build -f deploy/docker/worker.Dockerfile -t orbit-worker:dev .
	docker build --build-arg WORKER_BASE=orbit-worker:dev \
	  -f deploy/docker/worker-opencode.Dockerfile -t orbit-worker-opencode:dev .

api:
	cargo run -p orbit-api-server

worker:
	cargo run -p orbit-worker

web:
	pnpm --filter @orbit/web dev

test:
	cargo test --workspace

test-db:
	ORBIT_TEST_DATABASE_URL=$${ORBIT_TEST_DATABASE_URL:-postgres://orbit:orbit@localhost:5432/orbit} cargo test --workspace

fmt:
	cargo fmt --all

clippy:
	cargo clippy --workspace --all-targets -- -D warnings

typecheck:
	pnpm --filter @orbit/web typecheck

build-web:
	pnpm --filter @orbit/web build

api-client:
	pnpm api:generate

helm-lint:
	helm lint deploy/helm/orbit -f deploy/helm/orbit/values.yaml \
	  --set auth.acknowledgeInsecureDev=true
	helm lint deploy/helm/orbit -f deploy/helm/orbit/values-prod.example.yaml \
	  --set auth.acknowledgeInsecureDev=true
	helm template orbit deploy/helm/orbit -n $(NAMESPACE) \
	  -f deploy/helm/orbit/values.yaml \
	  --set auth.acknowledgeInsecureDev=true > /tmp/orbit-rendered.yaml
	helm template orbit deploy/helm/orbit -n $(NAMESPACE) \
	  -f deploy/helm/orbit/values-prod.example.yaml \
	  --set auth.acknowledgeInsecureDev=true > /tmp/orbit-rendered-prod.yaml

helm-template:
	helm template orbit deploy/helm/orbit -n $(NAMESPACE) -f $(VALUES) \
	  --set auth.acknowledgeInsecureDev=true

images:
	REGISTRY=$(REGISTRY) TAG=$(TAG) ./scripts/build-images.sh

push:
	REGISTRY=$(REGISTRY) TAG=$(TAG) ./scripts/push-images.sh

deploy:
	REGISTRY=$(REGISTRY) TAG=$(TAG) NAMESPACE=$(NAMESPACE) KUBE_CONTEXT=$(KUBE_CONTEXT) \
	  INGRESS_HOST=$(INGRESS_HOST) VALUES=$(VALUES) ./scripts/deploy.sh

smoke-k8s:
	API_URL=$(API_URL) ./scripts/smoke-k8s.sh

# OrbStack test environment (docs/development/orbstack.md)
harnesses-up:
	./scripts/orbstack/harnesses.sh up

harnesses-down:
	./scripts/orbstack/harnesses.sh down

harnesses-logs:
	./scripts/orbstack/harnesses.sh logs

fakes-up:
	./scripts/orbstack/fakes.sh up

fakes-down:
	./scripts/orbstack/fakes.sh down

fakes-requests:
	./scripts/orbstack/fakes.sh requests

k8s-up:
	./scripts/orbstack/k8s.sh up

k8s-smoke:
	./scripts/orbstack/k8s.sh smoke

k8s-status:
	./scripts/orbstack/k8s.sh status

k8s-down:
	./scripts/orbstack/k8s.sh down

k8s-stop:
	./scripts/orbstack/k8s.sh stop
