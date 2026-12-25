/**
 * UI language registry and system-language detection.
 *
 * Kept free of React / i18next imports so it can be used from both the i18n
 * bootstrap (src/i18n/index.ts) and UI components (language pickers) without
 * creating an import cycle.
 */

export type UiLanguage = "en" | "it" | "zh" | "ru"

export interface UiLanguageOption {
  value: UiLanguage
  /** Native name, so users can spot their own language without reading the current UI. */
  label: string
}

export const UI_LANGUAGES: UiLanguageOption[] = [
  { value: "en", label: "English" },
  { value: "it", label: "Italiano" },
  { value: "zh", label: "中文" },
  { value: "ru", label: "Русский" },
]

const SUPPORTED_LANGUAGES: readonly UiLanguage[] = ["en", "it", "zh", "ru"]

/**
 * Map any BCP-47-ish tag ("zh-CN", "zh_TW", "zh-Hans", "en-US", ...) to a
 * supported UI language. Returns null for unknown / empty values.
 */
export function normalizeUiLanguage(value: unknown): UiLanguage | null {
  if (typeof value !== "string") return null
  const lower = value.trim().toLowerCase()
  if (!lower) return null
  const base = lower.split(/[-_]/)[0]
  return (SUPPORTED_LANGUAGES as readonly string[]).includes(base)
    ? (base as UiLanguage)
    : null
}

/**
 * Pick the UI language from the OS / browser preference list (most preferred
 * first). Every Chinese variant (zh-CN, zh-TW, zh-Hans, ...) maps to the one
 * "zh" bundle. Falls back to English when nothing matches.
 */
export function detectSystemLanguage(languages?: readonly string[]): UiLanguage {
  const candidates =
    languages !== undefined
      ? languages
      : typeof navigator !== "undefined"
        ? navigator.languages && navigator.languages.length > 0
          ? navigator.languages
          : [navigator.language]
        : []
  for (const candidate of candidates) {
    const lang = normalizeUiLanguage(candidate)
    if (lang) return lang
  }
  return "en"
}
