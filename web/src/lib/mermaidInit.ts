import mermaid from "mermaid";

let initializedTheme: string | null = null;

/// The app's theme lives in the root element's `dark` class (set in
/// `main.tsx`, no runtime toggle exists yet).
export function currentMermaidTheme(): "dark" | "neutral" {
  return document.documentElement.classList.contains("dark") ? "dark" : "neutral";
}

/// The one place `mermaid.initialize` is ever called, shared by
/// `MermaidDiagram` and `ArchitectureDiagram` (task 8a-6's own `S-12`
/// concern) so `securityLevel: "strict"` has exactly one line in the
/// whole codebase that could ever weaken it -- pulled into its own
/// module rather than re-exported from a component file, since a
/// component file re-exporting a plain function breaks Fast Refresh
/// (oxlint's own `react(only-export-components)` rule).
///
/// Theme-aware (user-reported: mermaid's "neutral" theme paints solid
/// white node boxes and pale sticker-like edge labels that glare on the
/// dark surfaces). The dark mapping keeps the app's own calm graphite
/// tones -- nodes read as cards, edge labels sit on the page background
/// instead of white stickers, and the base font size comes up to a
/// readable 15px. Re-initializing with the same theme is a no-op; a
/// theme flip re-initializes once.
export function ensureInitialized() {
  const theme = currentMermaidTheme();
  if (initializedTheme === theme) return;
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    theme,
    darkMode: theme === "dark",
    themeVariables:
      theme === "dark"
        ? {
            fontSize: "15px",
            fontFamily: "'Geist Variable', sans-serif",
            primaryColor: "#232c3a",
            primaryTextColor: "#dde3ec",
            primaryBorderColor: "#46536a",
            lineColor: "#5b6a7d",
            textColor: "#d8dee7",
            secondaryColor: "#1f2733",
            tertiaryColor: "#1a202a",
            edgeLabelBackground: "#181e27",
            clusterBkg: "#1a202a",
            clusterBorder: "#242c39",
          }
        : { fontSize: "14px" },
  });
  initializedTheme = theme;
}
