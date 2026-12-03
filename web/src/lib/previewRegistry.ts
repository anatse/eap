import { DocxPreview, ImagePreview, PdfPreview, XlsxPreview } from "@/lib/previewViewers";

/// UI-20: an extensible predicate -> component registry for blob preview,
/// in place of `RepoBrowsePage`'s old static "no preview available" wall
/// for every binary file. Deliberately a plain array with a `register`
/// function, not a class hierarchy or a dynamic-module-loading system --
/// this codebase avoids speculative infrastructure ("no premature
/// abstraction"), and a lookup table is the whole of what "a new file
/// type is a new registry entry, not a `RepoBrowsePage` edit" needs.
/// Checked in registration order, first match wins -- `registerPreviewer`
/// unshifts, so a later, more specific registration can override an
/// earlier, broader one.
export interface PreviewerEntry {
  /// Matched against the blob's repo-relative path (case-insensitive
  /// extension match for every built-in).
  test: (path: string) => boolean;
  Viewer: React.ComponentType<{ blob: Blob }>;
}

const registry: PreviewerEntry[] = [
  { test: (p) => /\.(png|jpe?g|gif|webp|svg|bmp|ico|avif)$/i.test(p), Viewer: ImagePreview },
  { test: (p) => /\.pdf$/i.test(p), Viewer: PdfPreview },
  { test: (p) => /\.docx$/i.test(p), Viewer: DocxPreview },
  { test: (p) => /\.xlsx$/i.test(p), Viewer: XlsxPreview },
  // .pptx is a named scope cut (tasks/new_features_plan.md, UI-20): no
  // comparable lightweight browser-side renderer exists -- falls through
  // to `BlobPreview`'s own "no preview, download" fallback rather than
  // shipping something half-built.
];

export function findPreviewer(path: string): PreviewerEntry | undefined {
  return registry.find((entry) => entry.test(path));
}

/// The extension point this task's own DoD asks for: a new file type is
/// a new call here, not a `RepoBrowsePage`/registry-array edit. Prepends,
/// so a later registration can shadow an earlier, broader `test`.
export function registerPreviewer(entry: PreviewerEntry): void {
  registry.unshift(entry);
}
