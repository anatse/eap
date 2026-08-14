import { useEffect, useState } from "react";
import { GitBranch, Tag } from "lucide-react";
import { getRefs, type RefInfo } from "@/api";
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
/// same convention every backend route already uses) -- shown as a
/// placeholder rather than a real selectable option, since there is no
/// endpoint that names which real ref the default actually resolves to.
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

  return (
    <Select value={currentRef || undefined} onValueChange={onChange} disabled={refs === null}>
      <SelectTrigger size="sm" className="w-[180px]">
        <GitBranch className="size-3.5 text-muted-foreground" />
        <SelectValue placeholder={currentRef || "default branch"} />
      </SelectTrigger>
      <SelectContent>
        {branches.map((r) => (
          <SelectItem key={r.name} value={shortName(r.name)}>
            <GitBranch className="size-3.5 text-muted-foreground" />
            {shortName(r.name)}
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
