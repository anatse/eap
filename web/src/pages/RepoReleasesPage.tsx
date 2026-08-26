import { useEffect, useRef, useState } from "react";
import { AlertCircle, ChevronDown, ChevronRight, Download, Package, Pencil, Plus, Tag, Trash2, Upload } from "lucide-react";
import { Link, useLocation, useParams } from "react-router";
import {
  createRelease,
  createReleaseAsset,
  deleteRelease,
  deleteReleaseAsset,
  getRelease,
  getReleaseAssetRaw,
  listReleases,
  type ReleaseAssetInfo,
  type ReleaseDetail,
  type ReleaseInfo,
  updateRelease,
  uploadToPresignedUrl,
  verifyReleaseAsset,
} from "@/api";
import { formatSize } from "@/lib/format";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";

/// Backlog item 8: "Создание релизов и тегов, прикрепление артефактов,
/// артефакты также могут быть прикреплены через ci/cd джобу." Structure
/// mirrors `RepoBranchesPage` (centered `max-w-3xl`, breadcrumb, header
/// `Plus` button, `Card p-0` + `ul.divide-y`, immediate delete with no
/// confirm dialog); each release row expands in place to a real asset
/// manager rather than a separate detail route, since a release's own
/// detail is small enough (title/body/flags + a handful of assets) not
/// to earn a second page.
///
/// A CI/CD job attaches an artifact through the exact same
/// `createReleaseAsset`/`uploadToPresignedUrl`/`verifyReleaseAsset` REST
/// calls this page itself makes, just with a PAT bearer token instead of
/// a browser session — nothing here is human-only.
export function RepoReleasesPage() {
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [releases, setReleases] = useState<ReleaseInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [editing, setEditing] = useState<ReleaseInfo | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);

  async function load() {
    try {
      setReleases(await listReleases(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  async function remove(releaseId: string) {
    setError(null);
    setPendingDelete(releaseId);
    try {
      await deleteRelease(repoId, releaseId);
      if (expanded === releaseId) setExpanded(null);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDelete(null);
    }
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between gap-4">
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
              <BreadcrumbPage>Releases</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          New release
        </Button>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {releases === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-20 w-full rounded-lg" />
          ))}
        </div>
      )}

      {releases && (
        <div className="flex flex-col gap-3">
          {releases.map((r) => (
            <Card key={r.id} className="p-0">
              <div className="flex items-start gap-3 px-4 py-3">
                <button
                  type="button"
                  className="mt-0.5 shrink-0 text-muted-foreground hover:text-foreground"
                  onClick={() => setExpanded(expanded === r.id ? null : r.id)}
                  title={expanded === r.id ? "Collapse" : "Show assets"}
                >
                  {expanded === r.id ? <ChevronDown className="size-4" /> : <ChevronRight className="size-4" />}
                </button>
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium">{r.title}</span>
                    <Badge variant="outline" className="gap-1 font-mono text-xs">
                      <Tag className="size-3" />
                      {r.tag_name}
                    </Badge>
                    {r.draft && <Badge variant="secondary">draft</Badge>}
                    {r.prerelease && <Badge variant="secondary">prerelease</Badge>}
                  </div>
                  <p className="mt-0.5 text-xs text-muted-foreground">
                    {r.author_subject} released {new Date(r.created_at).toLocaleString()} · <span className="font-mono">{r.target_commit.slice(0, 12)}</span>
                  </p>
                  {r.body && <p className="mt-2 whitespace-pre-wrap text-sm text-muted-foreground">{r.body}</p>}
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <Button variant="ghost" size="sm" title="Edit release" onClick={() => setEditing(r)}>
                    <Pencil className="size-3.5" />
                  </Button>
                  <Button variant="ghost" size="sm" title="Delete release" disabled={pendingDelete === r.id} onClick={() => void remove(r.id)}>
                    <Trash2 className="size-3.5" />
                  </Button>
                </div>
              </div>
              {expanded === r.id && (
                <div className="border-t px-4 py-3">
                  <AssetsSection repoId={repoId} releaseId={r.id} />
                </div>
              )}
            </Card>
          ))}
          {releases.length === 0 && (
            <Card className="p-0">
              <p className="px-4 py-6 text-center text-sm text-muted-foreground">No releases yet.</p>
            </Card>
          )}
        </div>
      )}

      <CreateReleaseDialog repoId={repoId} open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
      {editing && <EditReleaseDialog repoId={repoId} release={editing} onOpenChange={(open) => !open && setEditing(null)} onUpdated={load} />}
    </div>
  );
}

function AssetsSection({ repoId, releaseId }: { repoId: string; releaseId: string }) {
  const [detail, setDetail] = useState<ReleaseDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [uploading, setUploading] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);
  const [pendingDownload, setPendingDownload] = useState<string | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);

  async function load() {
    try {
      setDetail(await getRelease(repoId, releaseId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, releaseId]);

  async function upload(file: File) {
    setError(null);
    setUploading(true);
    try {
      const created = await createReleaseAsset(repoId, releaseId, file.name, file.size, file.type || undefined);
      await uploadToPresignedUrl(created.upload_url, file);
      const verified = await verifyReleaseAsset(repoId, releaseId, created.id);
      if (verified.status !== "verified") {
        throw new Error(verified.status === "size_mismatch" ? `upload incomplete: expected ${verified.expected} bytes, got ${verified.actual}` : "upload did not land in storage");
      }
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setUploading(false);
    }
  }

  async function remove(asset: ReleaseAssetInfo) {
    setError(null);
    setPendingDelete(asset.id);
    try {
      await deleteReleaseAsset(repoId, releaseId, asset.id);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDelete(null);
    }
  }

  async function download(asset: ReleaseAssetInfo) {
    setError(null);
    setPendingDownload(asset.id);
    try {
      const blob = await getReleaseAssetRaw(repoId, releaseId, asset.id);
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = asset.name;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDownload(null);
    }
  }

  if (!detail && !error) return <Skeleton className="h-10 w-full rounded-lg" />;

  return (
    <div className="flex flex-col gap-2">
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      {detail && (
        <ul className="flex flex-col divide-y rounded-md border">
          {detail.assets.map((a) => (
            <li key={a.id} className="flex items-center gap-2 px-3 py-2 text-sm">
              <Package className="size-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate">{a.name}</span>
              {!a.uploaded && (
                <Badge variant="secondary" className="text-xs">
                  uploading…
                </Badge>
              )}
              <span className="text-xs text-muted-foreground">{formatSize(a.size_bytes)}</span>
              <Button variant="ghost" size="sm" title="Download" disabled={!a.uploaded || pendingDownload === a.id} onClick={() => void download(a)}>
                <Download className="size-3.5" />
              </Button>
              <Button variant="ghost" size="sm" title="Delete asset" disabled={pendingDelete === a.id} onClick={() => void remove(a)}>
                <Trash2 className="size-3.5" />
              </Button>
            </li>
          ))}
          {detail.assets.length === 0 && <li className="px-3 py-4 text-center text-xs text-muted-foreground">No artifacts attached.</li>}
        </ul>
      )}
      <input
        ref={fileInput}
        type="file"
        className="hidden"
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (file) void upload(file);
        }}
      />
      <Button variant="outline" size="sm" className="self-start" disabled={uploading} onClick={() => fileInput.current?.click()}>
        <Upload className="size-3.5" />
        {uploading ? "Uploading…" : "Add artifact"}
      </Button>
    </div>
  );
}

function CreateReleaseDialog({ repoId, open, onOpenChange, onCreated }: { repoId: string; open: boolean; onOpenChange: (open: boolean) => void; onCreated: () => Promise<void> }) {
  const [tagName, setTagName] = useState("");
  const [target, setTarget] = useState("");
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [draft, setDraft] = useState(false);
  const [prerelease, setPrerelease] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) {
      setTagName("");
      setTarget("");
      setTitle("");
      setBody("");
      setDraft(false);
      setPrerelease(false);
      setError(null);
    }
  }, [open]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createRelease(repoId, { tagName: tagName.trim(), target: target.trim(), title: title.trim(), body, draft, prerelease });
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
          <DialogTitle>New release</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder="Tag (e.g. v1.0.0)" value={tagName} onChange={(e) => setTagName(e.target.value)} />
          <Input placeholder="Target — branch, tag, or commit sha (default branch if empty; ignored if the tag already exists)" value={target} onChange={(e) => setTarget(e.target.value)} />
          <Input placeholder="Release title" value={title} onChange={(e) => setTitle(e.target.value)} />
          <Textarea placeholder="Release notes (optional)" value={body} onChange={(e) => setBody(e.target.value)} className="min-h-24" />
          <label className="flex items-center gap-2 text-sm">
            <Checkbox checked={draft} onCheckedChange={(v) => setDraft(v === true)} />
            Draft
          </label>
          <label className="flex items-center gap-2 text-sm">
            <Checkbox checked={prerelease} onCheckedChange={(v) => setPrerelease(v === true)} />
            Pre-release
          </label>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !tagName.trim() || !title.trim()}>
            {submitting ? "Creating…" : "Create"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function EditReleaseDialog({
  repoId,
  release,
  onOpenChange,
  onUpdated,
}: {
  repoId: string;
  release: ReleaseInfo;
  onOpenChange: (open: boolean) => void;
  onUpdated: () => Promise<void>;
}) {
  const [title, setTitle] = useState(release.title);
  const [body, setBody] = useState(release.body);
  const [draft, setDraft] = useState(release.draft);
  const [prerelease, setPrerelease] = useState(release.prerelease);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await updateRelease(repoId, release.id, { title: title.trim(), body, draft, prerelease });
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
          <DialogTitle>Edit release</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <p className="text-xs text-muted-foreground">
            Tag <span className="font-mono">{release.tag_name}</span> and its commit are fixed — cut a new release to point elsewhere.
          </p>
          <Input placeholder="Release title" value={title} onChange={(e) => setTitle(e.target.value)} />
          <Textarea placeholder="Release notes" value={body} onChange={(e) => setBody(e.target.value)} className="min-h-24" />
          <label className="flex items-center gap-2 text-sm">
            <Checkbox checked={draft} onCheckedChange={(v) => setDraft(v === true)} />
            Draft
          </label>
          <label className="flex items-center gap-2 text-sm">
            <Checkbox checked={prerelease} onCheckedChange={(v) => setPrerelease(v === true)} />
            Pre-release
          </label>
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
