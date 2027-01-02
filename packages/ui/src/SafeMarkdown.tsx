import React, { useMemo, useState } from "react";
import { Check, Copy } from "./icons";

export interface TocHeading {
  level: 1 | 2 | 3 | 4;
  text: string;
  id: string;
}

export function slugifyHeading(text: string): string {
  return (
    text
      .toLowerCase()
      .replace(/[`*_~]/g, "")
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "") || "section"
  );
}

export function extractToc(markdown: string): TocHeading[] {
  const headings: TocHeading[] = [];
  const seen = new Map<string, number>();
  let inFence = false;
  for (const rawLine of markdown.split(/\r?\n/)) {
    if (rawLine.trimStart().startsWith("```")) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    const m = rawLine.match(/^(#{1,4})\s+(.+?)\s*$/);
    if (!m) continue;
    const level = m[1].length as 1 | 2 | 3 | 4;
    const text = m[2].replace(/\s+#+$/, "").replace(/[`*_~]/g, "").trim();
    const base = slugifyHeading(text);
    const n = seen.get(base) ?? 0;
    seen.set(base, n + 1);
    headings.push({ level, text, id: n === 0 ? base : `${base}-${n}` });
  }
  return headings;
}

export function isSafeHref(href: string): boolean {
  const trimmed = href.trim();
  if (!trimmed) return false;
  // Reject control characters / whitespace obfuscation (e.g. java\nscript:)
  const normalized = trimmed.replace(/[\u0000-\u0020\u007f]+/g, "").toLowerCase();
  if (
    normalized.startsWith("javascript:") ||
    normalized.startsWith("vbscript:") ||
    normalized.startsWith("data:")
  ) {
    return false;
  }
  if (trimmed.startsWith("#") || (trimmed.startsWith("/") && !trimmed.startsWith("//"))) return true;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === "https:" || parsed.protocol === "http:" || parsed.protocol === "mailto:";
  } catch {
    return false;
  }
}

function renderInline(text: string, keyPrefix: string): React.ReactNode[] {
  const out: React.ReactNode[] = [];
  const regex = /(`[^`]+`|\*\*[^*]+\*\*|\*[^*]+\*|\[[^\]]+\]\([^)]+\))/g;
  let last = 0;
  let idx = 0;
  let m: RegExpExecArray | null;
  while ((m = regex.exec(text)) !== null) {
    if (m.index > last) out.push(text.slice(last, m.index));
    const tok = m[0];
    if (tok.startsWith("`") && tok.endsWith("`")) {
      out.push(<code key={`${keyPrefix}-c-${idx}`}>{tok.slice(1, -1)}</code>);
    } else if (tok.startsWith("**") && tok.endsWith("**")) {
      out.push(<strong key={`${keyPrefix}-b-${idx}`}>{tok.slice(2, -2)}</strong>);
    } else if (tok.startsWith("*") && tok.endsWith("*")) {
      out.push(<em key={`${keyPrefix}-i-${idx}`}>{tok.slice(1, -1)}</em>);
    } else if (tok.startsWith("[")) {
      const lm = tok.match(/^\[([^\]]+)\]\(([^)]+)\)$/);
      if (lm && isSafeHref(lm[2])) {
        const external = /^https?:\/\//i.test(lm[2]);
        out.push(
          <a
            key={`${keyPrefix}-a-${idx}`}
            href={lm[2]}
            target={external ? "_blank" : undefined}
            rel={external ? "noopener noreferrer" : undefined}
          >
            {lm[1]}
          </a>
        );
      } else {
        out.push(lm ? lm[1] : tok);
      }
    }
    last = m.index + tok.length;
    idx += 1;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

function CodeBlock({ code, lang }: { code: string; lang?: string }) {
  const [message, setMessage] = useState("");
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setMessage("Copied");
    } catch {
      setMessage("Copy unavailable. Select the code below.");
    }
  };
  return (
    <div className="upow-md-code">
      <div className="upow-md-code-tools no-print">
        <span>{lang}</span>
        <span role="status">{message}</span>
        <button type="button" className="upow-btn sm ghost" onClick={copy}>
          {message === "Copied" ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
          Copy code
        </button>
      </div>
      <pre><code>{code}</code></pre>
    </div>
  );
}

/** Deterministic zero-raw-HTML Markdown renderer for Guide and Whitepaper. */
export function SafeMarkdown({
  markdown,
  filterQuery = "",
}: {
  markdown: string;
  filterQuery?: string;
}) {
  const blocks = useMemo(() => {
    const lines = markdown.split(/\r?\n/);
    const seen = new Map<string, number>();
    const items: React.ReactNode[] = [];
    const fq = filterQuery.trim().toLowerCase();
    let i = 0;

    while (i < lines.length) {
      const line = lines[i];
      if (!line.trim()) {
        i += 1;
        continue;
      }

      // Fenced code block
      const fence = line.trimStart().match(/^```(\S*)/);
      if (fence) {
        const lang = fence[1] || undefined;
        const buf: string[] = [];
        i += 1;
        while (i < lines.length && !lines[i].trimStart().startsWith("```")) {
          buf.push(lines[i]);
          i += 1;
        }
        i += 1;
        const codeText = buf.join("\n");
        if (!fq || codeText.toLowerCase().includes(fq)) {
          items.push(<CodeBlock key={`code-${i}`} code={codeText} lang={lang} />);
        }
        continue;
      }

      // Horizontal rule
      if (/^(-{3,}|\*{3,}|_{3,})\s*$/.test(line.trim())) {
        if (!fq) items.push(<hr key={`hr-${i}`} />);
        i += 1;
        continue;
      }

      // Heading
      const hm = line.match(/^(#{1,4})\s+(.+?)\s*$/);
      if (hm) {
        const level = hm[1].length as 1 | 2 | 3 | 4;
        const text = hm[2].replace(/\s+#+$/, "").trim();
        const base = slugifyHeading(text);
        const n = seen.get(base) ?? 0;
        seen.set(base, n + 1);
        const id = n === 0 ? base : `${base}-${n}`;
        if (!fq || text.toLowerCase().includes(fq)) {
          const Tag = `h${level}` as "h1" | "h2" | "h3" | "h4";
          items.push(
            <Tag key={`h-${i}`} id={id}>
              {renderInline(text, `h-${i}`)}
              <button
                type="button"
                className="upow-md-anchor"
                aria-label={`Copy link to ${text}`}
                onClick={() => {
                  const url = `${window.location.origin}${window.location.pathname}#${id}`;
                  void navigator.clipboard?.writeText(url);
                  window.history.replaceState(null, "", `#${id}`);
                }}
              >
                #
              </button>
            </Tag>
          );
        }
        i += 1;
        continue;
      }

      // GFM Table
      if (
        line.includes("|") &&
        i + 1 < lines.length &&
        /^\s*\|?[\s:-]+\|[\s|:-]+\s*$/.test(lines[i + 1])
      ) {
        const splitRow = (r: string) =>
          r
            .trim()
            .replace(/^\|/, "")
            .replace(/\|$/, "")
            .split("|")
            .map((c) => c.trim());
        const headers = splitRow(line);
        i += 2;
        const rows: string[][] = [];
        while (i < lines.length && lines[i].includes("|") && lines[i].trim()) {
          rows.push(splitRow(lines[i]));
          i += 1;
        }
        const blob = `${headers.join(" ")} ${rows.map((r) => r.join(" ")).join(" ")}`.toLowerCase();
        if (!fq || blob.includes(fq)) {
          items.push(
            <div
              key={`tbl-${i}`}
              className="upow-table-wrap"
              role="region"
              aria-label={`Scrollable data table: ${headers[0] || "details"}`}
              tabIndex={0}
              style={{ margin: "12px 0" }}
            >
              <table className="upow-table">
                <thead>
                  <tr>
                    {headers.map((h, hi) => (
                      <th key={hi}>{renderInline(h, `th-${i}-${hi}`)}</th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {rows.map((r, ri) => (
                    <tr key={ri}>
                      {r.map((cell, ci) => (
                        <td key={ci}>{renderInline(cell, `td-${i}-${ri}-${ci}`)}</td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          );
        }
        continue;
      }

      // Blockquote
      if (line.trimStart().startsWith(">")) {
        const buf: string[] = [];
        while (i < lines.length && lines[i].trimStart().startsWith(">")) {
          buf.push(lines[i].replace(/^\s*>\s?/, ""));
          i += 1;
        }
        const text = buf.join(" ");
        if (!fq || text.toLowerCase().includes(fq)) {
          items.push(<blockquote key={`bq-${i}`}>{renderInline(text, `bq-${i}`)}</blockquote>);
        }
        continue;
      }

      // Unordered / Ordered list
      if (/^\s*[-*+]\s+/.test(line) || /^\s*\d+\.\s+/.test(line)) {
        const ordered = /^\s*\d+\.\s+/.test(line);
        const listItems: string[] = [];
        while (
          i < lines.length &&
          (ordered ? /^\s*\d+\.\s+/.test(lines[i]) : /^\s*[-*+]\s+/.test(lines[i]))
        ) {
          listItems.push(lines[i].replace(ordered ? /^\s*\d+\.\s+/ : /^\s*[-*+]\s+/, ""));
          i += 1;
        }
        const matched = fq ? listItems.filter((li) => li.toLowerCase().includes(fq)) : listItems;
        if (matched.length) {
          const Tag = ordered ? "ol" : "ul";
          items.push(
            <Tag key={`li-${i}`}>
              {matched.map((li, idx) => (
                <li key={idx}>{renderInline(li, `li-${i}-${idx}`)}</li>
              ))}
            </Tag>
          );
        }
        continue;
      }

      // Paragraph
      const pBuf: string[] = [];
      while (
        i < lines.length &&
        lines[i].trim() &&
        !/^(#{1,4}\s|```|>|\s*[-*+]\s+|\s*\d+\.\s+|(-{3,}|\*{3,}|_{3,})\s*$)/.test(lines[i])
      ) {
        pBuf.push(lines[i].trim());
        i += 1;
      }
      const pText = pBuf.join(" ");
      if (!fq || pText.toLowerCase().includes(fq)) {
        items.push(<p key={`p-${i}`}>{renderInline(pText, `p-${i}`)}</p>);
      }
    }

    return items;
  }, [markdown, filterQuery]);

  return <article className="upow-md">{blocks}</article>;
}
