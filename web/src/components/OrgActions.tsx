import { useState } from "react";
import { Ellipsis, FolderPlus, Move, PenLine, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { createOrg, deleteOrg, moveOrg, renameOrg, type OrgSummary } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "@/lib/utils";

/// The four org-tree mutations UI-3b's own DoD names, plus backlog item
/// 3's delete -- add a sub-org, rename (name and/or slug) this org, move
/// it to a different parent, and delete it. Each is its own small dialog
/// rather than one mega-dialog with a mode switch, since the forms share
/// almost no fields. Backlog item 4/5: fully internationalized end to
/// end (`org_actions.*`) -- this used to be the only fully-untranslated
/// component in the org flow, and its rename dialog used to edit only
/// the slug even though it was labeled "Rename."
///
/// The list shows them behind one "…" menu: four icons on every row, a red
/// bin always in sight, read as noise on a list of dozens of organizations.
/// The dialogs live outside the menu, so closing the menu does not close them.
export function OrgActions({ org, onChanged }: { org: OrgSummary; onChanged: () => Promise<void> }) {
  const { t } = useTranslation();
  const [openDialog, setOpenDialog] = useState<"create" | "rename" | "move" | "delete" | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const items = [
    { key: "create", icon: FolderPlus, label: t("org_actions.add_sub_org") },
    { key: "rename", icon: PenLine, label: t("org_actions.rename") },
    { key: "move", icon: Move, label: t("org_actions.move") },
    { key: "delete", icon: Trash2, label: t("org_actions.delete") },
  ] as const;

  return (
    <>
      <Popover open={menuOpen} onOpenChange={setMenuOpen}>
        <PopoverTrigger asChild>
          <Button variant="ghost" size="sm" aria-label={t("org_actions.menu", { name: org.name })} data-testid={`org-menu-${org.slug}`}>
            <Ellipsis className="size-4" />
          </Button>
        </PopoverTrigger>
        <PopoverContent align="end" className="w-72 gap-0 p-1">
          {items.map(({ key, icon: Icon, label }) => (
            <button
              key={key}
              type="button"
              className={cn("flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-muted", key === "delete" && "text-destructive")}
              onClick={() => {
                setMenuOpen(false);
                setOpenDialog(key);
              }}
            >
              <Icon className="size-3.5" />
              {label}
            </button>
          ))}
        </PopoverContent>
      </Popover>

      <CreateSubOrgDialog
        parent={org}
        open={openDialog === "create"}
        onOpenChange={(open) => setOpenDialog(open ? "create" : null)}
        onCreated={onChanged}
      />
      <RenameOrgDialog org={org} open={openDialog === "rename"} onOpenChange={(open) => setOpenDialog(open ? "rename" : null)} onRenamed={onChanged} />
      <MoveOrgDialog org={org} open={openDialog === "move"} onOpenChange={(open) => setOpenDialog(open ? "move" : null)} onMoved={onChanged} />
      <DeleteOrgDialog org={org} open={openDialog === "delete"} onOpenChange={(open) => setOpenDialog(open ? "delete" : null)} onDeleted={onChanged} />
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
  const { t } = useTranslation();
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
          <DialogTitle>{t("org_actions.create_dialog.title", { parent: parent.name })}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("org_actions.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} />
          <Input placeholder={t("org_actions.slug_placeholder")} value={slug} onChange={(e) => setSlug(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !name || !slug}>
            {submitting ? t("org_actions.create_dialog.creating") : t("org_actions.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// Backlog item 5: edits **Название (name) first**, keeping **Код
/// (slug)** as a real second field rather than dropping that ability --
/// the two are genuinely independent server-side (`renameOrg`'s own
/// updated doc). Only the field(s) actually changed from the org's
/// current values are sent, so a plain "open, don't touch anything,
/// save" round trip doesn't trigger a needless slug rename (and its own
/// policy-cache invalidation) or fail if the caller only has `admin`,
/// not something stricter some fields might one day need.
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
  const { t } = useTranslation();
  const [name, setName] = useState(org.name);
  const [slug, setSlug] = useState(org.slug);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const updates: { name?: string; slug?: string } = {};
      if (name !== org.name) updates.name = name;
      if (slug !== org.slug) updates.slug = slug;
      await renameOrg(org.id, updates);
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
          <DialogTitle>{t("org_actions.rename_dialog.title", { org: org.name })}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("org_actions.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} />
          <Input placeholder={t("org_actions.slug_placeholder")} value={slug} onChange={(e) => setSlug(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !name || !slug || (name === org.name && slug === org.slug)}>
            {submitting ? t("org_actions.rename_dialog.saving") : t("org_actions.rename_dialog.save")}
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
  const { t } = useTranslation();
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
          <DialogTitle>{t("org_actions.move_dialog.title", { org: org.name })}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <p className="text-sm text-muted-foreground">{t("org_actions.move_dialog.description", { org: org.name })}</p>
          <Input placeholder={t("org_actions.move_dialog.placeholder")} value={newParentId} onChange={(e) => setNewParentId(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !newParentId.trim()}>
            {submitting ? t("org_actions.move_dialog.moving") : t("org_actions.move_dialog.move")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// Backlog item 3's frontend half: a confirmation step that actually
/// **names the organization** -- typing its slug back (not just
/// clicking "Yes") is the same "hard to do by accident" bar destructive
/// confirmations elsewhere in this codebase use. The server is the real
/// authority on whether the delete is even allowed (children, a
/// repository still pointing at it, a synthetic per-repo node --
/// `orgs.rs`'s own doc), so a `409`'s message surfaces here verbatim via
/// the same `error` Alert every other dialog in this file already uses.
function DeleteOrgDialog({
  org,
  open,
  onOpenChange,
  onDeleted,
}: {
  org: OrgSummary;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onDeleted: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [confirmText, setConfirmText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await deleteOrg(org.id);
      setConfirmText("");
      onOpenChange(false);
      await onDeleted();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) setConfirmText("");
        onOpenChange(next);
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("org_actions.delete_dialog.title", { org: org.name })}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Alert variant="destructive">
            <AlertDescription>{t("org_actions.delete_dialog.warning")}</AlertDescription>
          </Alert>
          <p className="text-sm text-muted-foreground">{t("org_actions.delete_dialog.confirm_label", { slug: org.slug })}</p>
          <Input
            placeholder={org.slug}
            value={confirmText}
            onChange={(e) => setConfirmText(e.target.value)}
            className="font-mono"
          />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button variant="destructive" onClick={() => void submit()} disabled={submitting || confirmText !== org.slug}>
            {submitting ? t("org_actions.delete_dialog.deleting") : t("org_actions.delete_dialog.delete")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
