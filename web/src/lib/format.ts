/// A short, human-scale size (GitVerse/GitHub's own blob-header
/// convention) -- this repo only ever deals in individual file blobs,
/// never anything large enough to need MB/GB tiers.
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}
