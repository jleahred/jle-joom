# jle-oom

Utilidad en Rust (CLI/TUI y demonio en **inglés**) para vigilar y proteger máquinas Linux frente a bloqueos por falta de memoria (**OOM**), presión de memoria (**PSI**) y avalanchas de procesos (como compilaciones paralelas descontroladas o tormentas de `git`).

Incluye dos binarios:

- **`joom`**: CLI y TUI interactivo con diagnóstico tipo semáforo (**verde / naranja / rojo**), recomendaciones (`earlyoom`, `zram`/`zswap`, PSI), inspección de familias de procesos, consulta y exportación de eventos OOM, comparativa contra `earlyoom` y autoinstalación del servicio `systemd` (sistema con `sudo` o usuario con `--user`).
- **`joom-daemon`**: demonio ligero que vigila `MemAvailable`, PSI (`/proc/pressure/memory`) y familias de procesos, actuando sobre grupos/familias configurables con escalado `SIGTERM` → `SIGKILL`.

---

## Compilación y `Makefile`

```bash
make help         # Muestra todos los targets disponibles
make build        # Compila en modo debug (joom y joom-daemon)
make bump-patch   # Incrementa el patch en Cargo.toml (X.Y.Z -> X.Y.Z+1)
make release      # Ejecuta bump-patch y compila en modo release
make musl         # Compila binarios estáticos (x86_64-unknown-linux-musl)
make test         # Ejecuta los tests unitarios (10 tests)
make check        # cargo check --all-targets
make clippy       # cargo clippy --all-targets
make fmt          # cargo fmt
make clean        # Limpia artefactos y pid/log temporales
```

Los binarios estáticos se generan en:
- `target/x86_64-unknown-linux-musl/release/joom`
- `target/x86_64-unknown-linux-musl/release/joom-daemon`

---

## Uso rápido

### Diagnóstico (CLI)

```bash
make run status
# o con argumentos con guiones:
make run ARGS="--help"
# o directamente:
./target/debug/joom status
```

Muestra:
- Memoria RAM y swap disponibles (y `vm.swappiness`).
- Estado y recomendaciones de **RAM**, **PSI**, **swap / `zram` / `zswap`**, **`earlyoom`** (con sus `EARLYOOM_ARGS` completos) y **`joom-daemon`**:
  - Detecta si corre como servicio de **sistema (`sudo`)**, **usuario (`systemd --user`)** o **proceso manual**, y recomienda `sudo joom install` cuando procede.
  - Valida la **versión** del demonio en ejecución frente a la de `joom` (**error en rojo** si no coinciden).
  - **Advierte en naranja** si el demonio está corriendo en **`--dry-run`** (no mata procesos).
- Top familias de procesos agrupadas por nombre (`comm`) y RSS total.
- Últimos eventos OOM registrados.

### Interfaz interactiva (TUI)

```bash
make tui
# o directamente:
./target/debug/joom tui --refresh-secs 2
```

El TUI tiene **5 pestañas** y navegación por foco en dos niveles (**barra de pestañas** ↔ **contenido**):

- **En la barra de pestañas** (borde amarillo):
  - `←` / `→`, `1`–`5`, `Tab` / `Shift+Tab`, `Ctrl+←/→`: cambiar de pestaña.
  - `↓` / `j` / `Enter`: bajar el foco al contenido de la pestaña.
  - `r`: refrescar.
  - `Esc` / `Ctrl+C`: salir pidiendo confirmación (`y` / `Enter` / `Ctrl+C` confirmar; `n` / `Esc` cancelar).
  - `q`: salir.
- **Dentro del contenido** (borde del panel amarillo, **`Esc`** devuelve el foco a las pestañas):
  1. **`1: Status & checks`**: semáforo verde/naranja/rojo, parámetros completos de `earlyoom`, validación de versión y aviso de `--dry-run`, además de un resumen de qué protege `jle-oom`.
  2. **`2: Families`**: gráfico de barras por RSS, filas alternas (*zebra*), `Max/proc` (foto en vivo), rol **`PROT`** (intocable), **`SOFT`** (protegido con tope `2048 MiB`, ej. `Xorg.bin`, `i3`, `x0vncserver`) y **`PREF`** (objetivo prioritario). **`↑`/`↓`** para elegir y **`Enter`** para abrir el detalle con PID, PGID, UID, RSS y `cmdline` completo.
  3. **`3: OOM Events`**: eventos de `earlyoom`, **kernel** (entre arranques) y `joom-daemon`. **`f`** filtra por fuente, **`←`/`→`/`d`** por día, **`↑`/`↓`/`PgUp`/`PgDn`** hace scroll y **`e`** exporta a `oom-events-<día>.md`.
  4. **`4: Config`**: comparativa de `--avoid` / `--prefer` contra `earlyoom`, configuración TOML completa con scroll (**`↑`/`↓`/`PgUp`/`PgDn`**) e **`i`** para escribir el TOML por defecto.
  5. **`5: Service`**: estado del demonio (`system` / `--user` / `manual`), **`Mode`** (`DRY-RUN` / `LIVE`), **versión** (rojo si no coincide), verificación de **`~/.local/bin` en `PATH`** (rojo si falta), y menú con **`↑`/`↓` + `Enter`**:
     - `Install sys dry-run` *(recomendado para empezar)*
     - `Install system (sudo)` / `Start` / `Stop` / `Uninstall system (sudo)`
     - `Install user (--user)` / `Start` / `Stop` / `Restart` / `Uninstall user (--user)`

### Eventos OOM (CLI)

```bash
./target/debug/joom events
./target/debug/joom events --limit 50 --source earlyoom
./target/debug/joom events --source kernel --day 2026-12-17
./target/debug/joom events --day 2026-12-17 --out oom-2026-12-17.md
./target/debug/joom events --source joom
```

### Configuración

La configuración se lee de `/etc/jle-oom/config.toml` si existe, o de `~/.config/jle-oom/config.toml`. Si no existe ningún fichero, se usan los valores por defecto.

```bash
./target/debug/joom config init   # Crea el fichero TOML por defecto
./target/debug/joom config show   # Muestra la configuración efectiva
```

Política de protección por defecto:
- **`avoid_names` (`PROT`, intocables siempre):** `systemd`, `systemd-journal`, `systemd-logind`, `systemd-udevd`, `init`, `sddm`, `sddm-helper`, `dbus-broker*`, `dbus-daemon`, `NetworkManager`, `firewalld`, `polkitd`, `rsyslogd`, `auditd`, `sshd`, `sshd-session`, `ssh`, `yast*`, `zypper`, `rpm`, `dnf`, `earlyoom`, `joom-daemon`, `joom`.
- **`soft_avoid_names` (`SOFT`, protegidos mientras su RSS total sea `< soft_avoid_max_rss_mib`, por defecto `2048 MiB`):** `Xorg`, `Xorg.bin`, `X`, `Xwayland`, `i3`, `i3bar`, `x0vncserver`, `plasmashell`, `kwin_wayland`, `kwin_x11`.
- **`prefer_names` (`PREF`, objetivo prioritario):** compiladores (`cc1`, `cc1plus`, `lto1`, `gcc`, `clang`, `clang++`, `ld*`, `make`, `gmake`, `ninja`, `cargo`, `rustc`), `git`, `code`, navegadores (`firefox`, `chrome`, `chromium`), `agy`, `antigravity`.

---

## Autoinstalación como servicio `systemd`

`joom install` **rechaza compilar/instalar binarios en *debug*** (pasa `--allow-debug` si necesitas forzarlo) e instala **ambos binarios** (`joom` y `joom-daemon`):

- **Sistema (recomendado, con `sudo`):** copia a `/usr/local/bin/` y crea `/etc/systemd/system/joom-daemon.service` con `Nice=-20`, `OOMScoreAdjust=-1000`, `MemoryMax=64M`, `TasksMax=16`, `Restart=always`.
- **Usuario (`--user`, sin `sudo`):** copia a `~/.local/bin/` y crea `~/.config/systemd/user/joom-daemon.service` (no puede aplicar `Nice=-20` ni `OOMScoreAdjust=-1000` y depende de la sesión de usuario).

```bash
make release

# 1. Recomendado: instalar primero en modo simulación (--dry-run)
sudo ./target/release/joom install --dry-run

# 2. Cuando verifiques que no propone matar nada inesperado, pasar a modo real
sudo ./target/release/joom install

# Alternativa sin sudo (usuario)
./target/release/joom install --user --dry-run

# Control y desinstalación
sudo ./target/release/joom start | stop | uninstall
```

---

## Estructura del proyecto

```text
src/
├── lib.rs
├── bin/
│   ├── joom.rs          # CLI (clap) + TUI (ratatui/crossterm)
│   └── joom_daemon.rs   # Demonio de vigilancia y actuación
├── domain/              # Lógica y modelos puros (sin I/O)
│   ├── memory.rs
│   ├── health.rs
│   └── policy.rs
└── sup/                 # Módulos de soporte / integración con Linux
    ├── config.rs
    ├── earlyoom.rs
    ├── events.rs
    ├── killer.rs
    ├── procfs.rs
    ├── report.rs
    ├── systemd.rs
    └── zram.rs
```

Consulta [PLAN.md](PLAN.md) para ver el roadmap y los siguientes pasos opcionales.

---

## Cambios

### `0.2.0`
- En situaciones de **baja memoria (`LowMemory`)** o **alta presión PSI (`HighPsi`)**, `joom-daemon` ahora actúa **solo sobre el proceso (`PID`) que más RSS consume** dentro de la familia elegida (y sin señalar a todo el grupo `PGID`), evitando cerrar otras instancias sanas de la misma familia (por ejemplo, una segunda sesión de `agy` en otro VS Code).
- La detección de **tormenta de procesos (`ProcessStorm`)** mantiene la acción sobre toda la familia.
