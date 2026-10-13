// The gist of a change for its card: the first section of its proposal.md -- the
// "Why" -- without the title and without later sections. Pure, so a test can run
// it over the real proposals of this repository.

/// Whole paragraphs from the opening section of `markdown`, up to about
/// `maxChars`; a first paragraph longer than that is cut at a sentence end.
/// Returns "" when the proposal has no body text.
export function proposalSummary(markdown: string, maxChars = 700): string {
  const lines = markdown.replace(/\r\n?/g, "\n").split("\n");
  let i = 0;
  while (i < lines.length && lines[i]!.trim() === "") i += 1;
  // The document title.
  if (/^#\s/.test(lines[i] ?? "")) i += 1;
  // A heading straight after the title opens the section we want ("## Why").
  while (i < lines.length && lines[i]!.trim() === "") i += 1;
  if (/^#{2,}\s/.test(lines[i] ?? "")) i += 1;

  const body: string[] = [];
  let inFence = false;
  for (; i < lines.length; i += 1) {
    const line = lines[i]!;
    if (/^\s*(```|~~~)/.test(line)) inFence = !inFence;
    if (!inFence && /^#{1,6}\s/.test(line)) break;
    body.push(line);
  }

  const paragraphs = body.join("\n").split(/\n{2,}/).map((p) => p.trim()).filter(Boolean);
  const picked: string[] = [];
  let length = 0;
  for (const paragraph of paragraphs) {
    // Prose only: the first list (and the lead-in before it) is left for the full proposal.
    if (picked.length > 0 && (length + paragraph.length > maxChars || /^([-*+]|\d+\.)\s/.test(paragraph))) break;
    picked.push(paragraph);
    length += paragraph.length;
  }
  // A paragraph that ends in ":" introduces a list we did not take.
  while (picked.length > 1 && picked[picked.length - 1]!.endsWith(":")) picked.pop();
  let text = picked.join("\n\n");
  // The same lead-in as the last sentence of a lone paragraph.
  if (text.endsWith(":")) {
    const cut = Math.max(text.lastIndexOf(". "), text.lastIndexOf(".\n"));
    if (cut > 0) text = text.slice(0, cut + 1);
  }
  if (text.length <= maxChars) return text;
  const head = text.slice(0, maxChars);
  const sentence = Math.max(head.lastIndexOf(". "), head.lastIndexOf("? "), head.lastIndexOf("! "));
  return (sentence > maxChars / 2 ? head.slice(0, sentence + 1) : head.replace(/\s+\S*$/, "")) + (sentence > maxChars / 2 ? "" : "…");
}
