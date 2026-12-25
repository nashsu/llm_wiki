import i18n from "i18next"
import { initReactI18next } from "react-i18next"
import en from "./en.json"
import it from "./it.json"
import zh from "./zh.json"
import ru from "./ru.json"
import { detectSystemLanguage, normalizeUiLanguage } from "./language"

i18n.use(initReactI18next).init({
  resources: {
    en: { translation: en },
    it: { translation: it },
    zh: { translation: zh },
    ru: { translation: ru },
  },
  // First launch follows the OS / browser language (Chinese systems start in
  // Chinese); an explicit choice saved from Settings overrides this later.
  lng: detectSystemLanguage(),
  fallbackLng: "en",
  interpolation: { escapeValue: false },
})

i18n.on("languageChanged", (lng) => {
  if (typeof document !== "undefined") {
    document.documentElement.lang = normalizeUiLanguage(lng) ?? "en"
  }
})

export default i18n
