import { useEffect, useState } from "react";
import { AlertCircle, Plus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { createTaskReferencePattern, deleteTaskReferencePattern, listTaskReferencePatterns, type TaskReferencePatternInfo } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// UI-8c: which task-tracker regex patterns this org has configured,
/// each with an optional `url_template` (UI-8a) that's what actually
/// turns a matched reference into a real link (UI-8b) rather than plain
/// text. `GET`/`POST`/`DELETE /orgs/{id}/task-reference-patterns` all
/// need `admin` on the org, same standing `RoleBindingsPanel` (this
/// panel's own structural template) needs for its own listing.
export function TaskReferencePatternsPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [patterns, setPatterns] = useState<TaskReferencePatternInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [trackerName, setTrackerName] = useState("");
  const [pattern, setPattern] = useState("");
  const [urlTemplate, setUrlTemplate] = useState("");
  const [submitting, setSubmitting] = useState(false);

  async function load() {
    try {
      setPatterns(await listTaskReferencePatterns(orgId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [orgId]);

  const [adding, setAdding] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createTaskReferencePattern(orgId, trackerName.trim(), pattern.trim(), urlTemplate);
      setTrackerName("");
      setPattern("");
      setUrlTemplate("");
      setAdding(false);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  async function remove(patternId: string) {
    setError(null);
    try {
      await deleteTaskReferencePattern(orgId, patternId);
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div>
      <h2 className="mb-2 font-heading text-sm font-medium">{t("task_reference_patterns_panel.title")}</h2>
      <p className="mb-3 text-xs text-muted-foreground">{t("task_reference_patterns_panel.description")}</p>

      {error && (
        <Alert variant="destructive" className="mb-3">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {patterns === null && !error && (
        <div className="flex flex-col gap-1.5">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-8 w-full" />
          ))}
        </div>
      )}

      {patterns && (
        <ul className="mb-3 divide-y rounded-lg border">
          {patterns.map((p) => (
            <li key={p.id} className="flex items-center gap-3 px-3 py-2 text-sm">
              <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-xs">{p.tracker_name}</span>
              <span className="min-w-0 flex-1 truncate font-mono text-xs">{p.pattern}</span>
              {p.url_template ? (
                <span className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground" title={p.url_template}>
                  {p.url_template}
                </span>
              ) : (
                <span className="flex-1 text-xs text-muted-foreground italic">{t("task_reference_patterns_panel.no_link_configured")}</span>
              )}
              <Button variant="ghost" size="sm" title={t("task_reference_patterns_panel.remove_pattern")} onClick={() => void remove(p.id)}>
                <Trash2 className="size-3.5" />
              </Button>
            </li>
          ))}
          {patterns.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">{t("task_reference_patterns_panel.no_patterns")}</li>}
        </ul>
      )}

      {/* The form opens on request: an open form on a page with no patterns read as if something had to be filled in. */}
      {!adding ? (
        <Button size="sm" variant="outline" onClick={() => setAdding(true)}>
          <Plus className="size-3.5" />
          {t("task_reference_patterns_panel.new_pattern")}
        </Button>
      ) : (
      <div className="flex flex-wrap items-center gap-2">
        <Input placeholder={t("task_reference_patterns_panel.tracker_name_placeholder")} value={trackerName} onChange={(e) => setTrackerName(e.target.value)} className="w-40" />
        <Input placeholder={t("task_reference_patterns_panel.pattern_placeholder")} value={pattern} onChange={(e) => setPattern(e.target.value)} className="flex-1 font-mono text-xs" />
        <Input
          placeholder={t("task_reference_patterns_panel.url_template_placeholder")}
          value={urlTemplate}
          onChange={(e) => setUrlTemplate(e.target.value)}
          className="flex-1 font-mono text-xs"
        />
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !trackerName.trim() || !pattern.trim()}>
          <Plus className="size-3.5" />
          {t("task_reference_patterns_panel.add_pattern")}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => setAdding(false)}>{t("common.cancel")}</Button>
      </div>
      )}
    </div>
  );
}
