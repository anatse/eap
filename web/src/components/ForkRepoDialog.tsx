import { useState } from "react";
import { forkRepo, type RepoSummary } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";

/// P1-8's fork action (`POST /repos/{id}/fork`), the UI's first consumer
/// of it. `orgId` is a raw org UUID, the same "paste the ID" convention
/// `OrgActions`'s own `MoveOrgDialog` already established for an
/// identical class of input, rather than a new org-tree picker component
/// this one action doesn't otherwise need.
export function ForkRepoDialog({
  repoId,
  repoName,
  open,
  onOpenChange,
  onForked,
}: {
  repoId: string;
  repoName: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onForked: (fork: RepoSummary) => void;
}) {
  const [path, setPath] = useState(() => `${repoName}-fork`);
  const [orgId, setOrgId] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const fork = await forkRepo(repoId, path.trim(), orgId.trim() || undefined);
      onOpenChange(false);
      onForked(fork);
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Fork {repoName}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder="New repository path" value={path} onChange={(e) => setPath(e.target.value)} />
          <Input
            placeholder="Destination organization ID (optional)"
            value={orgId}
            onChange={(e) => setOrgId(e.target.value)}
          />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !path.trim()}>
            {submitting ? "Forking…" : "Fork"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
