import type { ReactNode } from "react";
import { isValidElement } from "react";
import ReactMarkdown from "react-markdown";
import { MermaidDiagram } from "@/components/MermaidDiagram";

function codeText(children: ReactNode): string {
  const raw = Array.isArray(children) ? children.join("") : children;
  return String(raw ?? "").replace(/\n$/, "");
}

/// Overrides `pre` rather than `code`: a fenced code block renders as
/// `<pre><code className="language-xxx">`, and a Mermaid diagram (a real
/// `<div>`+`<svg>`, not a `<code>` span) needs to replace that whole
/// `<pre>` wrapper, not nest block content inside it.
function PreWithMermaid({ children }: { children?: ReactNode }) {
  const child = Array.isArray(children) ? children[0] : children;
  if (isValidElement<{ className?: string; children?: ReactNode }>(child)) {
    const match = /language-(\w+)/.exec(child.props.className ?? "");
    if (match?.[1] === "mermaid") {
      return <MermaidDiagram code={codeText(child.props.children)} />;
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
/// UI-1e: also reused for real repo files (`RepoBrowsePage`'s own
/// markdown preview toggle), where a ```mermaid fenced block renders as
/// a real diagram (`PreWithMermaid` above) rather than a plain code
/// block.
export function Markdown({ children, className }: { children: string; className?: string }) {
  return (
    <div
      className={`leading-relaxed [&_a]:underline [&_a]:underline-offset-2 [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_code]:py-0.5 [&_code]:font-mono [&_li]:my-0.5 [&_p]:my-1.5 [&_ul]:my-1.5 [&_ul]:list-disc [&_ul]:pl-5 first:[&_p]:mt-0 last:[&_p]:mb-0 ${className ?? ""}`}
    >
      <ReactMarkdown components={{ pre: PreWithMermaid }}>{children}</ReactMarkdown>
    </div>
  );
}
