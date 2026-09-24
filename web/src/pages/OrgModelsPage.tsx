import { useEffect, useMemo, useState } from "react";
import { AlertCircle, Cpu, Pencil, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import {
  type CatalogEntity,
  type CatalogKind,
  type CatalogSecretRef,
  createCatalogEntity,
  getOrg,
  listCatalog,
  listCatalogSecrets,
  type OrgSummary,
  putCatalogSecret,
  updateCatalogEntity,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// `model-provider-admin` task 4.1: providers, model deployments and runtimes
/// of one organization, edited from the UI. Every save is a new immutable
/// version (an edit made from a stale copy is refused, not merged), every
/// action is audited server-side, and a provider key is typed once and never
/// shown again: after saving, the page only knows its name and version.

const COMPATIBILITY = ["ollama-json-content-v1", "openai-chat-completions-v1"] as const;
const SELECT_CLASS = "h-8 w-full rounded-lg border border-input bg-transparent px-2.5 text-sm outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50";

/// A provider outside the platform's own network: data from the repository
/// leaves it in every request, so the UI says so and asks before enabling.
export function isExternalUrl(url: string): boolean {
  let host: string;
  try {
    host = new URL(url).hostname.toLowerCase();
  } catch {
    return false;
  }
  if (host === "localhost" || host.endsWith(".local") || host.endsWith(".svc") || host.endsWith(".internal") || host.includes(".svc.")) return false;
  if (!host.includes(".")) return false;
  const parts = host.split(".").map(Number);
  if (parts.length === 4 && parts.every((p) => Number.isInteger(p))) {
    const [a, b] = parts;
    return !(a === 10 || a === 127 || (a === 192 && b === 168) || (a === 172 && b >= 16 && b <= 31));
  }
  return true;
}

const text = (body: Record<string, unknown>, key: string): string => (typeof body[key] === "string" ? (body[key] as string) : "");
const num = (body: Record<string, unknown>, key: string, fallback: number): number => (typeof body[key] === "number" ? (body[key] as number) : fallback);
const flag = (body: Record<string, unknown>, key: string): boolean => body[key] === true;
const list = (body: Record<string, unknown>, key: string): string[] => (Array.isArray(body[key]) ? (body[key] as unknown[]).filter((x): x is string => typeof x === "string") : []);

type DialogState = { kind: CatalogKind; entity?: CatalogEntity } | null;

export function OrgModelsPage() {
  const { t } = useTranslation();
  const { orgId = "" } = useParams<{ orgId: string }>();
  const [org, setOrg] = useState<OrgSummary | null>(null);
  const [entities, setEntities] = useState<CatalogEntity[] | null>(null);
  const [secrets, setSecrets] = useState<CatalogSecretRef[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<DialogState>(null);

  async function load() {
    try {
      setEntities(await listCatalog(orgId));
      // The key registry is a separate endpoint; the page still works without it.
      setSecrets(await listCatalogSecrets(orgId).catch(() => []));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    getOrg(orgId).then(setOrg).catch(() => undefined);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [orgId]);

  const of = (kind: CatalogKind) => (entities ?? []).filter((e) => e.kind === kind);

  async function toggle(entity: CatalogEntity) {
    setError(null);
    try {
      await updateCatalogEntity(entity.id, entity.version, { ...entity.body, enabled: !flag(entity.body, "enabled") });
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div className="mx-auto max-w-4xl px-4 py-8">
      <Breadcrumb className="mb-4">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to="/orgs">{t("app_header.organizations")}</Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to={`/orgs/${orgId}`} className="font-mono">{org?.name ?? `${orgId.slice(0, 8)}…`}</Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage>{t("org_models.title")}</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      <div className="mb-2 flex items-center gap-3">
        <div className="flex size-10 items-center justify-center rounded-lg bg-primary text-primary-foreground">
          <Cpu className="size-5" />
        </div>
        <div>
          <h1 className="font-heading text-lg font-medium">{t("org_models.title")}</h1>
          <p className="text-xs text-muted-foreground">{t("org_models.subtitle")}</p>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="my-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error.includes("HTTP 409") ? t("org_models.stale") : error.includes("HTTP 403") ? t("org_models.forbidden") : error}</AlertDescription>
        </Alert>
      )}
      {!entities && !error && <Skeleton className="my-4 h-24 w-full" />}

      {entities && (
        <div className="mt-4 flex flex-col gap-6">
          <Section title={t("org_models.providers")} onAdd={() => setDialog({ kind: "provider" })}>
            {of("provider").map((e) => (
              <Row key={e.id} entity={e} onEdit={() => setDialog({ kind: "provider", entity: e })} onToggle={() => void toggle(e)}
                detail={<><span className="font-mono">{text(e.body, "base_url")}</span>{isExternalUrl(text(e.body, "base_url")) && <Badge variant="destructive" className="ml-2">{t("org_models.external")}</Badge>}</>}
                extra={secretLabel(e.body, secrets, t)} />
            ))}
          </Section>
          <Section title={t("org_models.deployments")} onAdd={() => setDialog({ kind: "deployment" })} disabled={of("provider").length === 0} hint={of("provider").length === 0 ? t("org_models.need_provider") : undefined}>
            {of("deployment").map((e) => (
              <Row key={e.id} entity={e} onEdit={() => setDialog({ kind: "deployment", entity: e })} onToggle={() => void toggle(e)}
                detail={<><span className="font-mono">{text(e.body, "model_id")}</span><span className="ml-2 text-muted-foreground">{text(e.body, "provider")} · {text(e.body, "compatibility_profile")}</span></>}
                extra={e.body.skills ? t("org_models.skills_on") : t("org_models.skills_off")} />
            ))}
          </Section>
          <Section title={t("org_models.runtimes")} onAdd={() => setDialog({ kind: "runtime" })} disabled={of("deployment").length === 0 || of("profile").length === 0} hint={of("profile").length === 0 ? t("org_models.need_profile") : of("deployment").length === 0 ? t("org_models.need_deployment") : undefined}>
            {of("runtime").map((e) => (
              <Row key={e.id} entity={e} onEdit={() => setDialog({ kind: "runtime", entity: e })} onToggle={() => void toggle(e)}
                detail={<><Badge variant="outline">{text(e.body, "role")}</Badge><span className="ml-2 text-muted-foreground">{text(e.body, "profile_id")} → {text(e.body, "deployment")}</span></>} />
            ))}
          </Section>
          {of("profile").length > 0 && (
            <Section title={t("org_models.profiles")}>
              {of("profile").map((e) => (
                <li key={e.id} className="flex items-center justify-between gap-3 px-4 py-2 text-sm">
                  <span className="font-mono">{e.slug}</span>
                  <span className="truncate font-mono text-xs text-muted-foreground">{text(e.body, "image_digest")}</span>
                </li>
              ))}
            </Section>
          )}
        </div>
      )}

      {dialog && entities && (
        <EntityDialog orgId={orgId} state={dialog} entities={entities} onClose={() => setDialog(null)} onSaved={() => { setDialog(null); void load(); }} />
      )}
    </div>
  );
}

function secretLabel(body: Record<string, unknown>, secrets: CatalogSecretRef[], t: (k: string, o?: Record<string, unknown>) => string): string {
  const ref = body.secret_ref as { store?: string; name?: string } | undefined;
  if (!ref) return "";
  if (ref.store === "platform") {
    const known = secrets.find((s) => s.name === ref.name);
    return t("org_models.key_platform", { name: ref.name, version: known?.version ?? "?" });
  }
  return t("org_models.key_external", { store: ref.store, name: ref.name });
}

function Section({ title, onAdd, disabled, hint, children }: { title: string; onAdd?: () => void; disabled?: boolean; hint?: string; children: React.ReactNode }) {
  const { t } = useTranslation();
  const rows = Array.isArray(children) ? children.filter(Boolean) : children;
  const empty = Array.isArray(rows) ? rows.length === 0 : !rows;
  return (
    <section>
      <div className="mb-2 flex items-center justify-between">
        <h2 className="text-sm font-medium">{title}</h2>
        {onAdd && (
          <div className="flex items-center gap-2">
            {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
            <Button size="sm" variant="outline" onClick={onAdd} disabled={disabled}>
              <Plus className="size-3.5" />
              {t("org_models.add")}
            </Button>
          </div>
        )}
      </div>
      <Card className="p-0">
        {empty ? <p className="px-4 py-3 text-sm text-muted-foreground">{t("org_models.none_yet")}</p> : <ul className="divide-y">{children}</ul>}
      </Card>
    </section>
  );
}

function Row({ entity, detail, extra, onEdit, onToggle }: { entity: CatalogEntity; detail: React.ReactNode; extra?: string; onEdit: () => void; onToggle: () => void }) {
  const { t } = useTranslation();
  const enabled = flag(entity.body, "enabled");
  return (
    <li className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 text-sm">
      <div className="min-w-0">
        <div className="flex items-center gap-2">
          <span className="font-mono font-medium">{entity.slug}</span>
          <Badge variant={enabled ? "default" : "secondary"}>{enabled ? t("org_models.enabled") : t("org_models.disabled")}</Badge>
          <span className="text-xs text-muted-foreground">v{entity.version}</span>
        </div>
        <div className="truncate text-xs">{detail}</div>
        {extra && <div className="text-xs text-muted-foreground">{extra}</div>}
        <div className="text-xs text-muted-foreground">{t("org_models.changed_by", { who: entity.changed_by })}</div>
      </div>
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" onClick={onToggle}>{enabled ? t("org_models.disable") : t("org_models.enable")}</Button>
        <Button size="sm" variant="outline" onClick={onEdit}><Pencil className="size-3.5" />{t("org_models.edit")}</Button>
      </div>
    </li>
  );
}

function Field({ label, children, hint }: { label: string; children: React.ReactNode; hint?: string }) {
  return (
    <label className="flex flex-col gap-1 text-sm">
      <span className="font-medium">{label}</span>
      {children}
      {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
    </label>
  );
}

function EntityDialog({ orgId, state, entities, onClose, onSaved }: { orgId: string; state: NonNullable<DialogState>; entities: CatalogEntity[]; onClose: () => void; onSaved: () => void }) {
  const { t } = useTranslation();
  const { kind, entity } = state;
  const body = entity?.body ?? {};
  const editing = !!entity;
  const providers = useMemo(() => entities.filter((e) => e.kind === "provider"), [entities]);
  const deployments = useMemo(() => entities.filter((e) => e.kind === "deployment"), [entities]);
  const profiles = useMemo(() => entities.filter((e) => e.kind === "profile"), [entities]);

  const [slug, setSlug] = useState(entity?.slug ?? "");
  const [enabled, setEnabled] = useState(entity ? flag(body, "enabled") : false);
  // provider
  const [displayName, setDisplayName] = useState(text(body, "display_name"));
  const [baseUrl, setBaseUrl] = useState(text(body, "base_url"));
  const existingRef = body.secret_ref as { store?: string; name?: string } | undefined;
  const [keyMode, setKeyMode] = useState<"new" | "reference">(existingRef && existingRef.store !== "platform" ? "reference" : "new");
  const [apiKey, setApiKey] = useState("");
  const [refStore, setRefStore] = useState(existingRef && existingRef.store !== "platform" ? existingRef.store ?? "" : "kubernetes");
  const [refName, setRefName] = useState(existingRef && existingRef.store !== "platform" ? existingRef.name ?? "" : "");
  const [confirmExternal, setConfirmExternal] = useState(false);
  // deployment
  const [providerSlug, setProviderSlug] = useState(text(body, "provider") || providers[0]?.slug || "");
  const [modelId, setModelId] = useState(text(body, "model_id"));
  const [compat, setCompat] = useState(text(body, "compatibility_profile") || COMPATIBILITY[0]);
  const skills = body.skills as { max_chars?: number; form?: string } | null | undefined;
  const [skillForm, setSkillForm] = useState<string>(skills?.form ?? "json-call");
  const [skillChars, setSkillChars] = useState(String(skills?.max_chars ?? 4000));
  const [capabilities, setCapabilities] = useState(list(body, "capabilities").join(",") || "tool_calling,streaming");
  const [concurrency, setConcurrency] = useState(String(num(body, "max_concurrency", 1)));
  // runtime
  const [profileId, setProfileId] = useState(text(body, "profile_id") || profiles[0]?.slug || "");
  const [role, setRole] = useState(text(body, "role") || "explore");
  const [deploymentSlug, setDeploymentSlug] = useState(text(body, "deployment") || deployments[0]?.slug || "");
  const [priority, setPriority] = useState(String(num(body, "priority", 100)));
  const [networks, setNetworks] = useState(list(body, "allowed_networks").join(",") || "platform-api,model-endpoint");

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const external = kind === "provider" && isExternalUrl(baseUrl);
  const needsConfirm = external && enabled && !(editing && flag(body, "enabled") && text(body, "base_url") === baseUrl);
  const csv = (value: string) => value.split(",").map((s) => s.trim()).filter(Boolean);

  async function save() {
    setBusy(true);
    setError(null);
    try {
      let next: Record<string, unknown>;
      if (kind === "provider") {
        let secretRef: Record<string, unknown>;
        if (keyMode === "new") {
          const name = existingRef?.store === "platform" ? String(existingRef.name) : `${slug}-key`;
          if (apiKey) {
            const stored = await putCatalogSecret(orgId, name, apiKey);
            secretRef = { store: "platform", name, version: stored.version };
          } else if (existingRef?.store === "platform") {
            secretRef = existingRef as Record<string, unknown>;
          } else {
            throw new Error(t("org_models.key_required"));
          }
          setApiKey("");
        } else {
          secretRef = { store: refStore, name: refName, version: 1 };
        }
        next = { display_name: displayName, kind: "openai-compatible", base_url: baseUrl, secret_ref: secretRef, external, enabled };
      } else if (kind === "deployment") {
        next = {
          provider: providerSlug,
          model_id: modelId,
          compatibility_profile: compat,
          skills: skillForm === "none" ? null : { max_chars: Number(skillChars), form: skillForm },
          capabilities: csv(capabilities),
          max_concurrency: Number(concurrency),
          enabled,
        };
      } else {
        const profile = profiles.find((p) => p.slug === profileId);
        next = { profile_id: profileId, profile_version: profile?.version ?? num(body, "profile_version", 1), role, deployment: deploymentSlug, priority: Number(priority), max_concurrency: Number(concurrency), allowed_networks: csv(networks), enabled };
      }
      if (editing) await updateCatalogEntity(entity!.id, entity!.version, next);
      else await createCatalogEntity(orgId, kind, slug, next);
      onSaved();
    } catch (e) {
      const message = String(e);
      setError(message.includes("HTTP 409") ? t("org_models.stale") : message);
      setBusy(false);
    }
  }

  const canSave = !busy && (editing || slug.trim() !== "") && (!needsConfirm || confirmExternal);

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t(editing ? `org_models.edit_${kind}` : `org_models.new_${kind}`)}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {!editing && (
            <Field label={t("org_models.slug")} hint={t("org_models.slug_hint")}>
              <Input value={slug} onChange={(e) => setSlug(e.target.value.toLowerCase())} placeholder="qwen-explorer" />
            </Field>
          )}

          {kind === "provider" && (
            <>
              <Field label={t("org_models.display_name")}><Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} /></Field>
              <Field label={t("org_models.base_url")}><Input value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder="http://qwen-ollama:11434/v1" /></Field>
              {external && <Alert variant="destructive"><AlertCircle /><AlertDescription>{t("org_models.external_warning")}</AlertDescription></Alert>}
              <div className="flex gap-4 text-sm">
                <label className="flex items-center gap-1.5"><input type="radio" checked={keyMode === "new"} onChange={() => setKeyMode("new")} />{t("org_models.key_mode_new")}</label>
                <label className="flex items-center gap-1.5"><input type="radio" checked={keyMode === "reference"} onChange={() => setKeyMode("reference")} />{t("org_models.key_mode_ref")}</label>
              </div>
              {keyMode === "new" ? (
                <Field label={t("org_models.api_key")} hint={existingRef?.store === "platform" ? t("org_models.key_keep") : t("org_models.key_once")}>
                  <Input type="password" autoComplete="off" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder={existingRef?.store === "platform" ? "••••••••" : ""} />
                </Field>
              ) : (
                <div className="grid grid-cols-2 gap-2">
                  <Field label={t("org_models.ref_store")}><Input value={refStore} onChange={(e) => setRefStore(e.target.value)} /></Field>
                  <Field label={t("org_models.ref_name")}><Input value={refName} onChange={(e) => setRefName(e.target.value)} /></Field>
                </div>
              )}
            </>
          )}

          {kind === "deployment" && (
            <>
              <Field label={t("org_models.provider")}>
                <select className={SELECT_CLASS} value={providerSlug} onChange={(e) => setProviderSlug(e.target.value)}>
                  {providers.map((p) => <option key={p.id} value={p.slug}>{p.slug}</option>)}
                </select>
              </Field>
              <Field label={t("org_models.model_id")}><Input value={modelId} onChange={(e) => setModelId(e.target.value)} placeholder="qwen2.5-coder:7b-instruct" /></Field>
              <Field label={t("org_models.compatibility")} hint={t("org_models.compatibility_hint")}>
                <select className={SELECT_CLASS} value={compat} onChange={(e) => setCompat(e.target.value)}>
                  {COMPATIBILITY.map((c) => <option key={c} value={c}>{c}</option>)}
                </select>
              </Field>
              <div className="grid grid-cols-2 gap-2">
                <Field label={t("org_models.skills_form")}>
                  <select className={SELECT_CLASS} value={skillForm} onChange={(e) => setSkillForm(e.target.value)}>
                    <option value="none">{t("org_models.skills_none")}</option>
                    <option value="json-call">json-call</option>
                    <option value="native">native</option>
                  </select>
                </Field>
                <Field label={t("org_models.skills_chars")}><Input type="number" value={skillChars} disabled={skillForm === "none"} onChange={(e) => setSkillChars(e.target.value)} /></Field>
              </div>
              <Field label={t("org_models.capabilities")}><Input value={capabilities} onChange={(e) => setCapabilities(e.target.value)} /></Field>
              <Field label={t("org_models.concurrency")}><Input type="number" value={concurrency} onChange={(e) => setConcurrency(e.target.value)} /></Field>
            </>
          )}

          {kind === "runtime" && (
            <>
              <Field label={t("org_models.role")}>
                <select className={SELECT_CLASS} value={role} onChange={(e) => setRole(e.target.value)}>
                  <option value="explore">explore</option>
                  <option value="coding">coding</option>
                </select>
              </Field>
              <Field label={t("org_models.worker_profile")}>
                <select className={SELECT_CLASS} value={profileId} onChange={(e) => setProfileId(e.target.value)}>
                  {profiles.map((p) => <option key={p.id} value={p.slug}>{p.slug} (v{p.version})</option>)}
                </select>
              </Field>
              <Field label={t("org_models.deployment")}>
                <select className={SELECT_CLASS} value={deploymentSlug} onChange={(e) => setDeploymentSlug(e.target.value)}>
                  {deployments.map((d) => <option key={d.id} value={d.slug}>{d.slug} — {text(d.body, "model_id")}</option>)}
                </select>
              </Field>
              <div className="grid grid-cols-2 gap-2">
                <Field label={t("org_models.priority")}><Input type="number" value={priority} onChange={(e) => setPriority(e.target.value)} /></Field>
                <Field label={t("org_models.concurrency")}><Input type="number" value={concurrency} onChange={(e) => setConcurrency(e.target.value)} /></Field>
              </div>
              <Field label={t("org_models.networks")}><Input value={networks} onChange={(e) => setNetworks(e.target.value)} /></Field>
            </>
          )}

          <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />{t("org_models.enabled")}</label>
          {needsConfirm && (
            <label className="flex items-center gap-2 text-sm text-destructive"><input type="checkbox" checked={confirmExternal} onChange={(e) => setConfirmExternal(e.target.checked)} />{t("org_models.external_confirm")}</label>
          )}
          {error && <Alert variant="destructive"><AlertCircle /><AlertDescription>{error}</AlertDescription></Alert>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>{t("org_models.cancel")}</Button>
          <Button onClick={() => void save()} disabled={!canSave}>{t("org_models.save")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
