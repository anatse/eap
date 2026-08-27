import { useEffect, useState } from "react";
import { AlertCircle, KeyRound, Plus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { listSshKeys, registerSshKey, revokeSshKey, type SshKeyInfo } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// UI-7: self-service SSH public-key management over the real, already-
/// complete `GET`/`POST`/`DELETE /ssh-keys` API (P3-6) -- registering a
/// key here is what lets `git clone`/`push` over `ssh://git@<host>/...`
/// (the SSH form `CloneUrls` now shows) authenticate as this same user,
/// the same real `russh` server `ssh_server.rs` runs.
export function SshKeysPage() {
  const { t, i18n } = useTranslation();
  const [keys, setKeys] = useState<SshKeyInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);

  async function load() {
    try {
      setKeys(await listSshKeys());
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
  }, []);

  async function remove(id: string) {
    setPendingDelete(id);
    setError(null);
    try {
      await revokeSshKey(id);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDelete(null);
    }
  }

  return (
    <div className="mx-auto max-w-2xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between">
        <h1 className="font-heading text-lg font-medium">{t("ssh_keys_page.title")}</h1>
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t("ssh_keys_page.new_ssh_key")}
        </Button>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {keys === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {keys && (
        <>
          <Card className="p-0">
            <ul className="divide-y">
              {keys
                .filter((key) => !key.revoked_at)
                .map((key) => (
                  <li key={key.id} className="flex items-center gap-3 px-4 py-3">
                    <KeyRound className="size-4 shrink-0 text-muted-foreground" />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm font-medium">{key.name}</p>
                      <p className="mt-0.5 truncate font-mono text-xs text-muted-foreground">
                        {key.key_type} · {key.fingerprint}
                      </p>
                    </div>
                    <Button
                      variant="ghost"
                      size="sm"
                      className="shrink-0 text-destructive hover:text-destructive"
                      disabled={pendingDelete === key.id}
                      onClick={() => void remove(key.id)}
                    >
                      <Trash2 className="size-3.5" />
                    </Button>
                  </li>
                ))}
              {keys.filter((key) => !key.revoked_at).length === 0 && (
                <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("ssh_keys_page.no_keys_yet")}</li>
              )}
            </ul>
          </Card>

          {keys.some((key) => key.revoked_at) && (
            <div className="mt-6">
              <h2 className="mb-2 text-sm font-medium text-muted-foreground">{t("ssh_keys_page.revoked")}</h2>
              <Card className="p-0">
                <ul className="divide-y">
                  {keys
                    .filter((key) => key.revoked_at)
                    .map((key) => (
                      <li key={key.id} className="flex items-center gap-3 px-4 py-3 opacity-60">
                        <KeyRound className="size-4 shrink-0 text-muted-foreground" />
                        <div className="min-w-0 flex-1">
                          <p className="truncate text-sm font-medium line-through">{key.name}</p>
                          <p className="mt-0.5 truncate font-mono text-xs text-muted-foreground">
                            {key.key_type} · {key.fingerprint}
                          </p>
                        </div>
                        <span className="shrink-0 text-xs text-muted-foreground">{t("ssh_keys_page.revoked_on", { date: new Date(key.revoked_at!).toLocaleDateString(i18n.language) })}</span>
                      </li>
                    ))}
                </ul>
              </Card>
            </div>
          )}
        </>
      )}

      <CreateSshKeyDialog open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
    </div>
  );
}

function CreateSshKeyDialog({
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
  const [publicKey, setPublicKey] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await registerSshKey(name, publicKey.trim());
      setName("");
      setPublicKey("");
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
          <DialogTitle>{t("ssh_keys_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("ssh_keys_page.create_dialog.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} />
          <textarea
            placeholder={t("ssh_keys_page.create_dialog.key_placeholder")}
            value={publicKey}
            onChange={(e) => setPublicKey(e.target.value)}
            className="min-h-24 rounded-md border bg-transparent px-3 py-2 font-mono text-xs outline-none"
          />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !name.trim() || !publicKey.trim()}>
            {submitting ? t("ssh_keys_page.create_dialog.adding") : t("ssh_keys_page.create_dialog.add")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
