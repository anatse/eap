import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getDynamicParameters, putDynamicParameter, type DynamicParameter } from "@/api";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

type Draft = string | boolean;

function draftOf(parameter: DynamicParameter): Draft {
  if (parameter.kind === "boolean") return parameter.value === true;
  return parameter.value === null || parameter.value === undefined ? "" : String(parameter.value);
}

function valueOf(parameter: DynamicParameter, draft: Draft): unknown {
  if (parameter.kind === "boolean") return draft === true;
  if (parameter.kind === "integer") {
    const number = Number(draft);
    return Number.isInteger(number) ? number : draft;
  }
  return draft;
}

/// The runtime parameters the platform registers, each with its own name, description and type. The
/// reservation reads a changed value on its next use, so saving here needs no restart.
export function OrgDynamicParametersPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [parameters, setParameters] = useState<DynamicParameter[] | null>(null);
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [message, setMessage] = useState<{ kind: "ok" | "error"; text: string } | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  useEffect(() => {
    getDynamicParameters(orgId)
      .then((loaded) => {
        setParameters(loaded);
        setDrafts(Object.fromEntries(loaded.map((parameter) => [parameter.key, draftOf(parameter)])));
      })
      .catch(() => setMessage({ kind: "error", text: t("org_dynamic_parameters.load_error") }));
  }, [orgId, t]);

  function valid(parameter: DynamicParameter): boolean {
    const draft = drafts[parameter.key];
    if (parameter.kind === "boolean") return typeof draft === "boolean";
    if (parameter.kind === "integer") {
      const number = Number(draft);
      return Number.isInteger(number) && (parameter.minimum === null || number >= parameter.minimum) && (parameter.maximum === null || number <= parameter.maximum);
    }
    return typeof draft === "string" && draft.length > 0;
  }

  function changed(parameter: DynamicParameter): boolean {
    return JSON.stringify(valueOf(parameter, drafts[parameter.key])) !== JSON.stringify(parameter.value);
  }

  async function save(parameter: DynamicParameter) {
    setBusy(parameter.key);
    try {
      const next = await putDynamicParameter(orgId, parameter.key, valueOf(parameter, drafts[parameter.key]));
      setParameters((current) => (current ?? []).map((entry) => (entry.key === next.key ? next : entry)));
      setDrafts((current) => ({ ...current, [next.key]: draftOf(next) }));
      setMessage({ kind: "ok", text: t("org_dynamic_parameters.saved") });
    } catch {
      setMessage({ kind: "error", text: t("org_dynamic_parameters.save_error") });
    } finally {
      setBusy(null);
    }
  }

  return (
    <section data-testid="org-dynamic-parameters">
      <h2 className="font-heading text-sm font-medium">{t("org_dynamic_parameters.title")}</h2>
      <p className="mt-1 text-xs text-muted-foreground">{t("org_dynamic_parameters.description")}</p>
      {parameters === null && <p className="mt-2 text-xs text-muted-foreground">{t("org_dynamic_parameters.loading")}</p>}
      <div className="mt-3 flex flex-col gap-3">
        {(parameters ?? []).map((parameter) => {
          const draft = drafts[parameter.key] ?? draftOf(parameter);
          return (
            <div key={parameter.key} className="rounded-md border p-3" data-testid={`dynamic-parameter-${parameter.key}`}>
              <div className="flex flex-wrap items-baseline gap-2">
                <span className="text-sm font-medium">{parameter.display_name}</span>
                <code className="text-[11px] text-muted-foreground">{parameter.key}</code>
                <span className="rounded bg-muted px-1.5 text-[11px] text-muted-foreground">{parameter.kind}</span>
              </div>
              <p className="mt-1 text-xs text-muted-foreground">{parameter.description}</p>
              <div className="mt-2 flex flex-wrap items-center gap-2">
                {parameter.kind === "boolean" ? (
                  <input type="checkbox" checked={draft === true} disabled={busy !== null} onChange={(event) => setDrafts((current) => ({ ...current, [parameter.key]: event.target.checked }))} aria-label={parameter.display_name} />
                ) : parameter.kind === "integer" ? (
                  <Input
                    className="w-24"
                    type="number"
                    min={parameter.minimum ?? undefined}
                    max={parameter.maximum ?? undefined}
                    value={String(draft)}
                    disabled={busy !== null}
                    onChange={(event) => setDrafts((current) => ({ ...current, [parameter.key]: event.target.value }))}
                    aria-label={parameter.display_name}
                  />
                ) : (
                  <Input className="w-64" value={String(draft)} disabled={busy !== null} onChange={(event) => setDrafts((current) => ({ ...current, [parameter.key]: event.target.value }))} aria-label={parameter.display_name} />
                )}
                <Button size="sm" disabled={!valid(parameter) || !changed(parameter) || busy !== null} onClick={() => void save(parameter)}>
                  {t("org_dynamic_parameters.save")}
                </Button>
                {!valid(parameter) && <span className="text-xs text-destructive">{t("org_dynamic_parameters.invalid")}</span>}
                <span className="text-xs text-muted-foreground">
                  {t("org_dynamic_parameters.default")}: {String(parameter.default_value)}
                </span>
              </div>
            </div>
          );
        })}
      </div>
      {message && (
        <p className={`mt-2 text-xs ${message.kind === "error" ? "text-destructive" : "text-muted-foreground"}`} role="status">
          {message.text}
        </p>
      )}
    </section>
  );
}
