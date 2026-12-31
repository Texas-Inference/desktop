/**
 * Markdown links open only for `http` and `https` (spec 10.2). Every other
 * scheme, including `file:`, `smb:`, and `javascript:`, renders as text.
 */
export function safeHttpUrl(href: string | undefined | null): string | null {
  if (!href) return null;
  let url: URL;
  try {
    url = new URL(href);
  } catch {
    return null;
  }
  return url.protocol === "http:" || url.protocol === "https:" ? url.href : null;
}

/** Wikilink targets travel through markdown as `wikilink:` hrefs. */
export const WIKILINK = "wikilink:";

export function wikilinksToLinks(markdown: string): string {
  return markdown.replace(
    /\[\[([^\]|\n]+)(?:\|([^\]\n]+))?\]\]/g,
    (_m, target: string, alias?: string) => {
      const label = (alias ?? target).trim();
      return `[${label}](${WIKILINK}${encodeURIComponent(target.trim())})`;
    },
  );
}
