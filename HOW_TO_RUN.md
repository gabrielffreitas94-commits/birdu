# How to Build, Start, and Playtest Birdu

This guide walks through building, starting, playtesting, and verifying the **Birdu** multiplayer terraforming proof-of-concept on Windows and Linux.

---

## 1. Prerequisites

- **Rust toolchain** (`cargo` and `rustc`, Edition 2021)
  - On Windows using the GNU toolchain (`x86_64-pc-windows-gnu`), ensure a MinGW `gcc` linker is on `PATH` so `rusqlite` (`bundled`) compiles SQLite cleanly.
- **Node.js** (v20+) and **npm**
- **Chromium or Google Chrome** (only required if running the Playwright E2E suite or opening the client)

---

## 2. Quick Start (Single Server Serving the 3D Client)

The simplest way to run Birdu is to build the frontend bundle once and let `birdu-server` serve both the HTTP client and the `/ws` WebSocket endpoint on one port.

### Step 1 — Install Frontend Dependencies & Build `client/dist/`

**Linux / macOS (bash):**
```sh
cd client && npm ci && npm run build && cd ..
```

**Windows (PowerShell):**
```powershell
Push-Location client; npm ci; npm run build; Pop-Location
```

*(Running `npm` inside `client/` avoids `npm --prefix` path quirks on some Windows shells.)*

### Step 2 — Start `birdu-server`

**Normal mode:**
```sh
cargo run --manifest-path server/Cargo.toml --bin birdu-server -- --static-dir client/dist
```

**Playtesting / QA mode (enables `/setskill`, `/givedirt`, `/tp`):**
```sh
cargo run --manifest-path server/Cargo.toml --bin birdu-server -- --static-dir client/dist --dev-commands
```

Wait for the server readiness line in the terminal:
```text
Listening on http://127.0.0.1:7770
```

Once printed, open `http://127.0.0.1:7770` in your browser.

---

## 3. Development Mode (Vite Hot-Reload + Server)

If you are actively editing TypeScript/Three.js client code and want instant hot-reload:

1. **Terminal 1 — Start the authoritative server (without static files):**
   ```sh
   cargo run --manifest-path server/Cargo.toml --bin birdu-server -- --dev-commands
   ```
2. **Terminal 2 — Start the Vite dev server:**
   - **Linux / macOS:** `cd client && npm run dev`
   - **Windows (PowerShell):** `Push-Location client; npm run dev; Pop-Location`
3. Open the Vite URL shown in Terminal 2 (typically `http://localhost:5173`), verify the WebSocket URL field points to `ws://127.0.0.1:7770/ws`, enter a nickname, and click **Connect**.

---

## 4. Multiplayer & Persistence Walkthrough

1. Open **two browser tabs** at `http://127.0.0.1:7770`.
2. Join with two distinct nicknames (for example `Alice` and `Bob`, 2–20 ASCII alphanumeric/`_`/`-` characters) and click **Connect**.
3. Both clients stream all `64` (`8 × 8`) chunks of the `256m × 256m` world and render each other in real time.
4. Stand near the same spot and try terraforming with `Alice`:
   - Press `1` (or click **Dig [1]** / left-click terrain) to dig a corner down by `0.1m`, gain `1` Dirt, spend stamina, and earn ultra-slow `Digging` + characteristic XP (displayed to **5 decimal places** in the **Skills [K]** panel).
   - Press `2` (or click **Drop [2]**) to raise a corner by `0.1m` using Dirt from your inventory.
   - Press `3` (or click **Flatten [3]**) to level a `1m × 1m` tile step-by-step toward the corner closest to your feet.
   - Observe `Bob`'s tab immediately updating the terrain geometry, surface material (`Grass` → `Dirt` → `Rock`), and ground height.
5. Test movement cancellation: start a `Dig` action and immediately walk `> 0.35m` (or press `Esc`) to cancel it without altering the terrain.
6. Test SQLite WAL persistence:
   - Stop `birdu-server` gracefully with `Ctrl+C` (flushes dirty chunks and online players to `data/world.db`).
   - Start `birdu-server` again with the same command and reconnect as `Alice` and `Bob`.
   - Confirm sculpted terrain heights, dirt inventory/QL, and all 8 five-decimal skill values are restored.

### Controls

| Input | Action |
|-------|--------|
| `W` `A` `S` `D` | Move (`Shift` to sprint) |
| Mouse drag / Pointer lock / `Q` `E` / Arrow keys | Look & rotate camera |
| Left click / `1` / `2` / `3` | Trigger `Dig`, `Drop`, or `Flatten` on target |
| `Esc` (or move `> 0.35m`) | Cancel active terraforming action |
| `K` | Toggle Skills & Characteristics panel (5 decimal places) |
| `G` | Toggle local `1m` terrain grid overlay |
| `V` | Toggle 1st-person / 3rd-person camera |
| `Preset` button (top-right) | Switch between `Standard` (GPU) and `Lightweight` (CPU/SwiftShader) |

### Developer Commands (only with `--dev-commands`)

Enter these in the **Dev command** input at the bottom-right of the HUD:

- `/setskill digging 60` — Set any skill or characteristic (`1.00000`–`100.00000`) to test steeper `MaxSlope` limits.
- `/givedirt 15` — Add Dirt units up to your `BodyStrength`-based carry capacity.
- `/tp 210 128` — Teleport within `[0.0, 256.0)` (for example to outer ridges where the rock layer is shallower).

---

## 5. Server CLI Flags

```text
birdu-server [--port <u16>] [--db <path>] [--static-dir <path>] [--seed <u64>] [--dev-commands]
```

| Flag | Default | Description |
|------|---------|-------------|
| `--port <u16>` | `7770` | TCP port bound on `127.0.0.1` (`0` picks an ephemeral OS port) |
| `--db <path>` | `data/world.db` | SQLite WAL database file path |
| `--static-dir <path>` | *(none)* | Directory served over HTTP (e.g. `client/dist`) |
| `--seed <u64>` | `42` | Deterministic terrain seed used when initializing a new DB |
| `--dev-commands` | `false` | Enables `/setskill`, `/givedirt`, and `/tp` |

---

## 6. Running Automated Tests

1. **Rust workspace unit & integration tests (55 tests):**
   ```sh
   cargo test --manifest-path server/Cargo.toml --workspace
   ```
2. **Client unit tests (20 tests), TypeScript check, and production bundle:**
   - **Linux / macOS:**
     ```sh
     cd client && npm test && npm run typecheck && npm run build && cd ..
     ```
   - **Windows (PowerShell):**
     ```powershell
     Push-Location client; npm test; npm run typecheck; npm run build; Pop-Location
     ```
3. **Playwright 2-client WebGL multiplayer E2E suite:**
   ```sh
   cargo build --manifest-path server/Cargo.toml --bin birdu-server
   ```
   Then inside `client/`:
   ```sh
   npx playwright install chromium   # once, if Chromium is not already cached
   npx playwright test
   ```

---

## 7. Troubleshooting

- **Reset the world and players:** Stop the server and delete `data/world.db`, `data/world.db-wal`, and `data/world.db-shm` (or pass `--db data/fresh.db`).
- **Port `7770` already in use:** Pass `--port 7771` and update the WebSocket URL if connecting from Vite dev mode.
- **No GPU / Linux headless Chrome:** Click **Preset** in the HUD to force `Lightweight` (SwiftShader is also auto-detected on startup). For Playwright with a custom browser binary, set `PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH`.
- **Slow first Rust compile on Windows:** The first build compiles `rusqlite` (`bundled` SQLite C amalgamation) with MinGW `gcc`; incremental runs afterward take seconds.
