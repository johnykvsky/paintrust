# Installs for the current user by default. For everyone:
#   make build && sudo make install PREFIX=/usr/local
PREFIX ?= $(HOME)/.local
BIN := target/release/paintrust
APPS := $(DESTDIR)$(PREFIX)/share/applications
ICONS := $(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps

.DEFAULT_GOAL := help
.PHONY: help run build install uninstall test lint clean

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z]+:.*## / {printf "  make %-10s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

run: ## Build and start the app (make run FILE=picture.png)
	cargo run --release -p paintrust -- $(if $(FILE),"$(FILE)")

build: ## Build the optimised app
	cargo build --release -p paintrust

# Doesn't build by itself, so that "sudo make install" never runs cargo as root.
install: ## Install the built app, menu entry and icon
	@test -x $(BIN) || { echo "Run 'make build' first."; exit 1; }
	install -Dm755 $(BIN) "$(DESTDIR)$(PREFIX)/bin/paintrust"
	install -Dm644 packaging/paintrust.desktop "$(APPS)/paintrust.desktop"
	install -Dm644 assets/icon-256.png "$(ICONS)/paintrust.png"

uninstall: ## Remove what install added
	rm -f "$(DESTDIR)$(PREFIX)/bin/paintrust" "$(APPS)/paintrust.desktop" "$(ICONS)/paintrust.png"

test: ## Run all tests
	cargo test --workspace

lint: ## Check formatting and common mistakes
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

clean: ## Delete build files (target/)
	cargo clean
