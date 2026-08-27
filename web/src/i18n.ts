import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import en from "@/locales/en.json";
import ru from "@/locales/ru.json";

/// Backlog item 10: "Многоязычность интерфейса (добавить русский как
/// минимум)". `localStorage`, not `auth.ts`'s own `sessionStorage` --
/// a language choice is a durable per-browser preference, not a
/// security-sensitive credential that should die with the tab.
const STORAGE_KEY = "platform.language";

export const SUPPORTED_LANGUAGES = ["en", "ru"] as const;
export type SupportedLanguage = (typeof SUPPORTED_LANGUAGES)[number];

function isSupported(value: string | null): value is SupportedLanguage {
  return (SUPPORTED_LANGUAGES as readonly string[]).includes(value ?? "");
}

/// Explicit stored choice wins; otherwise the browser's own reported
/// language (real signal a user already configured in their OS/browser,
/// not a guess) narrowed to what this app actually ships; English
/// otherwise.
function detectLanguage(): SupportedLanguage {
  const stored = localStorage.getItem(STORAGE_KEY);
  if (isSupported(stored)) return stored;
  const browserLang = navigator.language.slice(0, 2).toLowerCase();
  return isSupported(browserLang) ? browserLang : "en";
}

void i18n.use(initReactI18next).init({
  resources: { en: { translation: en }, ru: { translation: ru } },
  lng: detectLanguage(),
  fallbackLng: "en",
  interpolation: { escapeValue: false }, // React already escapes.
});

export function setLanguage(lang: SupportedLanguage): void {
  localStorage.setItem(STORAGE_KEY, lang);
  void i18n.changeLanguage(lang);
}

export default i18n;
