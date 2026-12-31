#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v cargo >/dev/null 2>&1 && [[ -d "${HOME}/.rustup/toolchains/1.99.0-aarch64-apple-darwin/bin" ]]; then
  export PATH="${HOME}/.rustup/toolchains/1.99.0-aarch64-apple-darwin/bin:$PATH"
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/ti-desktop-qa-check.XXXXXX")"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

echo "==> [1/6] Syntax check scripts/qa-desktop.mjs"
node --check "$ROOT/scripts/qa-desktop.mjs"

echo "==> [2/6] Build frontend bundle (ui/dist)"
if [[ -x "$ROOT/ui/node_modules/.bin/tsc" && -x "$ROOT/ui/node_modules/.bin/vite" ]]; then
  (cd "$ROOT/ui" && ./node_modules/.bin/tsc -b && ./node_modules/.bin/vite build)
else
  pnpm --filter ui build
fi

echo "==> [3/6] Verify real ui/dist bundle hygiene & src-tauri/tauri.conf.json CSP/IPC"
SMOKE_OUT="$TMP_DIR/smoke-report"
node "$ROOT/scripts/qa-desktop.mjs" \
  --mode smoke \
  --dist-dir "$ROOT/ui/dist" \
  --tauri-conf "$ROOT/src-tauri/tauri.conf.json" \
  --out-dir "$SMOKE_OUT"

test -f "$SMOKE_OUT/qa-desktop-report.json"
test -f "$SMOKE_OUT/qa-desktop-report.md"

echo "==> [4/6] Run healthy & broken fixture tests against scripts/qa-desktop.mjs"
node - "$ROOT/scripts/qa-desktop.mjs" "$TMP_DIR" <<'NODE'
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [qaScript, tmpDir] = process.argv.slice(2);

function runQa(args) {
  return spawnSync(process.execPath, [qaScript, ...args], {
    encoding: "utf8",
  });
}

// 1. Healthy fixture (all 5 panels, clean dist, safe tauri.conf.json, plus one self-healed CSS fallback)
const healthyDist = join(tmpDir, "healthy-dist");
mkdirSync(join(healthyDist, "assets"), { recursive: true });
writeFileSync(
  join(healthyDist, "index.html"),
  `<!doctype html>
  <html>
    <head><title>Texas Inference Desktop</title><link rel="stylesheet" href="/assets/app.css"></head>
    <body>
      <nav aria-label="Sidebar">
        <button type="button">Executive Desk</button>
        <div role="radiogroup" aria-label="Interface">
          <button type="button" role="radio" aria-checked="true">Code</button>
        </div>
        <button type="button">Coding plan</button>
        <button type="button">IDE &amp; CLI</button>
        <button type="button">Marketing team</button>
      </nav>
      <main>
        <section aria-label="Needs you"><h2>Needs you</h2><span data-testid="needs-count">0</span></section>
        <section aria-label="Agent Timeline Graph"><div data-node-kind="agent">Lead</div></section>
        <!-- Intentionally omit role/aria-label/text for Coding Plan to trigger CSS self-healing -->
        <div data-testid="burn-rate-meter" data-panel="coding-plan-burn-rate"></div>
        <section aria-label="7-Tool IDE Bootstrap"><h2>7-Tool IDE Bootstrap</h2></section>
        <section aria-label="Cross-Project Marketing Coordinator"><h2>Marketing team</h2></section>
      </main>
      <img src="/assets/logo.svg" alt="Texas Inference">
      <script src="/assets/app.js"></script>
    </body>
  </html>`,
);
writeFileSync(join(healthyDist, "assets", "app.css"), "body { margin: 0; }");
writeFileSync(join(healthyDist, "assets", "logo.svg"), "<svg xmlns='http://www.w3.org/2000/svg'></svg>");
writeFileSync(join(healthyDist, "assets", "app.js"), "console.log('healthy desktop bundle');");

const healthyTauri = join(tmpDir, "healthy-tauri.conf.json");
writeFileSync(
  healthyTauri,
  JSON.stringify({
    app: {
      security: {
        csp: {
          "default-src": "'self'",
          "img-src": "'self' data: blob:",
          "style-src": "'self' 'unsafe-inline'",
          "connect-src": "ipc: http://ipc.localhost",
          "frame-src": "'none'",
        },
        dangerousDisableAssetCspModification: ["style-src"],
      },
    },
  }),
);

{
  const outDir = join(tmpDir, "healthy-out");
  const res = runQa([
    "--mode",
    "http",
    "--dist-dir",
    healthyDist,
    "--tauri-conf",
    healthyTauri,
    "--out-dir",
    outDir,
    "--require-all-panels",
  ]);
  assert.equal(res.status, 0, `Healthy fixture failed:\n${res.stdout}\n${res.stderr}`);
  const report = JSON.parse(readFileSync(join(outDir, "qa-desktop-report.json"), "utf8"));
  assert.equal(report.summary.passed, true);
  assert.equal(report.summary.countsBySeverity.critical, 0);
  assert.equal(report.summary.countsBySeverity.high, 0);
  assert.equal(report.panels.length, 5);
  assert.ok(report.panels.every((p) => p.passed), "All 5 panels should pass in healthy fixture");
  assert.ok(report.summary.selfHealedCount >= 1, "Expected at least 1 self-healed locator");
  console.log(
    `[fixture-healthy] PASS panels=${report.panels.length} healed=${report.summary.selfHealedCount}`,
  );
}

// 2. Broken fixture (leaked credential, source map, null CSP, stack trace, unlabeled button, broken asset, missing panel)
const brokenDist = join(tmpDir, "broken-dist");
mkdirSync(join(brokenDist, "assets"), { recursive: true });
writeFileSync(
  join(brokenDist, "index.html"),
  `<!doctype html>
  <html>
    <head><title>Broken Desktop</title></head>
    <body>
      <button type="button"></button>
      <img src="/missing.svg" alt="Missing">
      <pre>TypeError: Cannot read properties of undefined\n    at renderDesk (app.js:42:13)</pre>
    </body>
  </html>`,
);
writeFileSync(
  join(brokenDist, "assets", "bundle.js"),
  "const secret = '" + ["sk", "live", "FAKE1234567890ABCDEF1234"].join("_") + "';\n//# sourceMappingURL=bundle.js.map\n",
);
writeFileSync(join(brokenDist, "assets", "bundle.js.map"), '{"version":3,"sources":[]}');

const brokenTauri = join(tmpDir, "broken-tauri.conf.json");
writeFileSync(
  brokenTauri,
  JSON.stringify({
    app: {
      withGlobalTauri: true,
      security: { csp: null },
    },
  }),
);

{
  const outDir = join(tmpDir, "broken-out");
  const res = runQa([
    "--mode",
    "http",
    "--dist-dir",
    brokenDist,
    "--tauri-conf",
    brokenTauri,
    "--out-dir",
    outDir,
    "--require-all-panels",
  ]);
  assert.equal(res.status, 1, `Broken fixture should exit 1, got ${res.status}`);
  const report = JSON.parse(readFileSync(join(outDir, "qa-desktop-report.json"), "utf8"));
  const codes = new Set(report.findings.map((f) => f.code));
  for (const expected of [
    "leaked-credential",
    "exposed-source-map",
    "sourcemap-url-reference",
    "tauri-csp-disabled",
    "tauri-global-ipc-exposed",
    "leaked-stack-trace",
    "empty-unlabeled-button",
    "broken-asset",
    "journey-locator-missing",
  ]) {
    assert.ok(
      codes.has(expected),
      `Expected finding code "${expected}" in broken fixture, got: ${[...codes].join(", ")}`,
    );
  }
  console.log(`[fixture-broken] PASS (caught ${report.findings.length} expected failures)`);
}
NODE

echo "==> [5/6] Run existing frontend tests (vitest)"
if [[ -x "$ROOT/ui/node_modules/.bin/vitest" ]]; then
  (cd "$ROOT/ui" && ./node_modules/.bin/vitest run)
else
  pnpm test
fi

echo "==> [6/6] Run existing Rust tests (cargo test)"
cargo test

echo "==> Desktop QA verification complete."
