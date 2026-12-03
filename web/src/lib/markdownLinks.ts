/**
 * Resolves a relative Markdown link against the directory currently being
 * rendered in the repository browser. Returns `null` for external/protocol
 * links, leaving those links as ordinary anchors. Path segments are encoded
 * individually so repository paths keep their slash separators, while `..`
 * can never escape the repository root.
 */
export function resolveMarkdownRepoHref(href: string, repoId: string, basePath: string, refName: string): string | null {
  if (!href || href.startsWith("#") || /^[a-z][a-z\d+.-]*:/i.test(href) || href.startsWith("//")) return null;

  const hashIndex = href.indexOf("#");
  const beforeHash = hashIndex >= 0 ? href.slice(0, hashIndex) : href;
  const hash = hashIndex >= 0 ? href.slice(hashIndex) : "";
  const queryIndex = beforeHash.indexOf("?");
  const rawPath = queryIndex >= 0 ? beforeHash.slice(0, queryIndex) : beforeHash;
  const query = queryIndex >= 0 ? beforeHash.slice(queryIndex + 1) : "";
  if (!rawPath) return null;
  const inputSegments = (rawPath.startsWith("/") ? rawPath.slice(1) : `${basePath}/${rawPath}`).split("/");
  const segments: string[] = [];
  for (const segment of inputSegments) {
    if (!segment || segment === ".") continue;
    if (segment === "..") {
      if (segments.length === 0) return null;
      segments.pop();
    } else {
      segments.push(segment);
    }
  }
  if (segments.length === 0) return null;

  const encodedPath = segments.map((segment) => encodeURIComponent(segment)).join("/");
  const route = rawPath.endsWith("/") ? "tree" : "blob";
  const hasRefQuery = /(^|&)ref=/.test(query);
  const refQuery = refName && !hasRefQuery ? `${query ? "&" : "?"}ref=${encodeURIComponent(refName)}` : "";
  return `/repos/${repoId}/${route}/${encodedPath}${query ? `?${query}` : ""}${refQuery}${hash}`;
}
