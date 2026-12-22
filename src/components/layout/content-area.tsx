import { lazy, Suspense, useEffect, useState } from "react"
import { useWikiStore } from "@/stores/wiki-store"

const ChatPanel = lazy(() =>
  import("@/components/chat/chat-panel").then((m) => ({ default: m.ChatPanel }))
)
const SettingsView = lazy(() =>
  import("@/components/settings/settings-view").then((m) => ({ default: m.SettingsView }))
)
const SkillsSection = lazy(() =>
  import("@/components/settings/sections/skills-section").then((m) => ({ default: m.SkillsSection }))
)
const SourcesView = lazy(() =>
  import("@/components/sources/sources-view").then((m) => ({ default: m.SourcesView }))
)
const ReviewView = lazy(() =>
  import("@/components/review/review-view").then((m) => ({ default: m.ReviewView }))
)
const LintView = lazy(() =>
  import("@/components/lint/lint-view").then((m) => ({ default: m.LintView }))
)
const SearchView = lazy(() =>
  import("@/components/search/search-view").then((m) => ({ default: m.SearchView }))
)
const GraphView = lazy(() =>
  import("@/components/graph/graph-view").then((m) => ({ default: m.GraphView }))
)
const PreviewPanel = lazy(() =>
  import("./preview-panel").then((m) => ({ default: m.PreviewPanel }))
)

function ViewFallback() {
  return (
    <div className="flex h-full items-center justify-center text-xs text-muted-foreground">
      Loading…
    </div>
  )
}

export function ContentArea() {
  const activeView = useWikiStore((s) => s.activeView)

  // Keep SourcesView mounted after its first visit. Opening a source uses the
  // full-width wiki preview, and unmounting the source tree here would discard
  // its scroll position, expanded folders, and incremental row limit. Hiding
  // the mounted view makes closing the preview a true return operation.
  const [hasMountedSources, setHasMountedSources] = useState(activeView === "sources")

  useEffect(() => {
    if (activeView === "sources") setHasMountedSources(true)
  }, [activeView])

  // Include the current view directly so the first navigation to Sources does
  // not wait for the effect above and briefly render an empty content area.
  if (hasMountedSources || activeView === "sources") {
    return (
      <Suspense fallback={<ViewFallback />}>
        <div className={activeView === "sources" ? "h-full" : "hidden"}>
          <SourcesView />
        </div>
        {activeView !== "sources" && <ActiveContent activeView={activeView} />}
      </Suspense>
    )
  }

  return (
    <Suspense fallback={<ViewFallback />}>
      <ActiveContent activeView={activeView} />
    </Suspense>
  )
}

function ActiveContent({
  activeView,
}: {
  activeView: ReturnType<typeof useWikiStore.getState>["activeView"]
}) {
  switch (activeView) {
    case "chat":
      return <ChatPanel />
    case "wiki":
      return <PreviewPanel />
    case "settings":
      return <SettingsView />
    case "skills":
      return <SkillsView />
    case "sources":
      return null
    case "review":
      return <ReviewView />
    case "lint":
      return <LintView />
    case "search":
      return <SearchView />
    case "graph":
      return <GraphView />
    default:
      return <PreviewPanel />
  }
}

function SkillsView() {
  return (
    <div className="h-full overflow-y-auto px-8 py-6">
      <div className="mx-auto max-w-3xl">
        <SkillsSection />
      </div>
    </div>
  )
}
