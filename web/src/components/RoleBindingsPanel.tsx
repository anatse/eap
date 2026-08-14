import { useEffect, useState } from "react";
import { AlertCircle, Trash2, UserPlus } from "lucide-react";
import { createRoleBinding, deleteRoleBinding, listRoleBindings, type RoleBindingInfo } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";

const ROLES = ["reader", "developer", "maintainer", "owner"];

/// Who can do what in this org -- `GET/POST/DELETE
/// /orgs/{id}/role-bindings` (P1-5). Listing needs `admin`; changing the
/// list needs `grant` (only `Owner` carries it) -- a 403 from either is a
/// real, expected outcome for a caller without that standing, surfaced
/// as a real error, not silently hidden.
export function RoleBindingsPanel({ orgId }: { orgId: string }) {
  const [bindings, setBindings] = useState<RoleBindingInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [subject, setSubject] = useState("");
  const [role, setRole] = useState("reader");
  const [effect, setEffect] = useState<"allow" | "deny">("allow");
  const [submitting, setSubmitting] = useState(false);

  async function load() {
    try {
      setBindings(await listRoleBindings(orgId));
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
      await createRoleBinding(orgId, subject.trim(), role, effect);
      setSubject("");
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  async function remove(bindingId: string) {
    setError(null);
    try {
      await deleteRoleBinding(orgId, bindingId);
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div>
      <h2 className="mb-2 font-heading text-sm font-medium">Role bindings</h2>

      {error && (
        <Alert variant="destructive" className="mb-3">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {bindings === null && !error && (
        <div className="flex flex-col gap-1.5">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-8 w-full" />
          ))}
        </div>
      )}

      {bindings && (
        <ul className="mb-3 divide-y rounded-lg border">
          {bindings.map((b) => (
            <li key={b.id} className="flex items-center gap-3 px-3 py-2 text-sm">
              <span className="min-w-0 flex-1 truncate font-mono">{b.subject}</span>
              <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{b.role}</span>
              <span className="text-xs text-muted-foreground">{b.effect}</span>
              <Button variant="ghost" size="sm" title="Remove binding" onClick={() => void remove(b.id)}>
                <Trash2 className="size-3.5" />
              </Button>
            </li>
          ))}
          {bindings.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">No role bindings on this org.</li>}
        </ul>
      )}

      <div className="flex items-center gap-2">
        <Input placeholder="Subject (Keycloak sub)" value={subject} onChange={(e) => setSubject(e.target.value)} className="flex-1" />
        <Select value={role} onValueChange={setRole}>
          <SelectTrigger size="sm" className="w-32">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {ROLES.map((r) => (
              <SelectItem key={r} value={r}>
                {r}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={effect} onValueChange={(v) => setEffect(v as "allow" | "deny")}>
          <SelectTrigger size="sm" className="w-24">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="allow">allow</SelectItem>
            <SelectItem value="deny">deny</SelectItem>
          </SelectContent>
        </Select>
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !subject.trim()}>
          <UserPlus className="size-3.5" />
          Add
        </Button>
      </div>
    </div>
  );
}
