import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { ChevronRight } from "lucide-react";
import {
  type AdoptionPreviewEdge,
  type AdoptionPreviewExistingTask,
  type AdoptionPreviewPlannedTask,
  type SpecChangeAdoptionPreview,
  type SpecChangeSummaryInfo,
  type SpecChangeTasks,
  adoptSpecChange,
  confirmSpecChangeTarget,
  getSpecChangeAdoptionPreview,
} from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";

type Opener = (refresh: boolean) => void;

/// The adoption preview panel of a change's tasks view (managed-agent-operability
/// 4.2). It renders the platform's own answer of the read-only preview route --
/// the pinned source identity, the blockers, and the plan (queue rows the apply
/// would create, rows that already exist with their live status, orphaned rows,
/// and the dependency edges it maintains) -- and links every already-adopted row
/// to its agent activity, where the runs behind it live. The apply button is
/// enabled only when the plan actually adds rows and nothing blocks; a repeat
/// apply finds `added` empty and stays unpressed rather than recreating
/// claimed/done rows.
export function AdoptionPreview({
  systemId,
  change,
  adoptedTasks,
  reloadAdoptedTasks,
}: {
  systemId: string;
  change: SpecChangeSummaryInfo;
  adoptedTasks: SpecChangeTasks | null;
  reloadAdoptedTasks: Opener;
}) {
  const { t } = useTranslation();
  // The preview is per repository: a change is adopted into the repository its
  // plan lives in -- the queue's repository when it has been read, the source
  // repository meanwhile.
  const repoId = useMemo(
    () => adoptedTasks?.repositories.find((r) => r.tasks.length > 0 || r.repository_change_id)?.repo_id ?? change.source_repo_id,
    [adoptedTasks, change.source_repo_id]
  );
  const [preview, setPreview] = useState<SpecChangeAdoptionPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [applied, setApplied] = useState(false);
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const [targetReason, setTargetReason] = useState("");
  const [targetDecision, setTargetDecision] = useState<"restore" | "new_generation">("new_generation");

  useEffect(() => {
    let cancelled = false;
    setPreview(null);
    setError(null);
    void (async () => {
      try {
        const result = await getSpecChangeAdoptionPreview(systemId, change.slug, repoId);
        if (!cancelled) setPreview(result);
      } catch (e) {
        // The preview is a status view: an unavailable answer renders as a
        // note, not as a broken page (an older server answers 404/403).
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [systemId, change.slug, repoId, revision]);

  const blockers = preview?.blockers ?? [];
  const added = preview?.plan.added ?? [];
  const applyable = preview !== null && blockers.length === 0 && added.length > 0;

  function note(message: string) {
    setApplied(false);
    setError(message);
  }

  async function apply() {
    setBusy(true);
    setApplied(false);
    setError(null);
    try {
      await adoptSpecChange(systemId, change.slug, repoId);
      setApplied(true);
      setRevision((v) => v + 1);
      reloadAdoptedTasks(true);
    } catch (e) {
      note(String(e));
    } finally {
      setBusy(false);
    }
  }

  // D-02: the owner's decision is a separate fact from the historical target.
  // The primary line is the one execution already uses, so it is the line this
  // panel can confirm without asking which branch execution should follow.
  async function confirmPrimaryLine() {
    setBusy(true);
    setApplied(false);
    setError(null);
    try {
      await confirmSpecChangeTarget(systemId, change.slug, "main", targetReason.trim(), targetDecision);
      setTargetReason("");
      setRevision((v) => v + 1);
    } catch (e) {
      note(String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div data-testid="adoption-preview" className="rounded-lg border p-3">
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <span className="text-sm font-medium">{t("repo_spec_page.adoption_preview.title")}</span>
        {preview && <span className="text-xs text-muted-foreground">{t("repo_spec_page.adoption_preview.repository_status", { status: preview.repository_change_status })}</span>}
      </div>
      {error && (
        <Alert variant="destructive" className="mb-2">
          <AlertDescription className="break-words text-xs">{error}</AlertDescription>
        </Alert>
      )}
      {applied && (
        <p className="mb-2 text-xs text-emerald-700 dark:text-emerald-300" aria-live="polite">
          {t("repo_spec_page.adoption_preview.applied")}
        </p>
      )}
      {!preview && !error && <Skeleton className="h-16 w-full rounded-md" />}
      {preview && (
        <div className="flex flex-col gap-2 text-xs">
          <IdentityLine identity={preview.identity} />
          <Blockers blockers={blockers} />
          {blockers.some((blocker) => blocker.code === "uncertain_target") && (
            <div data-testid="adoption-confirm-target" className="flex flex-col gap-1.5 rounded-md border px-2.5 py-2">
              <span className="font-medium">{t("repo_spec_page.adoption_preview.confirm_target_title")}</span>
              <span className="text-muted-foreground">{t("repo_spec_page.adoption_preview.confirm_target_hint")}</span>
              <select value={targetDecision} onChange={(event) => setTargetDecision(event.target.value as "restore" | "new_generation")} className="w-fit rounded border bg-background px-2 py-1 text-xs" aria-label={t("repo_spec_page.adoption_preview.confirm_target_decision")}>
                <option value="new_generation">{t("repo_spec_page.adoption_preview.new_generation")}</option>
                <option value="restore">{t("repo_spec_page.adoption_preview.restore_generation")}</option>
              </select>
              <div className="flex flex-wrap items-center gap-2">
                <input
                  value={targetReason}
                  onChange={(event) => setTargetReason(event.target.value)}
                  placeholder={t("repo_spec_page.adoption_preview.confirm_target_reason")}
                  className="min-w-0 flex-1 rounded border bg-background px-2 py-1 text-xs"
                  aria-label={t("repo_spec_page.adoption_preview.confirm_target_reason")}
                />
                <Button
                  size="sm"
                  variant="outline"
                  data-testid="adoption-confirm-primary"
                  disabled={busy || targetReason.trim() === ""}
                  onClick={() => void confirmPrimaryLine()}
                >
                  {targetDecision === "restore" ? t("repo_spec_page.adoption_preview.restore_primary") : t("repo_spec_page.adoption_preview.confirm_primary")}
                </Button>
              </div>
            </div>
          )}
          <Plan plan={preview.plan} repoId={preview.repo_id} />
          <div className="flex items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              data-testid="adoption-apply"
              disabled={!applyable || busy}
              onClick={() => void apply()}
              aria-label={t("repo_spec_page.adoption_preview.apply")}
            >
              {busy ? t("repo_spec_page.adoption_preview.applying") : t("repo_spec_page.adoption_preview.apply")}
            </Button>
            {added.length === 0 && blockers.length === 0 && (
              <span className="text-muted-foreground">{t("repo_spec_page.adoption_preview.nothing_to_add")}</span>
            )}
            {blockers.length > 0 && (
              <span className="text-muted-foreground">{t("repo_spec_page.adoption_preview.blocked_note")}</span>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

function IdentityLine({ identity }: { identity: { source_commit?: string | null; source_merge_request_id?: string | null; approved_commit: string | null; navigation: string; proposal_merge_request_id: string | null } | null }) {
  const { t } = useTranslation();
  if (!identity) {
    return <div data-testid="adoption-preview-identity" className="text-muted-foreground">{t("repo_spec_page.adoption_preview.identity_none")}</div>;
  }
  const navigationLabel = t(`repo_spec_page.adoption_preview.navigation.${identity.navigation}`, { defaultValue: null });
  return (
    <div data-testid="adoption-preview-identity" className="flex flex-wrap items-center gap-2 text-[11px]">
      <span className="text-muted-foreground">{t("repo_spec_page.adoption_preview.identity")}</span>
      {identity.source_commit && (
        <Badge variant="outline" className="font-mono text-[10px]" title={t("repo_spec_page.adoption_preview.source_snapshot")}>
          {identity.source_commit.slice(0, 7)}
        </Badge>
      )}
      {navigationLabel && <span>{navigationLabel}</span>}
      {identity.source_merge_request_id && (
        <Badge variant="secondary" className="font-mono text-[10px]" title={t("repo_spec_page.adoption_preview.source_merge_request")}>
          MR {identity.source_merge_request_id.slice(0, 8)}
        </Badge>
      )}
      {identity.approved_commit && (
        <Badge variant="outline" className="font-mono text-[10px]" title={t("repo_spec_page.adoption_preview.original_approval")}>
          {t("repo_spec_page.adoption_preview.approval_badge", { commit: identity.approved_commit.slice(0, 7) })}
        </Badge>
      )}
      {identity.proposal_merge_request_id && identity.proposal_merge_request_id !== identity.source_merge_request_id && (
        <Badge variant="secondary" className="font-mono text-[10px]" title={t("repo_spec_page.adoption_preview.proposal_merge_request")}>
          {t("repo_spec_page.adoption_preview.proposal_merge_request_badge", { id: identity.proposal_merge_request_id.slice(0, 8) })}
        </Badge>
      )}
    </div>
  );
}

function Blockers({ blockers }: { blockers: { code: string; detail: string }[] }) {
  const { t } = useTranslation();
  if (blockers.length === 0) return null;
  return (
    <div data-testid="adoption-preview-blockers" className="flex flex-col gap-1 rounded-md bg-red-50 px-2.5 py-2 dark:bg-red-950/40">
      <span className="font-medium text-red-700 dark:text-red-300">{t("repo_spec_page.adoption_preview.blockers")}</span>
      <ul className="flex flex-col gap-0.5">
        {blockers.map((blocker, index) => (
          <li key={`${blocker.code}-${index}`} className="flex flex-wrap gap-2">
            <code className="font-mono text-[11px] text-red-700 dark:text-red-300">{blocker.code}</code>
            <span className="text-foreground">{blocker.detail}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

/// A quiet status dot for a raw queue-row status: known lifecycle states
/// get their own hue, anything else a neutral one -- the same "real value,
/// readable at a glance" approach StatusBadges already takes.
function statusDotClass(status: string): string {
  const s = status.toLowerCase();
  if (s === "done") return "bg-emerald-500";
  if (s === "in_progress") return "bg-amber-500";
  if (s === "open") return "bg-sky-500";
  if (s === "blocked") return "bg-red-500";
  return "bg-muted-foreground";
}

function Plan({ plan, repoId }: { plan: { added: AdoptionPreviewPlannedTask[]; existing: AdoptionPreviewExistingTask[]; orphaned: AdoptionPreviewExistingTask[]; edges: AdoptionPreviewEdge[] }; repoId: string }) {
  const { t } = useTranslation();
  return (
    <div className="flex flex-col gap-2.5">
      {plan.added.length > 0 && (
        <div className="flex flex-col gap-1">
          <span className="text-muted-foreground">{t("repo_spec_page.adoption_preview.added")}</span>
          <ul className="flex flex-col gap-1">
            {plan.added.map((line, index) => (
              <li key={`added-${line.number ?? index}-${index}`} data-testid={`preview-added-${line.number ?? index}`} className="flex flex-wrap items-baseline gap-2">
                <span className="font-mono tabular-nums">{line.number}</span>
                <span className="whitespace-pre-wrap">{line.text}</span>
                {line.depends_on.length > 0 && (
                  <span className="text-muted-foreground">
                    {t("repo_spec_page.adoption_preview.depends_on", { numbers: line.depends_on.join(", ") })}
                  </span>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
      {plan.existing.length > 0 && (
        <div className="flex flex-col gap-1">
          <span className="text-muted-foreground">{t("repo_spec_page.adoption_preview.existing", { count: plan.existing.length })}</span>
          {/* The rows were a monotonous vertical wall of identical
              "number + status + link" triplets; as a pill grid they scan
              in seconds -- one glance groups the colors, the whole pill
              is the link to the run's agent activity. */}
          <div data-testid="preview-existing-grid" className="flex flex-wrap gap-1.5">
            {plan.existing.map((row, index) => (
              <Link
                key={`existing-${row.task_id}-${index}`}
                data-testid={`preview-existing-${row.number ?? index}`}
                to={`/repos/${repoId}/agent-activity?task=${encodeURIComponent(row.task_id)}`}
                data-adopted-task={row.task_id}
                className="inline-flex items-center gap-1.5 rounded-md border px-2 py-1 font-mono text-xs hover:bg-accent/40"
                title={t("repo_spec_page.open_in_agent_activity")}
              >
                <span className={`size-1.5 shrink-0 rounded-full ${statusDotClass(row.status)}`} />
                {row.number}
                <span className="text-[10px] text-muted-foreground">{row.status}</span>
              </Link>
            ))}
          </div>
        </div>
      )}
      {plan.orphaned.length > 0 && (
        <div data-testid="preview-orphaned" className="flex flex-wrap items-center gap-2">
          <span className="text-muted-foreground">{t("repo_spec_page.adoption_preview.orphaned")}</span>
          {plan.orphaned.map((row, index) => (
            <Badge key={`orphaned-${row.task_id}-${index}`} variant="secondary" className="font-mono text-[10px]">
              {row.number !== null ? row.number : t("repo_spec_page.adoption_preview.orphaned_unnumbered")}
            </Badge>
          ))}
        </div>
      )}
      {plan.edges.length > 0 && (
        /* The dependency edges were one long mono line "1.2 → 1.1; 1.3
           → 1.2; ..." -- unreadable noise at 25 rows. Folded by default
           with a chevron that says which way a click goes: open by
           default with no marker, a click on "Dependencies (N)" folded
           the list and read as broken (user report). The e2e reads
           `textContent`, which a folded block still has. */
        <details data-testid="preview-edges" className="group text-[11px] text-muted-foreground">
          <summary className="flex w-fit cursor-pointer list-none items-center gap-1 select-none hover:text-foreground [&::-webkit-details-marker]:hidden">
            <ChevronRight className="size-3.5 shrink-0 transition-transform group-open:rotate-90" />
            {t("repo_spec_page.adoption_preview.edges_count", { count: plan.edges.length })}
          </summary>
          <div className="mt-1 leading-relaxed">
            {plan.edges.map((edge, index) => (
              <span key={`${edge.from}-${edge.to}-${index}`} className="mr-2 inline-block font-mono">
                {edge.from} → {edge.to}
                {edge.cross_repository ? " (cross-repository)" : ""}
              </span>
            ))}
          </div>
        </details>
      )}
    </div>
  );
}
