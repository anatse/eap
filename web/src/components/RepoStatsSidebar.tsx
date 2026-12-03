import { useEffect, useState } from "react";
import { AlertCircle, CircleCheck, Circle, GitFork, Pencil, Star } from "lucide-react";
import { useTranslation } from "react-i18next";
import { getRepoStats, listAgentActivity, starRepo, unstarRepo, updateRepoDescription, type AgentActivityEntry, type RepoStats } from "@/api";
import { formatSize } from "@/lib/format";
import { timeAgo } from "@/lib/timeago";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";

/// A deterministic color per language name, matching by hash rather than
/// a hand-maintained per-language table -- real repositories mix in
/// whatever extension this platform doesn't have a hand-picked hue for,
/// and a stable hash means the same language always gets the same color
/// on repeat visits/reloads without a lookup table to keep in sync with
/// `apps/server::repo_stats::language_for_path`'s own real list.
const LANGUAGE_HUES = [4, 217, 142, 271, 32, 199, 340, 84, 258, 25];
function languageColor(name: string): string {
  let hash = 0;
  for (let i = 0; i < name.length; i++) hash = (hash * 31 + name.charCodeAt(i)) >>> 0;
  const hue = LANGUAGE_HUES[hash % LANGUAGE_HUES.length];
  return `hsl(${hue} 70% 50%)`;
}

/// Backlog item 2 (`tasks/impr_and_errors.md`'s own "Наброски" list): a
/// GitVerse-style "about this repository" sidebar -- description
/// (editable inline), star button, real size, a language breakdown bar,
/// and a community-standards checklist. Everything except the star
/// state/description edit is read-only here (`GET /repos/{id}/stats`
/// computes it live from git on every load, nothing this component
/// caches across visits beyond its own component state).
export function RepoStatsSidebar({ repoId }: { repoId: string }) {
  const [stats, setStats] = useState<RepoStats | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editingDescription, setEditingDescription] = useState(false);
  const [descriptionDraft, setDescriptionDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [starPending, setStarPending] = useState(false);

  async function load() {
    try {
      setStats(await getRepoStats(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  async function toggleStar() {
    if (!stats) return;
    setStarPending(true);
    try {
      if (stats.starred_by_me) {
        await unstarRepo(repoId);
      } else {
        await starRepo(repoId);
      }
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setStarPending(false);
    }
  }

  async function saveDescription() {
    setSaving(true);
    try {
      await updateRepoDescription(repoId, descriptionDraft);
      setEditingDescription(false);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  if (!stats && !error) {
    return (
      <div className="flex flex-col gap-2">
        {[...Array(3)].map((_, i) => (
          <Skeleton key={i} className="h-20 w-full rounded-lg" />
        ))}
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-4">
      {error && (
        <Alert variant="destructive">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {stats && (
        <>
          <Card className="p-4">
            <div className="mb-2 flex items-center justify-between gap-2">
              <h3 className="font-heading text-sm font-medium">Description</h3>
              {!editingDescription && (
                <Button
                  variant="ghost"
                  size="sm"
                  className="h-6 px-1.5"
                  onClick={() => {
                    setDescriptionDraft(stats.description ?? "");
                    setEditingDescription(true);
                  }}
                >
                  <Pencil className="size-3" />
                </Button>
              )}
            </div>
            {editingDescription ? (
              <div className="flex flex-col gap-2">
                <Textarea value={descriptionDraft} onChange={(e) => setDescriptionDraft(e.target.value)} className="min-h-16 text-sm" autoFocus />
                <div className="flex justify-end gap-2">
                  <Button variant="outline" size="sm" onClick={() => setEditingDescription(false)}>
                    Cancel
                  </Button>
                  <Button size="sm" disabled={saving} onClick={() => void saveDescription()}>
                    {saving ? "Saving…" : "Save"}
                  </Button>
                </div>
              </div>
            ) : stats.description ? (
              <p className="text-sm text-muted-foreground">{stats.description}</p>
            ) : (
              <button type="button" className="text-sm text-muted-foreground italic hover:underline" onClick={() => setEditingDescription(true)}>
                Add a description
              </button>
            )}
          </Card>

          <Card className="flex flex-col gap-2 p-4 text-sm">
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">Size</span>
              <span className="font-mono">{formatSize(stats.size_bytes)}</span>
            </div>
            <div className="flex items-center justify-between">
              <span className="flex items-center gap-1.5 text-muted-foreground">
                <GitFork className="size-3.5" />
                Forks
              </span>
              <span className="font-mono">{stats.fork_count}</span>
            </div>
            <Button
              variant={stats.starred_by_me ? "secondary" : "outline"}
              size="sm"
              disabled={starPending}
              onClick={() => void toggleStar()}
              className="mt-1 justify-between"
            >
              <span className="flex items-center gap-1.5">
                <Star className={stats.starred_by_me ? "size-3.5 fill-current" : "size-3.5"} />
                {stats.starred_by_me ? "Starred" : "Star"}
              </span>
              <span className="font-mono">{stats.star_count}</span>
            </Button>
          </Card>

          {stats.languages.length > 0 && (
            <Card className="p-4">
              <h3 className="mb-2 font-heading text-sm font-medium">Languages</h3>
              <div className="mb-2 flex h-2 overflow-hidden rounded-full">
                {stats.languages.map((l) => (
                  <div key={l.name} style={{ width: `${l.percent}%`, backgroundColor: languageColor(l.name) }} title={`${l.name} ${l.percent.toFixed(1)}%`} />
                ))}
              </div>
              <ul className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted-foreground">
                {stats.languages.map((l) => (
                  <li key={l.name} className="flex items-center gap-1.5">
                    <span className="size-2.5 shrink-0 rounded-full" style={{ backgroundColor: languageColor(l.name) }} />
                    {l.name} {l.percent.toFixed(1)}%
                  </li>
                ))}
              </ul>
            </Card>
          )}

          <Card className="p-4">
            <h3 className="mb-2 font-heading text-sm font-medium">Community standards</h3>
            <ul className="flex flex-col gap-1.5 text-sm">
              <CommunityStandardRow label="README" met={stats.community_standards.readme} />
              <CommunityStandardRow label="License" met={stats.community_standards.license} />
              <CommunityStandardRow label="Security policy" met={stats.community_standards.security_policy} />
              <CommunityStandardRow label="Code of conduct" met={stats.community_standards.code_of_conduct} />
              <CommunityStandardRow label="Contributing guide" met={stats.community_standards.contributing} />
            </ul>
          </Card>

          {/* The design's agent-activity card: the platform's own
           * differentiator, shown beside the repo it acted on. Same real
           * ledger the Agent Activity page reads (Phase 7, 7E), just the
           * newest few entries in their scan-friendly form. A repo with
           * no recorded agent actions (or a failed fetch) simply hides
           * the card -- absence is a normal state, not an error. */}
          <AgentActivityCard repoId={repoId} />
        </>
      )}
    </div>
  );
}

/// A stable, deterministic accent per agent subject ("implementation-agent",
/// a scoped grant's subject, ...) -- the same hash-based approach
/// `languageColor` above uses, so a subject keeps its color across
/// reloads without a lookup table.
function subjectColor(subject: string): string {
  let hash = 0;
  for (let i = 0; i < subject.length; i++) hash = (hash * 31 + subject.charCodeAt(i)) >>> 0;
  const hues = [186, 38, 142, 217, 32, 271];
  return `hsl(${hues[hash % hues.length]} 65% 55%)`;
}

function AgentActivityCard({ repoId }: { repoId: string }) {
  const { t, i18n } = useTranslation();
  const [entries, setEntries] = useState<AgentActivityEntry[] | null>(null);
  useEffect(() => {
    let cancelled = false;
    listAgentActivity(repoId, 3)
      .then((result) => {
        if (!cancelled) setEntries(result);
      })
      .catch(() => {
        if (!cancelled) setEntries([]);
      });
    return () => {
      cancelled = true;
    };
  }, [repoId]);
  if (!entries || entries.length === 0) return null;
  return (
    <Card className="p-4">
      <h3 className="mb-2 font-heading text-sm font-medium">{t("repo_browse_page.agent_activity_title")}</h3>
      <ul className="flex flex-col gap-2">
        {entries.map((e, i) => (
          <li key={i} className="rounded-md bg-muted/60 p-2">
            <p className="flex items-center gap-1.5 font-mono text-xs">
              <span className="size-2 shrink-0 rounded-full" style={{ backgroundColor: subjectColor(e.subject) }} />
              <span className="truncate">{e.subject}</span>
            </p>
            <p className="mt-1 truncate font-mono text-[10px] text-muted-foreground" title={`${e.action} ${e.resource_ref}`}>
              {e.action} · {timeAgo(new Date(e.created_at), i18n.language)}
            </p>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function CommunityStandardRow({ label, met }: { label: string; met: boolean }) {
  return (
    <li className={`flex items-center gap-1.5 ${met ? "" : "text-muted-foreground"}`}>
      {met ? <CircleCheck className="size-3.5 text-green-600" /> : <Circle className="size-3.5" />}
      {label}
    </li>
  );
}
