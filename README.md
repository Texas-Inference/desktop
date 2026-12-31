# Texas Inference Desktop

The Texas Inference desktop app for macOS, Windows, and Linux. It pairs a Tauri 2 shell and a pure-Rust security core with a React UI and a patched Goose (`ti-agent`) sidecar.

## Architecture and Layout

- `src-tauri/`: thin Tauri 2 application crate (`texas-inference`) handling window lifecycle, native dialogs, and IPC command glue.
- `crates/ti-core/`: core engine with no Tauri dependency (egress proxy, approval policy, keychain secret management, workspace board engine, OAuth, and session store). Shared TypeScript bindings are exported to `ui/src/core/types.gen.ts` with `ts-rs`.
- `crates/ti-pathguard/`: rooted no-follow filesystem containment primitives.
- `crates/ti-mcp-files/`: confined local filesystem MCP server.
- `crates/ti-mcp-web/`: SSRF-hardened web fetch MCP server.
- `crates/ti-daemon/`: headless local daemon for unattended plan loops (see [docs/daemon-setup.md](docs/daemon-setup.md)).
- `crates/ti-testhost/`: headless integration test host.
- `harness/`: pinned upstream Goose source specification (`goose.lock`), security patches (`patches/0000-*.patch` through `0011-*.patch`), build scripts, and license/binary verification tools.
- `ui/`: React 19, Vite, strict TypeScript, Tailwind CSS 4, and Vitest frontend.
- `tests/`: fault-injection break suites, CI script tests, egress probes, and fixtures.

## Toolchains

- Rust 1.99.0 (pinned in `rust-toolchain.toml`, installed by `rustup` on first use).
- Node 24 LTS (`.nvmrc`) and pnpm 10 (`packageManager` in `package.json`).
- Linux native libraries: `sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev build-essential libssl-dev patchelf`.
- macOS: Xcode Command Line Tools.
- Windows: Visual Studio Build Tools with the C++ workload and WebView2.

## Build and Run

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                 # run the app with the Vite dev server
pnpm tauri build               # build installers for this platform
```

Smoke check mode:

```bash
TI_SMOKE_OUT=/tmp/smoke.json path/to/texas-inference --smoke
python3 tests/ci/assert_smoke.py /tmp/smoke.json --phase 1
```

## Build the `ti-agent` Sidecar

The sidecar is built from the pinned Goose commit in `harness/goose.lock` with the patches in `harness/patches/`:

```bash
pnpm harness:build             # macOS and Linux
pnpm harness:test              # run proving tests for all 12 Goose patches
```

On Windows, run `harness/build.ps1`.

## Test Suite

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm lint && pnpm typecheck && pnpm test && pnpm format:check
bash tests/ci/check_types_fresh.sh
python3 -m pytest -q tests/ci
```

After changing exported Rust types, run `pnpm gen:types` and commit `ui/src/core/types.gen.ts`.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [CLA.md](CLA.md) for contribution guidelines, the one-comment CLA signing flow, and security reporting instructions.

## Third-Party Notices

See [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt) for attributions covering the Goose (`ti-agent`) sidecar, Rust workspace crates, and production UI dependencies.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
