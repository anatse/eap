import { useEffect, useId, useRef, useState } from "react";
import mermaid from "mermaid";
import { ensureInitialized } from "../lib/mermaidInit";

/// One node of an `architecture::diagram::render` result: the synthetic
/// id mermaid assigned the node's own DOM group, and the `href` this
/// component wraps that node in -- computed backend-side by
/// `architecture::diagram::node_href`, from the synthetic id *alone*
/// (task 8a-6, `ARCHITECTURE.md` §4.14, plan §10.3). Nothing on this
/// side ever builds or edits an `href`.
export interface ArchitectureDiagramNode {
  id: string;
  href: string;
}

/// Renders the C4-styled architecture diagram. The backend already did
/// the security-relevant work -- `architecture::diagram::render`
/// produced mermaid source with synthetic node ids and escaped labels
/// (§10.4, so a name like `A"] --> Evil["` can't smuggle a new node/edge
/// into the graph), and `architecture::diagram::node_href` computed each
/// node's `href` from its synthetic id alone, never from any field the
/// file controls (§10.3). This component's own job is mechanical: render
/// that source through the same strict-mode `mermaid.render`
/// `MermaidDiagram` uses, then walk the resulting SVG to wrap each node
/// in an `<a>` using *only* the `href` it was handed -- never anything
/// read back out of the rendered markup or the diagram source itself.
///
/// `securityLevel: "strict"` is never touched here — this shares
/// `../lib/mermaidInit`'s `ensureInitialized` with `MermaidDiagram`, the
/// one place that setting is ever written, rather than calling
/// `mermaid.initialize` with a second, potentially-drifted copy of the
/// options (`S-12`;
/// `web/` has no JS test runner configured yet to assert this
/// automatically — a real, named gap, not an oversight: see
/// `tasks/phase-8-context.md`'s 2026-08-25 entry).
export function ArchitectureDiagram({ mermaidSource, nodes }: { mermaidSource: string; nodes: ArchitectureDiagramNode[] }) {
  const rawId = useId();
  const id = `arch-diagram-${rawId.replace(/[^a-zA-Z0-9]/g, "")}`;
  const containerRef = useRef<HTMLDivElement>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    ensureInitialized();
    let cancelled = false;
    setError(null);

    (async () => {
      try {
        const result = await mermaid.render(id, mermaidSource);
        if (cancelled || !containerRef.current) return;
        // Same trust boundary `MermaidDiagram`'s own `dangerouslySetInnerHTML`
        // already relies on: `mermaid.render`'s output under
        // `securityLevel: "strict"`, not raw file content.
        containerRef.current.innerHTML = result.svg;

        const svg = containerRef.current.querySelector("svg");
        if (!svg) return;
        for (const node of nodes) {
          // mermaid's own real flowchart DOM convention (mermaid 11,
          // confirmed live in a real browser, not just read off older
          // docs): a node's rendered `<g>` gets
          // `id="<mermaid render id>-flowchart-<nodeId>-<counter>"` --
          // the render id this component's own `mermaid.render(id, ...)`
          // call passed in prefixes it, so a *prefix* match on
          // `flowchart-<nodeId>-` never matches anything. A substring
          // match, anchored on both sides of `<nodeId>`, tolerates both
          // the render-id prefix and the trailing counter without this
          // component needing to know either.
          const target = svg.querySelector(`[id*="-flowchart-${CSS.escape(node.id)}-"]`);
          if (!target?.parentNode) continue;
          const anchor = document.createElementNS("http://www.w3.org/2000/svg", "a");
          anchor.setAttribute("href", node.href);
          target.parentNode.insertBefore(anchor, target);
          anchor.appendChild(target);
        }
      } catch (e) {
        if (!cancelled) setError(e instanceof Error ? e.message : String(e));
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [id, mermaidSource, nodes]);

  if (error) {
    return (
      <pre className="my-2 overflow-x-auto rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive">
        Failed to render architecture diagram: {error}
      </pre>
    );
  }
  return <div ref={containerRef} className="my-2 overflow-x-auto [&_svg]:mx-auto" />;
}
