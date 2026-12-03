import { Component, useEffect, useState, type ReactNode } from "react";
import { Skeleton } from "@/components/ui/skeleton";

function objectUrlFor(blob: Blob): string {
  return URL.createObjectURL(blob);
}

export function ImagePreview({ blob }: { blob: Blob }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    const u = objectUrlFor(blob);
    setUrl(u);
    return () => URL.revokeObjectURL(u);
  }, [blob]);
  if (!url) return null;
  // eslint-disable-next-line jsx-a11y/alt-text -- decorative, the
  // filename is already shown in the page's own breadcrumb above this.
  return <img src={url} className="mx-auto max-h-[80vh] max-w-full rounded-md border" />;
}

export function PdfPreview({ blob }: { blob: Blob }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    const u = objectUrlFor(blob);
    setUrl(u);
    return () => URL.revokeObjectURL(u);
  }, [blob]);
  if (!url) return null;
  // The browser's own native PDF viewer, not a bundled PDF.js -- zero
  // added runtime weight, and every evergreen browser this app already
  // targets (Chromium/Firefox, `playwright.config.ts`) ships one.
  return <iframe src={url} title="PDF preview" className="h-[80vh] w-full rounded-md border" />;
}

/// Wraps converted HTML (`mammoth`'s docx output, or a hand-built table
/// for `exceljs`'s sheet data) in a minimal standalone document and
/// renders it inside a **fully sandboxed** `iframe srcDoc` -- untrusted
/// repo content, never `dangerouslySetInnerHTML`'d straight into this
/// app's own DOM/CSS/JS context. An empty `sandbox` attribute (no
/// `allow-scripts`, no `allow-same-origin`) is the most restrictive
/// setting the platform offers: the frame cannot execute script at all,
/// regardless of what a malformed or adversarial document contains.
function SandboxedHtmlPreview({ html }: { html: string }) {
  const doc = `<!doctype html><html><head><meta charset="utf-8"><style>
    body { font-family: ui-sans-serif, system-ui, sans-serif; font-size: 14px; line-height: 1.5; padding: 1rem 1.25rem; color: #0f172a; background: #fff; }
    table { border-collapse: collapse; width: max-content; max-width: 100%; }
    td, th { border: 1px solid #e2e8f0; padding: 4px 8px; }
    img { max-width: 100%; }
  </style></head><body>${html}</body></html>`;
  return <iframe sandbox="" srcDoc={doc} title="Document preview" className="h-[80vh] w-full rounded-md border bg-white" />;
}

function PreviewSkeleton() {
  return <Skeleton className="h-[40vh] w-full rounded-md" />;
}

export function PreviewFailed({ message }: { message: string }) {
  return <div className="rounded-md border px-4 py-6 text-center text-sm text-muted-foreground">{message}</div>;
}

export function DocxPreview({ blob }: { blob: Blob }) {
  const [html, setHtml] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setHtml(null);
    setFailed(false);
    (async () => {
      const arrayBuffer = await blob.arrayBuffer();
      const mammoth = await import("mammoth");
      const result = await mammoth.convertToHtml({ arrayBuffer });
      if (!cancelled) setHtml(result.value);
    })().catch(() => {
      if (!cancelled) setFailed(true);
    });
    return () => {
      cancelled = true;
    };
  }, [blob]);

  if (failed) return <PreviewFailed message="Couldn't render this document." />;
  if (html === null) return <PreviewSkeleton />;
  return <SandboxedHtmlPreview html={html} />;
}

function escapeHtml(value: string): string {
  return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

/// `exceljs`'s own cell `.text`/`.value` is whatever the sheet stored
/// (string, number, a rich-text run array, a formula-result object, a
/// `Date`) -- normalized to a plain display string rather than trusting
/// `String(value)` to do something sensible for every one of those.
function cellText(value: unknown): string {
  if (value === null || value === undefined) return "";
  if (value instanceof Date) return value.toLocaleDateString();
  if (typeof value === "object" && "text" in value) return String((value as { text: unknown }).text);
  if (typeof value === "object" && "result" in value) return String((value as { result: unknown }).result);
  return String(value);
}

export function XlsxPreview({ blob }: { blob: Blob }) {
  const [html, setHtml] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setHtml(null);
    setFailed(false);
    (async () => {
      const arrayBuffer = await blob.arrayBuffer();
      const ExcelJS = (await import("exceljs")).default;
      const workbook = new ExcelJS.Workbook();
      await workbook.xlsx.load(arrayBuffer);
      const sheet = workbook.worksheets[0];
      if (!sheet) throw new Error("no worksheet in this workbook");
      const rows: string[] = [];
      sheet.eachRow((row) => {
        // `.values` is 1-indexed with a leading empty slot -- `slice(1)`
        // drops it rather than rendering a phantom leading column.
        const cells = (row.values as unknown[]).slice(1).map((v) => `<td>${escapeHtml(cellText(v))}</td>`);
        rows.push(`<tr>${cells.join("")}</tr>`);
      });
      if (!cancelled) setHtml(`<table>${rows.join("")}</table>`);
    })().catch(() => {
      if (!cancelled) setFailed(true);
    });
    return () => {
      cancelled = true;
    };
  }, [blob]);

  if (failed) return <PreviewFailed message="Couldn't render this spreadsheet." />;
  if (html === null) return <PreviewSkeleton />;
  return <SandboxedHtmlPreview html={html} />;
}

interface BoundaryState {
  failed: boolean;
}

/// `mammoth`/`exceljs` parsing a malformed or adversarial file can throw
/// synchronously inside `convertToHtml`/`.load` -- caught already, above,
/// via each viewer's own `.catch`. This boundary is the second, cheaper
/// line of defense for anything a viewer's `useEffect` doesn't catch
/// (e.g. a render-time throw), so one bad blob can't blank the whole
/// page the way an uncaught render error otherwise would.
export class PreviewErrorBoundary extends Component<{ children: ReactNode }, BoundaryState> {
  state: BoundaryState = { failed: false };

  static getDerivedStateFromError(): BoundaryState {
    return { failed: true };
  }

  render() {
    if (this.state.failed) return <PreviewFailed message="Couldn't render a preview for this file." />;
    return this.props.children;
  }
}
