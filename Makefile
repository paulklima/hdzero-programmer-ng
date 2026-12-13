# Build the Rust tool (rust/) inside a Docker build container.
#
# Every compile step runs at low CPU priority (nice $(NICE), default 10), so the machine stays usable.
# The nice level is applied *inside* the container: processes started by `docker run` are children
# of the Docker daemon, so a `nice` in front of the docker client would not affect them.
#
#   make build       release binary -> rust/target/docker/release/hdz
#   make test        unit tests
#   make check       fmt check + clippy (-D warnings) + tests, all --locked (same as the CI check job)
#   make help        all targets

DOCKER   ?= docker
NICE     ?= 10
RUST_DIR := rust

# Image tag follows the Dockerfile content, so editing it triggers a rebuild automatically.
IMAGE_NAME := hdzero-programmer-ng-build
IMAGE_TAG  := $(shell sha256sum $(RUST_DIR)/Dockerfile | cut -c1-12)
IMAGE      := $(IMAGE_NAME):$(IMAGE_TAG)

# Rootful Docker: run as the calling user so build output isn't owned by root.
# Rootless Docker (e.g. inside the casket sandbox): container root already maps to the user.
ROOTLESS := $(shell $(DOCKER) info --format '{{.SecurityOptions}}' 2>/dev/null | grep -q rootless && echo yes)
ifeq ($(ROOTLESS),yes)
DOCKER_USER :=
else
DOCKER_USER := --user $(shell id -u):$(shell id -g)
endif

# Commit shown by `hdz --version` and in run logs (hdz-cli/build.rs).
GIT_SHA := $(shell git describe --always --dirty --abbrev=7 --exclude '*' 2>/dev/null)
# Separate target dir and cargo cache, so container builds never clash with a native `cargo` run.
CONTAINER_ENV := \
	-e HDZ_GIT_SHA=$(GIT_SHA) \
	-e CARGO_HOME=/work/$(RUST_DIR)/.cache/cargo \
	-e CARGO_TARGET_DIR=/work/$(RUST_DIR)/target/docker \
	-e CARGO_TERM_COLOR=always \
	-e HOME=/tmp

DOCKER_RUN = $(DOCKER) run --rm $(DOCKER_USER) -v "$(CURDIR)":/work -w /work/$(RUST_DIR) $(CONTAINER_ENV)
# Run a command in the build container at low priority.
IN_CONTAINER = $(DOCKER_RUN) $(IMAGE) nice -n $(NICE)

.DEFAULT_GOAL := help
.PHONY: help image build test clippy fmt fmt-check check shell clean distclean

help: ## Show this help
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "} {printf "  make %-10s %s\n", $$1, $$2}'
	@echo "  (all builds run at nice $(NICE); override with NICE=n)"

image: ## Build the Docker build image (only if missing or the Dockerfile changed)
	@$(DOCKER) image inspect $(IMAGE) >/dev/null 2>&1 || \
		nice -n $(NICE) $(DOCKER) build --build-arg NICE=$(NICE) -t $(IMAGE) -f $(RUST_DIR)/Dockerfile $(RUST_DIR)

build: image ## Release build of the hdz CLI
	$(IN_CONTAINER) cargo build --release --locked -p hdz-cli
	@echo "binary: $(RUST_DIR)/target/docker/release/hdz"

test: image ## Run all unit tests
	$(IN_CONTAINER) cargo test --workspace --locked

clippy: image ## Lint with clippy (warnings are errors)
	$(IN_CONTAINER) cargo clippy --workspace --all-targets --locked -- -D warnings

fmt: image ## Format the code (rustfmt)
	$(IN_CONTAINER) cargo fmt --all

fmt-check: image ## Check formatting without changing files
	$(IN_CONTAINER) cargo fmt --all -- --check

check: fmt-check clippy test ## fmt check + clippy -D warnings + tests (same as the CI check job)

shell: image ## Interactive shell in the build container (low priority)
	$(DOCKER) run --rm -it $(DOCKER_USER) -v "$(CURDIR)":/work -w /work/$(RUST_DIR) $(CONTAINER_ENV) \
		$(IMAGE) nice -n $(NICE) bash

clean: ## Remove container build output
	rm -rf $(RUST_DIR)/target/docker

distclean: clean ## Also remove the cargo cache and build images
	rm -rf $(RUST_DIR)/.cache
	-$(DOCKER) image ls --format '{{.Repository}}:{{.Tag}}' | grep '^$(IMAGE_NAME):' | xargs -r $(DOCKER) rmi
