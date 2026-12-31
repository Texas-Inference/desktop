/**
 * One-click 7-tool IDE & Agent CLI bootstrap module.
 *
 * Generates safe, idempotent configuration patches and a bash bootstrap script
 * for Claude Code, Cursor, Continue, Cline, Aider, OpenCode, and Goose.
 *
 * Security invariants:
 * - Reads `TI_API_KEY` from the environment only; never embeds raw secrets in
 *   config files, CLI arguments, or shell history.
 * - Creates a timestamped `.bak.<UTC>` backup before modifying any existing file.
 * - Merges JSON and YAML non-destructively without clobbering unrelated settings.
 */

export const TI_DEFAULT_BASE_URL = "https://api.texasinference.ai/v1";
export const TI_DEFAULT_MODEL = "ti-large";
export const TI_API_KEY_ENV = "TI_API_KEY";

export const IDE_TOOL_IDS = [
  "claude-code",
  "cursor",
  "continue",
  "cline",
  "aider",
  "opencode",
  "goose",
] as const;

export type IdeToolId = (typeof IDE_TOOL_IDS)[number];

export type ConfigFormat = "json" | "yaml";

export interface BootstrapOptions {
  baseUrl?: string;
  model?: string;
}

export interface ResolvedBootstrapOptions {
  baseUrl: string;
  model: string;
}

export interface IdeToolSpec {
  id: IdeToolId;
  name: string;
  category: "ide" | "cli";
  format: ConfigFormat;
  /** Default config path relative to `$HOME` (with leading `~/`). */
  configPath: string;
  summary: string;
  /** Environment variables the tool reads at runtime. */
  envVars: readonly string[];
}

export interface GeneratedToolConfig {
  tool: IdeToolSpec;
  /** Preview of the merged config when applied to an empty file. */
  preview: string;
  /** Structured JSON patch for JSON-backed tools, null for YAML-backed tools. */
  jsonPatch: Record<string, unknown> | null;
}

export const YAML_MARKER_START = "# >>> texas-inference-bootstrap >>>";
export const YAML_MARKER_END = "# <<< texas-inference-bootstrap <<<";

export const IDE_TOOL_SPECS: Readonly<Record<IdeToolId, IdeToolSpec>> = {
  "claude-code": {
    id: "claude-code",
    name: "Claude Code",
    category: "cli",
    format: "json",
    configPath: "~/.claude/settings.json",
    summary: "Points Anthropic-compatible env vars to Texas Inference using $TI_API_KEY.",
    envVars: ["TI_API_KEY", "ANTHROPIC_BASE_URL"],
  },
  cursor: {
    id: "cursor",
    name: "Cursor",
    category: "ide",
    format: "json",
    configPath: "~/.cursor/settings.json",
    summary:
      "Configures OpenAI-compatible base URL and model override without touching editor prefs.",
    envVars: ["TI_API_KEY"],
  },
  continue: {
    id: "continue",
    name: "Continue",
    category: "ide",
    format: "yaml",
    configPath: "~/.continue/config.yaml",
    summary: "Adds a Texas Inference model entry backed by ${{ secrets.TI_API_KEY }}.",
    envVars: ["TI_API_KEY"],
  },
  cline: {
    id: "cline",
    name: "Cline",
    category: "ide",
    format: "json",
    configPath: "~/.cline/texas-inference.json",
    summary: "Writes OpenAI-compatible provider profile referencing $TI_API_KEY.",
    envVars: ["TI_API_KEY"],
  },
  aider: {
    id: "aider",
    name: "Aider",
    category: "cli",
    format: "yaml",
    configPath: "~/.aider.conf.yml",
    summary: "Sets openai-api-base and model while keeping your git and editor flags intact.",
    envVars: ["TI_API_KEY", "OPENAI_API_KEY"],
  },
  opencode: {
    id: "opencode",
    name: "OpenCode",
    category: "cli",
    format: "json",
    configPath: "~/.config/opencode/opencode.json",
    summary: "Registers the texas-inference provider with {env:TI_API_KEY} interpolation.",
    envVars: ["TI_API_KEY"],
  },
  goose: {
    id: "goose",
    name: "Goose",
    category: "cli",
    format: "yaml",
    configPath: "~/.config/goose/config.yaml",
    summary: "Configures GOOSE_PROVIDER, GOOSE_MODEL, and OPENAI_HOST for Texas Inference.",
    envVars: ["TI_API_KEY", "OPENAI_API_KEY"],
  },
};

export const IDE_TOOL_LIST: readonly IdeToolSpec[] = IDE_TOOL_IDS.map((id) => IDE_TOOL_SPECS[id]);

/** Patterns that look like literal API keys or bearer tokens rather than env references. */
const RAW_SECRET_PATTERNS: readonly RegExp[] = [
  /\bti_(?:live|test|sk)_[A-Za-z0-9_-]{8,}\b/,
  /\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{16,}\b/,
  /Bearer\s+(?!\$\{?TI_API_KEY\}?|%TI_API_KEY%|env:TI_API_KEY)[A-Za-z0-9._-]{16,}/,
];

/** Returns true if text appears to contain an embedded raw secret instead of an env reference. */
export function containsRawSecret(text: string): boolean {
  return RAW_SECRET_PATTERNS.some((re) => re.test(text));
}

/** Throws if text contains an embedded raw secret. */
export function assertNoEmbeddedSecret(text: string, context = "bootstrap output"): void {
  if (containsRawSecret(text)) {
    throw new Error(
      `Refused ${context}: detected an embedded raw secret. Reference $${TI_API_KEY_ENV} from the environment instead.`,
    );
  }
}

/** Validates and normalizes bootstrap options (strict HTTPS or localhost URL, safe model id). */
export function resolveBootstrapOptions(options?: BootstrapOptions): ResolvedBootstrapOptions {
  const baseUrl = (options?.baseUrl ?? TI_DEFAULT_BASE_URL).trim().replace(/\/+$/, "");
  const model = (options?.model ?? TI_DEFAULT_MODEL).trim();

  if (!/^https:\/\/[A-Za-z0-9.-]+(?::\d+)?(?:\/[A-Za-z0-9._~/-]*)?$/.test(baseUrl)) {
    throw new Error(`Invalid baseUrl "${baseUrl}": must be a valid https:// URL.`);
  }
  if (!/^[A-Za-z0-9._:/-]{1,128}$/.test(model)) {
    throw new Error(`Invalid model "${model}": contains unsupported characters.`);
  }
  assertNoEmbeddedSecret(baseUrl, "baseUrl");
  assertNoEmbeddedSecret(model, "model");

  return { baseUrl, model };
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Deep-merges `patch` into `target` without clobbering unrelated keys.
 * Arrays of objects with `id` or `name` are merged by key for strict idempotency.
 */
export function deepMergeJson(
  target: Record<string, unknown>,
  patch: Record<string, unknown>,
): Record<string, unknown> {
  const out: Record<string, unknown> = { ...target };
  for (const [key, patchVal] of Object.entries(patch)) {
    const existingVal = out[key];
    if (isPlainObject(existingVal) && isPlainObject(patchVal)) {
      out[key] = deepMergeJson(existingVal, patchVal);
    } else if (Array.isArray(existingVal) && Array.isArray(patchVal)) {
      const merged = [...existingVal];
      for (const item of patchVal) {
        if (isPlainObject(item) && (typeof item.id === "string" || typeof item.name === "string")) {
          const matchKey = typeof item.id === "string" ? "id" : "name";
          const matchVal = item[matchKey];
          const idx = merged.findIndex((e) => isPlainObject(e) && e[matchKey] === matchVal);
          if (idx >= 0) {
            merged[idx] = deepMergeJson(merged[idx] as Record<string, unknown>, item);
          } else {
            merged.push(item);
          }
        } else if (!merged.some((e) => JSON.stringify(e) === JSON.stringify(item))) {
          merged.push(item);
        }
      }
      out[key] = merged;
    } else {
      out[key] = patchVal;
    }
  }
  return out;
}

/**
 * Safely merges a JSON patch into existing JSON text without clobbering unrelated keys.
 * Throws on malformed existing JSON instead of silently overwriting user data.
 */
export function mergeJsonConfig(
  existingText: string | null,
  patch: Record<string, unknown>,
): string {
  let base: Record<string, unknown> = {};
  if (existingText !== null && existingText.trim().length > 0) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(existingText);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      throw new Error(`Cannot merge malformed JSON config: ${msg}`, { cause: err });
    }
    if (!isPlainObject(parsed)) {
      throw new Error("Cannot merge JSON config: root value must be a JSON object.");
    }
    base = parsed;
  }
  const merged = deepMergeJson(base, patch);
  const output = `${JSON.stringify(merged, null, 2)}\n`;
  assertNoEmbeddedSecret(output, "merged JSON config");
  return output;
}

/** Builds the JSON patch for JSON-backed tools. */
export function buildJsonPatch(
  toolId: IdeToolId,
  options?: BootstrapOptions,
): Record<string, unknown> | null {
  const { baseUrl, model } = resolveBootstrapOptions(options);
  switch (toolId) {
    case "claude-code":
      return {
        env: {
          ANTHROPIC_BASE_URL: baseUrl,
          ANTHROPIC_AUTH_TOKEN: "${TI_API_KEY}",
          ANTHROPIC_MODEL: model,
        },
      };
    case "cursor":
      return {
        "openai.baseUrl": baseUrl,
        "openai.apiKeyEnv": TI_API_KEY_ENV,
        "cursor.customModels": [
          {
            id: model,
            name: `Texas Inference (${model})`,
            baseUrl,
            apiKeyEnv: TI_API_KEY_ENV,
          },
        ],
      };
    case "cline":
      return {
        apiProvider: "openai",
        openAiBaseUrl: baseUrl,
        openAiModelId: model,
        openAiApiKeyEnv: TI_API_KEY_ENV,
      };
    case "opencode":
      return {
        provider: {
          "texas-inference": {
            npm: "@ai-sdk/openai-compatible",
            name: "Texas Inference",
            options: {
              baseURL: baseUrl,
              apiKey: "{env:TI_API_KEY}",
            },
            models: {
              [model]: {
                name: `Texas Inference (${model})`,
              },
            },
          },
        },
        model: `texas-inference/${model}`,
      };
    case "continue":
    case "aider":
    case "goose":
      return null;
  }
}

/** Builds the managed YAML block for YAML-backed tools (env-var references only). */
function buildYamlManagedLines(
  toolId: "continue" | "aider" | "goose",
  opts: ResolvedBootstrapOptions,
  hasExistingModelsSection: boolean,
): string[] {
  const { baseUrl, model } = opts;
  switch (toolId) {
    case "continue": {
      const entry = [
        `  - name: Texas Inference (${model})`,
        `    provider: openai`,
        `    model: ${model}`,
        `    apiBase: ${baseUrl}`,
        `    apiKey: \${{ secrets.${TI_API_KEY_ENV} }}`,
      ];
      if (hasExistingModelsSection) {
        return [`  ${YAML_MARKER_START}`, ...entry, `  ${YAML_MARKER_END}`];
      }
      return [YAML_MARKER_START, "models:", ...entry, YAML_MARKER_END];
    }
    case "aider":
      return [
        YAML_MARKER_START,
        `openai-api-base: ${baseUrl}`,
        `model: openai/${model}`,
        '# Export OPENAI_API_KEY="$TI_API_KEY" in your shell; never store raw keys here.',
        YAML_MARKER_END,
      ];
    case "goose":
      return [
        YAML_MARKER_START,
        "GOOSE_PROVIDER: openai",
        `GOOSE_MODEL: ${model}`,
        `OPENAI_HOST: ${baseUrl}`,
        '# Goose reads OPENAI_API_KEY from the environment (export OPENAI_API_KEY="$TI_API_KEY").',
        YAML_MARKER_END,
      ];
  }
}

/** Strips any prior managed Texas Inference YAML block cleanly. */
function stripYamlManagedBlock(text: string): string {
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  const kept: string[] = [];
  let skipping = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed === YAML_MARKER_START) {
      skipping = true;
      continue;
    }
    if (skipping) {
      if (trimmed === YAML_MARKER_END) {
        skipping = false;
      }
      continue;
    }
    kept.push(line);
  }
  return kept
    .join("\n")
    .replace(/\n{3,}/g, "\n\n")
    .trimEnd();
}

/**
 * Safely merges Texas Inference YAML settings into an existing YAML file without
 * clobbering unrelated keys or comments. Strictly idempotent across repeated runs.
 */
export function mergeYamlConfig(
  existingText: string | null,
  toolId: "continue" | "aider" | "goose",
  options?: BootstrapOptions,
): string {
  const opts = resolveBootstrapOptions(options);
  const cleaned = existingText ? stripYamlManagedBlock(existingText) : "";

  let output: string;
  if (toolId === "continue") {
    const lines = cleaned ? cleaned.split("\n") : [];
    const modelsLineIdx = lines.findIndex((l) => /^models\s*:\s*(?:#.*)?$/.test(l));
    if (modelsLineIdx >= 0) {
      const block = buildYamlManagedLines("continue", opts, true);
      // Insert right after the `models:` header so existing entries remain untouched.
      const before = lines.slice(0, modelsLineIdx + 1);
      const after = lines.slice(modelsLineIdx + 1);
      output = `${[...before, ...block, ...after].join("\n").trimEnd()}\n`;
    } else {
      const block = buildYamlManagedLines("continue", opts, false);
      output = cleaned ? `${cleaned}\n\n${block.join("\n")}\n` : `${block.join("\n")}\n`;
    }
  } else {
    const managedKeys =
      toolId === "aider"
        ? new Set(["openai-api-base", "model"])
        : new Set(["GOOSE_PROVIDER", "GOOSE_MODEL", "OPENAI_HOST"]);
    const preserved = cleaned
      ? cleaned
          .split("\n")
          .filter((line) => {
            const match = /^([A-Za-z0-9_-]+)\s*:/.exec(line);
            return !(match && match[1] && managedKeys.has(match[1]));
          })
          .join("\n")
          .trimEnd()
      : "";
    const block = buildYamlManagedLines(toolId, opts, false);
    output = preserved ? `${preserved}\n\n${block.join("\n")}\n` : `${block.join("\n")}\n`;
  }

  assertNoEmbeddedSecret(output, `merged YAML config (${toolId})`);
  return output;
}

/** Merges Texas Inference settings into an existing config (JSON or YAML) for any of the 7 tools. */
export function mergeToolConfig(
  toolId: IdeToolId,
  existingText: string | null,
  options?: BootstrapOptions,
): string {
  const spec = IDE_TOOL_SPECS[toolId];
  if (spec.format === "json") {
    const patch = buildJsonPatch(toolId, options);
    if (!patch) {
      throw new Error(`Missing JSON patch for tool "${toolId}".`);
    }
    return mergeJsonConfig(existingText, patch);
  }
  return mergeYamlConfig(existingText, toolId as "continue" | "aider" | "goose", options);
}

/** Generates a config preview and structured patch for one tool. */
export function generateToolConfig(
  toolId: IdeToolId,
  options?: BootstrapOptions,
): GeneratedToolConfig {
  const tool = IDE_TOOL_SPECS[toolId];
  const jsonPatch = buildJsonPatch(toolId, options);
  const preview = mergeToolConfig(toolId, null, options);
  return { tool, preview, jsonPatch };
}

/** Single-quotes a string safely for POSIX/bash shell scripts. */
function shSingleQuote(value: string): string {
  return `'${value.replace(/'/g, `'\\''`)}'`;
}

/**
 * Generates an idempotent, safe bash bootstrap script for one or more of the 7 tools.
 *
 * Properties:
 * - Rejects raw secrets passed via CLI arguments (prevents shell-history & `ps` leaks).
 * - Requires `TI_API_KEY` from the environment only.
 * - Creates a timestamped `.bak.<UTC>` backup before editing any existing config file.
 * - Uses atomic write (`mktemp` + `mv`) after safe JSON/YAML merge without clobbering
 *   unrelated settings.
 */
export function generateBootstrapScript(
  tools: readonly IdeToolId[],
  options?: BootstrapOptions,
): string {
  const selected = Array.from(new Set(tools));
  if (selected.length === 0) {
    throw new Error("Select at least one IDE or CLI tool to bootstrap.");
  }
  const opts = resolveBootstrapOptions(options);

  const lines: string[] = [
    "#!/usr/bin/env bash",
    "# Texas Inference 7-Tool IDE & Agent CLI Bootstrap",
    "# Safe, idempotent config merger. Reads TI_API_KEY from environment only.",
    "set -euo pipefail",
    "",
    'if [ "$#" -gt 0 ]; then',
    '  echo "Error: do not pass API keys or arguments on the command line (avoids shell history leaks)." >&2',
    '  echo "Export TI_API_KEY in your environment first, then re-run this script with no arguments." >&2',
    "  exit 2",
    "fi",
    "",
    'if [ -z "${TI_API_KEY:-}" ]; then',
    '  echo "Error: TI_API_KEY is not set in the environment." >&2',
    '  echo "Run: read -rs TI_API_KEY && export TI_API_KEY" >&2',
    "  exit 1",
    "fi",
    "",
    'BACKUP_STAMP="$(date -u +%Y%m%dT%H%M%SZ)"',
    `TI_BASE_URL=${shSingleQuote(opts.baseUrl)}`,
    `TI_MODEL=${shSingleQuote(opts.model)}`,
    "",
    "backup_file() {",
    '  local target="$1"',
    '  if [ -f "$target" ]; then',
    '    local bak="${target}.bak.${BACKUP_STAMP}"',
    '    cp -p "$target" "$bak"',
    '    echo "Backup created: $bak"',
    "  fi",
    "}",
    "",
    "merge_json_file() {",
    '  local target="$1"',
    '  local patch_json="$2"',
    '  mkdir -p "$(dirname "$target")"',
    '  backup_file "$target"',
    "  local tmp",
    '  tmp="$(mktemp "${target}.tmp.XXXXXX")"',
    "  if command -v python3 >/dev/null 2>&1; then",
    '    python3 - "$target" "$patch_json" "$tmp" <<\'PYEOF\'',
    "import json, os, sys",
    "target, patch_raw, tmp_path = sys.argv[1], sys.argv[2], sys.argv[3]",
    "patch = json.loads(patch_raw)",
    "base = {}",
    "if os.path.exists(target) and os.path.getsize(target) > 0:",
    "    with open(target, 'r', encoding='utf-8') as f:",
    "        base = json.load(f)",
    "    if not isinstance(base, dict):",
    "        raise SystemExit(f'Refusing to overwrite non-object JSON in {target}')",
    "def deep_merge(dst, src):",
    "    out = dict(dst)",
    "    for k, v in src.items():",
    "        if isinstance(out.get(k), dict) and isinstance(v, dict):",
    "            out[k] = deep_merge(out[k], v)",
    "        elif isinstance(out.get(k), list) and isinstance(v, list):",
    "            merged = list(out[k])",
    "            for item in v:",
    "                if isinstance(item, dict) and ('id' in item or 'name' in item):",
    "                    mk = 'id' if 'id' in item else 'name'",
    "                    idx = next((i for i, e in enumerate(merged) if isinstance(e, dict) and e.get(mk) == item[mk]), -1)",
    "                    if idx >= 0:",
    "                        merged[idx] = deep_merge(merged[idx], item)",
    "                    else:",
    "                        merged.append(item)",
    "                elif item not in merged:",
    "                    merged.append(item)",
    "            out[k] = merged",
    "        else:",
    "            out[k] = v",
    "    return out",
    "merged = deep_merge(base, patch)",
    "with open(tmp_path, 'w', encoding='utf-8') as f:",
    "    json.dump(merged, f, indent=2)",
    "    f.write('\\n')",
    "PYEOF",
    "  elif command -v node >/dev/null 2>&1; then",
    '    node - "$target" "$patch_json" "$tmp" <<\'JSEOF\'',
    "const fs = require('fs');",
    "const [target, patchRaw, tmpPath] = process.argv.slice(2);",
    "const patch = JSON.parse(patchRaw);",
    "let base = {};",
    "if (fs.existsSync(target)) {",
    "  const raw = fs.readFileSync(target, 'utf8').trim();",
    "  if (raw) {",
    "    base = JSON.parse(raw);",
    "    if (!base || typeof base !== 'object' || Array.isArray(base)) {",
    "      throw new Error(`Refusing to overwrite non-object JSON in ${target}`);",
    "    }",
    "  }",
    "}",
    "function isObj(x) { return Boolean(x) && typeof x === 'object' && !Array.isArray(x); }",
    "function deepMerge(dst, src) {",
    "  const out = { ...dst };",
    "  for (const [k, v] of Object.entries(src)) {",
    "    if (isObj(out[k]) && isObj(v)) out[k] = deepMerge(out[k], v);",
    "    else if (Array.isArray(out[k]) && Array.isArray(v)) {",
    "      const merged = [...out[k]];",
    "      for (const item of v) {",
    "        if (isObj(item) && (typeof item.id === 'string' || typeof item.name === 'string')) {",
    "          const mk = typeof item.id === 'string' ? 'id' : 'name';",
    "          const idx = merged.findIndex((e) => isObj(e) && e[mk] === item[mk]);",
    "          if (idx >= 0) merged[idx] = deepMerge(merged[idx], item);",
    "          else merged.push(item);",
    "        } else if (!merged.some((e) => JSON.stringify(e) === JSON.stringify(item))) {",
    "          merged.push(item);",
    "        }",
    "      }",
    "      out[k] = merged;",
    "    } else out[k] = v;",
    "  }",
    "  return out;",
    "}",
    "fs.writeFileSync(tmpPath, JSON.stringify(deepMerge(base, patch), null, 2) + '\\n', 'utf8');",
    "JSEOF",
    "  else",
    '    rm -f "$tmp"',
    '    echo "Error: python3 or node is required to safely merge JSON configs." >&2',
    "    exit 1",
    "  fi",
    '  mv "$tmp" "$target"',
    '  echo "Configured: $target"',
    "}",
    "",
    "merge_yaml_file() {",
    '  local target="$1"',
    '  local tool_id="$2"',
    '  local standalone_block="$3"',
    '  local inline_block="${4:-$3}"',
    '  mkdir -p "$(dirname "$target")"',
    '  backup_file "$target"',
    "  local tmp",
    '  tmp="$(mktemp "${target}.tmp.XXXXXX")"',
    '  if [ -f "$target" ]; then',
    `    awk -v start=${shSingleQuote(YAML_MARKER_START)} -v end=${shSingleQuote(YAML_MARKER_END)} '`,
    '      { trimmed = $0; gsub(/^[ \t]+|[ \t]+$/, "", trimmed) }',
    "      trimmed == start { skip = 1; next }",
    "      skip && trimmed == end { skip = 0; next }",
    "      !skip {",
    '        if ($0 ~ /^[ \t]*$/) { blanks = blanks $0 "\\n" }',
    '        else { if (seen) printf "%s", blanks; blanks = ""; print; seen = 1 }',
    "      }",
    '    \' "$target" > "$tmp"',
    "  else",
    '    : > "$tmp"',
    "  fi",
    '  if [ "$tool_id" = "continue" ] && grep -qE \'^models[[:space:]]*:[[:space:]]*(#.*)?$\' "$tmp"; then',
    "    local tmp2",
    '    tmp2="$(mktemp "${target}.tmp2.XXXXXX")"',
    '    TI_YAML_BLOCK="$inline_block" awk \'',
    '      !inserted && /^models[[:space:]]*:[[:space:]]*(#.*)?$/ { print; print ENVIRON["TI_YAML_BLOCK"]; inserted = 1; next }',
    "      { print }",
    '    \' "$tmp" > "$tmp2"',
    '    mv "$tmp2" "$tmp"',
    "  else",
    '    if [ "$tool_id" = "aider" ] && [ -s "$tmp" ]; then',
    "      local tmp2",
    '      tmp2="$(mktemp "${target}.tmp2.XXXXXX")"',
    '      awk \'!/^(openai-api-base|model)[[:space:]]*:/ { print }\' "$tmp" > "$tmp2"',
    '      mv "$tmp2" "$tmp"',
    '    elif [ "$tool_id" = "goose" ] && [ -s "$tmp" ]; then',
    "      local tmp2",
    '      tmp2="$(mktemp "${target}.tmp2.XXXXXX")"',
    '      awk \'!/^(GOOSE_PROVIDER|GOOSE_MODEL|OPENAI_HOST)[[:space:]]*:/ { print }\' "$tmp" > "$tmp2"',
    '      mv "$tmp2" "$tmp"',
    "    fi",
    '    if [ -s "$tmp" ]; then',
    '      printf "\\n%s\\n" "$standalone_block" >> "$tmp"',
    "    else",
    '      printf "%s\\n" "$standalone_block" > "$tmp"',
    "    fi",
    "  fi",
    '  mv "$tmp" "$target"',
    '  echo "Configured: $target"',
    "}",
    "",
  ];

  for (const toolId of selected) {
    const spec = IDE_TOOL_SPECS[toolId];
    const targetPath = spec.configPath.replace(/^~\//, "$HOME/");
    lines.push(`# --- ${spec.name} (${spec.id}) ---`);
    if (spec.format === "json") {
      const patch = buildJsonPatch(toolId, opts);
      const compactPatch = JSON.stringify(patch);
      lines.push(`merge_json_file "${targetPath}" ${shSingleQuote(compactPatch)}`);
    } else {
      const yamlTool = toolId as "continue" | "aider" | "goose";
      if (yamlTool === "continue") {
        const inlineBlock = buildYamlManagedLines("continue", opts, true).join("\n");
        const standaloneBlock = buildYamlManagedLines("continue", opts, false).join("\n");
        lines.push(
          `merge_yaml_file "${targetPath}" "continue" ${shSingleQuote(standaloneBlock)} ${shSingleQuote(inlineBlock)}`,
        );
      } else {
        const block = buildYamlManagedLines(yamlTool, opts, false).join("\n");
        lines.push(`merge_yaml_file "${targetPath}" "${yamlTool}" ${shSingleQuote(block)}`);
      }
    }
    lines.push("");
  }

  lines.push('echo "Texas Inference bootstrap complete (TI_API_KEY read from environment only)."');
  lines.push('echo "Using base URL: ${TI_BASE_URL} | default model: ${TI_MODEL}"');

  const script = `${lines.join("\n")}\n`;
  assertNoEmbeddedSecret(script, "bootstrap script");
  return script;
}
