import mermaid from "mermaid";

let initialized = false;
/// The one place `mermaid.initialize` is ever called, shared by
/// `MermaidDiagram` and `ArchitectureDiagram` (task 8a-6's own `S-12`
/// concern) so `securityLevel: "strict"` has exactly one line in the
/// whole codebase that could ever weaken it -- pulled into its own
/// module rather than re-exported from a component file, since a
/// component file re-exporting a plain function breaks Fast Refresh
/// (oxlint's own `react(only-export-components)` rule).
export function ensureInitialized() {
  if (!initialized) {
    mermaid.initialize({ startOnLoad: false, theme: "neutral", securityLevel: "strict" });
    initialized = true;
  }
}
