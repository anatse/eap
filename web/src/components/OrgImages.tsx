import { useEffect, useMemo, useState } from "react";
import { Database, Plus, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  createCatalogEntity,
  discoverImages,
  getStackTags,
  listAgentImages,
  listCatalogSecrets,
  putStackTags,
  registerImage,
  updateCatalogEntity,
  verifyImage,
  type CatalogEntity,
  type CatalogSecretRef,
  type DiscoverResult,
} from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";

/// agent-runtime-images (REQ-ARI-003, 005, 006, 007): the registries of an organization, the images registered from them, a search of a
/// registry by its own filters with registration by choice, a reference typed with its digest, the "Check" button, and the picker a profile
/// takes its image from. A person never types a tag here: the server turns the chosen tag into a digest.

const SELECT_CLASS = "h-8 w-full rounded-lg border border-input bg-transparent px-2.5 text-sm outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50";
export const IMAGE_ROLES = ["explore", "propose", "coding", "reviewer", "supervisor"] as const;

const text = (body: Record<string, unknown>, key: string): string => (typeof body[key] === "string" ? (body[key] as string) : "");
const strings = (body: Record<string, unknown>, key: string): string[] => (Array.isArray(body[key]) ? (body[key] as unknown[]).filter((v): v is string => typeof v === "string") : []);
const csv = (value: string) => value.split(",").map((part) => part.trim()).filter(Boolean);
const slugOk = (value: string) => /^[a-z0-9][a-z0-9-]{0,62}$/.test(value);

function Field({ label, children, hint }: { label: string; children: React.ReactNode; hint?: string }) {
  return (
    <label className="flex flex-col gap-1 text-sm">
      <span className="font-medium">{label}</span>
      {children}
      {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
    </label>
  );
}

function Toggle({ label, values, chosen, onChange, testid }: { label: string; values: readonly string[]; chosen: string[]; onChange: (next: string[]) => void; testid: string }) {
  return (
    <div className="flex flex-col gap-1 text-sm" data-testid={testid}>
      <span className="font-medium">{label}</span>
      <div className="flex flex-wrap gap-3">
        {values.map((value) => (
          <label key={value} className="flex items-center gap-1.5">
            <input type="checkbox" checked={chosen.includes(value)} onChange={(e) => onChange(e.target.checked ? [...chosen, value] : chosen.filter((v) => v !== value))} />
            <span>{value}</span>
          </label>
        ))}
      </div>
    </div>
  );
}

function shortReference(reference: string): string {
  const at = reference.indexOf("@sha256:");
  return at < 0 ? reference : `${reference.slice(0, at)}@sha256:${reference.slice(at + 8, at + 20)}…`;
}

function slugFrom(repository: string, tag: string): string {
  const last = repository.split("/").pop() ?? repository;
  return `${last}-${tag}`.toLowerCase().replace(/[^a-z0-9-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 63);
}

// ---- the picker a profile takes its image from -------------------------------------------------------------------------------------------

/// REQ-ARI-003: the profile chooses among registered images, filtered by tag and by role. There is no field to type a reference into.
export function ImagePicker({ orgId, value, onChange }: { orgId: string; value: string; onChange: (slug: string) => void }) {
  const { t } = useTranslation();
  const [images, setImages] = useState<CatalogEntity[] | null>(null);
  const [error, setError] = useState(false);
  const [tagFilter, setTagFilter] = useState("");
  const [role, setRole] = useState("");

  useEffect(() => {
    let cancelled = false;
    listAgentImages(orgId)
      .then((list) => !cancelled && setImages(list))
      .catch(() => !cancelled && setError(true));
    return () => {
      cancelled = true;
    };
  }, [orgId]);

  const shown = useMemo(() => {
    const wanted = tagFilter.trim().toLowerCase();
    return (images ?? []).filter((image) => {
      const tags = [...strings(image.body, "stack_tags"), ...strings(image.body, "tags")].map((tag) => tag.toLowerCase());
      return (!wanted || tags.some((tag) => tag.includes(wanted))) && (!role || strings(image.body, "roles").includes(role));
    });
  }, [images, tagFilter, role]);
  const missing = value !== "" && images !== null && !images.some((image) => image.slug === value);

  return (
    <div className="flex flex-col gap-2 rounded-md border p-2" data-testid="image-picker">
      <div className="grid grid-cols-2 gap-2">
        <Input placeholder={t("org_images.filter_tag")} value={tagFilter} onChange={(e) => setTagFilter(e.target.value)} data-testid="image-filter-tag" />
        <select className={SELECT_CLASS} value={role} onChange={(e) => setRole(e.target.value)} data-testid="image-filter-role">
          <option value="">{t("org_images.any_role")}</option>
          {IMAGE_ROLES.map((r) => <option key={r} value={r}>{r}</option>)}
        </select>
      </div>
      {error && <p className="text-xs text-destructive">{t("org_images.load_error")}</p>}
      {images !== null && images.length === 0 && <p className="text-xs text-muted-foreground" data-testid="image-picker-empty">{t("org_images.picker_empty")}</p>}
      {missing && <p className="text-xs text-amber-600">{t("org_images.current_gone", { slug: value })}</p>}
      <ul className="flex max-h-48 flex-col gap-1 overflow-auto">
        {shown.map((image) => (
          <li key={image.id}>
            <label className="flex cursor-pointer items-start gap-2 rounded px-1 py-0.5 text-sm hover:bg-muted/40" data-testid={`image-option-${image.slug}`}>
              <input type="radio" name="profile-image" checked={value === image.slug} onChange={() => onChange(image.slug)} />
              <span className="min-w-0">
                <span className="font-medium">{text(image.body, "display_name") || image.slug}</span>
                <span className="ml-2 font-mono text-xs text-muted-foreground">{image.slug}</span>
                <span className="block text-xs text-muted-foreground">
                  {[...strings(image.body, "stack_tags"), ...strings(image.body, "tags")].join(", ")} · {strings(image.body, "roles").join(", ")}
                </span>
              </span>
            </label>
          </li>
        ))}
      </ul>
      {images !== null && images.length > 0 && shown.length === 0 && <p className="text-xs text-muted-foreground">{t("org_images.filter_none")}</p>}
    </div>
  );
}

// ---- registries ------------------------------------------------------------------------------------------------------------------------

function RegistryDialog({ orgId, entity, onClose, onSaved }: { orgId: string; entity?: CatalogEntity; onClose: () => void; onSaved: () => void }) {
  const { t } = useTranslation();
  const body = entity?.body ?? {};
  const discovery = (body.discovery ?? {}) as { repositories?: string[]; tag_pattern?: string | null; use_catalog_api?: boolean };
  const secret = body.secret_ref as { store?: string; name?: string } | undefined;
  const [slug, setSlug] = useState(entity?.slug ?? "");
  const [displayName, setDisplayName] = useState(text(body, "display_name"));
  const [url, setUrl] = useState(text(body, "url"));
  const [secretName, setSecretName] = useState(secret?.name ?? "");
  const [secrets, setSecrets] = useState<CatalogSecretRef[]>([]);
  const [repositories, setRepositories] = useState((discovery.repositories ?? []).join("\n"));
  const [tagPattern, setTagPattern] = useState(discovery.tag_pattern ?? "");
  const [useCatalog, setUseCatalog] = useState(discovery.use_catalog_api ?? true);
  const [tokenOn, setTokenOn] = useState(text(body, "login_type") !== "");
  const [loginType, setLoginType] = useState(text(body, "login_type") || "basic");
  const [loginUrl, setLoginUrl] = useState(text(body, "login_url"));
  const [tokenField, setTokenField] = useState(text(body, "token_field"));
  const [enabled, setEnabled] = useState(entity ? body.enabled === true : true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    listCatalogSecrets(orgId).then(setSecrets).catch(() => setSecrets([]));
  }, [orgId]);

  async function save() {
    setBusy(true);
    setError(null);
    const next = {
      display_name: displayName.trim(),
      url: url.trim(),
      ...(secretName ? { secret_ref: { store: "platform", name: secretName } } : {}),
      ...(tokenOn ? { login_type: loginType, login_url: loginUrl.trim(), ...(tokenField.trim() ? { token_field: tokenField.trim() } : {}) } : {}),
      discovery: { repositories: repositories.split("\n").map((line) => line.trim()).filter(Boolean), ...(tagPattern.trim() ? { tag_pattern: tagPattern.trim() } : {}), use_catalog_api: useCatalog },
      enabled,
    };
    try {
      if (entity) await updateCatalogEntity(entity.id, entity.version, next);
      else await createCatalogEntity(orgId, "registry", slug, next);
      onSaved();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  }

  // A user name or password in the address of the token service would travel in the URL: the server refuses it too, this only says so before saving.
  const loginUrlHasCredentials = tokenOn && /^[a-z]+:\/\/[^/?#]*@/i.test(loginUrl.trim());
  const canSave = !busy && (!!entity || slugOk(slug)) && displayName.trim() !== "" && url.trim() !== "" && (!tokenOn || (loginUrl.trim() !== "" && !loginUrlHasCredentials));
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[85vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{entity ? t("org_images.edit_registry") : t("org_images.new_registry")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {!entity && <Field label={t("org_images.slug")}><Input value={slug} onChange={(e) => setSlug(e.target.value)} data-testid="registry-slug" /></Field>}
          <Field label={t("org_images.display_name")}><Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} data-testid="registry-name" /></Field>
          <Field label={t("org_images.registry_url")} hint={t("org_images.registry_url_hint")}><Input value={url} onChange={(e) => setUrl(e.target.value)} data-testid="registry-url" /></Field>
          <Field label={t("org_images.registry_secret")} hint={t("org_images.registry_secret_hint")}>
            <select className={SELECT_CLASS} value={secretName} onChange={(e) => setSecretName(e.target.value)}>
              <option value="">{t("org_images.no_secret")}</option>
              {secretName && !secrets.some((s) => s.name === secretName) && <option value={secretName}>{secretName}</option>}
              {secrets.map((s) => <option key={s.name} value={s.name}>{s.name}</option>)}
            </select>
          </Field>
          <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={tokenOn} onChange={(e) => setTokenOn(e.target.checked)} data-testid="registry-token" />{t("org_images.token_registry")}</label>
          {tokenOn && (
            <div className="flex flex-col gap-3 rounded border border-border p-3" data-testid="registry-token-fields">
              <Field label={t("org_images.login_type")} hint={t("org_images.login_type_hint")}>
                <select className={SELECT_CLASS} value={loginType} onChange={(e) => setLoginType(e.target.value)} data-testid="registry-login-type">
                  <option value="basic">{t("org_images.login_basic")}</option>
                  <option value="oauth2">{t("org_images.login_oauth2")}</option>
                  <option value="anonymous">{t("org_images.login_anonymous")}</option>
                </select>
              </Field>
              <Field label={t("org_images.login_url")} hint={t("org_images.login_url_hint")}>
                <Input value={loginUrl} onChange={(e) => setLoginUrl(e.target.value)} placeholder="https://harbor.corp/service/token?service=harbor-registry" data-testid="registry-login-url" />
              </Field>
              {loginUrlHasCredentials && <p className="text-sm text-destructive" data-testid="registry-login-url-credentials">{t("org_images.login_url_credentials")}</p>}
              <Field label={t("org_images.token_field")} hint={t("org_images.token_field_hint")}>
                <Input value={tokenField} onChange={(e) => setTokenField(e.target.value)} placeholder={loginType === "oauth2" ? "access_token" : "token"} data-testid="registry-token-field" />
              </Field>
            </div>
          )}
          <Field label={t("org_images.repositories")} hint={t("org_images.repositories_hint")}><Textarea rows={3} value={repositories} onChange={(e) => setRepositories(e.target.value)} data-testid="registry-repositories" /></Field>
          <Field label={t("org_images.tag_pattern")} hint={t("org_images.tag_pattern_hint")}><Input value={tagPattern} onChange={(e) => setTagPattern(e.target.value)} data-testid="registry-tag-pattern" /></Field>
          <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={useCatalog} onChange={(e) => setUseCatalog(e.target.checked)} />{t("org_images.use_catalog")}</label>
          <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />{t("org_images.registry_enabled")}</label>
          {error && <p className="text-sm text-destructive" data-testid="registry-error">{error}</p>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>{t("org_models.cancel")}</Button>
          <Button onClick={() => void save()} disabled={!canSave} data-testid="registry-save">{t("org_models.save")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

// ---- registering an image ---------------------------------------------------------------------------------------------------------------

interface Chosen {
  registry: string;
  repository: string;
  tag: string;
}

/// Roles, tags and stack tags of an image to be registered. `chosen` comes from a search (the server resolves the tag); without it the person
/// types a reference that already carries its digest.
function RegisterDialog({ orgId, registries, chosen, onClose, onSaved }: { orgId: string; registries: CatalogEntity[]; chosen?: Chosen; onClose: () => void; onSaved: () => void }) {
  const { t } = useTranslation();
  const [registry, setRegistry] = useState(chosen?.registry ?? registries.find((r) => r.body.enabled === true)?.slug ?? "");
  const [reference, setReference] = useState("");
  const [slug, setSlug] = useState(chosen ? slugFrom(chosen.repository, chosen.tag) : "");
  const [displayName, setDisplayName] = useState(chosen ? `${chosen.repository}:${chosen.tag}` : "");
  const [description, setDescription] = useState("");
  const [roles, setRoles] = useState<string[]>(["coding"]);
  const [stackTags, setStackTags] = useState<string[]>([]);
  const [tags, setTags] = useState("");
  const [dictionary, setDictionary] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    getStackTags(orgId).then(setDictionary).catch(() => setDictionary([]));
  }, [orgId]);

  async function save() {
    setBusy(true);
    setError(null);
    try {
      if (chosen) {
        await registerImage(orgId, { registry, repository: chosen.repository, tag: chosen.tag, slug, display_name: displayName.trim(), description, stack_tags: stackTags, tags: csv(tags), roles });
      } else {
        await createCatalogEntity(orgId, "image", slug, { display_name: displayName.trim(), description, registry, reference: reference.trim(), stack_tags: stackTags, tags: csv(tags), roles });
      }
      onSaved();
    } catch (e) {
      setError(String(e).replace(/^.*HTTP \d+:\s*/, ""));
      setBusy(false);
    }
  }

  const canSave = !busy && slugOk(slug) && displayName.trim() !== "" && roles.length > 0 && registry !== "" && (chosen !== undefined || reference.trim() !== "");
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[85vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{chosen ? t("org_images.register_chosen", { image: `${chosen.repository}:${chosen.tag}` }) : t("org_images.register_by_reference")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {chosen ? <p className="text-xs text-muted-foreground">{t("org_images.digest_by_server")}</p> : (
            <>
              <Field label={t("org_images.registry")}>
                <select className={SELECT_CLASS} value={registry} onChange={(e) => setRegistry(e.target.value)} data-testid="image-registry">
                  {registries.map((r) => <option key={r.id} value={r.slug}>{r.slug}</option>)}
                </select>
              </Field>
              <Field label={t("org_images.reference")} hint={t("org_images.reference_hint")}><Input value={reference} onChange={(e) => setReference(e.target.value)} placeholder="host/repo@sha256:…" data-testid="image-reference" /></Field>
            </>
          )}
          <Field label={t("org_images.slug")}><Input value={slug} onChange={(e) => setSlug(e.target.value)} data-testid="image-slug" /></Field>
          <Field label={t("org_images.display_name")}><Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} data-testid="image-name" /></Field>
          <Field label={t("org_images.description")}><Input value={description} onChange={(e) => setDescription(e.target.value)} /></Field>
          <Toggle label={t("org_images.roles")} values={IMAGE_ROLES} chosen={roles} onChange={setRoles} testid="image-roles" />
          {dictionary.length > 0 ? (
            <Toggle label={t("org_images.stack_tags")} values={dictionary} chosen={stackTags} onChange={setStackTags} testid="image-stack-tags" />
          ) : (
            <p className="text-xs text-muted-foreground">{t("org_images.no_dictionary")}</p>
          )}
          <Field label={t("org_images.tags")} hint={t("org_images.tags_hint")}><Input value={tags} onChange={(e) => setTags(e.target.value)} data-testid="image-tags" /></Field>
          {error && <p className="text-sm text-destructive" data-testid="image-error">{error}</p>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>{t("org_models.cancel")}</Button>
          <Button onClick={() => void save()} disabled={!canSave} data-testid="image-save">{t("org_images.register")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function EditImageDialog({ orgId, image, onClose, onSaved }: { orgId: string; image: CatalogEntity; onClose: () => void; onSaved: () => void }) {
  const { t } = useTranslation();
  const [displayName, setDisplayName] = useState(text(image.body, "display_name"));
  const [description, setDescription] = useState(text(image.body, "description"));
  const [roles, setRoles] = useState(strings(image.body, "roles"));
  const [stackTags, setStackTags] = useState(strings(image.body, "stack_tags"));
  const [tags, setTags] = useState(strings(image.body, "tags").join(", "));
  const [dictionary, setDictionary] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    getStackTags(orgId).then(setDictionary).catch(() => setDictionary([]));
  }, [orgId]);
  // A tag the dictionary no longer has stays visible so that it can be removed; saving with it is refused by the server.
  const offered = [...dictionary, ...stackTags.filter((tag) => !dictionary.includes(tag))];

  async function save() {
    setBusy(true);
    setError(null);
    try {
      await updateCatalogEntity(image.id, image.version, { ...image.body, display_name: displayName.trim(), description, roles, stack_tags: stackTags, tags: csv(tags) });
      onSaved();
    } catch (e) {
      setError(String(e).replace(/^.*HTTP \d+:\s*/, ""));
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[85vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{t("org_images.edit_image", { slug: image.slug })}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <p className="break-all font-mono text-xs text-muted-foreground">{text(image.body, "reference")}</p>
          <Field label={t("org_images.display_name")}><Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} /></Field>
          <Field label={t("org_images.description")}><Input value={description} onChange={(e) => setDescription(e.target.value)} /></Field>
          <Toggle label={t("org_images.roles")} values={IMAGE_ROLES} chosen={roles} onChange={setRoles} testid="image-roles" />
          {offered.length > 0 && <Toggle label={t("org_images.stack_tags")} values={offered} chosen={stackTags} onChange={setStackTags} testid="image-stack-tags" />}
          <Field label={t("org_images.tags")} hint={t("org_images.tags_hint")}><Input value={tags} onChange={(e) => setTags(e.target.value)} /></Field>
          {error && <p className="text-sm text-destructive" data-testid="image-error">{error}</p>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>{t("org_models.cancel")}</Button>
          <Button onClick={() => void save()} disabled={busy || displayName.trim() === "" || roles.length === 0}>{t("org_models.save")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

// ---- searching a registry --------------------------------------------------------------------------------------------------------------

function SearchDialog({ registry, onChoose, onClose }: { registry: CatalogEntity; onChoose: (chosen: Chosen) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const [result, setResult] = useState<DiscoverResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    discoverImages(registry.id)
      .then((found) => !cancelled && setResult(found))
      .catch((e) => !cancelled && setError(String(e).replace(/^.*HTTP \d+:\s*/, "")));
    return () => {
      cancelled = true;
    };
  }, [registry.id]);

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[85vh] max-w-2xl overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{t("org_images.search_title", { registry: registry.slug })}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-2 text-sm" data-testid="registry-search">
          {error && <p className="text-destructive" data-testid="registry-search-error">{error}</p>}
          {!error && result === null && <p className="text-muted-foreground">{t("org_images.searching")}</p>}
          {result?.truncated && <p className="rounded border border-amber-500/30 bg-amber-500/5 p-1.5 text-xs" data-testid="registry-search-truncated">{t("org_images.truncated", { repositories: result.limits.max_repositories, tags: result.limits.max_tags })}</p>}
          {result && result.repositories.length === 0 && <p className="text-muted-foreground">{t("org_images.search_none")}</p>}
          {result?.repositories.map((repository) => (
            <div key={repository.name} className="rounded border p-2" data-testid={`found-${repository.name}`}>
              <div className="font-mono text-xs font-medium">{repository.name}</div>
              {repository.error && <p className="text-xs text-destructive">{repository.error}</p>}
              <div className="mt-1 flex flex-wrap gap-1.5">
                {repository.tags.map((tag) => (
                  <Button key={tag} size="sm" variant="outline" onClick={() => onChoose({ registry: registry.slug, repository: repository.name, tag })} data-testid={`found-${repository.name}:${tag}`}>
                    {tag}
                  </Button>
                ))}
                {repository.tags_truncated && <span className="text-xs text-muted-foreground">…</span>}
              </div>
            </div>
          ))}
        </div>
      </DialogContent>
    </Dialog>
  );
}

// ---- the stack dictionary --------------------------------------------------------------------------------------------------------------

function StackTagsEditor({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [saved, setSaved] = useState<string[] | null>(null);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    getStackTags(orgId).then((tags) => { setSaved(tags); setDraft(tags.join(", ")); }).catch(() => setSaved([]));
  }, [orgId]);
  async function save() {
    setError(null);
    try {
      const tags = await putStackTags(orgId, csv(draft));
      setSaved(tags);
      setDraft(tags.join(", "));
    } catch (e) {
      setError(String(e).replace(/^.*HTTP \d+:\s*/, ""));
    }
  }
  return (
    <div className="mt-2 flex flex-col gap-1 text-sm" data-testid="stack-tags-editor">
      <span className="font-medium">{t("org_images.stack_dictionary")}</span>
      <div className="flex gap-2">
        <Input value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="rust, node, react" data-testid="stack-tags-input" />
        <Button variant="outline" size="sm" onClick={() => void save()} disabled={saved === null || csv(draft).join(",") === saved.join(",")} data-testid="stack-tags-save">{t("org_models.save")}</Button>
      </div>
      <span className="text-xs text-muted-foreground">{t("org_images.stack_dictionary_hint")}</span>
      {error && <p className="text-xs text-destructive">{error}</p>}
    </div>
  );
}

// ---- the sections ----------------------------------------------------------------------------------------------------------------------

export function OrgImagesSections({ orgId, entities, usage, onChanged, onDelete, onToggle }: { orgId: string; entities: CatalogEntity[]; usage?: (image: CatalogEntity) => number; onChanged: () => void; onDelete: (entity: CatalogEntity) => void; onToggle: (entity: CatalogEntity) => void }) {
  const { t } = useTranslation();
  const registries = entities.filter((e) => e.kind === "registry" && e.body.deleted !== true);
  const images = entities.filter((e) => e.kind === "image" && e.body.deleted !== true);
  const [registryDialog, setRegistryDialog] = useState<{ entity?: CatalogEntity } | null>(null);
  const [searching, setSearching] = useState<CatalogEntity | null>(null);
  const [register, setRegister] = useState<{ chosen?: Chosen } | null>(null);
  const [editing, setEditing] = useState<CatalogEntity | null>(null);
  const [checking, setChecking] = useState<string | null>(null);
  const [checkError, setCheckError] = useState<{ slug: string; reason: string } | null>(null);

  async function check(image: CatalogEntity) {
    setChecking(image.id);
    setCheckError(null);
    try {
      await verifyImage(image.id);
      onChanged();
    } catch (e) {
      setCheckError({ slug: image.slug, reason: String(e).replace(/^.*HTTP \d+:\s*/, "") });
    } finally {
      setChecking(null);
    }
  }

  // Images grouped under the registry they come from; an image whose registry is gone gets a group of its own.
  const groups: { registry: CatalogEntity | null; images: CatalogEntity[] }[] = [
    ...registries.map((registry) => ({ registry, images: images.filter((i) => text(i.body, "registry") === registry.slug) })),
    { registry: null, images: images.filter((i) => !registries.some((r) => r.slug === text(i.body, "registry"))) },
  ].filter((g) => g.registry || g.images.length > 0);
  const quiet = "h-7 px-2 text-xs";

  return (
    <>
      <section className="flex flex-col gap-3" data-testid="images-section">
        <div className="flex flex-wrap items-center gap-2" data-testid="registries-section">
          <h2 className="text-sm font-semibold">{t("org_images.images")}</h2>
          <span className="text-xs text-muted-foreground">{t("org_images.by_registry")}</span>
          <div className="ml-auto flex gap-2">
            <Button size="sm" variant="outline" onClick={() => setRegistryDialog({})} data-testid="registry-add"><Plus className="size-3.5" />{t("org_images.registry")}</Button>
            <Button size="sm" variant="outline" onClick={() => setRegister({})} disabled={registries.length === 0} title={registries.length === 0 ? t("org_images.need_registry") : undefined} data-testid="image-add-by-reference"><Plus className="size-3.5" />{t("org_images.by_reference")}</Button>
          </div>
        </div>
        {checkError && <p className="text-sm text-destructive" data-testid="image-check-error">{t("org_images.check_failed", { slug: checkError.slug, reason: checkError.reason })}</p>}
        {groups.length === 0 && <p className="rounded-xl border border-dashed px-4 py-6 text-center text-sm text-muted-foreground">{t("org_models.none_yet")}</p>}
        {groups.map(({ registry, images: inside }) => (
          <Card key={registry?.id ?? "none"} className="gap-0 overflow-hidden p-0">
            {registry ? (
              <div className="flex flex-wrap items-center gap-3 px-4 py-3 text-sm" data-testid={`registry-${registry.slug}`}>
                <Database className="size-4 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium">{text(registry.body, "display_name") || registry.slug}</span>
                    <span className="font-mono text-xs text-muted-foreground">{text(registry.body, "url")}</span>
                    {registry.body.enabled !== true && <Badge variant="secondary">{t("org_models.disabled")}</Badge>}
                  </div>
                  <div className="text-xs text-muted-foreground">
                    {t("org_images.filters_line", {
                      repositories: ((registry.body.discovery as { repositories?: string[] } | undefined)?.repositories ?? []).join(", ") || t("org_images.all"),
                      tags: (registry.body.discovery as { tag_pattern?: string } | undefined)?.tag_pattern || t("org_images.all"),
                    })}
                  </div>
                </div>
                <div className="flex items-center gap-1">
                  <Button size="sm" variant="ghost" className={quiet} onClick={() => setSearching(registry)} disabled={registry.body.enabled !== true} data-testid={`registry-search-${registry.slug}`}><Search className="size-3.5" />{t("org_images.search")}</Button>
                  <Button size="sm" variant="ghost" className={quiet} onClick={() => onToggle(registry)}>{registry.body.enabled === true ? t("org_images.disable") : t("org_images.enable")}</Button>
                  <Button size="sm" variant="ghost" className={quiet} onClick={() => setRegistryDialog({ entity: registry })}>{t("org_models.edit")}</Button>
                  <Button size="sm" variant="ghost" className={quiet} onClick={() => onDelete(registry)}>{t("org_models.delete")}</Button>
                </div>
              </div>
            ) : (
              <p className="px-4 py-3 text-sm text-muted-foreground">{t("org_images.no_registry_group")}</p>
            )}
            {inside.length > 0 && (
              <ul className="divide-y border-t">
                {inside.map((image) => {
                  const used = usage ? usage(image) : null;
                  const tags = strings(image.body, "stack_tags");
                  return (
                    <li key={image.id} className="flex flex-wrap items-center gap-3 py-2 pr-4 pl-11 text-sm" data-testid={`image-${image.slug}`}>
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-[13px]">{text(image.body, "display_name") || image.slug}</span>
                          {text(image.body, "display_name") && <span className="font-mono text-xs text-muted-foreground">{image.slug}</span>}
                          {strings(image.body, "roles").map((role) => <Badge key={role} variant="outline" className="h-4 px-1.5 font-mono text-[10px]">{role}</Badge>)}
                          {used !== null && <span className={used ? "text-xs text-muted-foreground" : "text-xs text-amber-600 dark:text-amber-400"}>{used ? t("org_images.used_by", { count: used }) : t("org_images.unused")}</span>}
                        </div>
                        <div className="truncate font-mono text-[11px] text-muted-foreground" title={text(image.body, "reference")}>
                          {shortReference(text(image.body, "reference"))}
                          {tags.length > 0 && <span className="font-sans"> · {tags.slice(0, 4).join(", ")}{tags.length > 4 ? ` +${tags.length - 4}` : ""}</span>}
                          <span className="font-sans"> · {text(image.body, "verified_at") ? t("org_images.verified_at", { when: new Date(text(image.body, "verified_at")).toLocaleString() }) : t("org_images.not_verified")}</span>
                        </div>
                      </div>
                      <div className="flex items-center gap-1">
                        <Button size="sm" variant="ghost" className={quiet} onClick={() => void check(image)} disabled={checking === image.id} data-testid={`image-check-${image.slug}`}>{checking === image.id ? t("org_models.verifying") : t("org_images.check")}</Button>
                        <Button size="sm" variant="ghost" className={quiet} onClick={() => setEditing(image)}>{t("org_models.edit")}</Button>
                        <Button size="sm" variant="ghost" className={quiet} onClick={() => onDelete(image)}>{t("org_models.delete")}</Button>
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </Card>
        ))}
        <StackTagsEditor orgId={orgId} />
      </section>

      {registryDialog && <RegistryDialog orgId={orgId} entity={registryDialog.entity} onClose={() => setRegistryDialog(null)} onSaved={() => { setRegistryDialog(null); onChanged(); }} />}
      {searching && <SearchDialog registry={searching} onClose={() => setSearching(null)} onChoose={(chosen) => { setSearching(null); setRegister({ chosen }); }} />}
      {register && <RegisterDialog orgId={orgId} registries={registries} chosen={register.chosen} onClose={() => setRegister(null)} onSaved={() => { setRegister(null); onChanged(); }} />}
      {editing && <EditImageDialog orgId={orgId} image={editing} onClose={() => setEditing(null)} onSaved={() => { setEditing(null); onChanged(); }} />}
    </>
  );
}
