# jle-oom — Plan de desarrollo

Herramienta en Rust con dos binarios (interfaz CLI/TUI en inglés):
- **`joom`**: CLI + TUI de diagnóstico (semáforo rojo/naranja/verde), inspección de familias, eventos OOM, comparativa con `earlyoom` y autoinstalación del servicio `systemd`.
- **`joom-daemon`**: demonio ligero que vigila memoria (`MemAvailable`), presión PSI (`/proc/pressure/memory`) y tormentas de procesos por nombre, actuando sobre grupos/familias configurables.

## Progreso

### Fase 1 — Base y diagnóstico
- [x] Binarios `joom` y `joom-daemon` (`clap`, `ratatui`, `crossterm`, `serde`, `toml`, `anyhow`, `libc`).
- [x] `Makefile` con `build`, `bump-patch`, `release` (incrementa patch automáticamente), `musl`, `test`, `run` (acepta subcomandos), `tui`, `run-daemon`, `run-daemon-live`, `stop-daemon`, `install`, `uninstall`, `check`, `clippy`, `fmt`.
- [x] `domain/`: `memory.rs`, `health.rs`, `policy.rs` (con `avoid_names`, `soft_avoid_names` + tope `2048 MiB`, `prefer_names`).
- [x] `sup/`: `procfs`, `zram`, `earlyoom`, `events`, `config`, `killer`, `report`, `systemd`.
- [x] `joom status` y `joom events` (entre arranques vía `_TRANSPORT=kernel`, filtro por día/fuente y exportación a Markdown).

### Fase 2 — TUI interactivo (5 pestañas)
- [x] Navegación por foco en dos niveles (`Focus::Tabs` ↔ `Focus::Content`), `Esc` y `Ctrl+C` piden confirmación antes de salir.
- [x] `1: Status & checks`: parámetros completos de `earlyoom`, validación de versión (error rojo si difiere), aviso de `--dry-run` y resumen de protección.
- [x] `2: Families`: barras de consumo, *zebra striping*, `Max/proc`, roles `PROT` / `SOFT` / `PREF` y popup de detalle con PID/PGID/UID/RSS/`cmdline`.
- [x] `3: OOM Events`: filtro por fuente (`f`), día (`←`/`→`/`d`), scroll y exportación `.md` (`e`).
- [x] `4: Config`: comparativa vs `earlyoom` (`--avoid` / `--prefer`), TOML completo con scroll e `i` para `config init`.
- [x] `5: Service`: estado (`system` / `--user` / `manual`), `Mode` (`DRY-RUN` / `LIVE`), versión (rojo si difiere), `PATH` (rojo si falta) y menú con `↑`/`↓` + `Enter` (`Install sys dry-run`, `Install system (sudo)`, `--user`, etc.).

### Fase 3 — Demonio y autoinstalación
- [x] `joom-daemon` con `--dry-run`, `--once`, `--verbose`, detección de tormentas de procesos, PSI y memoria disponible.
- [x] `joom install` bloquea compilaciones *debug* (salvo `--allow-debug`) e instala ambos binarios (`joom` y `joom-daemon`) tanto en sistema (`/usr/local/bin`) como en usuario (`~/.local/bin`).
- [x] Detección de versión y `--dry-run` de un demonio de `root` vía `journalctl` / `cmdline`.

### Fase 4 — Verificación y mejoras opcionales pendientes
- [x] Tests unitarios (`cargo test`: 11/11 OK).
- [x] Compilación estática `musl` verificada anteriormente.
- [x] **Sistema de la máquina:** activado **`zram`** (`zram-generator`, `7.7 GiB`, `zstd`, prioridad `100`, `vm.swappiness=100`, `vm.page-cluster=0`) y **`psi=1`** en el arranque (verificado tras reinicio).
- [x] **Sistema de la máquina:** añadir `Xorg\.bin|sshd-session|x0vncserver|systemd-journal|systemd-logind|systemd-udevd|firewalld|NetworkManager` a `/etc/sysconfig/earlyoom` (`--avoid`) — `earlyoom` ya está `[OK]`.
- [x] **Notificaciones de escritorio:** configurado `/usr/libexec/notification-daemon` en `~/.config/i3/config` (y `picom -b --backend xrender`), corregido envío D-Bus con `gdbus` y verificado con `joom test-notify`.
- [ ] **Paso a modo real:** cuando confirmes que `--dry-run` no propone matar nada inesperado, pasar `joom-daemon` a modo *live* (`sudo ./target/release/joom install`).
- [x] Notificaciones D-Bus no bloqueantes cuando `joom-daemon` actúe (también en `--dry-run`, con hilo aparte, máximo 1 en vuelo, timeout 1s y cooldown).
- [ ] Opcional: volver a verificar `make musl` tras los últimos cambios.
- [x] Scroll dentro del popup de detalle de una familia para ver todos los procesos.
