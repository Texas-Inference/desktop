# Contributing to Texas Inference Desktop

Thank you for your interest in contributing to the Texas Inference desktop app.

## License and Contributor License Agreement (CLA)

This project is licensed under the Apache License, Version 2.0 (see [LICENSE](LICENSE)).

All contributors must sign the Texas Inference Contributor License Agreement ([CLA.md](CLA.md)) before a pull request can be merged. Signing takes one comment directly on your first pull request:

```text
I have read the CLA Document and I hereby sign the CLA
```

The automated CLA Assistant workflow (`.github/workflows/cla.yml`) checks pull requests, records your signature in `signatures/version1/cla.json` on the `cla-signatures` branch, and marks the CLA status check as passed. You only need to sign once.

Unless you explicitly state otherwise, contributions submitted under this repository are also licensed under Section 5 of the Apache License, Version 2.0, subject to the terms of [CLA.md](CLA.md).

## Development Setup

Install the pinned toolchains:

- Rust (pinned in `rust-toolchain.toml`, installed automatically by `rustup`)
- Node 24 LTS (`.nvmrc`) and pnpm 10 (`packageManager` in `package.json`)
- Python 3.11+ with `pytest` for CI script checks
- Platform prerequisites:
  - macOS: Xcode Command Line Tools
  - Windows: Visual Studio Build Tools with C++ workload and WebView2
  - Linux: `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev build-essential libssl-dev patchelf`

Install UI dependencies:

```bash
pnpm install --frozen-lockfile
```

## Verification Before Opening a Pull Request

Run the local checks from the repository root:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm lint
pnpm typecheck
pnpm test
pnpm format:check
bash tests/ci/check_types_fresh.sh
python3 -m pytest -q tests/ci
```

If you modify Rust event types exported to TypeScript (`crates/ti-core/src/events.rs` or `crates/ti-core/src/board.rs`), regenerate bindings with `pnpm gen:types` and commit the updated `ui/src/core/types.gen.ts`.

## Pull Request Guidelines

- Keep pull requests focused on a single topic with clear commit messages.
- Include unit or integration tests covering new behavior and edge cases.
- Do not include personal paths, private keys, API tokens, or internal hostnames in code, fixtures, or tests.
- Every production Rust and npm dependency must satisfy the license allowlist in `deny.toml`.

## Security Disclosures

Please do not open public issues for security vulnerabilities. Report security issues privately to `security@texasinference.ai` with reproduction details and affected versions.
