import { useEffect, useState } from "react"
import { FolderOpen, Plus, Clock, X, AlertTriangle } from "lucide-react"
import { Button } from "@/components/ui/button"
import {
  findMissingProjectPaths,
  forgetProject,
  getRecentProjects,
  removeFromRecentProjects,
} from "@/lib/project-store"
import type { WikiProject } from "@/types/wiki"
import { useTranslation } from "react-i18next"
import { useAppDialog } from "@/stores/app-dialog-store"

interface WelcomeScreenProps {
  onCreateProject: () => void
  onOpenProject: () => void
  onSelectProject: (project: WikiProject) => void
}

export function WelcomeScreen({
  onCreateProject,
  onOpenProject,
  onSelectProject,
}: WelcomeScreenProps) {
  const { t } = useTranslation()
  const appDialog = useAppDialog()
  const [recentProjects, setRecentProjects] = useState<WikiProject[]>([])
  const [missingPaths, setMissingPaths] = useState<Set<string>>(new Set())

  async function refresh() {
    const recents = await getRecentProjects()
    setRecentProjects(recents)
    setMissingPaths(await findMissingProjectPaths(recents))
  }

  useEffect(() => {
    refresh().catch(() => {})
  }, [])

  async function handleSelect(proj: WikiProject) {
    // A row marked missing may have come back (e.g. a drive mounted late).
    if (missingPaths.has(proj.path)) {
      if ((await findMissingProjectPaths([proj])).has(proj.path)) return
      setMissingPaths((prev) => {
        const next = new Set(prev)
        next.delete(proj.path)
        return next
      })
    }
    onSelectProject(proj)
  }

  async function handleRemoveRecent(e: React.SyntheticEvent, proj: WikiProject) {
    e.stopPropagation()
    try {
      // Only a project whose folder is gone loses its settings (forgetProject
      // re-checks); removing a live project keeps them for when it is reopened.
      if (missingPaths.has(proj.path)) {
        const confirmed = await appDialog.confirm({
          message: t("welcome.forgetProjectConfirm", { name: proj.name }),
          variant: "destructive",
        })
        if (!confirmed) return
        await forgetProject(proj)
      } else {
        await removeFromRecentProjects(proj.path)
      }
    } catch (err) {
      // forgetProject removes the list entry last, so the row is still
      // there after a failure and X can be retried.
      console.error("[welcome] failed to remove project:", err)
      await appDialog.alert({ message: t("welcome.removeProjectFailed", { error: String(err) }) })
    } finally {
      await refresh().catch(() => {})
    }
  }

  return (
    <div className="flex h-full items-center justify-center bg-background">
      <div className="flex flex-col items-center gap-8 px-4">
        <div className="text-center">
          <h1 className="text-3xl font-bold">{t("app.title")}</h1>
          <p className="mt-2 text-muted-foreground">
            {t("app.subtitle")}
          </p>
        </div>

        <div className="flex gap-3">
          <Button onClick={onCreateProject}>
            <Plus className="mr-2 h-4 w-4" />
            {t("welcome.newProject")}
          </Button>
          <Button variant="outline" onClick={onOpenProject}>
            <FolderOpen className="mr-2 h-4 w-4" />
            {t("welcome.openProject")}
          </Button>
        </div>

        {recentProjects.length > 0 && (
          <div className="w-full max-w-md">
            <div className="mb-2 flex items-center gap-2 text-sm text-muted-foreground">
              <Clock className="h-3.5 w-3.5" />
              {t("welcome.recentProjects")}
            </div>
            <div className="rounded-lg border">
              {recentProjects.map((proj) => {
                const missing = missingPaths.has(proj.path)
                return (
                  <button
                    key={proj.path}
                    onClick={() => void handleSelect(proj)}
                    className={`group flex w-full items-center justify-between border-b px-4 py-3 text-left transition-colors last:border-b-0 ${
                      missing ? "cursor-default" : "hover:bg-accent"
                    }`}
                  >
                    <div className={`min-w-0 flex-1 ${missing ? "opacity-60" : ""}`}>
                      <div className="flex items-center gap-2">
                        <span className="truncate text-sm font-medium">{proj.name}</span>
                        {missing && (
                          <span className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
                            <AlertTriangle className="h-3 w-3" />
                            {t("welcome.folderMissing")}
                          </span>
                        )}
                      </div>
                      <div className="truncate text-xs text-muted-foreground">
                        {proj.path}
                      </div>
                    </div>
                    <div
                      role="button"
                      tabIndex={0}
                      title={missing ? t("welcome.forgetProject") : undefined}
                      aria-label={missing ? t("welcome.forgetProject") : undefined}
                      onClick={(e) => handleRemoveRecent(e, proj)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") handleRemoveRecent(e, proj)
                      }}
                      className={`ml-2 shrink-0 rounded p-1 transition-opacity hover:bg-destructive/10 ${
                        missing ? "opacity-100" : "opacity-0 group-hover:opacity-100"
                      }`}
                    >
                      <X className="h-3.5 w-3.5 text-muted-foreground" />
                    </div>
                  </button>
                )
              })}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
