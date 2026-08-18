import { useEffect, useState } from "react";
import { AlertCircle, Plus, Trash2 } from "lucide-react";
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

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createTaskReferencePattern(orgId, trackerName.trim(), pattern.trim(), urlTemplate);
      setTrackerName("");
      setPattern("");
      setUrlTemplate("");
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
      <h2 className="mb-2 font-heading text-sm font-medium">Task reference patterns</h2>
      <p className="mb-3 text-xs text-muted-foreground">
        Regexes that turn text like "ACME-123" in a commit message into a real link to your tracker.
      </p>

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
                <span className="flex-1 text-xs text-muted-foreground italic">no link configured</span>
              )}
              <Button variant="ghost" size="sm" title="Remove pattern" onClick={() => void remove(p.id)}>
                <Trash2 className="size-3.5" />
              </Button>
            </li>
          ))}
          {patterns.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">No task reference patterns configured.</li>}
        </ul>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Input placeholder="Tracker name (e.g. jira)" value={trackerName} onChange={(e) => setTrackerName(e.target.value)} className="w-40" />
        <Input placeholder="Pattern (regex, e.g. [A-Z]+-[0-9]+)" value={pattern} onChange={(e) => setPattern(e.target.value)} className="flex-1 font-mono text-xs" />
        <Input
          placeholder="URL template, optional (https://.../browse/{ref})"
          value={urlTemplate}
          onChange={(e) => setUrlTemplate(e.target.value)}
          className="flex-1 font-mono text-xs"
        />
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !trackerName.trim() || !pattern.trim()}>
          <Plus className="size-3.5" />
          Add pattern
        </Button>
      </div>
    </div>
  );
}
