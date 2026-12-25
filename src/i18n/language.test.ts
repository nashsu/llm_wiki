import { describe, it, expect } from "vitest"
import { detectSystemLanguage, normalizeUiLanguage, UI_LANGUAGES } from "./language"

describe("UI language registry", () => {
  it("offers Chinese as a selectable UI language", () => {
    expect(UI_LANGUAGES.map((lang) => lang.value)).toContain("zh")
    expect(UI_LANGUAGES.find((lang) => lang.value === "zh")?.label).toBe("中文")
  })
})

describe("normalizeUiLanguage", () => {
  it("maps every Chinese variant to the single zh bundle", () => {
    for (const tag of ["zh", "zh-CN", "zh-TW", "zh-Hans", "zh_Hans_CN", "ZH-cn", " zh-SG "]) {
      expect(normalizeUiLanguage(tag), tag).toBe("zh")
    }
  })

  it("rejects unknown or empty values", () => {
    expect(normalizeUiLanguage("de-DE")).toBeNull()
    expect(normalizeUiLanguage("")).toBeNull()
    expect(normalizeUiLanguage(null)).toBeNull()
    expect(normalizeUiLanguage(undefined)).toBeNull()
  })
})

describe("detectSystemLanguage", () => {
  it("picks the first supported language from the preference list", () => {
    expect(detectSystemLanguage(["zh-CN", "en-US"])).toBe("zh")
    expect(detectSystemLanguage(["fr-FR", "zh-TW"])).toBe("zh")
    expect(detectSystemLanguage(["it-IT", "en"])).toBe("it")
    expect(detectSystemLanguage(["ru-RU"])).toBe("ru")
    expect(detectSystemLanguage(["en-GB"])).toBe("en")
  })

  it("falls back to English when nothing matches", () => {
    expect(detectSystemLanguage([])).toBe("en")
    expect(detectSystemLanguage(["de-DE", "ja-JP"])).toBe("en")
  })
})
