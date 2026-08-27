import { Languages } from "lucide-react";
import { useTranslation } from "react-i18next";
import { setLanguage, SUPPORTED_LANGUAGES, type SupportedLanguage } from "@/i18n";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

const LABELS: Record<SupportedLanguage, string> = { en: "English", ru: "Русский" };

/// Backlog item 10: the one control that drives `i18n.ts`'s own
/// persisted language choice -- mounted once in `AppHeader`, visible on
/// every page.
export function LanguageSwitcher() {
  const { t, i18n } = useTranslation();
  return (
    <Select value={i18n.resolvedLanguage} onValueChange={(v) => setLanguage(v as SupportedLanguage)}>
      <SelectTrigger size="sm" className="h-8 w-auto gap-1.5 border-none shadow-none" aria-label={t("app_header.language")}>
        <Languages className="size-4 text-muted-foreground" />
        <SelectValue />
      </SelectTrigger>
      <SelectContent align="end">
        {SUPPORTED_LANGUAGES.map((lang) => (
          <SelectItem key={lang} value={lang}>
            {LABELS[lang]}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
