########################################################################
# xcp-tooling: build, test and housekeeping from the repository root
#
# The server (C, CMake) builds into server/build, the client tools (Rust,
# cargo) into client/target. `make help` lists the targets.
#
# Variables:
#   BUILD_TYPE  CMake build type of the server (default: RelWithDebInfo)
#   PORT        TCP and UDP port of the demo ECU (default: 5555)
#   PREFIX      where `make install` puts the tools (default: ~/.cargo)
#   CMAKE, CARGO  the commands to use
########################################################################

CMAKE      ?= cmake
CARGO      ?= cargo
BUILD_TYPE ?= RelWithDebInfo
PORT       ?= 5555
PREFIX     ?= $(HOME)/.cargo

SERVER_DIR   := server
SERVER_BUILD := $(SERVER_DIR)/build
CLIENT_DIR   := client

.DEFAULT_GOAL := help

.PHONY: help all build server client test test-server test-client \
        demo run install setup fmt fmt-check lint check submodules clean

help: ## List the targets
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z0-9_-]+:.*## / { printf "  %-13s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

########################################################################
# Build
########################################################################

all: build ## The same as build

build: server client ## Build the server and the client tools

server: ## Build the C server, its tests and the demo ECU (server/build)
	$(CMAKE) -S $(SERVER_DIR) -B $(SERVER_BUILD) -DCMAKE_BUILD_TYPE=$(BUILD_TYPE)
	$(CMAKE) --build $(SERVER_BUILD)

client: ## Build the Rust client tools, optimised (client/target/release)
	cd $(CLIENT_DIR) && $(CARGO) build --release --workspace

########################################################################
# Test
########################################################################

test: test-server test-client ## Run every test

test-server: server ## Run the server's tests (ctest)
	ctest --test-dir $(SERVER_BUILD) --output-on-failure

test-client: ## Run the client workspace's tests (cargo test)
	cd $(CLIENT_DIR) && $(CARGO) test --workspace

########################################################################
# Run
########################################################################

demo: server ## Run the demo ECU on TCP and UDP port PORT (stop with Ctrl-C)
	$(SERVER_BUILD)/xcp_demo $(PORT)

run: ## Run the desktop client (xcp-client)
	cd $(CLIENT_DIR) && $(CARGO) run --release -p xcp-client

install: ## Install xcp-a2l and xcp-client into PREFIX/bin
	$(CARGO) install --locked --root $(PREFIX) --path $(CLIENT_DIR)/xcp-a2l
	$(CARGO) install --locked --root $(PREFIX) --path $(CLIENT_DIR)/xcp-client

########################################################################
# Housekeeping
########################################################################

setup: submodules ## Prepare a fresh checkout: submodules, rustfmt and clippy
	rustup component add rustfmt clippy

fmt: ## Format the Rust code (cargo fmt)
	cd $(CLIENT_DIR) && $(CARGO) fmt --all

fmt-check: ## Fail if the Rust code is not formatted
	cd $(CLIENT_DIR) && $(CARGO) fmt --all -- --check

lint: ## Run clippy on the client workspace, warnings as errors
	cd $(CLIENT_DIR) && $(CARGO) clippy --workspace --all-targets -- -D warnings

check: fmt-check lint test ## What to run before a commit: format check, lint, tests

submodules: ## Fetch the git submodules (.cursor/rules)
	git submodule update --init --recursive

clean: ## Remove server/build and client/target
	rm -rf $(SERVER_BUILD)
	cd $(CLIENT_DIR) && $(CARGO) clean
