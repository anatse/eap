import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router";
import { listBranches } from "@/api";

export function LineSelector({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const [params, setParams] = useSearchParams();
  const [branches, setBranches] = useState<string[]>([]);
  useEffect(() => { void listBranches(repoId).then((items) => setBranches(items.map((item) => item.name.startsWith("refs/heads/") ? item.name : `refs/heads/${item.name}`))).catch(() => setBranches([])); }, [repoId]);
  const selected = params.get("ref") ?? "";
  return <label className="flex items-center gap-2 text-sm">{t("common.reading_line")} <select aria-label={t("common.reading_line")} value={selected} onChange={(event) => { const next = new URLSearchParams(params); if (event.target.value) next.set("ref", event.target.value); else next.delete("ref"); setParams(next); }} className="rounded border bg-background px-2 py-1"><option value="">{t("common.default_view")}</option>{branches.map((branch) => <option key={branch} value={branch}>{branch}</option>)}</select></label>;
}
