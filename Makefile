# Installs for the current user by default. For everyone:
#   make build && sudo make install PREFIX=/usr/local
CARGO  ?= cargo
PREFIX ?= $(HOME)/.local
BIN := target/release/paintrust
BINDIR  := $(DESTDIR)$(PREFIX)/bin
APPDIR  := $(DESTDIR)$(PREFIX)/share/applications
HICOLOR := $(DESTDIR)$(PREFIX)/share/icons/hicolor

# Under sudo, HOME is root's: the default PREFIX would install into /root/.local.
define not_root_home
	@if [ "$$(id -u)" = 0 ] && [ "$(origin PREFIX)" = file ]; then \
		echo "as root, give PREFIX: sudo make $@ PREFIX=/usr/local (or run make $@ without sudo)"; exit 1; fi
endef

# Builds first, but never as root: that would leave root-owned files in target/.
define build_unless_root
	@if [ "$$(id -u)" != 0 ]; then $(MAKE) --no-print-directory build; \
	elif [ ! -x $(BIN) ]; then echo "$(BIN) not found: run 'make build' first, without sudo"; exit 1; fi
endef

# Tells the desktop about the change. Skipped for staged installs. An icon cache
# is only updated if there is one: a new one would hide icons added later.
define refresh
	@if [ -z "$(DESTDIR)" ]; then \
		update-desktop-database -q "$(APPDIR)" 2>/dev/null; \
		if [ -f "$(HICOLOR)/icon-theme.cache" ]; then gtk-update-icon-cache -qtf "$(HICOLOR)"; fi; \
		touch "$(HICOLOR)" 2>/dev/null; \
	fi; true
endef

.DEFAULT_GOAL := help
.PHONY: help run build install uninstall test lint fmt check clean

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z]+:.*## / {printf "  make %-10s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

run: ## Build and start the app (make run FILE=picture.png)
	$(CARGO) run --release -p paintrust -- $(if $(FILE),"$(FILE)")

build: ## Build the optimised app
	$(CARGO) build --release --locked -p paintrust

install: ## Build and install the app, menu entry and icon
	$(not_root_home)
	$(build_unless_root)
	install -Dm755 $(BIN) "$(BINDIR)/paintrust"
	install -Dm644 packaging/paintrust.desktop "$(APPDIR)/paintrust.desktop"
	sed -i 's|^Exec=paintrust|Exec=$(PREFIX)/bin/paintrust|' "$(APPDIR)/paintrust.desktop"
	install -Dm644 assets/icon-256.png "$(HICOLOR)/256x256/apps/paintrust.png"
	$(refresh)

uninstall: ## Remove what install added
	$(not_root_home)
	rm -f "$(BINDIR)/paintrust" "$(APPDIR)/paintrust.desktop" "$(HICOLOR)/256x256/apps/paintrust.png"
	$(refresh)

test: ## Run all tests
	$(CARGO) test --workspace --locked

lint: ## Check formatting and common mistakes
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets --locked -- -D warnings

fmt: ## Format the code
	$(CARGO) fmt --all

check: lint test ## What CI runs: do this before a push

clean: ## Delete build files (target/)
	$(CARGO) clean
