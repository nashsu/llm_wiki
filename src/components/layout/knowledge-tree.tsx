import { useState, useEffect, useCallback, useMemo } from "react"
import {
  FileText, Users, Lightbulb, BookOpen, HelpCircle, GitMerge, BarChart3, TrendingUp, Target, ChevronRight, ChevronDown, Layout, Globe, Trash2,
} from "lucide-react"
import { Button } from "@/components/ui/button"
import { useWikiStore } from "@/stores/wiki-store"
import { readFile, listDirectory } from "@/commands/fs"
import type { FileNode, WikiProject } from "@/types/wiki"
import { normalizePath } from "@/lib/path-utils"
import { refreshProjectFileTree } from "@/lib/project-file-tree-refresh"
import { cascadeDeleteWikiPagesWithRefs } from "@/lib/wiki-page-delete"
import { inferWikiTypeFromPath, wikiTypeLabel } from "@/lib/wiki-page-types"
import { filterRawSourceTree } from "@/lib/source-filter"
import { useTranslation } from "react-i18next"
import { useAppDialog } from "@/stores/app-dialog-store"
import { parseSources } from "@/lib/sources-merge"
import { filterPagesBySource, listPageSourceIdentities } from "@/lib/knowledge-source-filter"
import { flattenFilesNaturally } from "@/lib/file-tree-order"
import { cn } from "@/lib/utils"
import { KnowledgeTreeList } from "./knowledge-tree-list"

interface WikiPageInfo {
  path: string
  title: string
  type: string
  origin?: string
  sources: string[]
}

type KnowledgeRow =
  | { kind: "group"; key: string; type: string | null; count: number; expanded: boolean }
  | { kind: "page"; key: string; page: WikiPageInfo }
  | { kind: "source"; key: string; file: FileNode }

const TYPE_CONFIG: Record<string, { icon: typeof FileText; label: string; color: string; order: number }> = {
  overview:    { icon: Layout,      label: "Overview",     color: "text-yellow-500", order: 0 },
  entity:      { icon: Users,       label: "Entities",     color: "text-blue-500",   order: 1 },
  concept:     { icon: Lightbulb,   label: "Concepts",     color: "text-purple-500", order: 2 },
  source:      { icon: BookOpen,    label: "Sources",      color: "text-orange-500", order: 3 },
  synthesis:   { icon: GitMerge,    label: "Synthesis",    color: "text-red-500",    order: 4 },
  finding:     { icon: TrendingUp,  label: "Findings",     color: "text-purple-500", order: 5 },
  thesis:      { icon: Target,      label: "Theses",       color: "text-rose-500",   order: 6 },
  methodology: { icon: BookOpen,    label: "Methodologies",color: "text-teal-500",   order: 7 },
  comparison:  { icon: BarChart3,   label: "Comparisons",  color: "text-emerald-500",order: 8 },
  query:       { icon: HelpCircle,  label: "Queries",      color: "text-green-500",  order: 9 },
}

function typeConfig(type: string): { icon: typeof FileText; label: string; color: string; order: number } {
  return TYPE_CONFIG[type] ?? { icon: FileText, label: wikiTypeLabel(type), color: "text-muted-foreground", order: 99 }
}

export function KnowledgeTree() {
  const { t } = useTranslation()
  const appDialog = useAppDialog()
  const project = useWikiStore((s) => s.project)
  const selectedFile = useWikiStore((s) => s.selectedFile)
  const setSelectedFile = useWikiStore((s) => s.setSelectedFile)
  const openPathInPreview = useWikiStore((s) => s.openPathInPreview)
  const dataVersion = useWikiStore((s) => s.dataVersion)
  const [pages, setPages] = useState<WikiPageInfo[]>([])
  const [selectedSource, setSelectedSource] = useState<string | null>(null)
  const [expandedTypes, setExpandedTypes] = useState(() => new Set(["overview", "entity", "concept", "source"]))
  const [rawSourcesExpanded, setRawSourcesExpanded] = useState(false)
  const rawSources = useRawSources(project)
  // Two-stage delete: first click arms the row, second click executes.
  // Only one row armed at a time (clicking another row replaces).
  const [armedPath, setArmedPath] = useState<string | null>(null)
  const [deletingPath, setDeletingPath] = useState<string | null>(null)

  const loadPages = useCallback(async () => {
    if (!project) return
    const pp = normalizePath(project.path)
    try {
      const wikiTree = await listDirectory(`${pp}/wiki`)
      const mdFiles = flattenMdFiles(wikiTree)

      const pageInfos: WikiPageInfo[] = []
      for (const file of mdFiles) {
        // Skip index.md and log.md
        if (file.name === "index.md" || file.name === "log.md") continue
        try {
          const content = await readFile(file.path)
          const info = parsePageInfo(file.path, file.name, content)
          pageInfos.push(info)
        } catch {
          pageInfos.push({
            path: file.path,
            title: file.name.replace(".md", "").replace(/-/g, " "),
            type: "other",
            sources: [],
          })
        }
      }

      setPages(pageInfos)
    } catch {
      setPages([])
    }
  }, [project])

  // Reload when wiki data changes. Do not key this off the visible
  // sidebar file tree: lazy directory expansion mutates that tree and
  // should not force a full wiki metadata re-parse.
  useEffect(() => {
    loadPages()
  }, [loadPages, dataVersion])

  useEffect(() => {
    setSelectedSource(null)
  }, [project?.id])

  const sourceOptions = useMemo(() => listPageSourceIdentities(pages), [pages])
  const visiblePages = useMemo(
    () => selectedSource ? filterPagesBySource(pages, selectedSource) : pages,
    [pages, selectedSource],
  )

  const sortedGroups = useMemo(() => {
    const grouped = new Map<string, WikiPageInfo[]>()
    for (const page of visiblePages) {
      const items = grouped.get(page.type)
      if (items) items.push(page)
      else grouped.set(page.type, [page])
    }
    return [...grouped.entries()].sort(([typeA], [typeB]) => {
      const order = typeConfig(typeA).order - typeConfig(typeB).order
      return order || wikiTypeLabel(typeA).localeCompare(wikiTypeLabel(typeB))
    })
  }, [visiblePages])

  const rows = useMemo(() => {
    const result: KnowledgeRow[] = []
    for (const [type, items] of sortedGroups) {
      const expanded = expandedTypes.has(type)
      result.push({ kind: "group", key: `type:${type}`, type, count: items.length, expanded })
      if (expanded) {
        for (const page of items) result.push({ kind: "page", key: `page:${page.path}`, page })
      }
    }
    if (rawSources.length > 0) {
      result.push({
        kind: "group",
        key: "raw-sources",
        type: null,
        count: rawSources.length,
        expanded: rawSourcesExpanded,
      })
    }
    if (rawSourcesExpanded) {
      for (const file of rawSources) result.push({ kind: "source", key: `source:${file.path}`, file })
    }
    return result
  }, [sortedGroups, expandedTypes, rawSources, rawSourcesExpanded])

  useEffect(() => {
    if (selectedSource && !sourceOptions.includes(selectedSource)) setSelectedSource(null)
  }, [selectedSource, sourceOptions])

  const handleDeleteClick = useCallback(
    async (pagePath: string) => {
      if (!project) return
      // First click: arm. Second click on the same row: execute.
      if (armedPath !== pagePath) {
        setArmedPath(pagePath)
        return
      }
      setArmedPath(null)
      setDeletingPath(pagePath)
      try {
        const pp = normalizePath(project.path)
        await cascadeDeleteWikiPagesWithRefs(pp, [pagePath])
        // Refresh: page list, file tree, any data-version subscribers.
        await loadPages()
        try {
          await refreshProjectFileTree(pp, {
            projectId: project.id,
            bumpDataVersion: true,
          })
        } catch {
          // non-critical
        }
        if (selectedFile === pagePath) setSelectedFile(null)
      } catch (err) {
        console.error("[KnowledgeTree] delete failed:", err)
        await appDialog.alert({ message: `Failed to delete: ${err}` })
      } finally {
        setDeletingPath(null)
      }
    },
    [appDialog, project, armedPath, loadPages, selectedFile, setSelectedFile],
  )

  if (!project) {
    return (
      <div className="flex h-full items-center justify-center p-4 text-sm text-muted-foreground">
        No project open
      </div>
    )
  }

  function toggleGroup(type: string | null) {
    if (type === null) {
      setRawSourcesExpanded((expanded) => !expanded)
      return
    }
    setExpandedTypes((prev) => {
      const next = new Set(prev)
      if (next.has(type)) next.delete(type)
      else next.add(type)
      return next
    })
  }

  function renderRow(row: KnowledgeRow) {
    if (row.kind === "group") {
      const config = row.type === null ? null : typeConfig(row.type)
      const Icon = config?.icon ?? BookOpen
      const Chevron = row.expanded ? ChevronDown : ChevronRight
      const label = config
        ? t(`sidebar.typeLabels.${row.type}`, { defaultValue: config.label })
        : t("sidebar.rawSources")
      return (
        <button
          onClick={() => toggleGroup(row.type)}
          aria-expanded={row.expanded}
          title={label}
          className={cn(
            "flex h-full w-full items-center gap-1.5 rounded-md px-2 text-sm hover:bg-accent/50",
            row.type === null && "border-t",
          )}
        >
          <Chevron className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <Icon className={cn("h-3.5 w-3.5 shrink-0", config?.color ?? "text-amber-600")} />
          <span className={cn("flex-1 truncate text-left font-medium", row.type === null && "text-muted-foreground")}>
            {label}
          </span>
          <span className="text-xs text-muted-foreground">{row.count}</span>
        </button>
      )
    }

    if (row.kind === "source") {
      return (
        <div className="ml-3 h-full">
          <button
            onClick={() => openPathInPreview(row.file.path)}
            className={cn(
              "flex h-full w-full items-center gap-1.5 rounded-md px-2 text-left text-sm",
              selectedFile === row.file.path
                ? "bg-accent text-accent-foreground"
                : "text-muted-foreground hover:bg-accent/50 hover:text-accent-foreground",
            )}
          >
            <span className="truncate">{row.file.name}</span>
          </button>
        </div>
      )
    }

    const { page } = row
    const isSelected = selectedFile === page.path
    const isArmed = armedPath === page.path
    const isDeleting = deletingPath === page.path
    return (
      <div
        className={cn(
          "group ml-3 flex h-full items-center gap-1 rounded-md",
          isSelected ? "bg-accent text-accent-foreground" : "hover:bg-accent/50",
        )}
      >
        <button
          onClick={() => openPathInPreview(page.path)}
          className={cn(
            "flex h-full min-w-0 flex-1 items-center gap-1.5 px-2 text-left text-sm",
            isSelected ? "text-accent-foreground" : "text-muted-foreground group-hover:text-accent-foreground",
          )}
          title={page.path}
        >
          {page.origin === "web-clip" && <Globe className="h-3 w-3 shrink-0 text-blue-400" />}
          <span className="truncate">{page.title}</span>
        </button>
        <DeleteButton
          armed={isArmed}
          deleting={isDeleting}
          className={cn(
            "mr-1 transition-opacity",
            isArmed || isDeleting ? "opacity-100" : "opacity-0 group-hover:opacity-100 focus-visible:opacity-100",
          )}
          onClick={() => void handleDeleteClick(page.path)}
          name={page.title}
        />
      </div>
    )
  }

  return (
    <KnowledgeTreeList
      key={project.id}
      rows={rows}
      renderRow={renderRow}
      header={
        <>
          <div className="px-2 pb-2 text-xs font-semibold uppercase text-muted-foreground">
            {project.name}
          </div>

          {sourceOptions.length > 1 && (
            <div className="px-2 pb-2">
              <label className="sr-only" htmlFor="knowledge-source-filter">
                {t("sidebar.filterBySource")}
              </label>
              <select
                id="knowledge-source-filter"
                value={selectedSource ?? ""}
                onChange={(event) => setSelectedSource(event.target.value || null)}
                className="h-8 w-full rounded-md border border-input bg-background px-2 text-xs text-foreground outline-none focus:ring-2 focus:ring-ring"
              >
                <option value="">{t("sidebar.allSources")}</option>
                {sourceOptions.map((source) => (
                  <option key={source} value={source}>{source}</option>
                ))}
              </select>
            </div>
          )}

          {sortedGroups.length === 0 && (
            <div className="px-2 py-4 text-center text-xs text-muted-foreground">
              {t("sidebar.noWikiPages")}
            </div>
          )}
        </>
      }
    />
  )
}

function useRawSources(project: WikiProject | null) {
  const [sources, setSources] = useState<FileNode[]>([])

  useEffect(() => {
    setSources([])
    if (!project) return
    let cancelled = false
    const pp = normalizePath(project.path)
    listDirectory(`${pp}/raw/sources`, true).then(filterRawSourceTree)
      .then((tree) => {
        if (!cancelled) setSources(flattenFilesNaturally(tree))
      })
      .catch(() => {
        if (!cancelled) setSources([])
      })
    return () => {
      cancelled = true
    }
  }, [project])

  return sources
}

function parsePageInfo(path: string, fileName: string, content: string): WikiPageInfo {
  let type = "other"
  let title = fileName.replace(".md", "").replace(/-/g, " ")
  let origin: string | undefined

  // Parse YAML frontmatter
  const fmMatch = content.match(/^---\n([\s\S]*?)\n---/)
  if (fmMatch) {
    const fm = fmMatch[1]
    const typeMatch = fm.match(/^type:\s*(.+)$/m)
    if (typeMatch) type = typeMatch[1].trim().toLowerCase()

    const titleMatch = fm.match(/^title:\s*["']?(.+?)["']?\s*$/m)
    if (titleMatch) title = titleMatch[1].trim()

    const originMatch = fm.match(/^origin:\s*(.+)$/m)
    if (originMatch) origin = originMatch[1].trim()
  }

  // Fallback: try first heading if no frontmatter title
  if (title === fileName.replace(".md", "").replace(/-/g, " ")) {
    const headingMatch = content.match(/^#\s+(.+)$/m)
    if (headingMatch) title = headingMatch[1].trim()
  }

  // Fallback: infer type from path
  if (type === "other") {
    type = inferWikiTypeFromPath(path, fileName) ?? "other"
  }

  return { path, title, type, origin, sources: parseSources(content) }
}

/**
 * Two-stage delete affordance for a single page row. Default state =
 * subtle ghost trash icon. Armed state = solid red Confirm pill so a
 * second click can't be accidental. Same visual contract as the
 * sources-view DeleteButton — kept inline here rather than shared
 * because the parent owns the armed/deleting/visibility state and
 * extracting would mean lifting four props to a shared module for one
 * extra caller.
 */
function DeleteButton({
  armed,
  deleting,
  onClick,
  name,
  className = "",
}: {
  armed: boolean
  deleting: boolean
  onClick: () => void
  name: string
  className?: string
}) {
  if (deleting) {
    return (
      <Button
        variant="ghost"
        size="icon"
        className={`h-6 w-6 shrink-0 cursor-default ${className}`}
        disabled
        title={`Deleting ${name}…`}
      >
        <Trash2 className="h-3 w-3 animate-pulse text-destructive" />
      </Button>
    )
  }
  if (armed) {
    return (
      <Button
        variant="destructive"
        size="sm"
        className={`h-6 shrink-0 px-1.5 text-[10px] font-semibold animate-pulse ${className}`}
        onClick={(e) => {
          e.stopPropagation()
          onClick()
        }}
        title={`Click again to delete ${name} and clean up references`}
      >
        <Trash2 className="mr-0.5 h-3 w-3" />
        Confirm
      </Button>
    )
  }
  return (
    <Button
      variant="ghost"
      size="icon"
      className={`h-6 w-6 shrink-0 text-muted-foreground hover:text-destructive ${className}`}
      onClick={(e) => {
        e.stopPropagation()
        onClick()
      }}
      title={`Delete ${name} (and clean up references)`}
    >
      <Trash2 className="h-3 w-3" />
    </Button>
  )
}

function flattenMdFiles(nodes: FileNode[]): FileNode[] {
  const files: FileNode[] = []
  for (const node of nodes) {
    if (node.is_dir && node.children) {
      files.push(...flattenMdFiles(node.children))
    } else if (!node.is_dir && node.name.endsWith(".md")) {
      files.push(node)
    }
  }
  return files
}
