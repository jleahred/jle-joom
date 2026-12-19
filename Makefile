MUSL_TARGET := x86_64-unknown-linux-musl
PID_FILE     := /tmp/joom-daemon.pid
LOG_FILE     := /tmp/joom-daemon.log
BIN_DIR      := target/debug
RELEASE_DIR  := target/release
MUSL_DIR     := target/$(MUSL_TARGET)/release

.PHONY: help build bump-patch release musl test check clippy fmt run tui run-daemon run-daemon-live stop-daemon install uninstall clean

help: ## Muestra esta ayuda
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-18s\033[0m %s\n", $$1, $$2}'

build: ## Compila en modo debug (joom y joom-daemon)
	cargo build --bins

bump-patch: ## Incrementa el número de patch en Cargo.toml (X.Y.Z -> X.Y.Z+1)
	@awk '/^version = "[0-9]+\.[0-9]+\.[0-9]+"/ && !done { \
		split($$3, a, "\""); split(a[2], v, "."); \
		new_ver = v[1] "." v[2] "." (v[3] + 1); \
		print "version = \"" new_ver "\""; \
		print "Version bumped to " new_ver > "/dev/stderr"; \
		done = 1; next \
	} { print }' Cargo.toml > Cargo.toml.tmp && mv Cargo.toml.tmp Cargo.toml

release: bump-patch ## Incrementa patch y compila en modo release
	cargo build --release --bins

musl: ## Compila binarios estáticos para x86_64-unknown-linux-musl
	cargo build --release --bins --target $(MUSL_TARGET)
	@echo "Binarios estáticos en $(MUSL_DIR)/joom y $(MUSL_DIR)/joom-daemon"

test: ## Ejecuta los tests unitarios
	cargo test

check: ## Ejecuta cargo check
	cargo check --all-targets

clippy: ## Ejecuta clippy
	cargo clippy --all-targets

fmt: ## Formatea el código con rustfmt
	cargo fmt

ifeq (run,$(firstword $(MAKECMDGOALS)))
  RUN_ARGS := $(wordlist 2,$(words $(MAKECMDGOALS)),$(MAKECMDGOALS))
  $(eval $(RUN_ARGS):;@:)
endif

run: build ## Ejecuta `joom` (ej. `make run status`, `make run events`, `make run ARGS="--help"`)
	./$(BIN_DIR)/joom $(RUN_ARGS) $(ARGS)

tui: build ## Ejecuta el TUI (`joom tui`)
	./$(BIN_DIR)/joom tui

run-daemon: build ## Arranca `joom-daemon` en background en modo --dry-run
	@if [ -f $(PID_FILE) ] && kill -0 $$(cat $(PID_FILE)) 2>/dev/null; then \
		echo "joom-daemon ya está corriendo (PID $$(cat $(PID_FILE)))"; \
	else \
		nohup ./$(BIN_DIR)/joom-daemon --dry-run --verbose > $(LOG_FILE) 2>&1 & \
		echo $$! > $(PID_FILE); \
		echo "joom-daemon arrancado en dry-run (PID $$!), log: $(LOG_FILE)"; \
	fi

run-daemon-live: build ## Arranca `joom-daemon` en background en modo real (sin --dry-run)
	@if [ -f $(PID_FILE) ] && kill -0 $$(cat $(PID_FILE)) 2>/dev/null; then \
		echo "joom-daemon ya está corriendo (PID $$(cat $(PID_FILE)))"; \
	else \
		nohup ./$(BIN_DIR)/joom-daemon --verbose > $(LOG_FILE) 2>&1 & \
		echo $$! > $(PID_FILE); \
		echo "joom-daemon arrancado (PID $$!), log: $(LOG_FILE)"; \
	fi

stop-daemon: ## Para el proceso `joom-daemon` lanzado con make
	@if [ -f $(PID_FILE) ]; then \
		PID=$$(cat $(PID_FILE)); \
		if kill -0 $$PID 2>/dev/null; then \
			kill $$PID && echo "Enviado SIGTERM a joom-daemon (PID $$PID)"; \
		else \
			echo "joom-daemon (PID $$PID) no estaba activo"; \
		fi; \
		rm -f $(PID_FILE); \
	else \
		pkill -x joom-daemon && echo "Enviado SIGTERM a joom-daemon" || echo "joom-daemon no está corriendo"; \
	fi

install: release ## Instala joom-daemon como servicio systemd (requiere sudo)
	sudo ./$(RELEASE_DIR)/joom install

uninstall: release ## Desinstala el servicio systemd de joom-daemon (requiere sudo)
	sudo ./$(RELEASE_DIR)/joom uninstall

clean: ## Limpia artefactos de compilación
	cargo clean
	rm -f $(PID_FILE) $(LOG_FILE)
