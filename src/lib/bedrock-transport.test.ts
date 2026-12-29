import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import type { LlmConfig, ProviderOverride } from "@/stores/wiki-store"
import { canSaveLlmDraft, resolveConfig } from "@/components/settings/preset-resolver"
import { findLlmPreset } from "@/components/settings/llm-presets"
import { projectLlmProfile, resolveProjectLlmConfig, resolveTaskLlmConfig } from "./llm-task-routing"
import { loadProviderConfigs, saveProviderConfigs } from "./project-store"
import { testLlmConnection, testLlmFunction } from "./connection-tests"
import { streamChat } from "./llm-client"

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  desktop: true,
  stored: new Map<string, string>(),
}))

vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(),
  invoke: bridge.invoke,
  isTauri: () => bridge.desktop,
  Channel: class { onmessage = () => {} },
}))
vi.mock("@tauri-apps/plugin-store", () => ({
  load: async () => ({
    set: async (key: string, value: unknown) => bridge.stored.set(key, JSON.stringify(value)),
    get: async (key: string) => JSON.parse(bridge.stored.get(key) ?? "null"),
  }),
}))

const fallback: LlmConfig = {
  provider: "custom", apiKey: "other-key", model: "other", maxContextSize: 16384,
  customEndpoint: "https://other.invalid", ollamaUrl: "", customHeaders: { Authorization: "other-token" },
}
const bedrock = findLlmPreset("bedrock")!
const preferences: ProviderOverride = {
  model: "us.amazon.nova-lite-v1:0", bedrockAuth: "iam", bedrockRegion: "us-east-1",
  streamingEnabled: false, requestTimeoutMinutes: 3,
}
const config = resolveConfig(bedrock, preferences, fallback)
const messages = [{ role: "user", content: "Hello" }] as const
const callbacks = () => ({ onDone: vi.fn(), onToken: vi.fn(), onError: vi.fn() })

beforeEach(() => {
  bridge.desktop = true
  bridge.invoke.mockReset()
  bridge.stored.clear()
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("No browser HTTP for Bedrock") }))
  bridge.invoke.mockImplementation(async (_command, { events }) => {
    events.onmessage({ type: "ready" })
    events.onmessage({ type: "text", text: "LLM_WIKI_TEST_OK" })
    events.onmessage({ type: "done", reason: "end_turn" })
  })
})
afterEach(() => vi.unstubAllGlobals())

describe("Bedrock desktop routing", () => {
  it.each(["api-key", "iam"] as const)("persists %s routing without credentials and uses it on both probes", async auth => {
    await saveProviderConfigs({ bedrock: { ...preferences, bedrockAuth: auth } })
    const restored = await loadProviderConfigs()
    const selected = resolveTaskLlmConfig("chat", fallback, restored!, { chatPresetId: "bedrock", ingestPresetId: null })
    expect(selected.apiKey).toBe("")
    expect(selected.customHeaders).toBeUndefined()
    expect(projectLlmProfile(selected)).toMatchObject({ bedrockAuth: auth, bedrockRegion: "us-east-1" })
    expect((await testLlmConnection(selected)).ok).toBe(true)
    expect((await testLlmFunction(selected)).ok).toBe(true)
    for (const [command, args] of bridge.invoke.mock.calls) {
      expect(command).toBe("bedrock_converse")
      expect(args.request).toMatchObject({
        region: "us-east-1", auth, model: preferences.model, maxTokens: 512, streaming: false, timeoutMinutes: 3,
      })
      expect(args.request).not.toHaveProperty("apiKey")
      expect(JSON.stringify(args)).not.toContain("other-")
    }
    expect(bridge.invoke.mock.calls[0][1].request.temperature).toBeUndefined()
    expect(bridge.invoke.mock.calls[1][1].request.temperature).toBe(0)
    expect(globalThis.fetch).not.toHaveBeenCalled()
  })

  it("keeps unrelated settings saves from replacing the active or project Bedrock route", () => {
    const project = resolveProjectLlmConfig(fallback, { bedrock: preferences },
      { enabled: true, presetId: "bedrock", model: "amazon.nova-lite-v1:0" })
    expect(project).toMatchObject({
      model: "amazon.nova-lite-v1:0", bedrockRegion: "us-east-1", bedrockAuth: "iam",
      streamingEnabled: false, requestTimeoutMinutes: 3,
    })
    const ordinary = { llmConfig: fallback, globalLlmConfig: fallback }
    expect(canSaveLlmDraft(fallback, ordinary)).toBe(true)
    expect(canSaveLlmDraft(project, ordinary)).toBe(false)
    expect(canSaveLlmDraft(fallback, { ...ordinary, llmConfig: project })).toBe(false)
    expect(canSaveLlmDraft(fallback, { ...ordinary, globalLlmConfig: config })).toBe(false)
  })

  it("preserves image blocks, sampling controls, history and the model ID", async () => {
    const cb = callbacks()
    const model = "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.amazon.nova-lite-v1:0"
    const content = [{ type: "image" as const, mediaType: "image/png", dataBase64: "AQID" }]
    await streamChat({ ...config, model, streamingEnabled: true }, [
      { role: "system", content: "Briefly" },
      ...messages,
      { role: "assistant", content: "Hello" },
      { role: "user", content },
    ], cb, undefined, { max_tokens: 44, temperature: 0.3, top_p: 0.9, stop: "END" })
    const request = bridge.invoke.mock.calls[0][1].request
    expect(request).toMatchObject({ streaming: true, model, maxTokens: 44, temperature: 0.3, topP: 0.9, stop: ["END"] })
    expect(request.messages[0]).toEqual({ role: "system", content: [{ type: "text", text: "Briefly" }] })
    expect(request.messages[3]).toEqual({ role: "user", content })
    expect(cb.onToken).toHaveBeenCalledWith("LLM_WIKI_TEST_OK")
    expect(cb.onDone).toHaveBeenCalledWith({ finishReason: "end_turn", truncated: false })
  })

  it("cancels a request that was aborted before the backend acknowledged it", async () => {
    const signal = new AbortController()
    const cb = callbacks()
    bridge.invoke.mockImplementation(async (command, { events }) => {
      if (command !== "bedrock_converse") return
      signal.abort()
      events.onmessage({ type: "ready" })
      events.onmessage({ type: "text", text: "ignored" })
      throw new Error("cancelled")
    })
    await streamChat(config, [...messages], cb, signal.signal)
    const id = bridge.invoke.mock.calls[0][1].request.id
    expect(bridge.invoke).toHaveBeenLastCalledWith("bedrock_cancel", { id })
    expect(cb.onToken).not.toHaveBeenCalled()
    expect(cb.onError).not.toHaveBeenCalled()
    expect(cb.onDone).toHaveBeenCalledOnce()
  })

  it("rejects stale secrets, unsupported options and browser-only use before dispatch", async () => {
    const cb = callbacks()
    await streamChat({ ...config, apiKey: "stale" }, [...messages], cb)
    await streamChat(config, [...messages], cb, undefined, { top_k: 1 })
    await streamChat(config, [...messages], cb, undefined, { reasoning: { mode: "high" } })
    bridge.desktop = false
    await streamChat(config, [...messages], cb)
    expect(cb.onError).toHaveBeenCalledTimes(4)
    expect(bridge.invoke).not.toHaveBeenCalled()
    expect(globalThis.fetch).not.toHaveBeenCalled()
  })
})
