# Installs for the current user by default. For everyone:
#   make build && sudo make install PREFIX=/usr/local
PREFIX ?= $(HOME)/.local
BIN := target/release/paintrust
APPS := $(DESTDIR)$(PREFIX)/share/applications
HICOLOR := $(DESTDIR)$(PREFIX)/share/icons/hicolor
ICONS := $(HICOLOR)/256x256/apps

.DEFAULT_GOAL := help
.PHONY: help run build install uninstall refresh test lint clean

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z]+:.*## / {printf "  make %-10s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

run: ## Build and start the app (make run FILE=picture.png)
	cargo run --release -p paintrust -- $(if $(FILE),"$(FILE)")

build: ## Build the optimised app
	cargo build --release -p paintrust

# Builds first, but never as root: "sudo make install" installs the existing build.
install: ## Build and install the app, menu entry and icon
	@if [ "$$(id -u)" != 0 ]; then $(MAKE) --no-print-directory build; \
	elif [ ! -x $(BIN) ]; then echo "Run 'make build' first, without sudo."; exit 1; fi
	install -Dm755 $(BIN) "$(DESTDIR)$(PREFIX)/bin/paintrust"
	install -Dm644 packaging/paintrust.desktop "$(APPS)/paintrust.desktop"
	sed -i 's|^Exec=paintrust|Exec=$(PREFIX)/bin/paintrust|' "$(APPS)/paintrust.desktop"
	install -Dm644 assets/icon-256.png "$(ICONS)/paintrust.png"
	@$(MAKE) --no-print-directory refresh

uninstall: ## Remove what install added
	rm -f "$(DESTDIR)$(PREFIX)/bin/paintrust" "$(APPS)/paintrust.desktop" "$(ICONS)/paintrust.png"
	@$(MAKE) --no-print-directory refresh

# Tells the desktop about the change. Skipped for staged installs. An icon cache
# is only updated if there is one: a new one would hide icons added later.
refresh:
	@if [ -z "$(DESTDIR)" ]; then \
	  update-desktop-database -q "$(APPS)" 2>/dev/null; \
	  if [ -f "$(HICOLOR)/icon-theme.cache" ]; then gtk-update-icon-cache -qtf "$(HICOLOR)"; fi; \
	  touch "$(HICOLOR)" 2>/dev/null; \
	fi; true

test: ## Run all tests
	cargo test --workspace

lint: ## Check formatting and common mistakes
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

clean: ## Delete build files (target/)
	cargo clean
