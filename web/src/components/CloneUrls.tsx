import { useEffect, useState } from "react";
import { Check, Copy } from "lucide-react";
import { buildCloneUrls, resolveRepoAddress } from "@/lib/cloneUrl";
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

/// GitHub-style HTTPS/SSH clone-URL toggle, shared by `EmptyRepoSetup`
/// (a genuinely empty repo's own "Quick setup" panel) and
/// `RepoBrowsePage`'s new "Code" button (UI-7) -- the org-qualified
/// address resolution used to live duplicated in `EmptyRepoSetup` alone;
/// now shared via `@/lib/cloneUrl` so both places build the identical
/// URL. `onUrlChange` lets a caller (like `EmptyRepoSetup`'s own
/// command-line snippets) track whichever protocol is currently selected,
/// rather than hardcoding HTTPS.
export function CloneUrls({
  repoPath,
  orgId,
  onUrlChange,
}: {
  repoPath?: string;
  orgId?: string;
  onUrlChange?: (url: string) => void;
}) {
  const [urls, setUrls] = useState<{ https: string; ssh: string } | null>(null);
  const [protocol, setProtocol] = useState<"https" | "ssh">("https");

  useEffect(() => {
    let cancelled = false;
    if (!repoPath) return;
    resolveRepoAddress(repoPath, orgId).then((address) => {
      if (!cancelled) setUrls(buildCloneUrls(address));
    });
    return () => {
      cancelled = true;
    };
  }, [repoPath, orgId]);

  const url = urls ? urls[protocol] : "<clone URL>";

  useEffect(() => {
    onUrlChange?.(url);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [url]);

  return (
    <div>
      <div className="mb-1.5 inline-flex rounded-md border p-0.5 text-xs">
        <button
          type="button"
          onClick={() => setProtocol("https")}
          className={`rounded px-2 py-1 ${protocol === "https" ? "bg-muted font-medium" : "text-muted-foreground"}`}
        >
          HTTPS
        </button>
        <button
          type="button"
          onClick={() => setProtocol("ssh")}
          className={`rounded px-2 py-1 ${protocol === "ssh" ? "bg-muted font-medium" : "text-muted-foreground"}`}
        >
          SSH
        </button>
      </div>
      <div className="relative">
        <pre className="overflow-x-auto rounded-md bg-muted p-3 pr-9 font-mono text-xs whitespace-pre-wrap">{url}</pre>
        <CopyButton text={url} />
      </div>
    </div>
  );
}
