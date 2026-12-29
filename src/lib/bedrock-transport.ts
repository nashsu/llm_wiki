import { Channel, invoke, isTauri } from "@tauri-apps/api/core"
import type { LlmConfig } from "@/stores/wiki-store"
import type { ChatMessage, RequestOverrides } from "./llm-providers"
import type { StreamCallbacks } from "./llm-client"
import { hasUsableLlm } from "./has-usable-llm"

type BedrockEvent =
  | { type: "ready" }
  | { type: "text"; text: string }
  | { type: "done"; reason: string }

/** The renderer supplies routing and content. Only the desktop command
 * constructs the regional client and reads AWS credentials. */
export async function streamViaBedrock(
  config: LlmConfig,
  messages: ChatMessage[],
  callbacks: StreamCallbacks,
  signal?: AbortSignal,
  overrides: RequestOverrides = {},
): Promise<void> {
  if (signal?.aborted) return callbacks.onDone()
  if (!isTauri()) return callbacks.onError(new Error("Amazon Bedrock requires the desktop app."))
  if (!hasUsableLlm(config)) {
    return callbacks.onError(new Error("Choose Bedrock authentication, a source region and a model or inference profile ID."))
  }
  if (config.apiKey || Object.keys(config.customHeaders ?? {}).length || Object.keys(config.extraRequestBody ?? {}).length) {
    return callbacks.onError(new Error("Bedrock uses desktop AWS credentials and does not accept custom headers or request bodies."))
  }
  const { reasoning = config.reasoning, stop, max_tokens, top_p, temperature, ...unsupported } = overrides
  if (Object.keys(unsupported).length || (reasoning && !["auto", "off"].includes(reasoning.mode))) {
    return callbacks.onError(new Error("This option is unavailable for Bedrock Converse. Use automatic reasoning and omit top_k."))
  }

  const id = crypto.randomUUID()
  const events = new Channel<BedrockEvent>()
  return new Promise<void>((resolve) => {
    let ready = false
    let finished = false
    function cancel() {
      if (ready) void invoke("bedrock_cancel", { id }).catch(() => {})
    }
    function finish(error?: unknown, reason?: string) {
      if (finished) return
      finished = true
      signal?.removeEventListener("abort", cancel)
      if (signal?.aborted) callbacks.onDone()
      else if (error !== undefined) callbacks.onError(new Error(String(error)))
      else callbacks.onDone({ finishReason: reason, truncated: reason === "max_tokens" })
      resolve()
    }
    events.onmessage = event => {
      if (finished) return
      if (event.type === "ready") {
        ready = true
        // The user can cancel before the command registers its request ID.
        if (signal?.aborted) cancel()
      } else if (event.type === "done") {
        finish(undefined, event.reason)
      } else if (!signal?.aborted) {
        callbacks.onToken(event.text)
      }
    }
    signal?.addEventListener("abort", cancel, { once: true })
    void invoke("bedrock_converse", {
      events,
      request: {
        id, region: config.bedrockRegion, auth: config.bedrockAuth, model: config.model,
        streaming: config.streamingEnabled !== false,
        timeoutMinutes: config.requestTimeoutMinutes ?? 30,
        messages: messages.map(({ role, content }) => ({
          role,
          content: typeof content === "string" ? [{ type: "text", text: content }] : content,
        })),
        maxTokens: max_tokens, topP: top_p, temperature,
        stop: typeof stop === "string" ? [stop] : stop,
      },
    }).catch(finish)
  })
}
