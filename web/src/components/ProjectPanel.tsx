import { useEffect, useState } from "react";
import { AlertCircle, FolderKanban } from "lucide-react";
import { useTranslation } from "react-i18next";
import { updateOrgProjectFields, type OrgKind, type OrgSummary } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";

const ORG_KINDS: OrgKind[] = ["ORGANIZATION", "GROUP", "SYSTEM"];

/// "Наброски" idea #1 (`tasks/impr_and_errors.md`), typed per Phase 9
/// decision D1: `kind` marks this org node's type (a pure UI marker —
/// `Organization::kind`'s own doc says it's never consulted by
/// authorization) and, when it's `SYSTEM`, lets an admin write the
/// project's own architecture doc, for AI and human readers.
/// Deliberately not a separate page — a "Project" is an ordinary org
/// node with two extra fields, so this lives right in `OrgDetailPage`
/// alongside its existing repos/role-bindings/task-reference panels,
/// which already give a project everything else the original sketch
/// asked for (multiple repos, a "team" via role bindings) for free.
export function ProjectPanel({ org, onUpdated }: { org: OrgSummary; onUpdated: (org: OrgSummary) => void }) {
  const { t } = useTranslation();
  const [kind, setKind] = useState<OrgKind>(org.kind);
  const [doc, setDoc] = useState(org.architecture_doc ?? "");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  // Reset local edit state when a different org loads in (this panel is
  // reused across navigations, not remounted).
  useEffect(() => {
    setKind(org.kind);
    setDoc(org.architecture_doc ?? "");
  }, [org.id, org.kind, org.architecture_doc]);

  const dirty = kind !== org.kind || doc !== (org.architecture_doc ?? "");

  async function save() {
    setSaving(true);
    setError(null);
    try {
      const updated = await updateOrgProjectFields(org.id, kind, doc);
      onUpdated(updated);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div>
      <div className="mb-2 flex items-center gap-2">
        <h2 className="font-heading text-sm font-medium">{t("project_panel.title")}</h2>
        {org.kind === "SYSTEM" && (
          <Badge variant="secondary" className="gap-1">
            <FolderKanban className="size-3" />
            {t("project_panel.badge")}
          </Badge>
        )}
      </div>

      {error && (
        <Alert variant="destructive" className="mb-3">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <label className="mb-1 block text-sm text-muted-foreground">{t("project_panel.kind_label")}</label>
      <Select value={kind} onValueChange={(v) => setKind(v as OrgKind)}>
        <SelectTrigger className="mb-3 w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {ORG_KINDS.map((k) => (
            <SelectItem key={k} value={k}>
              {t(`project_panel.kind_${k}`)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>

      <Textarea
        value={doc}
        onChange={(e) => setDoc(e.target.value)}
        placeholder={t("project_panel.doc_placeholder")}
        className="min-h-32 font-mono text-sm"
      />

      <div className="mt-2 flex justify-end">
        <Button size="sm" disabled={!dirty || saving} onClick={() => void save()}>
          {saving ? t("project_panel.saving") : t("project_panel.save")}
        </Button>
      </div>
    </div>
  );
}
