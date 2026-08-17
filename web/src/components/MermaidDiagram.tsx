import { useEffect, useId, useState } from "react";
import mermaid from "mermaid";

let initialized = false;
function ensureInitialized() {
  if (!initialized) {
    mermaid.initialize({ startOnLoad: false, theme: "neutral", securityLevel: "strict" });
    initialized = true;
  }
}

/// UI-1e: real client-side Mermaid rendering for a ```mermaid fenced
/// block inside a rendered markdown file -- `mermaid` has first-party JS
/// support (no server round-trip needed, unlike PlantUML, which is
/// deferred pending its own self-hosted-render-server decision so repo
/// content never has to leave this platform's own stack). `securityLevel:
/// "strict"` keeps `mermaid.render`'s own HTML-escaping/sanitizing on,
/// since diagram source here comes from a real repo's own tracked files,
/// not necessarily content this browsing user authored themselves.
export function MermaidDiagram({ code }: { code: string }) {
  const rawId = useId();
  const id = `mermaid-${rawId.replace(/[^a-zA-Z0-9]/g, "")}`;
  const [svg, setSvg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    ensureInitialized();
    let cancelled = false;
    setSvg(null);
    setError(null);

    (async () => {
      try {
        const result = await mermaid.render(id, code);
        if (!cancelled) setSvg(result.svg);
      } catch (e) {
        if (!cancelled) setError(e instanceof Error ? e.message : String(e));
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [id, code]);

  if (error) {
    return (
      <pre className="my-2 overflow-x-auto rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive">
        Failed to render diagram: {error}
      </pre>
    );
  }
  if (!svg) {
    return <div className="my-2 text-xs text-muted-foreground">Rendering diagram…</div>;
  }
  // mermaid.render's own output -- real, sanitized-by-construction SVG
  // (securityLevel: "strict" above), the same "trust this library's own
  // sanitized markup" reasoning `RepoBrowsePage`'s shiki-highlighted
  // `dangerouslySetInnerHTML` already relies on.
  return <div className="my-2 overflow-x-auto [&_svg]:mx-auto" dangerouslySetInnerHTML={{ __html: svg }} />;
}
