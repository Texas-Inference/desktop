import { useState } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { splitFrontmatter } from "../lib/frontmatter";
import { safeHttpUrl, WIKILINK, wikilinksToLinks } from "../lib/links";

export interface MarkdownViewProps {
  text: string;
  /** Opens an http or https link (after the caller's confirm). */
  onOpenLink?(url: string): void;
  /** Resolves a `[[wikilink]]` by file name. Without it wikilinks render as text. */
  onWikilink?(target: string): void;
  /** Show frontmatter as a small table and offer the source toggle (file previews). */
  document?: boolean;
  className?: string;
}

/**
 * Markdown with no raw HTML (react-markdown drops it, `rehype-raw` is never
 * used). Links open only for `http` and `https`, after a confirm with the
 * full URL. Every other scheme renders as plain text. External images are
 * never loaded.
 */
export function MarkdownView({
  text,
  onOpenLink,
  onWikilink,
  document = false,
  className = "",
}: MarkdownViewProps) {
  const [source, setSource] = useState(false);
  const { data, body } = document ? splitFrontmatter(text) : { data: [], body: text };

  const components: Components = {
    a({ href, children }) {
      if (href?.startsWith(WIKILINK) && onWikilink) {
        const target = decodeURIComponent(href.slice(WIKILINK.length));
        return (
          <a
            href="#"
            data-wikilink={target}
            onClick={(e) => {
              e.preventDefault();
              onWikilink(target);
            }}
          >
            {children}
          </a>
        );
      }
      const url = safeHttpUrl(href);
      if (!url) return <span data-unsafe-link="">{children}</span>;
      return (
        <a
          href={url}
          title={url}
          onClick={(e) => {
            e.preventDefault();
            if (window.confirm(`Open this link in your browser?\n\n${url}`)) onOpenLink?.(url);
          }}
        >
          {children}
        </a>
      );
    },
    img({ alt, src }) {
      return (
        <span
          className="inline-flex items-center gap-1 rounded border border-dashed border-line-strong px-1.5 text-[0.85em] text-ink-3"
          title={typeof src === "string" ? src : undefined}
        >
          Image not loaded{alt ? `: ${alt}` : ""}
        </span>
      );
    },
  };

  return (
    <div className={className}>
      {document && (
        <div className="mb-3 flex items-center justify-end">
          <div className="inline-flex rounded-md border border-line p-0.5 text-[11px]">
            {(["Rendered", "Source"] as const).map((label) => {
              const on = (label === "Source") === source;
              return (
                <button
                  key={label}
                  type="button"
                  aria-pressed={on}
                  onClick={() => setSource(label === "Source")}
                  className={`rounded px-2 py-0.5 ${on ? "bg-raised text-ink" : "text-ink-3 hover:text-ink"}`}
                >
                  {label}
                </button>
              );
            })}
          </div>
        </div>
      )}
      {source ? (
        <pre className="font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-ink-2">
          {text}
        </pre>
      ) : (
        <>
          {data.length > 0 && (
            <table className="mb-4 w-full border-collapse overflow-hidden rounded-md text-[11.5px]">
              <tbody>
                {data.map(([k, v]) => (
                  <tr key={k} className="border-b border-line last:border-0">
                    <th className="w-1/3 py-1 pr-3 text-left font-mono font-normal text-ink-3">
                      {k}
                    </th>
                    <td className="py-1 text-ink-2">{v}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <div className="prose-ti">
            <ReactMarkdown
              remarkPlugins={[remarkGfm]}
              urlTransform={(url) => url}
              components={components}
            >
              {onWikilink ? wikilinksToLinks(body) : body}
            </ReactMarkdown>
          </div>
        </>
      )}
    </div>
  );
}
