import { useState } from "react";
import { FolderPlus, Move, PenLine } from "lucide-react";
import { createOrg, moveOrg, renameOrg, type OrgSummary } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";

/// The three org-tree mutations UI-3b's own DoD names -- add a sub-org,
/// rename (change the slug of) this org, and move it to a different
/// parent. Each is its own small dialog rather than one mega-dialog with
/// a mode switch, since the three forms share almost no fields.
export function OrgActions({ org, onChanged }: { org: OrgSummary; onChanged: () => Promise<void> }) {
  const [openDialog, setOpenDialog] = useState<"create" | "rename" | "move" | null>(null);

  return (
    <>
      <Button variant="ghost" size="sm" title="Add sub-organization" onClick={() => setOpenDialog("create")}>
        <FolderPlus className="size-3.5" />
      </Button>
      <Button variant="ghost" size="sm" title="Rename" onClick={() => setOpenDialog("rename")}>
        <PenLine className="size-3.5" />
      </Button>
      <Button variant="ghost" size="sm" title="Move to a different parent" onClick={() => setOpenDialog("move")}>
        <Move className="size-3.5" />
      </Button>

      <CreateSubOrgDialog
        parent={org}
        open={openDialog === "create"}
        onOpenChange={(open) => setOpenDialog(open ? "create" : null)}
        onCreated={onChanged}
      />
      <RenameOrgDialog org={org} open={openDialog === "rename"} onOpenChange={(open) => setOpenDialog(open ? "rename" : null)} onRenamed={onChanged} />
      <MoveOrgDialog org={org} open={openDialog === "move"} onOpenChange={(open) => setOpenDialog(open ? "move" : null)} onMoved={onChanged} />
    </>
  );
}

function CreateSubOrgDialog({
  parent,
  open,
  onOpenChange,
  onCreated,
}: {
  parent: OrgSummary;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: () => Promise<void>;
}) {
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createOrg(name, slug, parent.id);
      setName("");
      setSlug("");
      onOpenChange(false);
      await onCreated();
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
          <DialogTitle>New sub-organization under {parent.name}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder="Name" value={name} onChange={(e) => setName(e.target.value)} />
          <Input placeholder="Slug" value={slug} onChange={(e) => setSlug(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !name || !slug}>
            {submitting ? "Creating…" : "Create"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function RenameOrgDialog({
  org,
  open,
  onOpenChange,
  onRenamed,
}: {
  org: OrgSummary;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onRenamed: () => Promise<void>;
}) {
  const [slug, setSlug] = useState(org.slug);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await renameOrg(org.id, slug);
      onOpenChange(false);
      await onRenamed();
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
          <DialogTitle>Rename {org.name}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder="Slug" value={slug} onChange={(e) => setSlug(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !slug}>
            {submitting ? "Saving…" : "Save"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function MoveOrgDialog({
  org,
  open,
  onOpenChange,
  onMoved,
}: {
  org: OrgSummary;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onMoved: () => Promise<void>;
}) {
  const [newParentId, setNewParentId] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await moveOrg(org.id, newParentId.trim());
      setNewParentId("");
      onOpenChange(false);
      await onMoved();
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
          <DialogTitle>Move {org.name}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <p className="text-sm text-muted-foreground">
            The new parent org's own ID (UUID) — copy it from the org you want to move {org.name} under. Moving to the root
            isn't supported; only creating a new root org can mint one.
          </p>
          <Input placeholder="New parent org ID" value={newParentId} onChange={(e) => setNewParentId(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !newParentId.trim()}>
            {submitting ? "Moving…" : "Move"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
