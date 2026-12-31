#!/usr/bin/env node
/**
 * Desktop Autonomous QA & Soak Suite for Texas Inference Desktop.
 *
 * Pure Node.js built-ins; Playwright is dynamically imported only when
 * --mode playwright is requested (via PLAYWRIGHT env var or local install).
 *
 * Usage:
 *   node scripts/qa-desktop.mjs --mode smoke --dist-dir ui/dist --tauri-conf src-tauri/tauri.conf.json --out-dir /tmp/qa-desktop
 *   node scripts/qa-desktop.mjs --mode http --base-url http://127.0.0.1:4173 --dist-dir ui/dist --tauri-conf src-tauri/tauri.conf.json --out-dir /tmp/qa-desktop
 *   PLAYWRIGHT=/path/to/playwright/index.mjs node scripts/qa-desktop.mjs --mode playwright --base-url http://127.0.0.1:4173 --out-dir /tmp/qa-desktop
 */

import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, extname, join, relative, resolve } from "node:path";
import { performance } from "node:perf_hooks";
import { pathToFileURL } from "node:url";

export const DESKTOP_VIEWPORTS = Object.freeze([
  Object.freeze({ id: "desktop-wide", width: 1440, height: 900 }),
  Object.freeze({ id: "desktop-compact", width: 1024, height: 700 }),
]);

export const LOCATOR_STRATEGIES = Object.freeze(["role", "label", "text", "css"]);

export const DESKTOP_PANELS = Object.freeze([
  Object.freeze({
    id: "executive-desk",
    name: "Executive Desk",
    requiredOnMain: true,
    fixturePath: "/executive-desk",
    bundleMarkers: [/Executive Desk/, /Needs you/],
    steps: Object.freeze([
      Object.freeze({
        id: "open-executive-desk",
        action: "click",
        optionalNav: true,
        locator: Object.freeze({
          id: "nav-executive-desk",
          role: Object.freeze({ role: "button", name: /executive desk/i }),
          label: /executive desk/i,
          text: /executive desk/i,
          css: '[data-panel="executive-desk"], button[aria-current="page"]',
        }),
      }),
      Object.freeze({
        id: "verify-executive-desk-needs-you",
        action: "assertVisible",
        locator: Object.freeze({
          id: "executive-desk-needs-you",
          role: Object.freeze({ role: "region", name: /needs you|executive desk/i }),
          label: /needs you|executive desk/i,
          text: /needs you|waiting on you|executive desk/i,
          css: '[data-testid="needs-count"], section[aria-label="Needs you"], [data-panel="executive-desk"]',
        }),
      }),
    ]),
  }),
  Object.freeze({
    id: "agent-timeline-graph",
    name: "Agent Timeline Graph",
    requiredOnMain: true,
    fixturePath: "/agent-graph",
    bundleMarkers: [/data-node-kind/, /GraphView|Workflow graph|Agent Timeline/i],
    steps: Object.freeze([
      Object.freeze({
        id: "switch-code-mode",
        action: "click",
        optionalNav: true,
        locator: Object.freeze({
          id: "mode-switch-code",
          role: Object.freeze({ role: "radio", name: /code/i }),
          label: /code/i,
          text: /code|agent timeline/i,
          css: '[role="radiogroup"][aria-label="Interface"] button, [data-panel="agent-timeline-graph"]',
        }),
      }),
      Object.freeze({
        id: "verify-agent-timeline-graph",
        action: "assertVisible",
        locator: Object.freeze({
          id: "agent-timeline-graph-region",
          role: Object.freeze({ role: "region", name: /agent timeline|workflow graph/i }),
          label: /agent timeline|workflow graph/i,
          text: /agent timeline|workflow graph/i,
          css: '[data-node-kind="agent"], [data-panel="agent-timeline-graph"], .react-flow',
        }),
      }),
    ]),
  }),
  Object.freeze({
    id: "coding-plan-burn-rate",
    name: "Coding-Plan Burn-Rate Meter",
    requiredOnMain: false,
    fixturePath: "/coding-plan",
    bundleMarkers: [/CodingPlanPanel|Coding plan/i, /burn[- ]rate|utilization/i],
    steps: Object.freeze([
      Object.freeze({
        id: "open-settings-coding-plan",
        action: "click",
        optionalNav: true,
        locator: Object.freeze({
          id: "nav-coding-plan",
          role: Object.freeze({ role: "button", name: /coding plan/i }),
          label: /coding plan/i,
          text: /coding plan/i,
          css: '[data-section="plan"], [data-panel="coding-plan-burn-rate"]',
        }),
      }),
      Object.freeze({
        id: "verify-burn-rate-meter",
        action: "assertVisible",
        locator: Object.freeze({
          id: "coding-plan-meter",
          role: Object.freeze({ role: "region", name: /coding plan|burn[- ]rate/i }),
          label: /coding plan|burn[- ]rate/i,
          text: /burn[- ]rate|coding plan|utilization/i,
          css: '[data-testid="burn-rate-meter"], [data-panel="coding-plan-burn-rate"]',
        }),
      }),
    ]),
  }),
  Object.freeze({
    id: "ide-bootstrap-7-tool",
    name: "7-Tool IDE Bootstrap",
    requiredOnMain: false,
    fixturePath: "/ide-bootstrap",
    bundleMarkers: [/IdeBootstrapPanel|IDE & CLI/i, /bootstrap/i],
    steps: Object.freeze([
      Object.freeze({
        id: "open-settings-ide-bootstrap",
        action: "click",
        optionalNav: true,
        locator: Object.freeze({
          id: "nav-ide-bootstrap",
          role: Object.freeze({ role: "button", name: /ide\s*&\s*cli|ide bootstrap/i }),
          label: /ide\s*&\s*cli|ide bootstrap/i,
          text: /ide\s*&\s*cli|ide bootstrap/i,
          css: '[data-section="ide"], [data-panel="ide-bootstrap-7-tool"]',
        }),
      }),
      Object.freeze({
        id: "verify-ide-bootstrap-panel",
        action: "assertVisible",
        locator: Object.freeze({
          id: "ide-bootstrap-region",
          role: Object.freeze({ role: "region", name: /ide\s*&\s*cli|ide bootstrap|7-tool/i }),
          label: /ide\s*&\s*cli|ide bootstrap|7-tool/i,
          text: /ide bootstrap|7-tool|ide\s*&\s*cli/i,
          css: '[data-testid="ide-bootstrap-panel"], [data-panel="ide-bootstrap-7-tool"]',
        }),
      }),
    ]),
  }),
  Object.freeze({
    id: "marketing-coordinator",
    name: "Cross-Project Marketing Coordinator",
    requiredOnMain: false,
    fixturePath: "/marketing-coordinator",
    bundleMarkers: [/MarketingCoordinatorPanel|Marketing team/i, /campaign|marketing coordinator/i],
    steps: Object.freeze([
      Object.freeze({
        id: "open-settings-marketing",
        action: "click",
        optionalNav: true,
        locator: Object.freeze({
          id: "nav-marketing-coordinator",
          role: Object.freeze({ role: "button", name: /marketing team|marketing coordinator/i }),
          label: /marketing team|marketing coordinator/i,
          text: /marketing team|marketing coordinator/i,
          css: '[data-section="marketing"], [data-panel="marketing-coordinator"]',
        }),
      }),
      Object.freeze({
        id: "verify-marketing-coordinator-panel",
        action: "assertVisible",
        locator: Object.freeze({
          id: "marketing-coordinator-region",
          role: Object.freeze({
            role: "region",
            name: /marketing team|marketing coordinator|cross-project marketing/i,
          }),
          label: /marketing team|marketing coordinator|cross-project marketing/i,
          text: /marketing coordinator|marketing team|cross-project marketing/i,
          css: '[data-testid="marketing-coordinator-panel"], [data-panel="marketing-coordinator"]',
        }),
      }),
    ]),
  }),
]);

const STACK_TRACE_PATTERNS = [
  { id: "js-stack-frame", re: /\bat\s+[A-Za-z0-9_$.<>]+\s+\([^)\n]+:\d+:\d+\)/ },
  { id: "js-uncaught-error", re: /\b(?:Uncaught\s+)?(?:TypeError|ReferenceError|SyntaxError):/ },
  { id: "unhandled-rejection", re: /\bUnhandledPromiseRejection\b/ },
  { id: "rust-panic", re: /\bthread '[^']+' panicked at\b/ },
  { id: "rust-backtrace", re: /\b(?:RUST_BACKTRACE|stack backtrace:)\b/ },
];

const CREDENTIAL_PATTERNS = [
  { id: "stripe-live-key", re: /\bsk_live_[0-9A-Za-z]{16,}\b/g },
  { id: "stripe-test-key", re: /\bsk_test_[0-9A-Za-z]{16,}\b/g },
  { id: "github-pat", re: /\bghp_[0-9A-Za-z]{20,}\b/g },
  { id: "github-oauth", re: /\bgho_[0-9A-Za-z]{20,}\b/g },
  { id: "github-fine-grained-pat", re: /\bgithub_pat_[0-9A-Za-z_]{20,}\b/g },
  { id: "aws-access-key", re: /\bAKIA[0-9A-Z]{16}\b/g },
  { id: "pem-private-key", re: /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/g },
  { id: "slack-token", re: /\bxox[baprs]-[0-9A-Za-z-]{10,}\b/g },
];

const OVERBROAD_CAPABILITIES = [
  /^shell:allow-execute$/i,
  /^fs:allow-all$/i,
  /^http:allow-all$/i,
  /:allow-all$/i,
  /^\*$/,
];

function parseArgs(argv) {
  const args = {
    mode: null,
    baseUrl: null,
    distDir: "ui/dist",
    tauriConf: "src-tauri/tauri.conf.json",
    capabilitiesDir: null,
    outDir: ".qa-desktop-report",
    requireAllPanels: false,
    skipDistCheck: false,
    skipTauriCheck: false,
    help: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--help" || token === "-h") {
      args.help = true;
    } else if (token === "--mode") {
      args.mode = argv[++i];
    } else if (token === "--base-url") {
      args.baseUrl = argv[++i];
    } else if (token === "--dist-dir") {
      args.distDir = argv[++i];
    } else if (token === "--tauri-conf") {
      args.tauriConf = argv[++i];
    } else if (token === "--capabilities-dir") {
      args.capabilitiesDir = argv[++i];
    } else if (token === "--out-dir") {
      args.outDir = argv[++i];
    } else if (token === "--require-all-panels") {
      args.requireAllPanels = true;
    } else if (token === "--skip-dist-check") {
      args.skipDistCheck = true;
    } else if (token === "--skip-tauri-check") {
      args.skipTauriCheck = true;
    } else {
      throw new Error(`Unknown argument: ${token}`);
    }
  }

  if (!args.mode) {
    args.mode = args.baseUrl ? "http" : "smoke";
  }
  if (!["smoke", "http", "playwright"].includes(args.mode)) {
    throw new Error(`Invalid --mode "${args.mode}". Expected smoke, http, or playwright.`);
  }
  return args;
}

function redactSecret(raw) {
  if (raw.length <= 10) return "[REDACTED]";
  return `${raw.slice(0, 6)}...${raw.slice(-2)}`;
}

function walkFiles(dir) {
  const results = [];
  if (!existsSync(dir)) return results;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkFiles(full));
    } else if (entry.isFile()) {
      results.push(full);
    }
  }
  return results;
}

function stripScriptsAndStyles(html) {
  return html
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, " ")
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, " ");
}

function stripTags(html) {
  return html
    .replace(/<[^>]+>/g, " ")
    .replace(/&nbsp;/gi, " ")
    .replace(/&amp;/gi, "&")
    .replace(/&lt;/gi, "<")
    .replace(/&gt;/gi, ">")
    .replace(/\s+/g, " ")
    .trim();
}

function parseAttributes(attrText) {
  const attrs = {};
  const re = /([a-zA-Z0-9_:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
  let m;
  while ((m = re.exec(attrText)) !== null) {
    const key = m[1].toLowerCase();
    attrs[key] = m[2] ?? m[3] ?? m[4] ?? "";
  }
  return attrs;
}

const VOID_TAGS = new Set([
  "area",
  "base",
  "br",
  "col",
  "embed",
  "hr",
  "img",
  "input",
  "link",
  "meta",
  "param",
  "source",
  "track",
  "wbr",
]);

/**
 * Stack-based HTML element extractor for pure-Node offline DOM checks.
 * Captures tag name, attributes, and inner text for all elements including nested ones.
 */
export function extractHtmlElements(html) {
  const clean = stripScriptsAndStyles(html).replace(/<!--[\s\S]*?-->/g, "");
  const elements = [];
  const stack = [];
  const tokenRe = /<(\/?)([a-zA-Z][a-zA-Z0-9-]*)([^>]*?)(\/?)>/g;
  let m;

  while ((m = tokenRe.exec(clean)) !== null) {
    const isClose = m[1] === "/";
    const tag = m[2].toLowerCase();
    const attrText = m[3] || "";
    const selfClosing = m[4] === "/" || VOID_TAGS.has(tag);

    if (isClose) {
      for (let i = stack.length - 1; i >= 0; i -= 1) {
        if (stack[i].tag === tag) {
          const open = stack.splice(i, 1)[0];
          const inner = clean.slice(open.contentStart, m.index);
          elements.push({
            tag: open.tag,
            attrs: open.attrs,
            text: stripTags(inner),
          });
          break;
        }
      }
    } else {
      const attrs = parseAttributes(attrText);
      if (selfClosing) {
        elements.push({ tag, attrs, text: "" });
      } else {
        stack.push({
          tag,
          attrs,
          contentStart: m.index + m[0].length,
        });
      }
    }
  }

  return elements;
}

function implicitRoleOf(el) {
  if (el.attrs.role) return el.attrs.role.toLowerCase();
  if (el.tag === "button") return "button";
  if (el.tag === "a" && el.attrs.href) return "link";
  if (el.tag === "nav") return "navigation";
  if (el.tag === "section" && (el.attrs["aria-label"] || el.attrs["aria-labelledby"])) {
    return "region";
  }
  if (el.tag === "main") return "main";
  if (/^h[1-6]$/.test(el.tag)) return "heading";
  if (el.tag === "dialog") return "dialog";
  if (el.tag === "ul" || el.tag === "ol") return "list";
  return "";
}

function accessibleNameOf(el) {
  return (el.attrs["aria-label"] || el.attrs.title || el.attrs.alt || el.text || "").trim();
}

function matchesSimpleCss(el, selectorList) {
  const selectors = selectorList
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  for (const sel of selectors) {
    const attrMatches = [...sel.matchAll(/\[([a-zA-Z0-9_:-]+)(?:=["']?([^"'\]]+)["']?)?\]/g)];
    const classMatches = [...sel.matchAll(/\.([a-zA-Z0-9_-]+)/g)];
    const tagMatch = sel.match(/^([a-zA-Z0-9-]+)/);

    if (tagMatch && el.tag !== tagMatch[1].toLowerCase()) continue;

    let ok = true;
    for (const [, name, val] of attrMatches) {
      const actual = el.attrs[name.toLowerCase()];
      if (actual === undefined) {
        ok = false;
        break;
      }
      if (val !== undefined && actual !== val) {
        ok = false;
        break;
      }
    }
    if (!ok) continue;

    const classes = (el.attrs.class || "").split(/\s+/).filter(Boolean);
    for (const [, cls] of classMatches) {
      if (!classes.includes(cls)) {
        ok = false;
        break;
      }
    }
    if (ok && (tagMatch || attrMatches.length > 0 || classMatches.length > 0)) {
      return true;
    }
  }
  return false;
}

/**
 * Multi-strategy semantic locator resolver for parsed HTML DOM (HTTP/offline mode).
 * Order: role -> label -> text -> css.
 */
export function resolveLocatorInDom(elements, locator) {
  const availableStrategies = LOCATOR_STRATEGIES.filter((s) => locator[s] !== undefined);
  const primaryStrategy = availableStrategies[0] ?? "role";

  for (const strategy of availableStrategies) {
    if (strategy === "role") {
      const spec = locator.role;
      const found = elements.find((el) => {
        if (implicitRoleOf(el) !== spec.role.toLowerCase()) return false;
        if (spec.name) return spec.name.test(accessibleNameOf(el));
        return true;
      });
      if (found) {
        return {
          found: true,
          strategy,
          primaryStrategy,
          healed: strategy !== primaryStrategy,
          detail: `${found.tag}[role=${implicitRoleOf(found)}]`,
        };
      }
    } else if (strategy === "label") {
      const re = locator.label;
      const found = elements.find(
        (el) => re.test(el.attrs["aria-label"] || "") || (el.tag === "label" && re.test(el.text)),
      );
      if (found) {
        return {
          found: true,
          strategy,
          primaryStrategy,
          healed: strategy !== primaryStrategy,
          detail: `${found.tag}[aria-label="${found.attrs["aria-label"] || found.text}"]`,
        };
      }
    } else if (strategy === "text") {
      const re = locator.text;
      const found = elements.find((el) => re.test(el.text));
      if (found) {
        return {
          found: true,
          strategy,
          primaryStrategy,
          healed: strategy !== primaryStrategy,
          detail: `${found.tag}("${found.text.slice(0, 48)}")`,
        };
      }
    } else if (strategy === "css") {
      const found = elements.find((el) => matchesSimpleCss(el, locator.css));
      if (found) {
        return {
          found: true,
          strategy,
          primaryStrategy,
          healed: strategy !== primaryStrategy,
          detail: locator.css,
        };
      }
    }
  }

  return {
    found: false,
    strategy: null,
    primaryStrategy,
    healed: false,
    detail: null,
  };
}

/**
 * Multi-strategy semantic locator resolver for Playwright Page instances.
 * Order: role -> label -> text -> css.
 */
async function resolveLocatorInPlaywright(page, locator, timeoutMs = 1500) {
  const availableStrategies = LOCATOR_STRATEGIES.filter((s) => locator[s] !== undefined);
  const primaryStrategy = availableStrategies[0] ?? "role";

  for (const strategy of availableStrategies) {
    let handle = null;
    try {
      if (strategy === "role") {
        handle = page.getByRole(locator.role.role, { name: locator.role.name }).first();
      } else if (strategy === "label") {
        handle = page.getByLabel(locator.label).first();
      } else if (strategy === "text") {
        handle = page.getByText(locator.text).first();
      } else if (strategy === "css") {
        handle = page.locator(locator.css).first();
      }
      if (handle) {
        await handle.waitFor({ state: "visible", timeout: timeoutMs });
        return {
          found: true,
          handle,
          strategy,
          primaryStrategy,
          healed: strategy !== primaryStrategy,
          detail: strategy === "css" ? locator.css : `${strategy}:${locator.id}`,
        };
      }
    } catch {
      // Try next strategy in fallback chain
    }
  }

  return {
    found: false,
    handle: null,
    strategy: null,
    primaryStrategy,
    healed: false,
    detail: null,
  };
}

export function auditDistSecurity(distDir, findings) {
  const absDist = resolve(distDir);
  const result = {
    distDir: absDist,
    exists: existsSync(absDist),
    filesScanned: 0,
    sourceMapsFound: [],
    credentialsFound: [],
    bundleTextCombined: "",
  };

  if (!result.exists) {
    findings.push({
      severity: "high",
      code: "dist-dir-missing",
      target: absDist,
      message: `Frontend dist directory does not exist: ${absDist}`,
    });
    return result;
  }

  const files = walkFiles(absDist);
  result.filesScanned = files.length;
  if (files.length === 0) {
    findings.push({
      severity: "high",
      code: "dist-dir-empty",
      target: absDist,
      message: `Frontend dist directory is empty: ${absDist}`,
    });
    return result;
  }

  const jsChunks = [];
  for (const file of files) {
    const rel = relative(absDist, file);
    if (file.endsWith(".js.map") || file.endsWith(".css.map")) {
      result.sourceMapsFound.push(rel);
      findings.push({
        severity: "critical",
        code: "exposed-source-map",
        target: rel,
        message: `Production bundle exposes source map: ${rel}`,
      });
      continue;
    }

    const ext = extname(file).toLowerCase();
    if (![".js", ".mjs", ".css", ".html", ".json", ".svg"].includes(ext)) continue;

    const text = readFileSync(file, "utf8");
    if (ext === ".js" || ext === ".mjs") {
      jsChunks.push(text);
    }

    if (
      (ext === ".js" || ext === ".mjs" || ext === ".css") &&
      /sourceMappingURL\s*=\s*[^\s*]+\.map/i.test(text)
    ) {
      findings.push({
        severity: "high",
        code: "sourcemap-url-reference",
        target: rel,
        message: `Production asset references an external source map: ${rel}`,
      });
    }

    for (const pat of CREDENTIAL_PATTERNS) {
      pat.re.lastIndex = 0;
      const match = pat.re.exec(text);
      if (match) {
        const redacted = redactSecret(match[0]);
        result.credentialsFound.push({ file: rel, pattern: pat.id, preview: redacted });
        findings.push({
          severity: "critical",
          code: "leaked-credential",
          target: rel,
          message: `Potential credential (${pat.id}) found in production bundle ${rel}: ${redacted}`,
        });
      }
    }
  }

  result.bundleTextCombined = jsChunks.join("\n");
  return result;
}

function parseCspDirectives(csp) {
  if (typeof csp === "string") {
    const map = {};
    for (const part of csp.split(";")) {
      const trimmed = part.trim();
      if (!trimmed) continue;
      const [dir, ...rest] = trimmed.split(/\s+/);
      map[dir.toLowerCase()] = rest.join(" ");
    }
    return map;
  }
  if (csp && typeof csp === "object") {
    const map = {};
    for (const [k, v] of Object.entries(csp)) {
      map[k.toLowerCase()] = Array.isArray(v) ? v.join(" ") : String(v);
    }
    return map;
  }
  return null;
}

export function auditTauriSecurity(tauriConfPath, capabilitiesDirArg, findings) {
  const absConf = resolve(tauriConfPath);
  const result = {
    tauriConfPath: absConf,
    exists: existsSync(absConf),
    cspPresent: false,
    withGlobalTauri: false,
    capabilitiesChecked: 0,
  };

  if (!result.exists) {
    findings.push({
      severity: "high",
      code: "tauri-conf-missing",
      target: absConf,
      message: `tauri.conf.json not found at ${absConf}`,
    });
    return result;
  }

  let conf;
  try {
    conf = JSON.parse(readFileSync(absConf, "utf8"));
  } catch (err) {
    findings.push({
      severity: "critical",
      code: "tauri-conf-invalid-json",
      target: absConf,
      message: `Failed to parse tauri.conf.json: ${err.message}`,
    });
    return result;
  }

  const app = conf.app ?? {};
  const security = app.security ?? {};
  result.withGlobalTauri = Boolean(app.withGlobalTauri);

  if (result.withGlobalTauri) {
    findings.push({
      severity: "high",
      code: "tauri-global-ipc-exposed",
      target: absConf,
      message: "app.withGlobalTauri is true; disable global Tauri IPC injection.",
    });
  }

  const csp = security.csp;
  const directives = parseCspDirectives(csp);
  if (!directives || Object.keys(directives).length === 0) {
    findings.push({
      severity: "critical",
      code: "tauri-csp-disabled",
      target: absConf,
      message: "app.security.csp is missing or null in tauri.conf.json.",
    });
  } else {
    result.cspPresent = true;
    const defaultSrc = directives["default-src"] ?? "";
    const scriptSrc = directives["script-src"] ?? "";
    const connectSrc = directives["connect-src"] ?? "";
    const frameSrc = directives["frame-src"] ?? "";

    if (!defaultSrc || /(?:^|\s)\*(?:\s|$)/.test(defaultSrc) || /'unsafe-eval'/i.test(defaultSrc)) {
      findings.push({
        severity: "high",
        code: "tauri-csp-unsafe-default-src",
        target: absConf,
        message: `Unsafe or missing default-src in Tauri CSP: "${defaultSrc}"`,
      });
    }

    if (
      scriptSrc &&
      (/(?:^|\s)\*(?:\s|$)/.test(scriptSrc) ||
        /'unsafe-eval'/i.test(scriptSrc) ||
        /'unsafe-inline'/i.test(scriptSrc))
    ) {
      findings.push({
        severity: "critical",
        code: "tauri-csp-unsafe-script-src",
        target: absConf,
        message: `Unsafe script-src in Tauri CSP: "${scriptSrc}"`,
      });
    }

    if (connectSrc && /(?:^|\s)\*(?:\s|$)/.test(connectSrc)) {
      findings.push({
        severity: "high",
        code: "tauri-csp-wildcard-connect-src",
        target: absConf,
        message: `Wildcard connect-src in Tauri CSP: "${connectSrc}"`,
      });
    }

    if (frameSrc && /(?:^|\s)\*(?:\s|$)/.test(frameSrc)) {
      findings.push({
        severity: "high",
        code: "tauri-csp-unsafe-frame-src",
        target: absConf,
        message: `Wildcard frame-src in Tauri CSP: "${frameSrc}"`,
      });
    }
  }

  const disabledMod = security.dangerousDisableAssetCspModification;
  if (disabledMod === true) {
    findings.push({
      severity: "high",
      code: "tauri-csp-modification-disabled",
      target: absConf,
      message: "dangerousDisableAssetCspModification is true; restrict to safe directives only.",
    });
  } else if (
    Array.isArray(disabledMod) &&
    disabledMod.some((d) => ["script-src", "default-src"].includes(String(d).toLowerCase()))
  ) {
    findings.push({
      severity: "high",
      code: "tauri-csp-modification-disabled",
      target: absConf,
      message: `dangerousDisableAssetCspModification disables critical CSP directive: ${disabledMod.join(", ")}`,
    });
  }

  const capDir = capabilitiesDirArg
    ? resolve(capabilitiesDirArg)
    : join(dirname(absConf), "capabilities");
  if (existsSync(capDir)) {
    const capFiles = walkFiles(capDir).filter((f) => f.endsWith(".json"));
    result.capabilitiesChecked = capFiles.length;
    for (const file of capFiles) {
      try {
        const cap = JSON.parse(readFileSync(file, "utf8"));
        const rel = relative(dirname(absConf), file);
        const windows = Array.isArray(cap.windows) ? cap.windows : [];
        if (windows.includes("*")) {
          findings.push({
            severity: "medium",
            code: "tauri-capability-wildcard-window",
            target: rel,
            message: `Capability ${rel} grants permissions to wildcard window "*".`,
          });
        }
        const perms = Array.isArray(cap.permissions) ? cap.permissions : [];
        for (const perm of perms) {
          const id = typeof perm === "string" ? perm : (perm?.identifier ?? "");
          if (OVERBROAD_CAPABILITIES.some((re) => re.test(id))) {
            findings.push({
              severity: "high",
              code: "tauri-capability-overbroad",
              target: rel,
              message: `Capability ${rel} contains overbroad permission "${id}".`,
            });
          }
        }
      } catch (err) {
        findings.push({
          severity: "high",
          code: "tauri-capability-invalid-json",
          target: file,
          message: `Invalid capability JSON ${file}: ${err.message}`,
        });
      }
    }
  }

  return result;
}

function createDistReader(distDir) {
  const absDist = resolve(distDir);
  return {
    targetLabel: absDist,
    async get(urlPath) {
      const cleanPath = (urlPath || "/").split("?")[0];
      const rel = cleanPath === "/" ? "index.html" : cleanPath.replace(/^\/+/, "");
      const direct = join(absDist, rel);
      const htmlVariant = !extname(rel) ? join(absDist, `${rel}.html`) : null;
      let filePath = null;
      if (direct.startsWith(absDist) && existsSync(direct) && statSync(direct).isFile()) {
        filePath = direct;
      } else if (
        htmlVariant &&
        htmlVariant.startsWith(absDist) &&
        existsSync(htmlVariant) &&
        statSync(htmlVariant).isFile()
      ) {
        filePath = htmlVariant;
      }
      if (!filePath) {
        return { ok: false, status: 404, text: "", byteLength: 0 };
      }
      const buf = readFileSync(filePath);
      return { ok: true, status: 200, text: buf.toString("utf8"), byteLength: buf.byteLength };
    },
  };
}

function createHttpReader(baseUrl) {
  return {
    targetLabel: baseUrl,
    async get(urlPath) {
      const resolved = new URL(urlPath, baseUrl).toString();
      const resp = await fetch(resolved);
      const buf = Buffer.from(await resp.arrayBuffer());
      return {
        ok: resp.ok,
        status: resp.status,
        text: buf.toString("utf8"),
        byteLength: buf.byteLength,
      };
    },
  };
}

function checkHtmlInvariants(urlPath, html, findings) {
  const visibleText = stripTags(stripScriptsAndStyles(html));

  for (const pat of STACK_TRACE_PATTERNS) {
    if (pat.re.test(visibleText)) {
      findings.push({
        severity: "high",
        code: "leaked-stack-trace",
        target: urlPath,
        message: `Leaked error/stack trace (${pat.id}) detected in rendered HTML on ${urlPath}`,
      });
    }
  }

  const elements = extractHtmlElements(html);
  const buttons = elements.filter((el) => el.tag === "button");
  for (const btn of buttons) {
    const label = accessibleNameOf(btn);
    if (!label && !btn.attrs["aria-labelledby"]) {
      findings.push({
        severity: "high",
        code: "empty-unlabeled-button",
        target: urlPath,
        message: `Empty unlabeled <button> found on ${urlPath}`,
      });
    }
  }

  return elements;
}

async function verifyReferencedAssets(reader, html, findings) {
  const assetUrls = new Set();
  const re = /<(?:script|img|link)\b[^>]*?\b(?:src|href)\s*=\s*["']([^"']+)["']/gi;
  let m;
  while ((m = re.exec(html)) !== null) {
    const raw = m[1].trim();
    if (
      !raw ||
      raw.startsWith("data:") ||
      raw.startsWith("http://") ||
      raw.startsWith("https://")
    ) {
      continue;
    }
    assetUrls.add(raw);
  }

  let checked = 0;
  for (const asset of assetUrls) {
    checked += 1;
    try {
      const resp = await reader.get(asset);
      if (!resp.ok) {
        findings.push({
          severity: "high",
          code: "broken-asset",
          target: asset,
          message: `Asset ${asset} returned HTTP ${resp.status}`,
        });
      } else if (resp.byteLength === 0) {
        findings.push({
          severity: "high",
          code: "empty-asset",
          target: asset,
          message: `Asset ${asset} returned empty body`,
        });
      }
    } catch (err) {
      findings.push({
        severity: "high",
        code: "broken-asset",
        target: asset,
        message: `Failed to load asset ${asset}: ${err.message}`,
      });
    }
  }
  return checked;
}

async function runHttpOrSmokeSuite({
  mode,
  reader,
  requireAllPanels,
  bundleTextCombined,
  findings,
  selfHealedLocators,
}) {
  const start = performance.now();
  const rootResp = await reader.get("/");
  const rootHtml = rootResp.text;
  const loadMs = Math.round(performance.now() - start);

  if (!rootResp.ok) {
    findings.push({
      severity: "critical",
      code: "http-error",
      target: "/",
      message: `Root page returned HTTP ${rootResp.status}`,
    });
  }

  if (!/<title>[^<]+<\/title>/i.test(rootHtml)) {
    findings.push({
      severity: "medium",
      code: "missing-title",
      target: "/",
      message: "Root HTML is missing a non-empty <title>",
    });
  }

  const rootElements = checkHtmlInvariants("/", rootHtml, findings);
  const assetsChecked = await verifyReferencedAssets(reader, rootHtml, findings);

  // Detect whether this is a Vite SPA shell (<div id="root"></div>) vs SSR/fixture HTML
  const isSpaShell =
    /<div\b[^>]*id=["']root["'][^>]*>\s*<\/div>/i.test(rootHtml) && rootElements.length < 15;

  const panelResults = [];
  const journeyResults = [];

  for (const panel of DESKTOP_PANELS) {
    const stepResults = [];
    let panelPassed = true;
    let source = "dom";

    if (isSpaShell && mode === "smoke") {
      source = "vite-bundle";
      const matchedMarkers = panel.bundleMarkers.filter((re) => re.test(bundleTextCombined));
      const foundInBundle = matchedMarkers.length === panel.bundleMarkers.length;
      stepResults.push({
        stepId: `${panel.id}-bundle-check`,
        status: foundInBundle ? "passed" : "missing",
        strategy: "bundle-marker",
      });
      if (!foundInBundle) {
        panelPassed = false;
        const severity = panel.requiredOnMain || requireAllPanels ? "high" : "info";
        findings.push({
          severity,
          code:
            panel.requiredOnMain || requireAllPanels
              ? "panel-missing-in-bundle"
              : "panel-not-yet-merged",
          target: panel.id,
          message: `Panel "${panel.name}" markers not found in built Vite bundle (${matchedMarkers.length}/${panel.bundleMarkers.length} matched).`,
        });
      }
    } else {
      // Check root DOM first; if fixturePath returns distinct HTML, inspect fixturePath too.
      let candidateElements = rootElements;
      let inspectedPath = "/";
      try {
        const panelResp = await reader.get(panel.fixturePath);
        if (panelResp.ok) {
          const panelHtml = panelResp.text;
          if (panelHtml !== rootHtml && panelHtml.trim().length > 0) {
            inspectedPath = panel.fixturePath;
            candidateElements = checkHtmlInvariants(panel.fixturePath, panelHtml, findings);
            await verifyReferencedAssets(reader, panelHtml, findings);
          }
        }
      } catch {
        // Fallback to root DOM
      }

      for (const step of panel.steps) {
        const res = resolveLocatorInDom(candidateElements, step.locator);
        if (res.found) {
          stepResults.push({
            stepId: step.id,
            locatorId: step.locator.id,
            status: res.healed ? "healed" : "passed",
            strategy: res.strategy,
            primaryStrategy: res.primaryStrategy,
            detail: res.detail,
          });
          if (res.healed) {
            selfHealedLocators.push({
              journeyId: panel.id,
              stepId: step.id,
              locatorId: step.locator.id,
              primaryStrategy: res.primaryStrategy,
              healedStrategy: res.strategy,
              detail: res.detail,
            });
            findings.push({
              severity: "low",
              code: "locator-self-healed",
              target: `${panel.id}/${step.locator.id}`,
              message: `Locator "${step.locator.id}" fell back from ${res.primaryStrategy} to ${res.strategy} on ${inspectedPath}`,
            });
          }
        } else {
          panelPassed = false;
          stepResults.push({
            stepId: step.id,
            locatorId: step.locator.id,
            status: "failed",
            strategy: null,
            primaryStrategy: res.primaryStrategy,
          });
          const severity = panel.requiredOnMain || requireAllPanels ? "high" : "info";
          findings.push({
            severity,
            code:
              panel.requiredOnMain || requireAllPanels
                ? "journey-locator-missing"
                : "panel-not-yet-merged",
            target: `${panel.id}/${step.locator.id}`,
            message: `Panel "${panel.name}" step "${step.id}" failed all locator strategies (${LOCATOR_STRATEGIES.join(" -> ")}) on ${inspectedPath}`,
          });
        }
      }
    }

    panelResults.push({
      id: panel.id,
      name: panel.name,
      source,
      passed: panelPassed,
    });
    journeyResults.push({
      id: panel.id,
      name: panel.name,
      passed: panelPassed,
      steps: stepResults,
    });
  }

  return {
    loadMs,
    assetsChecked,
    viewportsChecked: DESKTOP_VIEWPORTS.map((v) => `${v.width}x${v.height}`),
    panelResults,
    journeyResults,
  };
}

async function runPlaywrightSuite({ baseUrl, requireAllPanels, findings, selfHealedLocators }) {
  const pwModule = process.env.PLAYWRIGHT
    ? pathToFileURL(resolve(process.env.PLAYWRIGHT)).href
    : "playwright";
  let chromium;
  try {
    ({ chromium } = await import(pwModule));
  } catch (err) {
    findings.push({
      severity: "critical",
      code: "playwright-unavailable",
      target: pwModule,
      message: `Playwright could not be loaded (${err.message}). Run with --mode smoke or --mode http for offline CI.`,
    });
    return {
      loadMs: 0,
      assetsChecked: 0,
      viewportsChecked: [],
      panelResults: [],
      journeyResults: [],
    };
  }

  const browser = await chromium.launch({ executablePath: process.env.CHROME || undefined });
  const panelResults = [];
  const journeyResults = [];
  const viewportsChecked = [];
  let totalLoadMs = 0;

  try {
    for (const vp of DESKTOP_VIEWPORTS) {
      viewportsChecked.push(`${vp.width}x${vp.height}`);
      const page = await browser.newPage({
        viewport: { width: vp.width, height: vp.height },
        reducedMotion: "reduce",
      });

      page.on("console", (msg) => {
        if (msg.type() === "error") {
          findings.push({
            severity: "high",
            code: "console-error",
            target: `${vp.id}`,
            message: `console.error at ${vp.width}x${vp.height}: ${msg.text()}`,
          });
        }
      });

      page.on("pageerror", (err) => {
        findings.push({
          severity: "critical",
          code: "pageerror",
          target: `${vp.id}`,
          message: `Uncaught pageerror at ${vp.width}x${vp.height}: ${err.message}`,
        });
      });

      page.on("response", (resp) => {
        if (resp.status() >= 400) {
          findings.push({
            severity: "high",
            code: "broken-asset",
            target: resp.url(),
            message: `HTTP ${resp.status()} on ${resp.url()} at ${vp.width}x${vp.height}`,
          });
        }
      });

      const t0 = performance.now();
      await page.goto(`${baseUrl}/?until=end`, { waitUntil: "networkidle" });
      totalLoadMs += Math.round(performance.now() - t0);

      const domAudit = await page.evaluate(() => {
        const overflow = document.documentElement.scrollWidth > window.innerWidth;
        const brokenImages = [...document.querySelectorAll("img")]
          .filter((img) => img.complete && img.naturalWidth === 0)
          .map((img) => img.getAttribute("src") || "(inline)");
        const emptyButtons = [...document.querySelectorAll("button")].filter((btn) => {
          const text = (btn.innerText || btn.textContent || "").trim();
          const aria =
            btn.getAttribute("aria-label") ||
            btn.getAttribute("aria-labelledby") ||
            btn.getAttribute("title") ||
            "";
          return !text && !aria.trim();
        }).length;
        const bodyText = document.body?.innerText || "";
        return { overflow, brokenImages, emptyButtons, bodyText };
      });

      if (domAudit.overflow) {
        findings.push({
          severity: "high",
          code: "horizontal-overflow",
          target: vp.id,
          message: `Horizontal overflow detected at viewport ${vp.width}x${vp.height}`,
        });
      }

      for (const src of domAudit.brokenImages) {
        findings.push({
          severity: "high",
          code: "broken-asset",
          target: src,
          message: `Broken image (naturalWidth=0): ${src} at ${vp.width}x${vp.height}`,
        });
      }

      if (domAudit.emptyButtons > 0) {
        findings.push({
          severity: "high",
          code: "empty-unlabeled-button",
          target: vp.id,
          message: `Found ${domAudit.emptyButtons} empty unlabeled <button> element(s) at ${vp.width}x${vp.height}`,
        });
      }

      for (const pat of STACK_TRACE_PATTERNS) {
        if (pat.re.test(domAudit.bodyText)) {
          findings.push({
            severity: "high",
            code: "leaked-stack-trace",
            target: vp.id,
            message: `Leaked error/stack trace (${pat.id}) visible at ${vp.width}x${vp.height}`,
          });
        }
      }

      // Run declarative journeys on primary desktop viewport
      if (vp.id === "desktop-wide") {
        for (const panel of DESKTOP_PANELS) {
          const stepResults = [];
          let panelPassed = true;
          for (const step of panel.steps) {
            const res = await resolveLocatorInPlaywright(page, step.locator);
            if (res.found) {
              if (step.action === "click") {
                await res.handle.click();
              }
              stepResults.push({
                stepId: step.id,
                locatorId: step.locator.id,
                status: res.healed ? "healed" : "passed",
                strategy: res.strategy,
                primaryStrategy: res.primaryStrategy,
              });
              if (res.healed) {
                selfHealedLocators.push({
                  journeyId: panel.id,
                  stepId: step.id,
                  locatorId: step.locator.id,
                  primaryStrategy: res.primaryStrategy,
                  healedStrategy: res.strategy,
                  detail: res.detail,
                });
                findings.push({
                  severity: "low",
                  code: "locator-self-healed",
                  target: `${panel.id}/${step.locator.id}`,
                  message: `Locator "${step.locator.id}" fell back from ${res.primaryStrategy} to ${res.strategy}`,
                });
              }
            } else {
              panelPassed = false;
              stepResults.push({
                stepId: step.id,
                locatorId: step.locator.id,
                status: "failed",
                strategy: null,
                primaryStrategy: res.primaryStrategy,
              });
              const severity = panel.requiredOnMain || requireAllPanels ? "high" : "info";
              findings.push({
                severity,
                code:
                  panel.requiredOnMain || requireAllPanels
                    ? "journey-locator-missing"
                    : "panel-not-yet-merged",
                target: `${panel.id}/${step.locator.id}`,
                message: `Panel "${panel.name}" step "${step.id}" failed all locator strategies`,
              });
            }
          }
          panelResults.push({
            id: panel.id,
            name: panel.name,
            source: "playwright",
            passed: panelPassed,
          });
          journeyResults.push({
            id: panel.id,
            name: panel.name,
            passed: panelPassed,
            steps: stepResults,
          });
        }
      }

      await page.close();
    }
  } finally {
    await browser.close();
  }

  return {
    loadMs: totalLoadMs,
    assetsChecked: viewportsChecked.length,
    viewportsChecked,
    panelResults,
    journeyResults,
  };
}

function renderMarkdownReport(report) {
  const lines = [
    "# Desktop Autonomous QA Report",
    "",
    `- **Status**: ${report.summary.passed ? "PASS" : "FAIL"} (exit code \`${report.summary.exitCode}\`)`,
    `- **Mode**: \`${report.mode}\``,
    `- **Timestamp**: ${report.timestamp}`,
    `- **Viewports**: ${report.viewports.join(", ")}`,
    `- **Findings**: critical=${report.summary.countsBySeverity.critical}, high=${report.summary.countsBySeverity.high}, medium=${report.summary.countsBySeverity.medium}, low=${report.summary.countsBySeverity.low}, info=${report.summary.countsBySeverity.info}`,
    `- **Self-Healed Locators**: ${report.summary.selfHealedCount}`,
    "",
    "## Desktop Panels",
    "",
    "| Panel | Source | Status |",
    "| --- | --- | --- |",
  ];

  for (const p of report.panels) {
    lines.push(
      `| ${p.name} (\`${p.id}\`) | \`${p.source}\` | ${p.passed ? "PASS" : "FAIL/UNMERGED"} |`,
    );
  }

  if (report.selfHealedLocators.length > 0) {
    lines.push(
      "",
      "## Self-Healed Locators",
      "",
      "| Journey | Locator | Primary | Healed To |",
      "| --- | --- | --- | --- |",
    );
    for (const h of report.selfHealedLocators) {
      lines.push(
        `| \`${h.journeyId}\` | \`${h.locatorId}\` | \`${h.primaryStrategy}\` | \`${h.healedStrategy}\` |`,
      );
    }
  }

  lines.push(
    "",
    "## Security Hygiene",
    "",
    `- **Bundle files scanned**: ${report.security.dist?.filesScanned ?? 0}`,
    `- **Exposed source maps**: ${report.security.dist?.sourceMapsFound?.length ?? 0}`,
    `- **Leaked credentials**: ${report.security.dist?.credentialsFound?.length ?? 0}`,
    `- **Tauri CSP present**: ${report.security.tauri?.cspPresent ?? "skipped"}`,
    `- **Tauri capabilities checked**: ${report.security.tauri?.capabilitiesChecked ?? 0}`,
  );

  lines.push("", "## Findings", "");
  if (report.findings.length === 0) {
    lines.push("No findings.");
  } else {
    lines.push("| Severity | Code | Target | Message |", "| --- | --- | --- | --- |");
    for (const f of report.findings) {
      lines.push(
        `| \`${f.severity}\` | \`${f.code}\` | \`${f.target}\` | ${f.message.replace(/\|/g, "\\|")} |`,
      );
    }
  }

  lines.push("");
  return lines.join("\n");
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.help) {
    console.log(
      "Usage: node scripts/qa-desktop.mjs [--mode smoke|http|playwright] [--base-url URL] [--dist-dir PATH] [--tauri-conf PATH] [--out-dir PATH] [--require-all-panels]",
    );
    return;
  }

  const findings = [];
  const selfHealedLocators = [];
  const security = { dist: null, tauri: null };

  if (!args.skipDistCheck) {
    security.dist = auditDistSecurity(args.distDir, findings);
  }
  if (!args.skipTauriCheck) {
    security.tauri = auditTauriSecurity(args.tauriConf, args.capabilitiesDir, findings);
  }

  let runResult = {
    loadMs: 0,
    assetsChecked: 0,
    viewportsChecked: DESKTOP_VIEWPORTS.map((v) => `${v.width}x${v.height}`),
    panelResults: [],
    journeyResults: [],
  };

  if (args.mode === "playwright") {
    if (!args.baseUrl) {
      findings.push({
        severity: "critical",
        code: "missing-base-url",
        target: args.mode,
        message: "--base-url is required for --mode playwright",
      });
    } else {
      runResult = await runPlaywrightSuite({
        baseUrl: args.baseUrl,
        requireAllPanels: args.requireAllPanels,
        findings,
        selfHealedLocators,
      });
    }
  } else {
    const reader = args.baseUrl
      ? createHttpReader(args.baseUrl)
      : security.dist?.exists || existsSync(resolve(args.distDir))
        ? createDistReader(args.distDir)
        : null;
    if (reader) {
      runResult = await runHttpOrSmokeSuite({
        mode: args.mode,
        reader,
        requireAllPanels: args.requireAllPanels,
        bundleTextCombined: security.dist?.bundleTextCombined ?? "",
        findings,
        selfHealedLocators,
      });
    } else {
      findings.push({
        severity: "critical",
        code: "missing-target",
        target: args.mode,
        message: "Provide --base-url or an existing --dist-dir.",
      });
    }
  }

  const countsBySeverity = { critical: 0, high: 0, medium: 0, low: 0, info: 0 };
  for (const f of findings) {
    if (countsBySeverity[f.severity] !== undefined) {
      countsBySeverity[f.severity] += 1;
    }
  }

  const blocking = countsBySeverity.critical + countsBySeverity.high;
  const exitCode = blocking > 0 ? 1 : 0;

  const report = {
    schemaVersion: "1.0.0",
    timestamp: new Date().toISOString(),
    mode: args.mode,
    target: args.baseUrl ?? resolve(args.distDir),
    viewports: runResult.viewportsChecked,
    summary: {
      passed: exitCode === 0,
      exitCode,
      loadMs: runResult.loadMs,
      assetsChecked: runResult.assetsChecked,
      panelsChecked: runResult.panelResults.length,
      selfHealedCount: selfHealedLocators.length,
      countsBySeverity,
    },
    panels: runResult.panelResults,
    journeys: runResult.journeyResults,
    selfHealedLocators,
    security: {
      dist: security.dist
        ? {
            distDir: security.dist.distDir,
            exists: security.dist.exists,
            filesScanned: security.dist.filesScanned,
            sourceMapsFound: security.dist.sourceMapsFound,
            credentialsFound: security.dist.credentialsFound,
          }
        : null,
      tauri: security.tauri,
    },
    findings,
  };

  const absOut = resolve(args.outDir);
  mkdirSync(absOut, { recursive: true });
  const jsonPath = join(absOut, "qa-desktop-report.json");
  const mdPath = join(absOut, "qa-desktop-report.md");
  writeFileSync(jsonPath, `${JSON.stringify(report, null, 2)}\n`, "utf8");
  writeFileSync(mdPath, renderMarkdownReport(report), "utf8");

  console.log(
    `[qa-desktop] mode=${args.mode} status=${report.summary.passed ? "PASS" : "FAIL"} critical=${countsBySeverity.critical} high=${countsBySeverity.high} healed=${selfHealedLocators.length} report=${jsonPath}`,
  );
  process.exit(exitCode);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((err) => {
    console.error(`[qa-desktop] fatal: ${err.message}`);
    process.exit(1);
  });
}
