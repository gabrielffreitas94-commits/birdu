# Birdu

A multiplayer terraforming sandbox proof-of-concept with an authoritative Rust simulation server and a Three.js WebGL client.

## Architecture

- `server/crates/birdu` — Pure Rust deterministic simulation core (world grid, terraforming rules, movement, stamina, and progression constants).
- `server/crates/birdu-protocol` — Wire protocol definitions shared between server and client tooling.
- `server/crates/birdu-server` — Authoritative game server binary.

## Prerequisites

- [Rust toolchain](https://www.rust-lang.org/tools/install) (`cargo` and `rustc`, edition 2021)
- Node.js & npm (for the web client in later milestones)

## Development

Run the Rust workspace test suite:

```sh
cargo test --manifest-path server/Cargo.toml --workspace
```

## License

This project is licensed under the [MIT License](LICENSE).
