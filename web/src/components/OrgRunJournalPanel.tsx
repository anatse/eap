import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { deleteRunJournals, getRunJournalSettings, putRunJournalSettings, type RunJournalSettings } from "@/api";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

/// The organization's detailed journal of managed agents (REQ-ARJ-001, REQ-ARJ-004): off by default; a run takes the setting when it is created, so
/// switching it does not change a run under way; the term is 1..365 days; switching it off deletes nothing, "Delete journals" deletes
/// everything of the organization after a second click.
export function OrgRunJournalPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [saved, setSaved] = useState<RunJournalSettings | null>(null);
  const [enabled, setEnabled] = useState(false);
  const [days, setDays] = useState("30");
  const [message, setMessage] = useState<{ kind: "ok" | "error"; text: string } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    getRunJournalSettings(orgId)
      .then((settings) => {
        setSaved(settings);
        setEnabled(settings.enabled);
        setDays(String(settings.retention_days));
      })
      .catch(() => setMessage({ kind: "error", text: t("org_run_journal.load_error") }));
  }, [orgId, t]);

  const parsedDays = Number(days);
  const daysValid = Number.isInteger(parsedDays) && parsedDays >= 1 && parsedDays <= 365;
  const changed = saved !== null && (saved.enabled !== enabled || saved.retention_days !== parsedDays);

  async function save() {
    setBusy(true);
    try {
      const next = await putRunJournalSettings(orgId, { enabled, retention_days: parsedDays });
      setSaved(next);
      setMessage({ kind: "ok", text: t("org_run_journal.saved") });
    } catch {
      setMessage({ kind: "error", text: t("org_run_journal.save_error") });
    } finally {
      setBusy(false);
    }
  }

  async function deleteAll() {
    setBusy(true);
    setConfirmDelete(false);
    try {
      const deleted = await deleteRunJournals(orgId);
      setMessage({ kind: "ok", text: t("org_run_journal.deleted", { count: deleted }) });
    } catch {
      setMessage({ kind: "error", text: t("org_run_journal.delete_error") });
    } finally {
      setBusy(false);
    }
  }

  return (
    <section data-testid="org-run-journal">
      <h2 className="font-heading text-sm font-medium">{t("org_run_journal.title")}</h2>
      <p className="mt-1 text-xs text-muted-foreground">{t("org_run_journal.description")}</p>
      <label className="mt-3 flex items-center gap-2 text-sm">
        <input type="checkbox" checked={enabled} disabled={saved === null || busy} onChange={(event) => setEnabled(event.target.checked)} />
        {t("org_run_journal.enabled")}
      </label>
      <label className="mt-2 flex items-center gap-2 text-sm">
        {t("org_run_journal.retention")}
        <Input className="w-24" type="number" min={1} max={365} value={days} disabled={saved === null || busy} onChange={(event) => setDays(event.target.value)} aria-label={t("org_run_journal.retention")} />
        {t("org_run_journal.days")}
      </label>
      {!daysValid && <p className="mt-1 text-xs text-destructive">{t("org_run_journal.retention_range")}</p>}
      <p className="mt-1 text-xs text-muted-foreground">{t("org_run_journal.off_keeps")}</p>
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <Button size="sm" disabled={!changed || !daysValid || busy} onClick={() => void save()}>
          {t("org_run_journal.save")}
        </Button>
        {!confirmDelete ? (
          <Button size="sm" variant="outline" disabled={busy} onClick={() => setConfirmDelete(true)}>
            {t("org_run_journal.delete_all")}
          </Button>
        ) : (
          <span className="flex items-center gap-2 text-sm">
            {t("org_run_journal.delete_confirm")}
            <Button size="sm" variant="destructive" disabled={busy} onClick={() => void deleteAll()}>
              {t("org_run_journal.delete_yes")}
            </Button>
            <Button size="sm" variant="outline" onClick={() => setConfirmDelete(false)}>
              {t("org_run_journal.cancel")}
            </Button>
          </span>
        )}
      </div>
      {message && (
        <p className={`mt-2 text-xs ${message.kind === "error" ? "text-destructive" : "text-muted-foreground"}`} role="status">
          {message.text}
        </p>
      )}
    </section>
  );
}
