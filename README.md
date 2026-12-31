# SwarmBot

SwarmBot (`v0.8.0`) is a local-first multi-agent group workspace and desktop client combining a Rust core daemon with an Electron desktop UI adapted from AionUi, targeting Apple Silicon macOS (macOS 14+ / APFS).

## Repository Layout

- `src/` — Rust core (`swarmbot` daemon/CLI, `swarm-terminal` PTY helper, optional `swarmbot-ui` and `legacy-workbench` features)
- `tests/` — Rust integration and contract tests
- `macos/` — macOS app bundle metadata, icon, and build script
- `docs/` — Usage guide, API, database, regression checklist, and project notes
- `desktop/` — Electron desktop client (adapted from AionUi), `swarm-adapter/`, and unit/integration tests

## Development & Build

### Rust core

```bash
cargo build --release --bin swarmbot --bin swarm-terminal
```

### Desktop client

```bash
cd desktop
bun install
bun run dev
```

### Tests

```bash
cd desktop
bunx vitest run
```

### Production macOS bundle

```bash
cd desktop
bun run swarm:pack
```

Note: `desktop/resources/bundled-aioncore/` and `desktop/resources/hub/` are excluded from Git due to binary size limits (including a >100 MB Node.js binary) and must be supplied locally before running `bun run swarm:pack`.

## Local-First Defaults & Documentation

- Runs locally by default with no required configuration file, account, or API key; app data is stored under `~/Library/Application Support/SwarmBot`.
- Network listening is disabled by default.
- Documentation:
  - [docs/使用说明.md](docs/使用说明.md)
  - [docs/api.md](docs/api.md)
  - [docs/database.md](docs/database.md)
  - [docs/project-notes.md](docs/project-notes.md)

## License & Attribution

Licensed under the [Apache License 2.0](LICENSE).

- Upstream desktop client base: AionUi ([desktop/LICENSE](desktop/LICENSE))
- Adapter and bundled third-party notices: [desktop/swarm-adapter/ZeroGrok.LICENSE](desktop/swarm-adapter/ZeroGrok.LICENSE) and [desktop/resources/swarm/licenses/](desktop/resources/swarm/licenses/)
