import { useEffect, useState, type AnchorHTMLAttributes, type ReactNode } from "react";
import { isValidElement } from "react";
import { Check, Copy } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { useTranslation } from "react-i18next";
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
  // An app-internal absolute path (e.g. a manual page's cross-link, already
  // rewritten to `/docs/...`) -- keep it a client-side navigation, not a
  // full reload. An external URL or a bare `#anchor` stays a plain <a>.
  if ((href ?? "").startsWith("/")) {
    return <Link to={href ?? ""}>{children}</Link>;
  }
  return <a href={href} {...props}>{children}</a>;
}

/// User-reported: fenced code blocks had no way to copy the code short of
/// selecting it by hand. Wraps whatever rendered block (the plain
/// pre-shiki fallback, the shiki-highlighted markup, or an untagged
/// fence) in a `relative` box with a small button that fades in on
/// hover/focus -- `code` is always the raw text, independent of whatever
/// markup `children` renders as, so the copy is exact even once shiki
/// has replaced the DOM.
function CodeBlock({ code, children }: { code: string; children: ReactNode }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);

  return (
    <div className="group/code relative my-2">
      {children}
      <button
        type="button"
        onClick={() => {
          void navigator.clipboard.writeText(code).then(() => {
            setCopied(true);
            window.setTimeout(() => setCopied(false), 1500);
          });
        }}
        className="absolute right-2 top-2 rounded-md border bg-background/90 p-1.5 text-muted-foreground opacity-0 shadow-sm transition-opacity hover:text-foreground focus-visible:opacity-100 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring group-hover/code:opacity-100"
        aria-label={copied ? t("markdown.copied") : t("markdown.copy_code")}
        title={copied ? t("markdown.copied") : t("markdown.copy_code")}
      >
        {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
      </button>
    </div>
  );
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
      <CodeBlock code={code}>
        <pre className="overflow-x-auto rounded-md bg-muted p-3 text-xs">
          <code>{code}</code>
        </pre>
      </CodeBlock>
    );
  }
  // shiki's own `codeToHtml` output -- real, sanitized-by-construction
  // syntax-highlighted markup, the same trust this file's own Mermaid
  // rendering and `RepoBrowsePage`'s blob viewer already place in it.
  return (
    <CodeBlock code={code}>
      <div className="[&_pre]:overflow-x-auto [&_pre]:rounded-md [&_pre]:p-3 [&_pre]:text-xs" dangerouslySetInnerHTML={{ __html: html }} />
    </CodeBlock>
  );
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
    return (
      <CodeBlock code={codeText(child.props.children)}>
        <pre>{children}</pre>
      </CodeBlock>
    );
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
      className={`leading-relaxed [&_a]:text-blue-700 [&_a]:underline [&_a]:underline-offset-2 dark:[&_a]:text-blue-400 [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_code]:py-0.5 [&_code]:font-mono [&_li]:my-0.5 [&_ol]:my-1.5 [&_ol]:list-decimal [&_ol]:pl-5 [&_p]:my-1.5 [&_ul]:my-1.5 [&_ul]:list-disc [&_ul]:pl-5 first:[&_p]:mt-0 last:[&_p]:mb-0 [&_h1]:mt-6 [&_h1]:mb-3 [&_h1]:border-b [&_h1]:pb-2 [&_h1]:text-2xl [&_h1]:font-semibold first:[&_h1]:mt-0 [&_h2]:mt-5 [&_h2]:mb-2 [&_h2]:border-b [&_h2]:pb-1 [&_h2]:text-xl [&_h2]:font-semibold first:[&_h2]:mt-0 [&_h3]:mt-4 [&_h3]:mb-2 [&_h3]:text-lg [&_h3]:font-semibold [&_h4]:mt-3 [&_h4]:mb-1 [&_h4]:text-base [&_h4]:font-semibold [&_h5]:mt-2 [&_h5]:mb-1 [&_h5]:text-sm [&_h5]:font-semibold [&_h6]:mt-2 [&_h6]:mb-1 [&_h6]:text-sm [&_h6]:font-semibold [&_h6]:text-muted-foreground [&_table]:my-3 [&_table]:w-full [&_table]:border-collapse [&_table]:text-sm [&_thead]:border-b [&_th]:h-9 [&_th]:px-2.5 [&_th]:text-left [&_th]:font-medium [&_tbody_tr]:border-b [&_td]:px-2.5 [&_td]:py-1.5 [&_pre_code]:rounded-none [&_pre_code]:bg-transparent [&_pre_code]:p-0 ${className ?? ""}`}
    >
      <ReactMarkdown remarkPlugins={[remarkGfm]} components={{ pre: PreRenderer, a: (props) => <MarkdownAnchor {...props} repoId={repoId} basePath={basePath} refName={refName} repoPath={repoPath} /> }}>
        {children}
      </ReactMarkdown>
    </div>
  );
}
