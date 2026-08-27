import { useEffect, useState } from "react";
import { AlertCircle, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { createOrg, listOrgs, type OrgSummary } from "@/api";
import { OrgTree } from "@/components/OrgTree";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

export function OrgsPage() {
  const { t } = useTranslation();
  const [roots, setRoots] = useState<OrgSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  // Bumped on every create/rename/move anywhere in the tree, and passed
  // to every `OrgTree` below -- a real gap found via browser
  // verification, not assumed: moving an org invalidates its *old*
  // parent's cached subtree (that root's own `OrgTree` instance already
  // refetches itself after a mutation it triggered) but has no way to
  // tell the *destination* root's independent `OrgTree` instance its own
  // cached subtree is now stale too. Each `OrgTree` re-fetches its
  // already-loaded subtree (if any) whenever this changes, without
  // resetting its own expand state.
  const [version, setVersion] = useState(0);

  async function load() {
    try {
      setRoots(await listOrgs());
    } catch (e) {
      setError(String(e));
    }
  }

  async function reloadEverything() {
    setVersion((v) => v + 1);
    await load();
  }

  useEffect(() => {
    void load();
  }, []);

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between">
        <h1 className="font-heading text-lg font-medium">{t("orgs_page.title")}</h1>
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t("orgs_page.new_organization")}
        </Button>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {roots === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-10 w-full rounded-lg" />
          ))}
        </div>
      )}

      {roots && (
        <Card className="p-0">
          <ul className="divide-y">
            {roots.map((root) => (
              <OrgTree key={root.id} root={root} version={version} onRootsChanged={reloadEverything} />
            ))}
            {roots.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("orgs_page.no_organizations_yet")}</li>}
          </ul>
        </Card>
      )}

      <CreateRootOrgDialog open={createOpen} onOpenChange={setCreateOpen} onCreated={reloadEverything} />
    </div>
  );
}

function CreateRootOrgDialog({
  open,
  onOpenChange,
  onCreated,
}: {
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
      await createOrg(name, slug);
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
          <DialogTitle>{t("orgs_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("orgs_page.create_dialog.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} />
          <Input placeholder={t("orgs_page.create_dialog.slug_placeholder")} value={slug} onChange={(e) => setSlug(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !name || !slug}>
            {submitting ? t("orgs_page.create_dialog.creating") : t("orgs_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
