import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getOrgAiReviewDataPolicy, getOrgAiReviewLanguage, listCatalog, saveOrgAiReviewDataPolicy, saveOrgAiReviewLanguage, type AiReviewDataPolicy, type AiReviewLanguage, type CatalogEntity } from "@/api";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

export function OrgAiReviewDataPolicyPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<AiReviewDataPolicy | null>(null);
  const [providers, setProviders] = useState<CatalogEntity[]>([]);
  const [providerIds, setProviderIds] = useState<Set<string>>(new Set());
  const [regions, setRegions] = useState("");
  const [busy, setBusy] = useState(false);
  const [language, setLanguage] = useState<AiReviewLanguage | null>(null);
  const [languageBusy, setLanguageBusy] = useState(false);
  const [message, setMessage] = useState<{ error: boolean; text: string } | null>(null);

  useEffect(() => {
    void getOrgAiReviewLanguage(orgId).then(setLanguage).catch((error: unknown) => setMessage({ error: true, text: String(error) }));
    void Promise.all([getOrgAiReviewDataPolicy(orgId), listCatalog(orgId, "provider")]).then(([loaded, catalog]) => {
      setPolicy(loaded);
      setProviderIds(new Set(loaded.provider_ids));
      setRegions(loaded.allowed_regions.join(", "));
      setProviders(catalog);
    }).catch((error: unknown) => setMessage({ error: true, text: String(error) }));
  }, [orgId]);

  const allowedRegions = regions.split(",").map((region) => region.trim().toLowerCase()).filter(Boolean);
  const canSave = policy !== null && providerIds.size > 0 && allowedRegions.length > 0;

  async function save() {
    if (!canSave) return;
    setBusy(true);
    setMessage(null);
    try {
      const saved = await saveOrgAiReviewDataPolicy(orgId, {
        provider_ids: [...providerIds].sort(),
        allowed_regions: allowedRegions,
      });
      setPolicy(saved);
      setMessage({ error: false, text: t("org_ai_review_policy.saved") });
    } catch (error) {
      setMessage({ error: true, text: String(error) });
    } finally {
      setBusy(false);
    }
  }

  async function updateLanguage(next: AiReviewLanguage) {
    setLanguageBusy(true);
    setMessage(null);
    try {
      setLanguage(await saveOrgAiReviewLanguage(orgId, next));
    } catch (error) {
      setMessage({ error: true, text: String(error) });
    } finally {
      setLanguageBusy(false);
    }
  }

  return (
    <section className="mt-5 border-t pt-4" data-testid="org-ai-review-data-policy">
      <h3 className="text-sm font-medium">{t("org_ai_review_policy.title")}</h3>
      <p className="mt-1 text-xs text-muted-foreground">{t("org_ai_review_policy.description")}</p>
      {language && <label className="mt-3 flex items-center gap-2 text-xs font-medium">
        {t("org_ai_review_policy.language")}
        <select className="rounded-md border bg-background px-2 py-1" value={language} disabled={languageBusy} onChange={(event) => void updateLanguage(event.target.value as AiReviewLanguage)}>
          <option value="en">English</option>
          <option value="ru">Русский</option>
        </select>
      </label>}
      {!policy && <p className="mt-3 text-sm text-muted-foreground">{t("org_ai_review_policy.loading")}</p>}
      {policy && !policy.configured && <p className="mt-3 text-sm text-destructive">{t("org_ai_review_policy.unconfigured")}</p>}
      {policy && <fieldset className="mt-4 space-y-2" disabled={busy}>
        <legend className="text-sm font-medium">{t("org_ai_review_policy.allowed_providers")}</legend>
        {providers.length === 0 && <p className="text-sm text-muted-foreground">{t("org_ai_review_policy.no_providers")}</p>}
        {providers.length > 0 && providerIds.size === 0 && (
          <p className="text-sm text-muted-foreground">{t("org_ai_review_policy.select_provider")}</p>
        )}
        {providers.map((provider) => (
          <label key={provider.id} className="flex cursor-pointer items-center gap-3 rounded-md border px-3 py-2 text-sm hover:bg-muted/50">
            <input
              type="checkbox"
              className="size-4 shrink-0 accent-primary"
              checked={providerIds.has(provider.id)}
              onChange={(event) => {
                const { checked } = event.currentTarget;
                setProviderIds((current) => {
                  const next = new Set(current);
                  if (checked) next.add(provider.id);
                  else next.delete(provider.id);
                  return next;
                });
              }}
            />
            <span>{String(provider.body.display_name ?? provider.slug)}</span>
            <span className="text-muted-foreground">· {t("org_ai_review_policy.residency", { region: String(provider.body.data_residency ?? t("org_ai_review_policy.unknown")) })}</span>
          </label>
        ))}
      </fieldset>}
      <label className="mt-3 flex flex-col gap-1 text-xs font-medium">
        {t("org_ai_review_policy.allowed_regions")}
        <Input value={regions} onChange={(event) => setRegions(event.target.value)} placeholder="eu-west, us-east" />
      </label>
      {message && <p role={message.error ? "alert" : "status"} className={message.error ? "mt-2 text-sm text-destructive" : "mt-2 text-sm text-emerald-700"}>{message.text}</p>}
      <Button className="mt-3" size="sm" disabled={busy || !canSave} onClick={() => void save()}>
        {busy ? t("org_ai_review_policy.saving") : t("org_ai_review_policy.save")}
      </Button>
    </section>
  );
}
