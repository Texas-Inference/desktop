/**
 * Context-rot analyzer and deterministic < 80-line imperative compactor
 * for workspace `CLAUDE.md` / `AGENTS.md` instruction files.
 */

export const CONTEXT_ROT_WARN_LINES = 100;
export const CONTEXT_ROT_CRITICAL_LINES = 400;
export const COMPACTED_MAX_LINES = 75;

export type ContextRotSeverity = "healthy" | "warning" | "critical";

export interface ContextAnalysis {
  filename: string;
  lineCount: number;
  estimatedTokens: number;
  severity: ContextRotSeverity;
  headline: string;
  benchmarkNote: string;
}

export interface ContextCompactionProposal {
  compacted: string;
  originalLines: number;
  compactedLines: number;
  linesSaved: number;
  originalTokens: number;
  compactedTokens: number;
  tokenReductionPct: number;
}

export const CONTEXT_ROT_BENCHMARK_NOTE =
  "ETH Zurich research and TI's A/B sweep (+10.2% accuracy, 98.8% token reduction) show bloated instruction files cause context rot and degrade tool accuracy.";

function countLines(text: string): number {
  if (!text) return 0;
  return text.replace(/\r\n/g, "\n").split("\n").length;
}

function estimateTokens(text: string): number {
  const trimmed = text.trim();
  if (!trimmed) return 0;
  return Math.max(1, Math.round(trimmed.length / 4));
}

/** Analyzes a workspace instruction file (`CLAUDE.md` or `AGENTS.md`) for context rot. */
export function analyzeContextFile(content: string, filename: string): ContextAnalysis {
  const lineCount = countLines(content);
  const estimatedTokens = estimateTokens(content);
  if (lineCount > CONTEXT_ROT_CRITICAL_LINES) {
    return {
      filename,
      lineCount,
      estimatedTokens,
      severity: "critical",
      headline: `Severe context rot (${lineCount} lines > ${CONTEXT_ROT_CRITICAL_LINES})`,
      benchmarkNote: CONTEXT_ROT_BENCHMARK_NOTE,
    };
  }
  if (lineCount > CONTEXT_ROT_WARN_LINES) {
    return {
      filename,
      lineCount,
      estimatedTokens,
      severity: "warning",
      headline: `Context rot risk (${lineCount} lines > ${CONTEXT_ROT_WARN_LINES})`,
      benchmarkNote: CONTEXT_ROT_BENCHMARK_NOTE,
    };
  }
  return {
    filename,
    lineCount,
    estimatedTokens,
    severity: "healthy",
    headline: `Lean context (${lineCount} lines)`,
    benchmarkNote: CONTEXT_ROT_BENCHMARK_NOTE,
  };
}

function tightenLine(line: string): string {
  return line
    .replace(/\s+/g, " ")
    .replace(
      /^([-*+]\s+)(?:Please\s+|Remember\s+to\s+|Make\s+sure\s+to\s+|Always\s+ensure\s+that\s+you\s+)/i,
      "$1",
    )
    .trim();
}

/**
 * Compacts a verbose `CLAUDE.md` / `AGENTS.md` file into strict < 80-line imperatives.
 * Preserves top headings and imperative bullet rules while stripping narrative filler,
 * duplicate blank lines, and redundant commentary.
 */
export function compactContextFile(
  content: string,
  maxLines = COMPACTED_MAX_LINES,
): ContextCompactionProposal {
  const safeMax = Math.max(10, Math.min(79, Math.round(maxLines)));
  const rawLines = content.replace(/\r\n/g, "\n").split("\n");
  const originalLines = countLines(content);
  const originalTokens = estimateTokens(content);

  const headingsAndRules: string[] = [];
  const seen = new Set<string>();
  let inCodeFence = false;

  for (const raw of rawLines) {
    const trimmed = raw.trim();
    if (trimmed.startsWith("```")) {
      inCodeFence = !inCodeFence;
      continue;
    }
    if (inCodeFence || !trimmed) continue;
    // Skip markdown blockquotes, horizontal rules, and HTML comments.
    if (trimmed.startsWith("<!--") || trimmed === "---" || trimmed === "***") continue;

    const isHeading = /^#{1,3}\s+/.test(trimmed);
    const isBullet = /^[-*+]\s+/.test(trimmed) || /^\d+\.\s+/.test(trimmed);
    const isImperative =
      /^(never|always|must|do not|don't|run|use|keep|verify|avoid|prefer|stop|check|write|read|commit)\b/i.test(
        trimmed,
      );

    if (isHeading) {
      const normalized = tightenLine(trimmed);
      if (!seen.has(normalized.toLowerCase())) {
        seen.add(normalized.toLowerCase());
        headingsAndRules.push(normalized);
      }
      continue;
    }

    if (isBullet || isImperative) {
      const asBullet = isBullet ? tightenLine(trimmed) : `- ${tightenLine(trimmed)}`;
      const clipped = asBullet.length > 140 ? `${asBullet.slice(0, 137).trimEnd()}...` : asBullet;
      const key = clipped.toLowerCase();
      if (!seen.has(key)) {
        seen.add(key);
        headingsAndRules.push(clipped);
      }
    }
  }

  // Fallback if the file had only prose paragraphs with no bullets or headings.
  if (headingsAndRules.length === 0) {
    for (const raw of rawLines) {
      const trimmed = tightenLine(raw);
      if (!trimmed) continue;
      const clipped = trimmed.length > 140 ? `${trimmed.slice(0, 137).trimEnd()}...` : trimmed;
      const key = clipped.toLowerCase();
      if (!seen.has(key)) {
        seen.add(key);
        headingsAndRules.push(`- ${clipped}`);
      }
      if (headingsAndRules.length >= safeMax) break;
    }
  }

  const trimmedOutput = headingsAndRules.slice(0, safeMax);
  const compacted = trimmedOutput.join("\n");
  const compactedLines = countLines(compacted);
  const compactedTokens = estimateTokens(compacted);
  const linesSaved = Math.max(0, originalLines - compactedLines);
  const tokenReductionPct =
    originalTokens > 0
      ? Math.max(0, Math.round(((originalTokens - compactedTokens) / originalTokens) * 1000) / 10)
      : 0;

  return {
    compacted,
    originalLines,
    compactedLines,
    linesSaved,
    originalTokens,
    compactedTokens,
    tokenReductionPct,
  };
}
