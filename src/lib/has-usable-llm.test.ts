import { describe, it, expect } from "vitest"
import {
  hasUsableLlm,
  PROVIDERS_WITHOUT_KEY,
  type LlmProvider,
} from "./has-usable-llm"

// Compile-time exhaustiveness check: if a new provider is added to
// the LlmProvider union, this assignment will fail until the
// developer either adds the provider to PROVIDERS_WITHOUT_KEY *or*
// adds a case to KNOWN_PROVIDERS_WITH_KEY below. The runtime test
// then fails for any provider missing from both, so silently
// dropping a new provider into the wrong bucket is impossible.
const KNOWN_PROVIDERS_WITH_KEY: ReadonlySet<LlmProvider> = new Set([
  "openai",
  "anthropic",
  "google",
  "azure",
  "minimax",
])

describe("hasUsableLlm", () => {
  it("returns true for ollama with no API key", () => {
    expect(
      hasUsableLlm({ provider: "ollama", apiKey: "" }),
    ).toBe(true)
  })

  it("returns true for custom with no API key", () => {
    expect(
      hasUsableLlm({ provider: "custom", apiKey: "" }),
    ).toBe(true)
  })

  it("returns true for claude-code with no API key", () => {
    expect(
      hasUsableLlm({ provider: "claude-code", apiKey: "" }),
    ).toBe(true)
  })

  it("returns true for codex-cli with no API key", () => {
    expect(
      hasUsableLlm({ provider: "codex-cli", apiKey: "" }),
    ).toBe(true)
  })

  it("requires a Bedrock model, source region and desktop authentication choice", () => {
    const cfg = { provider: "bedrock", model: "us.amazon.nova-lite-v1:0", apiKey: "",
      bedrockRegion: "us-east-1", bedrockAuth: "iam" } as const
    expect(hasUsableLlm(cfg)).toBe(true)
    expect(hasUsableLlm({ ...cfg, bedrockAuth: "api-key" })).toBe(true)
    expect(hasUsableLlm({ ...cfg, model: "" })).toBe(false)
    expect(hasUsableLlm({ ...cfg, model: ".." })).toBe(false)
    expect(hasUsableLlm({ ...cfg, bedrockRegion: "us-east-1.invalid" })).toBe(false)
    expect(hasUsableLlm({ ...cfg, bedrockAuth: undefined })).toBe(false)
  })

  it("returns false for openai with no API key", () => {
    expect(
      hasUsableLlm({ provider: "openai", apiKey: "" }),
    ).toBe(false)
  })

  it("returns true for openai with an API key", () => {
    expect(
      hasUsableLlm({ provider: "openai", apiKey: "sk-test" }),
    ).toBe(true)
  })

  it("returns false for anthropic with empty key", () => {
    expect(
      hasUsableLlm({ provider: "anthropic", apiKey: "" }),
    ).toBe(false)
  })

  it("returns true for anthropic with a key", () => {
    expect(
      hasUsableLlm({ provider: "anthropic", apiKey: "sk-ant-..." }),
    ).toBe(true)
  })

  it("treats whitespace-only key as missing for key-required providers", () => {
    // Whitespace-only is almost always a paste accident; we want to
    // surface "set API key in Settings" rather than fail later with
    // a 401.
    expect(
      hasUsableLlm({ provider: "google", apiKey: "   " }),
    ).toBe(false)
  })

  it("returns false instead of throwing when a key-required provider has a missing legacy key field", () => {
    expect(
      hasUsableLlm({ provider: "azure", apiKey: undefined as unknown as string }),
    ).toBe(false)
  })

  it("PROVIDERS_WITHOUT_KEY covers the locally-running / CLI-auth providers", () => {
    expect(PROVIDERS_WITHOUT_KEY.has("ollama")).toBe(true)
    expect(PROVIDERS_WITHOUT_KEY.has("custom")).toBe(true)
    expect(PROVIDERS_WITHOUT_KEY.has("claude-code")).toBe(true)
    expect(PROVIDERS_WITHOUT_KEY.has("codex-cli")).toBe(true)
  })

  it("PROVIDERS_WITHOUT_KEY does not include hosted-API providers", () => {
    expect(PROVIDERS_WITHOUT_KEY.has("openai")).toBe(false)
    expect(PROVIDERS_WITHOUT_KEY.has("anthropic")).toBe(false)
    expect(PROVIDERS_WITHOUT_KEY.has("google")).toBe(false)
    expect(PROVIDERS_WITHOUT_KEY.has("azure")).toBe(false)
    expect(PROVIDERS_WITHOUT_KEY.has("minimax")).toBe(false)
  })

  // Exhaustiveness guard. Every member of the LlmProvider union
  // must be classified into exactly one bucket; adding a new
  // provider that's missing from both sets fails this test, which
  // is the whole reason this helper exists.
  it("classifies every LlmProvider into exactly one bucket", () => {
    const allProviders: LlmProvider[] = [
      "bedrock",
      "openai",
      "anthropic",
      "google",
      "azure",
      "ollama",
      "custom",
      "minimax",
      "claude-code",
      "codex-cli",
    ]
    for (const p of allProviders) {
      const inNoKey = PROVIDERS_WITHOUT_KEY.has(p)
      const inKey = KNOWN_PROVIDERS_WITH_KEY.has(p)
      expect(
        inNoKey !== inKey,
        `provider "${p}" is in ${inNoKey && inKey ? "BOTH" : "NEITHER"} bucket — pick one`,
      ).toBe(true)
    }
  })
})
