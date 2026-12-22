import { useState } from "react"
import { ChevronDown, ChevronRight } from "lucide-react"
import { useTranslation } from "react-i18next"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Button } from "@/components/ui/button"
import type { SettingsDraft, DraftSetter } from "../settings-types"
import type { MineruEffort, MineruLocalBackend, MineruModelVersion, MineruParseMethod, MineruTier } from "@/stores/wiki-store"
import { testMineruConnectionWithDetail } from "@/lib/mineru"

interface Props {
  draft: SettingsDraft
  setDraft: DraftSetter
}

type TestState = "idle" | "running" | "success" | "failed"

export function MineruSection({ draft, setDraft }: Props) {
  const { t } = useTranslation()
  const [testState, setTestState] = useState<TestState>("idle")
  const [testDetail, setTestDetail] = useState("")
  const [testError, setTestError] = useState("")
  const [advancedOpen, setAdvancedOpen] = useState(
    Boolean(
      draft.mineruCloudEndpoint.trim() ||
        draft.mineruCustomModelVersion.trim() ||
        draft.mineruCustomLocalBackend.trim() ||
        draft.mineruExtraParamsJson.trim() ||
        draft.mineruCustomHeadersText.trim(),
    ),
  )
  const [extraParamsError, setExtraParamsError] = useState(false)

  const handleTest = async () => {
    if (draft.mineruBackend === "cloud" && !draft.mineruToken.trim()) return
    setTestState("running")
    setTestDetail("")
    setTestError("")
    try {
      const customHeaders: Record<string, string> = {}
      for (const line of draft.mineruCustomHeadersText.split(/\r?\n/)) {
        const sep = line.indexOf(":")
        if (sep <= 0) continue
        const k = line.slice(0, sep).trim()
        const v = line.slice(sep + 1).trim()
        if (k && v) customHeaders[k] = v
      }
      const detail = await testMineruConnectionWithDetail(draft.mineruToken.trim(), {
        backend: draft.mineruBackend,
        cloudEndpoint: draft.mineruCloudEndpoint.trim() || undefined,
        modelVersion: draft.mineruModelVersion,
        customModelVersion: draft.mineruCustomModelVersion.trim() || undefined,
        localEndpoint: draft.mineruLocalEndpoint,
        localToken: draft.mineruLocalToken.trim(),
        localTier: draft.mineruLocalTier,
        cliCommand: draft.mineruCliCommand.trim() || undefined,
        customHeaders: Object.keys(customHeaders).length > 0 ? customHeaders : undefined,
      })
      setTestDetail(detail ?? "")
      setTestState("success")
    } catch (err) {
      setTestState("failed")
      setTestError(err instanceof Error ? err.message : String(err))
    }
  }

  return (
    <div className="space-y-6">
      <div>
        <h2 className="text-xl font-semibold">
          {t("settings.sections.mineru.title", { defaultValue: "MinerU PDF Parser" })}
        </h2>
        <p className="text-sm text-muted-foreground mt-1">
          {t("settings.sections.mineru.description", {
            defaultValue:
              "Use MinerU cloud or a self-hosted local service for higher quality PDF parsing (tables, formulas, complex layouts).",
          })}
        </p>
        {draft.mineruBackend === "cloud" && (
          <p className="mt-2 rounded-md border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
            {t("settings.sections.mineru.privacyNotice", {
              defaultValue:
                "When enabled, PDF contents are uploaded to MinerU cloud for parsing. Do not enable this for sensitive documents unless you accept that.",
            })}
          </p>
        )}
      </div>

      <label className="flex items-center gap-2">
        <input
          type="checkbox"
          checked={draft.mineruEnabled}
          onChange={(e) => setDraft("mineruEnabled", e.target.checked)}
          className="h-4 w-4"
        />
        <span className="text-sm">
          {t("settings.sections.mineru.enabled", { defaultValue: "Enable MinerU" })}
        </span>
      </label>

      {draft.mineruEnabled && (
        <div className="space-y-4 pl-1">
          <div className="space-y-2">
            <Label>{t("settings.sections.mineru.backend", { defaultValue: "Backend" })}</Label>
            <div className="space-y-1 pl-1">
              <label className="flex items-center gap-2">
                <input
                  type="radio"
                  checked={draft.mineruBackend === "cloud"}
                  onChange={() => {
                    setDraft("mineruBackend", "cloud")
                    setTestState("idle")
                  }}
                  className="h-4 w-4"
                />
                <span className="text-sm">
                  {t("settings.sections.mineru.cloudBackend", {
                    defaultValue: "Cloud (mineru.net) - requires token, higher quality",
                  })}
                </span>
              </label>
              <label className="flex items-center gap-2">
                <input
                  type="radio"
                  checked={draft.mineruBackend === "local"}
                  onChange={() => {
                    setDraft("mineruBackend", "local")
                    setTestState("idle")
                  }}
                  className="h-4 w-4"
                />
                <span className="text-sm">
                  {t("settings.sections.mineru.localBackend", {
                    defaultValue: "Official self-hosted mineru-api - private, offline",
                  })}
                </span>
              </label>
              <label className="flex items-center gap-2">
                <input
                  type="radio"
                  checked={draft.mineruBackend === "cli"}
                  onChange={() => {
                    setDraft("mineruBackend", "cli")
                    setTestState("idle")
                  }}
                  className="h-4 w-4"
                />
                <span className="text-sm">
                  {t("settings.sections.mineru.cliBackend", {
                    defaultValue: "Local MinerU CLI (mineru / mineru-kit) - zero HTTP overhead",
                  })}
                </span>
              </label>
            </div>
          </div>

          {draft.mineruBackend === "cloud" && (
            <div className="space-y-2">
              <Label htmlFor="mineru-token">
                {t("settings.sections.mineru.token", { defaultValue: "API Token" })}
              </Label>
              <Input
                id="mineru-token"
                type="password"
                value={draft.mineruToken}
                onChange={(e) => {
                  setDraft("mineruToken", e.target.value)
                  setTestState("idle")
                }}
                placeholder={t("settings.sections.mineru.tokenHint", {
                  defaultValue: "Get your token from mineru.net",
                })}
              />
            </div>
          )}

          {draft.mineruBackend === "local" && (
            <div className="space-y-4">
              <div className="space-y-2">
                <Label htmlFor="mineru-local-endpoint">
                  {t("settings.sections.mineru.localEndpoint", {
                    defaultValue: "Local service endpoint",
                  })}
                </Label>
                <Input
                  id="mineru-local-endpoint"
                  type="url"
                  value={draft.mineruLocalEndpoint}
                  onChange={(e) => {
                    setDraft("mineruLocalEndpoint", e.target.value)
                    setTestState("idle")
                  }}
                  placeholder="http://127.0.0.1:8000"
                />
                <p className="text-xs text-muted-foreground">
                  {t("settings.sections.mineru.localInfo", {
                    defaultValue:
                      "Base URL of an official mineru-api or mineru-router service.",
                  })}
                </p>
              </div>
              <div className="space-y-2">
                <Label htmlFor="mineru-local-token">
                  {t("settings.sections.mineru.localToken", {
                    defaultValue: "Local API key (optional)",
                  })}
                </Label>
                <Input
                  id="mineru-local-token"
                  type="password"
                  value={draft.mineruLocalToken}
                  onChange={(e) => {
                    setDraft("mineruLocalToken", e.target.value)
                    setTestState("idle")
                  }}
                  placeholder={t("settings.sections.mineru.localTokenHint", {
                    defaultValue: "Sent as an Authorization: Bearer header",
                  })}
                />
              </div>
            </div>
          )}

          {draft.mineruBackend === "cloud" && <div className="space-y-2">
            <Label htmlFor="mineru-model">
              {t("settings.sections.mineru.model", { defaultValue: "Model Version" })}
            </Label>
            <select
              id="mineru-model"
              className="w-full rounded-md border bg-background px-3 py-2 text-sm focus:outline-none focus:ring-2 focus:ring-ring"
              value={draft.mineruModelVersion}
              onChange={(e) =>
                setDraft("mineruModelVersion", e.target.value as MineruModelVersion)
              }
            >
              <option value="vlm">
                {t("settings.sections.mineru.modelVlm", {
                  defaultValue: "VLM (Recommended, best for complex layouts)",
                })}
              </option>
              <option value="pipeline">
                {t("settings.sections.mineru.modelPipeline", {
                  defaultValue: "Pipeline (Faster)",
                })}
              </option>
            </select>
            <p className="text-xs text-muted-foreground">
              {t("settings.sections.mineru.modelHint", {
                defaultValue: "PDF parsing supports pipeline and vlm. MinerU-HTML is for HTML files and is not used here.",
              })}
            </p>
          </div>}

          {draft.mineruBackend === "local" && (
            <div className="space-y-4">
              <div className="space-y-2">
                <Label htmlFor="mineru-local-tier">
                  {t("settings.sections.mineru.localTier", {
                    defaultValue: "MinerU 4.x Parsing Tier (mineru-kit api-server /v1/tasks)",
                  })}
                </Label>
                <select
                  id="mineru-local-tier"
                  className="w-full rounded-md border bg-background px-3 py-2 text-sm"
                  value={draft.mineruLocalTier}
                  onChange={(e) => setDraft("mineruLocalTier", e.target.value as MineruTier)}
                >
                  <option value="auto">
                    {t("settings.sections.mineru.tierAuto", {
                      defaultValue: "Auto (Server default: standard → basic → flash → advanced)",
                    })}
                  </option>
                  <option value="standard">
                    {t("settings.sections.mineru.tierStandard", {
                      defaultValue: "Standard (Recommended: Hybrid small models + VLM)",
                    })}
                  </option>
                  <option value="advanced">
                    {t("settings.sections.mineru.tierAdvanced", {
                      defaultValue: "Advanced (Max VLM precision for complex datasheets/tables)",
                    })}
                  </option>
                  <option value="basic">
                    {t("settings.sections.mineru.tierBasic", {
                      defaultValue: "Basic (Lightweight OCR / formula / table models)",
                    })}
                  </option>
                  <option value="flash">
                    {t("settings.sections.mineru.tierFlash", {
                      defaultValue: "Flash (Fastest native extraction)",
                    })}
                  </option>
                </select>
                <p className="text-xs text-muted-foreground">
                  {t("settings.sections.mineru.localTierHint", {
                    defaultValue:
                      "Used automatically when connected to MinerU 4.1–4.4.6+ (/v1/tiers & /v1/tasks). Legacy 3.x servers fall back to the backend option below.",
                  })}
                </p>
              </div>

              <div className="space-y-2">
                <Label htmlFor="mineru-local-backend">{t("settings.sections.mineru.parsingBackend")}</Label>
                <select
                  id="mineru-local-backend"
                  className="w-full rounded-md border bg-background px-3 py-2 text-sm"
                  value={draft.mineruLocalBackend}
                  onChange={(e) => setDraft("mineruLocalBackend", e.target.value as MineruLocalBackend)}
                >
                  <option value="hybrid-engine">{t("settings.sections.mineru.backendHybrid")}</option>
                  <option value="hybrid-auto-engine">hybrid-auto-engine (MinerU 3.x+ Hybrid Auto)</option>
                  <option value="vlm-engine">{t("settings.sections.mineru.backendVlm")}</option>
                  <option value="vlm-auto-engine">vlm-auto-engine (MinerU 3.x+ VLM Auto)</option>
                  <option value="vlm-vllm-async-engine">vlm-vllm-async-engine (vLLM Async)</option>
                  <option value="vlm-mlx-engine">vlm-mlx-engine (Apple Silicon MLX)</option>
                  <option value="pipeline">{t("settings.sections.mineru.backendPipeline")}</option>
                  <option value="hybrid-http-client">{t("settings.sections.mineru.backendHybridHttp")}</option>
                  <option value="vlm-http-client">{t("settings.sections.mineru.backendVlmHttp")}</option>
                </select>
              </div>

              {(draft.mineruLocalBackend.startsWith("hybrid-") || Boolean(draft.mineruCustomLocalBackend.trim())) && (
                <div className="space-y-2">
                  <Label htmlFor="mineru-effort">{t("settings.sections.mineru.effort")}</Label>
                  <select id="mineru-effort" className="w-full rounded-md border bg-background px-3 py-2 text-sm" value={draft.mineruLocalEffort} onChange={(e) => setDraft("mineruLocalEffort", e.target.value as MineruEffort)}>
                    <option value="low">Low (Fast)</option>
                    <option value="medium">{t("settings.sections.mineru.effortMedium")}</option>
                    <option value="high">{t("settings.sections.mineru.effortHigh")}</option>
                  </select>
                </div>
              )}

              {(draft.mineruLocalBackend === "pipeline" || draft.mineruLocalBackend.startsWith("hybrid-")) && (
                <div className="grid gap-4 sm:grid-cols-2">
                  <div className="space-y-2">
                    <Label htmlFor="mineru-language">{t("settings.sections.mineru.ocrLanguage")}</Label>
                    <Input id="mineru-language" value={draft.mineruLocalLanguage} onChange={(e) => setDraft("mineruLocalLanguage", e.target.value)} placeholder="ch" />
                  </div>
                  <div className="space-y-2">
                    <Label htmlFor="mineru-parse-method">{t("settings.sections.mineru.parseMethod")}</Label>
                    <select id="mineru-parse-method" className="w-full rounded-md border bg-background px-3 py-2 text-sm" value={draft.mineruLocalParseMethod} onChange={(e) => setDraft("mineruLocalParseMethod", e.target.value as MineruParseMethod)}>
                      <option value="auto">{t("settings.sections.mineru.parseAuto")}</option>
                      <option value="txt">{t("settings.sections.mineru.parseText")}</option>
                      <option value="ocr">{t("settings.sections.mineru.parseOcr")}</option>
                    </select>
                  </div>
                </div>
              )}

              {draft.mineruLocalBackend.endsWith("http-client") && (
                <div className="space-y-2">
                  <Label htmlFor="mineru-server-url">{t("settings.sections.mineru.serverUrl")}</Label>
                  <Input id="mineru-server-url" type="url" value={draft.mineruLocalServerUrl} onChange={(e) => setDraft("mineruLocalServerUrl", e.target.value)} placeholder="http://127.0.0.1:30000" />
                </div>
              )}

              <div className="flex flex-wrap gap-4 text-sm">
                <label className="flex items-center gap-2"><input type="checkbox" checked={draft.mineruLocalFormulaEnabled} onChange={(e) => setDraft("mineruLocalFormulaEnabled", e.target.checked)} />{t("settings.sections.mineru.formulaParsing")}</label>
                <label className="flex items-center gap-2"><input type="checkbox" checked={draft.mineruLocalTableEnabled} onChange={(e) => setDraft("mineruLocalTableEnabled", e.target.checked)} />{t("settings.sections.mineru.tableParsing")}</label>
                <label className="flex items-center gap-2"><input type="checkbox" checked={draft.mineruLocalImageAnalysis} onChange={(e) => setDraft("mineruLocalImageAnalysis", e.target.checked)} />{t("settings.sections.mineru.imageAnalysis")}</label>
              </div>
            </div>
          )}

          {draft.mineruBackend === "cli" && (
            <div className="space-y-2">
              <Label htmlFor="mineru-cli-command">
                {t("settings.sections.mineru.cliCommand", {
                  defaultValue: "CLI Command Template",
                })}
              </Label>
              <Input
                id="mineru-cli-command"
                value={draft.mineruCliCommand}
                onChange={(e) => {
                  setDraft("mineruCliCommand", e.target.value)
                  setTestState("idle")
                }}
                placeholder="mineru-kit parse {input} -o {output} --tier standard"
              />
              <p className="text-xs text-muted-foreground">
                {t("settings.sections.mineru.cliCommandHint", {
                  defaultValue:
                    "Supports {input} and {output} placeholders (e.g. mineru, mineru-kit, or magic-pdf). Executed directly in Rust without shell injection.",
                })}
              </p>
            </div>
          )}

          {draft.mineruBackend !== "cli" && (
            <div className="rounded-md border border-border/60">
              <button
                type="button"
                onClick={() => setAdvancedOpen((v) => !v)}
                className="flex w-full items-center gap-1.5 px-3 py-2 text-xs font-medium text-muted-foreground hover:text-foreground"
              >
                {advancedOpen ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
                {t("settings.sections.mineru.advancedTitle", {
                  defaultValue: "Advanced: Upstream Version / Engine Override & Extra Params",
                })}
              </button>
              {advancedOpen && (
                <div className="space-y-3 border-t border-border/60 p-3">
                  {draft.mineruBackend === "cloud" && (
                    <>
                      <div className="space-y-1.5">
                        <Label htmlFor="mineru-cloud-endpoint">
                          {t("settings.sections.mineru.cloudEndpoint", {
                            defaultValue: "Custom Cloud API Base URL (optional)",
                          })}
                        </Label>
                        <Input
                          id="mineru-cloud-endpoint"
                          value={draft.mineruCloudEndpoint}
                          onChange={(e) => setDraft("mineruCloudEndpoint", e.target.value)}
                          placeholder="https://mineru.net/api/v4"
                        />
                      </div>
                      <div className="space-y-1.5">
                        <Label htmlFor="mineru-custom-model">
                          {t("settings.sections.mineru.customModelVersion", {
                            defaultValue: "Custom Upstream model_version Override (optional)",
                          })}
                        </Label>
                        <Input
                          id="mineru-custom-model"
                          value={draft.mineruCustomModelVersion}
                          onChange={(e) => setDraft("mineruCustomModelVersion", e.target.value)}
                          placeholder="e.g. MinerU2.5-2509-1.2B or hybrid"
                        />
                      </div>
                    </>
                  )}
                  {draft.mineruBackend === "local" && (
                    <div className="space-y-1.5">
                      <Label htmlFor="mineru-custom-local-backend">
                        {t("settings.sections.mineru.customLocalBackend", {
                          defaultValue: "Custom Local Backend Override (optional)",
                        })}
                      </Label>
                      <Input
                        id="mineru-custom-local-backend"
                        value={draft.mineruCustomLocalBackend}
                        onChange={(e) => setDraft("mineruCustomLocalBackend", e.target.value)}
                        placeholder="e.g. vlm-sglang-engine, hybrid-auto-engine"
                      />
                    </div>
                  )}
                  <div className="space-y-1.5">
                    <Label htmlFor="mineru-extra-params">
                      {t("settings.sections.mineru.extraParams", {
                        defaultValue: "Extra Upstream Parameters (JSON object, optional)",
                      })}
                    </Label>
                    <textarea
                      id="mineru-extra-params"
                      rows={3}
                      spellCheck={false}
                      className="w-full rounded-md border bg-background px-3 py-2 font-mono text-xs focus:outline-none focus:ring-2 focus:ring-ring"
                      value={draft.mineruExtraParamsJson}
                      onChange={(e) => {
                        setDraft("mineruExtraParamsJson", e.target.value)
                        if (!e.target.value.trim()) {
                          setExtraParamsError(false)
                          return
                        }
                        try {
                          const p: unknown = JSON.parse(e.target.value)
                          setExtraParamsError(!(p && typeof p === "object" && !Array.isArray(p)))
                        } catch {
                          setExtraParamsError(true)
                        }
                      }}
                      placeholder={'{"is_ocr": true, "enable_formula": true, "enable_table": true}'}
                    />
                    {extraParamsError && (
                      <p className="text-xs text-destructive">
                        {t("settings.sections.mineru.extraParamsInvalid", {
                          defaultValue: "Must be a valid JSON object.",
                        })}
                      </p>
                    )}
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="mineru-custom-headers">
                      {t("settings.sections.mineru.customHeaders", {
                        defaultValue: "Custom HTTP Headers (Name: Value per line, optional)",
                      })}
                    </Label>
                    <textarea
                      id="mineru-custom-headers"
                      rows={2}
                      spellCheck={false}
                      className="w-full rounded-md border bg-background px-3 py-2 font-mono text-xs focus:outline-none focus:ring-2 focus:ring-ring"
                      value={draft.mineruCustomHeadersText}
                      onChange={(e) => setDraft("mineruCustomHeadersText", e.target.value)}
                      placeholder="X-Custom-Header: value"
                    />
                  </div>
                </div>
              )}
            </div>
          )}
          {draft.mineruBackend === "cloud" && (
            <p className="rounded-md bg-muted/50 px-3 py-2 text-xs text-muted-foreground">
              {t("settings.sections.mineru.testQuotaNotice", {
                defaultValue:
                  "Connection test submits a small demo file to MinerU and may consume a small amount of quota.",
              })}
            </p>
          )}

          <div className="flex items-center gap-3">
            <Button
              variant="outline"
              size="sm"
              onClick={handleTest}
              disabled={
                (draft.mineruBackend === "cloud" && !draft.mineruToken.trim()) ||
                (draft.mineruBackend === "local" && !draft.mineruLocalEndpoint.trim()) ||
                (draft.mineruBackend === "cli" && !draft.mineruCliCommand.trim()) ||
                testState === "running"
              }
            >
              {testState === "running"
                ? t("settings.sections.mineru.testing", { defaultValue: "Testing..." })
                : t("settings.sections.mineru.test", {
                    defaultValue: "Test Connection",
                  })}
            </Button>
            {testState === "success" && (
              <span className="text-sm text-green-600">
                {testDetail
                  ? testDetail
                  : t("settings.sections.mineru.testSuccess", {
                      defaultValue: "Connection successful",
                    })}
              </span>
            )}
            {testState === "failed" && (
              <span className="text-sm text-red-600">
                {t("settings.sections.mineru.testFailed", {
                  defaultValue: "Test failed",
                })}
                : {testError}
              </span>
            )}
          </div>
        </div>
      )}
    </div>
  )
}
