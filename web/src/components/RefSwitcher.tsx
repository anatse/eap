import { useEffect, useState } from "react";
import { GitBranch, Tag } from "lucide-react";
import { getRefs, type RefInfo } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

/// A branch/tag short name (`"main"`, not `"refs/heads/main"`) -- the
/// same short form `browse.rs::resolve_ref`/`history.rs` accept in their
/// own `ref` query param, so a value straight out of this component's
/// `onChange` needs no translation before being handed to `getTree`/
/// `getBlob`/`getCommits`.
function shortName(fullRefName: string): string {
  return fullRefName.replace(/^refs\/(heads|tags)\//, "");
}

/// `currentRef` empty means "the repository's own default branch" (the
/// same convention every backend route already uses). UI-14/NF-16:
/// `RefInfo.is_default` now names which real branch that resolves to, so
/// the placeholder shows its real name (`"main"`) instead of the vague
/// `"default branch"` this component used to fall back to before that
/// field existed -- and the same branch gets a real "default" badge in
/// the dropdown list, not just an implicit placeholder.
export function RefSwitcher({ repoId, currentRef, onChange }: { repoId: string; currentRef: string; onChange: (ref: string) => void }) {
  const [refs, setRefs] = useState<RefInfo[] | null>(null);

  useEffect(() => {
    let cancelled = false;
    getRefs(repoId)
      .then((r) => {
        if (!cancelled) setRefs(r);
      })
      .catch(() => {
        if (!cancelled) setRefs([]);
      });
    return () => {
      cancelled = true;
    };
  }, [repoId]);

  const branches = (refs ?? []).filter((r) => r.name.startsWith("refs/heads/"));
  const tags = (refs ?? []).filter((r) => r.name.startsWith("refs/tags/"));
  const defaultBranchName = branches.find((r) => r.is_default)?.name;

  return (
    <Select value={currentRef || undefined} onValueChange={onChange} disabled={refs === null}>
      <SelectTrigger size="sm" className="w-[180px]">
        <GitBranch className="size-3.5 text-muted-foreground" />
        <SelectValue placeholder={currentRef || (defaultBranchName ? shortName(defaultBranchName) : "default branch")} />
      </SelectTrigger>
      <SelectContent>
        {branches.map((r) => (
          <SelectItem key={r.name} value={shortName(r.name)}>
            <GitBranch className="size-3.5 text-muted-foreground" />
            {shortName(r.name)}
            {r.is_default && (
              // `aria-hidden`: purely a visual annotation -- without it,
              // this badge's own text becomes part of the option's
              // accessible name (e.g. "main" -> "main default"), breaking
              // every exact-name `getByRole("option", { name: ... })`
              // query elsewhere in this app's own e2e suite (found live:
              // `history.spec.ts`'s existing "main", exact: true query
              // stopped matching the instant this badge was added).
              <Badge aria-hidden="true" variant="outline" className="ml-1.5 px-1 py-0 text-[0.65rem] leading-4">
                default
              </Badge>
            )}
          </SelectItem>
        ))}
        {tags.map((r) => (
          <SelectItem key={r.name} value={shortName(r.name)}>
            <Tag className="size-3.5 text-muted-foreground" />
            {shortName(r.name)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
