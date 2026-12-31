/**
 * Finds encoded payloads in a shell command and decodes them, so the approval
 * card can show what really runs (spec 10.2): PowerShell `-EncodedCommand`
 * (any accepted abbreviation, UTF-16LE) and `base64 -d` pipes (UTF-8).
 */

export interface Decoded {
  source: "powershell" | "base64";
  encoded: string;
  /** Decoded text, or null when the payload is not valid base64. */
  text: string | null;
}

// PowerShell accepts any unambiguous prefix of -EncodedCommand, plus -ec and -e, and also
// takes an en or em dash (U+2013, U+2014) or a slash in place of the hyphen.
const PS_PARAM =
  /(?:^|[\s;|&(])[-/\u2013\u2014](?:e|ec|en|enc|enco|encod|encode|encoded|encodedc|encodedco|encodedcom|encodedcomm|encodedcomma|encodedcomman|encodedcommand)\s+["']?([A-Za-z0-9+/=]{4,})/gi;

const PIPE_TO_BASE64 = /([A-Za-z0-9+/=]{8,})["']?\s*\|\s*base64\s+(?:-d|-D|--decode)\b/g;
const HERE_STRING = /base64\s+(?:-d|-D|--decode)\s*<<<\s*["']?([A-Za-z0-9+/=]{8,})/g;

function bytes(b64: string): Uint8Array | null {
  try {
    const bin = atob(b64);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

function decodeAs(b64: string, encoding: "utf-16le" | "utf-8"): string | null {
  const raw = bytes(b64);
  if (!raw) return null;
  return new TextDecoder(encoding, { fatal: false }).decode(raw);
}

export function decodeCommand(command: string): Decoded[] {
  const out: Decoded[] = [];
  for (const m of command.matchAll(PS_PARAM)) {
    const encoded = m[1] ?? "";
    out.push({ source: "powershell", encoded, text: decodeAs(encoded, "utf-16le") });
  }
  for (const re of [PIPE_TO_BASE64, HERE_STRING]) {
    for (const m of command.matchAll(re)) {
      const encoded = m[1] ?? "";
      out.push({ source: "base64", encoded, text: decodeAs(encoded, "utf-8") });
    }
  }
  return out;
}
