import { useEffect, useState } from "react";
import { Check, Copy } from "lucide-react";
import { getOrg } from "@/api";
import { config } from "@/config";
import { Button } from "@/components/ui/button";

function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <Button
      variant="ghost"
      size="sm"
      className="absolute top-1.5 right-1.5 h-6 w-6 p-0"
      onClick={() => {
        void navigator.clipboard.writeText(text);
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      }}
    >
      {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
    </Button>
  );
}

function CodeBlock({ code }: { code: string }) {
  return (
    <div className="relative">
      <pre className="overflow-x-auto rounded-md bg-muted p-3 pr-9 font-mono text-xs whitespace-pre-wrap">{code}</pre>
      <CopyButton text={code} />
    </div>
  );
}

/// GitHub's own "Quick setup" empty-repository page, the same shape --
/// shown only at a repo's own root once `browse.rs`'s "no commits yet"
/// 404 is the reason (checked by the caller, `RepoBrowsePage`), never
/// for a genuinely wrong sub-path. The real clone URL is built from
/// this repo's own org path (`GET /orgs/{id}` for an org-scoped repo,
/// dots replaced with slashes, matching `resolve_org_qualified_path`'s
/// own real address format) or just its own path for an org-less one --
/// falls back to a generic placeholder when `repoPath` isn't known
/// (e.g. a direct link/bookmark with no router state), the same "no
/// GET /repos/{id} yet" scope limit UI-1c's own friendly-name fallback
/// already accepted.
export function EmptyRepoSetup({ repoPath, orgId }: { repoPath?: string; orgId?: string }) {
  const [cloneUrl, setCloneUrl] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    if (!repoPath) return;
    if (!orgId) {
      setCloneUrl(`${config.apiBaseUrl}/${repoPath}.git`);
      return;
    }
    getOrg(orgId)
      .then((org) => {
        if (!cancelled) setCloneUrl(`${config.apiBaseUrl}/${org.path.replace(/\./g, "/")}/${repoPath}.git`);
      })
      .catch(() => {
        if (!cancelled) setCloneUrl(`${config.apiBaseUrl}/${repoPath}.git`);
      });
    return () => {
      cancelled = true;
    };
  }, [repoPath, orgId]);

  const url = cloneUrl ?? "<clone URL>";
  const projectName = repoPath ?? "my-project";

  return (
    <div className="rounded-lg border p-6">
      <h2 className="mb-1 text-base font-medium">Quick setup</h2>
      <p className="mb-4 text-sm text-muted-foreground">This repository is empty. Get started by pushing an existing repository, or creating a new one.</p>

      <div className="mb-6">
        <CodeBlock code={url} />
      </div>

      <h3 className="mb-1.5 text-sm font-medium">…or create a new repository on the command line</h3>
      <div className="mb-6">
        <CodeBlock
          code={`echo "# ${projectName}" >> README.md\ngit init\ngit add README.md\ngit commit -m "first commit"\ngit branch -M main\ngit remote add origin ${url}\ngit push -u origin main`}
        />
      </div>

      <h3 className="mb-1.5 text-sm font-medium">…or push an existing repository from the command line</h3>
      <CodeBlock code={`git remote add origin ${url}\ngit branch -M main\ngit push -u origin main`} />
    </div>
  );
}
