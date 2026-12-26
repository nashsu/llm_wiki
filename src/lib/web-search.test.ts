import { beforeEach, describe, expect, it, vi } from "vitest"
import { hasConfiguredDeepResearchSources, hasConfiguredSearchProvider, resolveSearchConfig, webSearch } from "./web-search"

const invokeMock = vi.hoisted(() => vi.fn())

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}))

describe("webSearch", () => {
  beforeEach(() => {
    invokeMock.mockReset()
  })

  it("delegates provider search to the Rust backend command", async () => {
    invokeMock.mockResolvedValueOnce([
      { title: "A", url: "https://example.com/a", snippet: "Alpha", source: "web" },
    ])

    const out = await webSearch("alpha", { provider: "tavily", apiKey: "tvly" }, 3)

    expect(invokeMock).toHaveBeenCalledWith("web_search", {
      query: "alpha",
      maxResults: 3,
      config: expect.objectContaining({
        provider: "tavily",
        apiKey: "tvly",
      }),
    })
    expect(out).toEqual([
      { title: "A", url: "https://example.com/a", snippet: "Alpha", source: "web" },
    ])
  })

  it("passes provider-specific config to Rust", async () => {
    invokeMock.mockResolvedValueOnce([])

    await webSearch(
      "ai policy",
      {
        provider: "serpapi",
        apiKey: "",
        providerConfigs: {
          tavily: { apiKey: "tavily-key" },
          serpapi: { apiKey: "serp-key", serpApiEngine: "google_news" },
        },
      },
      5,
    )

    expect(invokeMock).toHaveBeenCalledWith("web_search", {
      query: "ai policy",
      maxResults: 5,
      config: expect.objectContaining({
        provider: "serpapi",
        apiKey: "serp-key",
        serpApiEngine: "google_news",
      }),
    })
  })

  it("requires a configured search provider and key", async () => {
    await expect(webSearch("x", { provider: "none", apiKey: "" }, 5))
      .rejects.toThrow("Web search not configured")
    await expect(webSearch("x", { provider: "serpapi", apiKey: "" }, 5))
      .rejects.toThrow("Add an API key for the selected search provider")
    await expect(webSearch("x", { provider: "bocha", apiKey: "" }, 5))
      .rejects.toThrow("Add an API key for the selected search provider")
    await expect(webSearch("x", { provider: "searxng", apiKey: "" }, 5))
      .rejects.toThrow("Add a SearXNG instance URL")
    await expect(webSearch("x", { provider: "ollama", apiKey: "" }, 5))
      .rejects.toThrow("Ollama Web Search API requires an Ollama API key")
    expect(invokeMock).not.toHaveBeenCalled()
  })

  it("resolves and forwards a stored Bocha provider key", async () => {
    invokeMock.mockResolvedValueOnce([])

    await webSearch("阿里巴巴 ESG 报告", {
      provider: "bocha",
      apiKey: "",
      providerConfigs: {
        bocha: { apiKey: "bocha-key" },
      },
    }, 12)

    expect(invokeMock).toHaveBeenCalledWith("web_search", {
      query: "阿里巴巴 ESG 报告",
      maxResults: 12,
      config: expect.objectContaining({
        provider: "bocha",
        apiKey: "bocha-key",
      }),
    })
  })

  it("treats key-free providers as configured", () => {
    expect(hasConfiguredSearchProvider({ provider: "searxng", apiKey: "", searXngUrl: "http://localhost:8080" })).toBe(true)
    expect(hasConfiguredSearchProvider({ provider: "firecrawl", apiKey: "" })).toBe(true)
  })

  it("never migrates a different provider's key into Context.dev", async () => {
    for (const providerConfigs of [undefined, {}, { contextdev: { apiKey: "  " } }]) {
      const config = { provider: "contextdev" as const, apiKey: "legacy", providerConfigs }
      expect(hasConfiguredSearchProvider(config)).toBe(false)
      expect(hasConfiguredDeepResearchSources(config)).toBe(false)
      await expect(webSearch("example", config)).rejects.toThrow("Context.dev")
    }
    expect(invokeMock).not.toHaveBeenCalled()
  })

  it("keeps the Context.dev key isolated when activating, switching and disabling", async () => {
    const config = resolveSearchConfig({
      provider: "contextdev",
      apiKey: "previous",
      providerConfigs: { contextdev: { apiKey: "fixture" } },
    })
    expect(hasConfiguredDeepResearchSources(config)).toBe(true)
    expect(config.apiKey).toBe("")
    expect(hasConfiguredSearchProvider({ ...config, provider: "brave" })).toBe(false)
    expect(hasConfiguredSearchProvider({ ...config, provider: "none" })).toBe(false)
    expect(invokeMock).not.toHaveBeenCalled()

    invokeMock.mockResolvedValueOnce([])
    await webSearch("release notes", config, 5)
    expect(invokeMock).toHaveBeenCalledTimes(1)
    expect(invokeMock).toHaveBeenCalledWith("web_search", {
      query: "release notes",
      config,
      maxResults: 5,
    })
  })

  it("does not leak a stale top-level Ollama URL into non-Ollama providers", () => {
    const resolved = resolveSearchConfig({
      provider: "firecrawl",
      apiKey: "",
      ollamaUrl: "http://localhost:11434",
    })

    expect(resolved.provider).toBe("firecrawl")
    expect(resolved.ollamaUrl).toBe("https://ollama.com")
  })

  it("tracks Deep Research source configuration independently from the active web provider", () => {
    expect(hasConfiguredDeepResearchSources({
      provider: "none",
      apiKey: "",
      deepResearchSource: "anytxt",
      anyTxt: { enabled: true, endpoint: "http://127.0.0.1:9920" },
    })).toBe(true)
    expect(hasConfiguredDeepResearchSources({
      provider: "none",
      apiKey: "",
      deepResearchSource: "both",
      anyTxt: { enabled: false, endpoint: "" },
    })).toBe(false)
  })
})
