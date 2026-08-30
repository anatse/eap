import { useEffect, useState, type AnchorHTMLAttributes, type ReactNode } from "react";
import { isValidElement } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { Link } from "react-router";
import { highlightCode } from "@/highlight";
import { MermaidDiagram } from "@/components/MermaidDiagram";
import { resolveMarkdownRepoHref } from "@/lib/markdownLinks";

function codeText(children: ReactNode): string {
  const raw = Array.isArray(children) ? children.join("") : children;
  return String(raw ?? "").replace(/\n$/, "");
}

function MarkdownAnchor({ href, children, repoId, basePath, refName, repoPath, ...props }: AnchorHTMLAttributes<HTMLAnchorElement> & { repoId?: string; basePath?: string; refName?: string; repoPath?: string }) {
  const markdownContext = repoId ? resolveMarkdownRepoHref(href ?? "", repoId, basePath ?? "", refName ?? "") : null;
  if (markdownContext) {
    return <Link to={markdownContext} state={repoPath ? { repoPath } : undefined}>{children}</Link>;
  }
  return <a href={href} {...props}>{children}</a>;
}

/// Real shiki syntax highlighting for a fenced code block (the same
/// engine/theme `RepoBrowsePage`'s own blob viewer uses), not a
/// regex-based highlighter -- found live: a markdown-rendered ```rust
/// block previously fell back to `react-markdown`'s own bare, unstyled
/// `<code>`, unreadable next to the real highlighted view one click
/// away in "Source" mode. Async (shiki lazy-loads each grammar on first
/// use), so this shows a plain, immediately-visible fallback while the
/// real highlighted markup loads rather than a blank gap.
function HighlightedCode({ code, lang }: { code: string; lang: string }) {
  const [html, setHtml] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setHtml(null);
    highlightCode(code, lang).then((h) => {
      if (!cancelled) setHtml(h);
    });
    return () => {
      cancelled = true;
    };
  }, [code, lang]);

  if (html === null) {
    return (
      <pre className="my-2 overflow-x-auto rounded-md bg-muted p-3 text-xs">
        <code>{code}</code>
      </pre>
    );
  }
  // shiki's own `codeToHtml` output -- real, sanitized-by-construction
  // syntax-highlighted markup, the same trust this file's own Mermaid
  // rendering and `RepoBrowsePage`'s blob viewer already place in it.
  return <div className="my-2 [&_pre]:overflow-x-auto [&_pre]:rounded-md [&_pre]:p-3 [&_pre]:text-xs" dangerouslySetInnerHTML={{ __html: html }} />;
}

/// Overrides `pre` rather than `code`: a fenced code block renders as
/// `<pre><code className="language-xxx">`, and both a Mermaid diagram (a
/// real `<div>`+`<svg>`) and shiki's own highlighted markup need to
/// replace that whole `<pre>` wrapper, not nest block content inside it.
/// An untagged fence (bare ``` with no language) falls through to a
/// plain, unstyled `<pre>` -- the same "nothing to highlight against"
/// case a blob view's own `languageForPath` calls `"text"`.
function PreRenderer({ children }: { children?: ReactNode }) {
  const child = Array.isArray(children) ? children[0] : children;
  if (isValidElement<{ className?: string; children?: ReactNode }>(child)) {
    const match = /language-(\w+)/.exec(child.props.className ?? "");
    const lang = match?.[1];
    if (lang === "mermaid") {
      return <MermaidDiagram code={codeText(child.props.children)} />;
    }
    if (lang) {
      return <HighlightedCode code={codeText(child.props.children)} lang={lang} />;
    }
  }
  return <pre>{children}</pre>;
}

/// Renders a check-run's `details_json.summary` (P2-10's own
/// `draft_failure_summary` already produces real markdown -- bold
/// headers, backtick-quoted `file:line` spans, bullet lists, a
/// `[View details](url)` link) as actual markdown, not raw text --
/// found live: a multi-bullet summary read as one run-on line without
/// this. `react-markdown` never renders raw HTML embedded in its input
/// unless a rehype-raw-style plugin is added (none is here), so this
/// stays safe for CI-authored, untrusted-ish content by construction,
/// not by an extra sanitization step.
///
/// `remarkGfm` adds GitHub-flavored table/strikethrough/task-list
/// support -- found live: a real `| a | b |` table in a repo's own
/// README rendered as literal, unparsed pipe-delimited text lines
/// without it (react-markdown's own default is strict CommonMark, which
/// has no table syntax at all).
///
/// UI-1e: also reused for real repo files (`RepoBrowsePage`'s own
/// markdown preview toggle), where a ```mermaid fenced block renders as
/// a real diagram and any other fenced block gets real syntax
/// highlighting (`PreRenderer` above) rather than a plain code block.
export function Markdown({ children, className, repoId, basePath = "", refName = "", repoPath }: { children: string; className?: string; repoId?: string; basePath?: string; refName?: string; repoPath?: string }) {
  return (
    <div
      className={`leading-relaxed [&_a]:underline [&_a]:underline-offset-2 [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_code]:py-0.5 [&_code]:font-mono [&_li]:my-0.5 [&_p]:my-1.5 [&_ul]:my-1.5 [&_ul]:list-disc [&_ul]:pl-5 first:[&_p]:mt-0 last:[&_p]:mb-0 [&_table]:my-3 [&_table]:w-full [&_table]:border-collapse [&_table]:text-sm [&_thead]:border-b [&_th]:h-9 [&_th]:px-2.5 [&_th]:text-left [&_th]:font-medium [&_tbody_tr]:border-b [&_td]:px-2.5 [&_td]:py-1.5 [&_pre_code]:rounded-none [&_pre_code]:bg-transparent [&_pre_code]:p-0 ${className ?? ""}`}
    >
      <ReactMarkdown remarkPlugins={[remarkGfm]} components={{ pre: PreRenderer, a: (props) => <MarkdownAnchor {...props} repoId={repoId} basePath={basePath} refName={refName} repoPath={repoPath} /> }}>
        {children}
      </ReactMarkdown>
    </div>
  );
}
