import ReactMarkdown from "react-markdown";

/// Renders a check-run's `details_json.summary` (P2-10's own
/// `draft_failure_summary` already produces real markdown -- bold
/// headers, backtick-quoted `file:line` spans, bullet lists, a
/// `[View details](url)` link) as actual markdown, not raw text --
/// found live: a multi-bullet summary read as one run-on line without
/// this. `react-markdown` never renders raw HTML embedded in its input
/// unless a rehype-raw-style plugin is added (none is here), so this
/// stays safe for CI-authored, untrusted-ish content by construction,
/// not by an extra sanitization step.
export function Markdown({ children, className }: { children: string; className?: string }) {
  return (
    <div
      className={`leading-relaxed [&_a]:underline [&_a]:underline-offset-2 [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_code]:py-0.5 [&_code]:font-mono [&_li]:my-0.5 [&_p]:my-1.5 [&_ul]:my-1.5 [&_ul]:list-disc [&_ul]:pl-5 first:[&_p]:mt-0 last:[&_p]:mb-0 ${className ?? ""}`}
    >
      <ReactMarkdown>{children}</ReactMarkdown>
    </div>
  );
}
