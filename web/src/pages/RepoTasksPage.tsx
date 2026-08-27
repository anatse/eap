import { useEffect, useState } from "react";
import { AlertCircle, CircleCheck, CircleDashed, CircleX, Loader2, Pencil, Play, Plus, Trash2, Undo2 } from "lucide-react";
import { Link, useLocation, useParams } from "react-router";
import {
  type AgentTaskInfo,
  cancelTask,
  claimTask,
  completeTask,
  createTask,
  deleteTask,
  listTasks,
  releaseTask,
  updateTask,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";

const STATUS_FILTERS = ["all", "open", "in_progress", "done", "cancelled"] as const;
type StatusFilter = (typeof STATUS_FILTERS)[number];

const PRIORITY_VARIANT: Record<AgentTaskInfo["priority"], "outline" | "secondary" | "default" | "destructive"> = {
  low: "outline",
  normal: "secondary",
  high: "default",
  urgent: "destructive",
};

/// Backlog item 9: a flat, repo-scoped agent task queue -- the
/// human/UI-facing view onto the exact same `agent_task` rows
/// `crates/agentgw`'s own list_open_tasks/claim_task/release_task/
/// complete_task MCP tools work against, so a task an agent claims here
/// shows up here too and vice versa. Structure mirrors
/// `RepoReleasesPage`/`RepoBranchesPage` (centered max-w-3xl, breadcrumb,
/// header Plus button, Card p-0 + ul.divide-y, immediate action buttons,
/// no confirm dialogs).
export function RepoTasksPage() {
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [tasks, setTasks] = useState<AgentTaskInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<StatusFilter>("all");
  const [createOpen, setCreateOpen] = useState(false);
  const [editing, setEditing] = useState<AgentTaskInfo | null>(null);
  const [pending, setPending] = useState<string | null>(null);

  async function load() {
    try {
      setTasks(await listTasks(repoId, filter === "all" ? undefined : filter));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    setTasks(null);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, filter]);

  async function run(taskId: string, action: (repoId: string, taskId: string) => Promise<AgentTaskInfo>) {
    setError(null);
    setPending(taskId);
    try {
      await action(repoId, taskId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  async function remove(taskId: string) {
    setError(null);
    setPending(taskId);
    try {
      await deleteTask(repoId, taskId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4 flex flex-wrap items-center justify-between gap-4">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">Repositories</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/tree`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>Tasks</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <div className="flex items-center gap-2">
          <Select value={filter} onValueChange={(v) => setFilter(v as StatusFilter)}>
            <SelectTrigger className="h-8 w-36">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {STATUS_FILTERS.map((s) => (
                <SelectItem key={s} value={s}>
                  {s === "all" ? "All statuses" : s.replace("_", " ")}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="size-3.5" />
            New task
          </Button>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {tasks === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {tasks && (
        <Card className="p-0">
          <ul className="divide-y">
            {tasks.map((t) => (
              <li key={t.id} className="flex items-start gap-3 px-4 py-3">
                <StatusIcon status={t.status} />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium">{t.title}</span>
                    <Badge variant={PRIORITY_VARIANT[t.priority]}>{t.priority}</Badge>
                    {t.claimed_by && (
                      <span className="text-xs text-muted-foreground">
                        claimed by <span className="font-mono">{t.claimed_by}</span>
                      </span>
                    )}
                  </div>
                  {t.description && <p className="mt-1 whitespace-pre-wrap text-sm text-muted-foreground">{t.description}</p>}
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  {t.status === "open" && (
                    <Button variant="ghost" size="sm" title="Claim" disabled={pending === t.id} onClick={() => void run(t.id, claimTask)}>
                      <Play className="size-3.5" />
                    </Button>
                  )}
                  {t.status === "in_progress" && (
                    <>
                      <Button variant="ghost" size="sm" title="Complete" disabled={pending === t.id} onClick={() => void run(t.id, completeTask)}>
                        <CircleCheck className="size-3.5" />
                      </Button>
                      <Button variant="ghost" size="sm" title="Release back to the queue" disabled={pending === t.id} onClick={() => void run(t.id, releaseTask)}>
                        <Undo2 className="size-3.5" />
                      </Button>
                    </>
                  )}
                  {(t.status === "open" || t.status === "in_progress") && (
                    <Button variant="ghost" size="sm" title="Cancel" disabled={pending === t.id} onClick={() => void run(t.id, cancelTask)}>
                      <CircleX className="size-3.5" />
                    </Button>
                  )}
                  <Button variant="ghost" size="sm" title="Edit" onClick={() => setEditing(t)}>
                    <Pencil className="size-3.5" />
                  </Button>
                  <Button variant="ghost" size="sm" title="Delete" disabled={pending === t.id} onClick={() => void remove(t.id)}>
                    <Trash2 className="size-3.5" />
                  </Button>
                </div>
              </li>
            ))}
            {tasks.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">No tasks.</li>}
          </ul>
        </Card>
      )}

      <CreateTaskDialog repoId={repoId} open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
      {editing && <EditTaskDialog repoId={repoId} task={editing} onOpenChange={(open) => !open && setEditing(null)} onUpdated={load} />}
    </div>
  );
}

function StatusIcon({ status }: { status: AgentTaskInfo["status"] }) {
  switch (status) {
    case "open":
      return <CircleDashed className="mt-0.5 size-4 shrink-0 text-muted-foreground" />;
    case "in_progress":
      return <Loader2 className="mt-0.5 size-4 shrink-0 text-blue-600" />;
    case "done":
      return <CircleCheck className="mt-0.5 size-4 shrink-0 text-green-600" />;
    case "cancelled":
      return <CircleX className="mt-0.5 size-4 shrink-0 text-muted-foreground" />;
  }
}

function CreateTaskDialog({ repoId, open, onOpenChange, onCreated }: { repoId: string; open: boolean; onOpenChange: (open: boolean) => void; onCreated: () => Promise<void> }) {
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [priority, setPriority] = useState<AgentTaskInfo["priority"]>("normal");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) {
      setTitle("");
      setDescription("");
      setPriority("normal");
      setError(null);
    }
  }, [open]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createTask(repoId, title.trim(), description, priority);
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
          <DialogTitle>New task</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder="Title" value={title} onChange={(e) => setTitle(e.target.value)} />
          <Textarea placeholder="Description (optional)" value={description} onChange={(e) => setDescription(e.target.value)} className="min-h-20" />
          <Select value={priority} onValueChange={(v) => setPriority(v as AgentTaskInfo["priority"])}>
            <SelectTrigger>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="low">Low</SelectItem>
              <SelectItem value="normal">Normal</SelectItem>
              <SelectItem value="high">High</SelectItem>
              <SelectItem value="urgent">Urgent</SelectItem>
            </SelectContent>
          </Select>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !title.trim()}>
            {submitting ? "Creating…" : "Create"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function EditTaskDialog({ repoId, task, onOpenChange, onUpdated }: { repoId: string; task: AgentTaskInfo; onOpenChange: (open: boolean) => void; onUpdated: () => Promise<void> }) {
  const [title, setTitle] = useState(task.title);
  const [description, setDescription] = useState(task.description);
  const [priority, setPriority] = useState<AgentTaskInfo["priority"]>(task.priority);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await updateTask(repoId, task.id, { title: title.trim(), description, priority });
      onOpenChange(false);
      await onUpdated();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Edit task</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder="Title" value={title} onChange={(e) => setTitle(e.target.value)} />
          <Textarea placeholder="Description" value={description} onChange={(e) => setDescription(e.target.value)} className="min-h-20" />
          <Select value={priority} onValueChange={(v) => setPriority(v as AgentTaskInfo["priority"])}>
            <SelectTrigger>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="low">Low</SelectItem>
              <SelectItem value="normal">Normal</SelectItem>
              <SelectItem value="high">High</SelectItem>
              <SelectItem value="urgent">Urgent</SelectItem>
            </SelectContent>
          </Select>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !title.trim()}>
            {submitting ? "Saving…" : "Save"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
