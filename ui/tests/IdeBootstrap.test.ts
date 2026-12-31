/// <reference types="node" />
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  assertNoEmbeddedSecret,
  containsRawSecret,
  generateBootstrapScript,
  generateToolConfig,
  IDE_TOOL_IDS,
  IDE_TOOL_LIST,
  mergeJsonConfig,
  mergeToolConfig,
  mergeYamlConfig,
  resolveBootstrapOptions,
  TI_DEFAULT_BASE_URL,
  TI_DEFAULT_MODEL,
  YAML_MARKER_END,
  YAML_MARKER_START,
} from "../src/lib/ideBootstrap";

describe("ideBootstrap config generation & secret guards", () => {
  it("supports all 7 required IDE and Agent CLI tools", () => {
    expect(IDE_TOOL_IDS).toEqual([
      "claude-code",
      "cursor",
      "continue",
      "cline",
      "aider",
      "opencode",
      "goose",
    ]);
    expect(IDE_TOOL_LIST.length).toBe(7);

    for (const id of IDE_TOOL_IDS) {
      const cfg = generateToolConfig(id);
      expect(cfg.preview.length).toBeGreaterThan(20);
      expect(cfg.preview).toContain(TI_DEFAULT_BASE_URL);
      expect(cfg.preview).toContain(TI_DEFAULT_MODEL);
      expect(containsRawSecret(cfg.preview)).toBe(false);
    }
  });

  it("detects and refuses embedded raw secrets", () => {
    expect(containsRawSecret("ti_live_abcd1234efgh5678")).toBe(true);
    expect(containsRawSecret("sk-proj-1234567890abcdef1234")).toBe(true);
    expect(containsRawSecret("Bearer supersecretvalue123456")).toBe(true);

    // Env references are explicitly allowed
    expect(containsRawSecret("Bearer ${TI_API_KEY}")).toBe(false);
    expect(containsRawSecret("Bearer $TI_API_KEY")).toBe(false);
    expect(containsRawSecret('apiKey: "${{ secrets.TI_API_KEY }}"')).toBe(false);

    expect(() => assertNoEmbeddedSecret("apiKey: ti_live_secret12345678", "test")).toThrow(
      /embedded raw secret/i,
    );
  });

  it("validates baseUrl and model options", () => {
    expect(() => resolveBootstrapOptions({ baseUrl: "http://insecure.example.com/v1" })).toThrow(
      /https:\/\//,
    );
    expect(() => resolveBootstrapOptions({ model: "bad model; rm -rf /" })).toThrow(
      /unsupported characters/i,
    );
    expect(resolveBootstrapOptions({ baseUrl: "https://api.texasinference.ai/v1/" })).toEqual({
      baseUrl: "https://api.texasinference.ai/v1",
      model: TI_DEFAULT_MODEL,
    });
  });

  it("merges JSON configs non-destructively and idempotently without clobbering unrelated keys", () => {
    const existing = JSON.stringify(
      {
        theme: "warm-paper",
        env: { CUSTOM_FLAG: "1" },
        "cursor.customModels": [{ id: "local-llama", name: "Local Llama" }],
      },
      null,
      2,
    );

    const onceClaude = mergeToolConfig("claude-code", existing);
    const twiceClaude = mergeToolConfig("claude-code", onceClaude);
    expect(twiceClaude).toBe(onceClaude);
    const parsedClaude = JSON.parse(onceClaude) as Record<string, unknown>;
    expect(parsedClaude.theme).toBe("warm-paper");
    expect((parsedClaude.env as Record<string, string>).CUSTOM_FLAG).toBe("1");
    expect((parsedClaude.env as Record<string, string>).ANTHROPIC_AUTH_TOKEN).toBe("${TI_API_KEY}");

    const onceCursor = mergeToolConfig("cursor", existing);
    const twiceCursor = mergeToolConfig("cursor", onceCursor);
    expect(twiceCursor).toBe(onceCursor);
    const parsedCursor = JSON.parse(onceCursor) as {
      theme: string;
      "cursor.customModels": Array<{ id: string }>;
    };
    expect(parsedCursor.theme).toBe("warm-paper");
    expect(parsedCursor["cursor.customModels"].map((m) => m.id)).toEqual([
      "local-llama",
      TI_DEFAULT_MODEL,
    ]);
  });

  it("refuses to overwrite malformed JSON or non-object JSON", () => {
    expect(() => mergeJsonConfig("{ broken json", { a: 1 })).toThrow(/malformed JSON/i);
    expect(() => mergeJsonConfig("[1, 2, 3]", { a: 1 })).toThrow(/JSON object/i);
  });

  it("merges YAML configs non-destructively and idempotently for continue, aider, and goose", () => {
    const existingContinue = [
      "name: My Config",
      "models:",
      "  - name: Local Qwen",
      "    provider: ollama",
      "    model: qwen2.5-coder",
      "rules:",
      "  - Keep diffs minimal",
    ].join("\n");

    const contOnce = mergeYamlConfig(existingContinue, "continue");
    const contTwice = mergeYamlConfig(contOnce, "continue");
    expect(contTwice).toBe(contOnce);
    expect(contOnce).toContain("name: My Config");
    expect(contOnce).toContain("Local Qwen");
    expect(contOnce).toContain("Keep diffs minimal");
    expect(contOnce).toContain("${{ secrets.TI_API_KEY }}");
    expect(contOnce).toContain(YAML_MARKER_START);
    expect(contOnce).toContain(YAML_MARKER_END);

    const existingAider = [
      "# User preferences",
      "auto-commits: false",
      "dark-mode: true",
      "model: old-model",
    ].join("\n");
    const aiderOnce = mergeYamlConfig(existingAider, "aider");
    const aiderTwice = mergeYamlConfig(aiderOnce, "aider");
    expect(aiderTwice).toBe(aiderOnce);
    expect(aiderOnce).toContain("# User preferences");
    expect(aiderOnce).toContain("auto-commits: false");
    expect(aiderOnce).toContain("dark-mode: true");
    expect(aiderOnce).not.toContain("model: old-model");
    expect(aiderOnce).toContain(`model: openai/${TI_DEFAULT_MODEL}`);

    const existingGoose = "GOOSE_TELEMETRY: false\nGOOSE_MODEL: old\n";
    const gooseOnce = mergeYamlConfig(existingGoose, "goose");
    const gooseTwice = mergeYamlConfig(gooseOnce, "goose");
    expect(gooseTwice).toBe(gooseOnce);
    expect(gooseOnce).toContain("GOOSE_TELEMETRY: false");
    expect(gooseOnce).toContain(`GOOSE_MODEL: ${TI_DEFAULT_MODEL}`);
  });
});

describe("ideBootstrap POSIX/bash script execution", () => {
  it("requires at least one tool and passes bash -n syntax check", () => {
    expect(() => generateBootstrapScript([])).toThrow(/at least one/i);
    const script = generateBootstrapScript(IDE_TOOL_IDS);
    expect(script).toContain("TI_API_KEY");
    expect(script).toContain(".bak.");
    expect(containsRawSecret(script)).toBe(false);

    const check = spawnSync("bash", ["-n"], { input: script, encoding: "utf8" });
    expect(check.status).toBe(0);
    expect(check.stderr).toBe("");
  });

  it("enforces env-only TI_API_KEY, creates .bak backups, preserves unrelated settings, and is idempotent", () => {
    const script = generateBootstrapScript(IDE_TOOL_IDS);
    const home = mkdtempSync(join(tmpdir(), "ti-bootstrap-test-"));

    try {
      // 1. Rejects CLI args to avoid shell history / ps leaks
      const argRun = spawnSync("bash", ["-c", script, "bootstrap.sh", "ti_live_not_allowed"], {
        env: { ...process.env, HOME: home, TI_API_KEY: "dummy-env-token" },
        encoding: "utf8",
      });
      expect(argRun.status).toBe(2);
      expect(argRun.stderr).toMatch(/command line/i);

      // 2. Rejects missing TI_API_KEY env var
      const envWithoutKey: NodeJS.ProcessEnv = { ...process.env, HOME: home };
      delete envWithoutKey.TI_API_KEY;
      const missingKeyRun = spawnSync("bash", ["-s"], {
        input: script,
        env: envWithoutKey,
        encoding: "utf8",
      });
      expect(missingKeyRun.status).toBe(1);
      expect(missingKeyRun.stderr).toMatch(/TI_API_KEY is not set/i);

      // 3. Seed pre-existing configs with unrelated settings
      mkdirSync(join(home, ".claude"), { recursive: true });
      writeFileSync(
        join(home, ".claude", "settings.json"),
        JSON.stringify({ permissions: { allow: ["Read"] }, env: { KEEP_ME: "yes" } }, null, 2),
      );
      mkdirSync(join(home, ".continue"), { recursive: true });
      writeFileSync(
        join(home, ".continue", "config.yaml"),
        "name: Personal\nmodels:\n  - name: Local\n    provider: ollama\n",
      );
      writeFileSync(join(home, ".aider.conf.yml"), "auto-commits: false\n");

      const secretSentinel = "ti_live_sentinel_never_write_to_disk_999";
      const runEnv = { ...process.env, HOME: home, TI_API_KEY: secretSentinel };

      // First run
      const first = spawnSync("bash", ["-s"], { input: script, env: runEnv, encoding: "utf8" });
      expect(first.status).toBe(0);

      // Verify timestamped .bak backups were created for pre-existing files
      const claudeFiles = readdirSync(join(home, ".claude"));
      expect(claudeFiles.some((f) => /^settings\.json\.bak\.\d{8}T\d{6}Z$/.test(f))).toBe(true);
      const continueFiles = readdirSync(join(home, ".continue"));
      expect(continueFiles.some((f) => /^config\.yaml\.bak\.\d{8}T\d{6}Z$/.test(f))).toBe(true);
      const homeFiles = readdirSync(home);
      expect(homeFiles.some((f) => /^\.aider\.conf\.yml\.bak\.\d{8}T\d{6}Z$/.test(f))).toBe(true);

      // Verify all 7 target config files exist, preserve unrelated settings, and NEVER embed raw secret
      const targets = [
        join(home, ".claude", "settings.json"),
        join(home, ".cursor", "settings.json"),
        join(home, ".continue", "config.yaml"),
        join(home, ".cline", "texas-inference.json"),
        join(home, ".aider.conf.yml"),
        join(home, ".config", "opencode", "opencode.json"),
        join(home, ".config", "goose", "config.yaml"),
      ];

      const firstContents = new Map<string, string>();
      for (const file of targets) {
        expect(existsSync(file)).toBe(true);
        const content = readFileSync(file, "utf8");
        expect(content).not.toContain(secretSentinel);
        firstContents.set(file, content);
      }

      const claudeTarget = targets[0] ?? "";
      const continueTarget = targets[2] ?? "";
      const aiderTarget = targets[4] ?? "";

      const claudeAfter = JSON.parse(firstContents.get(claudeTarget) ?? "{}") as {
        permissions: { allow: string[] };
        env: Record<string, string>;
      };
      expect(claudeAfter.permissions.allow).toEqual(["Read"]);
      expect(claudeAfter.env.KEEP_ME).toBe("yes");
      expect(claudeAfter.env.ANTHROPIC_BASE_URL).toBe(TI_DEFAULT_BASE_URL);

      const continueAfter = firstContents.get(continueTarget) ?? "";
      expect(continueAfter).toContain("name: Personal");
      expect(continueAfter).toContain("name: Local");
      expect(continueAfter).toContain("${{ secrets.TI_API_KEY }}");

      const aiderAfter = firstContents.get(aiderTarget) ?? "";
      expect(aiderAfter).toContain("auto-commits: false");
      expect(aiderAfter).toContain(`openai-api-base: ${TI_DEFAULT_BASE_URL}`);

      // Second run must be strictly idempotent across all 7 files
      const second = spawnSync("bash", ["-s"], { input: script, env: runEnv, encoding: "utf8" });
      expect(second.status).toBe(0);

      for (const file of targets) {
        const afterSecond = readFileSync(file, "utf8");
        expect(afterSecond).toBe(firstContents.get(file));
      }
    } finally {
      rmSync(home, { recursive: true, force: true });
    }
  });
});
