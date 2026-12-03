/// A short, human-scale size (GitVerse/GitHub's own blob-header
/// convention) -- this repo only ever deals in individual file blobs,
/// never anything large enough to need MB/GB tiers.
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}

/// Compact relative time ("2 hours ago"); anything older than a week
/// falls back to a plain date -- the scan-friendly form of the same real
/// timestamp the row carries (extracted from RepoListPage so the
/// conversations list and future pages speak the same time language).
export function timeAgo(date: Date, locale: string): string {
  const diff = date.getTime() - Date.now();
  const abs = Math.abs(diff);
  const rtf = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
  if (abs < 3_600_000) return rtf.format(Math.round(diff / 60_000), "minute");
  if (abs < 86_400_000) return rtf.format(Math.round(diff / 3_600_000), "hour");
  if (abs < 7 * 86_400_000) return rtf.format(Math.round(diff / 86_400_000), "day");
  return date.toLocaleDateString(locale);
}
