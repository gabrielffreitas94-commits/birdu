# Birdu

A multiplayer terraforming sandbox proof-of-concept with an authoritative Rust simulation server (`birdu-server`) and a Three.js WebGL client (`client/`).

## Architecture

- `server/crates/birdu` — Pure Rust deterministic simulation core (`256×256` tile / `8×8` chunk heightmap grid, `Dig` / `Drop` / `Flatten` terraforming rules, movement validation, stamina, and 5-decimal asymptotic skill progression).
- `server/crates/birdu-protocol` — Wire protocol definitions (`ClientMsg`, `ServerMsg`), nickname validation, and protocol versioning shared across the server workspace.
- `server/crates/birdu-server` — Authoritative 20 Hz WebSocket + static HTTP server backed by SQLite WAL persistence (`--db data/world.db`).
- `client/` — TypeScript + Three.js WebGL client with 1st/3rd-person movement, target corner/tile inspector, Wurm-style `1m` terrain grid overlay, 5-decimal skill panel, and event log.

## Prerequisites

- [Rust toolchain](https://www.rust-lang.org/tools/install) (`cargo` and `rustc`, edition 2021)
- [Node.js](https://nodejs.org/) (v20+ recommended) and `npm`
- Chromium or Google Chrome (for the Playwright multiplayer E2E suite)

## Building and Running Locally

> For a full step-by-step startup, playtesting, and troubleshooting walkthrough, see [HOW_TO_RUN.md](HOW_TO_RUN.md).

1. Install client dependencies and build the production frontend bundle (`client/dist/`):

```sh
npm --prefix client ci
npm --prefix client run build
```

2. Build and start the authoritative server serving the built client:

```sh
cargo run --manifest-path server/Cargo.toml --bin birdu-server -- --static-dir client/dist
```

By default the server listens on `http://127.0.0.1:7770` and stores world/player state in `data/world.db`. Open two browser tabs to `http://127.0.0.1:7770`, pick distinct nicknames (for example `Alice` and `Bob`), and click **Connect**.

### Server CLI Flags

```text
birdu-server [--port <u16>] [--db <path>] [--static-dir <path>] [--seed <u64>] [--dev-commands]
```

- `--port <u16>` — TCP port to bind on `127.0.0.1` (`7770` by default; `0` binds an ephemeral OS port).
- `--db <path>` — SQLite database path (`data/world.db` by default).
- `--static-dir <path>` — Directory served over HTTP for static client assets (`client/dist`).
- `--seed <u64>` — World generation seed used when initializing a new database (`42` by default).
- `--dev-commands` — Enables PoC developer commands from the HUD input or `DevCommand` protocol messages:
  - `/setskill <name> <value>` — Set any skill or characteristic (`1.00000`–`100.00000`, e.g. `/setskill digging 60`).
  - `/givedirt <count>` — Add dirt units up to `carry_capacity`.
  - `/tp <x> <z>` — Teleport the player to world coordinates within `[0.0, 256.0)`.

### Controls

- `WASD` — Move (`Shift` to sprint)
- Click-drag or pointer lock — Look around (`ArrowUp`/`ArrowDown`/`Q`/`E` also rotate camera)
- Left click / `1` / `2` / `3` — Trigger `Dig`, `Drop`, or `Flatten`
- `Esc` (or move `> 0.35m`) — Cancel active terraforming channel
- `K` — Toggle Skills & Characteristics panel (5-decimal values)
- `G` — Toggle `1m` terrain grid overlay
- `V` — Toggle 1st-person / 3rd-person camera

## Running Tests and E2E Verification

Run the Rust workspace unit and integration tests:

```sh
cargo test --manifest-path server/Cargo.toml --workspace
```

Run client unit tests, TypeScript typecheck, and production build:

```sh
npm --prefix client test
npm --prefix client run typecheck
npm --prefix client run build
```

Run the 2-client Playwright WebGL multiplayer E2E suite (install Chromium once if not cached):

```sh
npx --prefix client playwright install chromium
cargo build --manifest-path server/Cargo.toml --bin birdu-server
npx --prefix client playwright test
```

Playwright launches Chromium with SwiftShader WebGL flags (`--use-gl=angle --use-angle=swiftshader --enable-webgl --ignore-gpu-blocklist`) so the suite runs on headless Linux without a physical GPU. To point Playwright at a custom system browser binary, set `PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH`.

## Offline Packaging (`cargo vendor`) & Clean Upload Archive

### Vendoring Rust Crates for Offline / Air-Gapped Mirrors

To vendor all Rust workspace dependencies for offline compilation:

```sh
cargo vendor --manifest-path server/Cargo.toml server/vendor
```

Then create `server/.cargo/config.toml` with:

```toml
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
```

Verify an offline build without network access:

```sh
cargo test --manifest-path server/Cargo.toml --workspace --offline
```

### Creating a Clean Source Archive

Before creating a clean upload archive, exclude internal planning/spec artifacts, build targets, installed dependencies, and runtime database files (`docs/superpowers/`, `target/`, `node_modules/`, and `data/`).

Using `tar` from the repository root:

```sh
tar --exclude-vcs \
  --exclude="docs/superpowers" \
  --exclude=".superpowers" \
  --exclude="target" \
  --exclude="server/target" \
  --exclude="node_modules" \
  --exclude="client/node_modules" \
  --exclude="client/dist" \
  --exclude="client/test-results" \
  --exclude="data" \
  --exclude="*.db" \
  --exclude="*.db-wal" \
  --exclude="*.db-shm" \
  -czf birdu-source.tar.gz .
```

Or directly from committed Git state (which already omits ignored `docs/superpowers/`, `target/`, `node_modules/`, and `data/` directories):

```sh
git archive --format=tar.gz --prefix=birdu/ HEAD -o birdu-source.tar.gz
```

## License

This project is licensed under the [MIT License](LICENSE).
