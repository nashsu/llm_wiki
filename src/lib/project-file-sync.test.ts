import { beforeEach, describe, expect, it, vi } from "vitest"

const mocks = vi.hoisted(() => {
  const resolvers: Array<(value: { queue: { version: number; tasks: Array<{ id: string; projectId: string; path: string; kind: "modified"; status: "pending"; createdAt: number; updatedAt: number; retryCount: number; needsRerun: boolean }> }; changedTasks: Array<{ id: string; projectId: string; path: string; kind: "modified"; status: "pending"; createdAt: number; updatedAt: number; retryCount: number; needsRerun: boolean }> }) => void> = []
  const listeners: Record<string, (event: { payload: unknown }) => void> = {}
  return {
    listen: vi.fn(async (event: string, cb: (event: { payload: unknown }) => void) => {
      listeners[event] = cb
      return vi.fn(() => {
        delete listeners[event]
      })
    }),
    emit: (event: string, payload: unknown) => listeners[event]?.({ payload }),
    stopProjectFileWatcher: vi.fn(async () => undefined),
    invalidateProjectFileSnapshotPaths: vi.fn(async () => undefined),
    rescanProjectFiles: vi.fn(async (projectId: string): Promise<{
      queue: {
        version: number
        tasks: Array<{
          id: string
          projectId: string
          path: string
          kind: "created" | "modified" | "deleted"
          status: "pending" | "processing" | "done" | "failed" | "superseded"
          createdAt: number
          updatedAt: number
          retryCount: number
          needsRerun: boolean
        }>
      }
      changedTasks: Array<{
        id: string
        projectId: string
        path: string
        kind: "created" | "modified" | "deleted"
        status: "pending" | "processing" | "done" | "failed" | "superseded"
        createdAt: number
        updatedAt: number
        retryCount: number
        needsRerun: boolean
      }>
    }> => {
      void projectId
      return {
        queue: {
          version: 1,
          tasks: [],
        },
        changedTasks: [],
      }
    }),
    startProjectFileWatcher: vi.fn(() => new Promise((resolve) => {
      resolvers.push(resolve)
    })),
    resolveStart: (index: number, projectId: string) => resolvers[index]?.({
      queue: {
        version: 1,
        tasks: [{
          id: "t1",
          projectId,
          path: "raw/sources/a.md",
          kind: "modified",
          status: "pending",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        }],
      },
      changedTasks: [],
    }),
    clearResolvers: () => {
      resolvers.length = 0
    },
    listDirectory: vi.fn(async (_path?: string) => [] as Array<{
      name: string
      path: string
      is_dir: boolean
      children?: Array<{ name: string; path: string; is_dir: boolean }>
    }>),
    readFile: vi.fn(async (_path?: string) => ""),
    getFileSize: vi.fn(async (_path?: string) => 1024),
    preprocessFile: vi.fn(async (path: string) => path),
    fileExists: vi.fn(async (_path?: string) => false),
    writeFile: vi.fn(async () => undefined),
    deleteFile: vi.fn(async () => undefined),
    findRelatedWikiPages: vi.fn(async () => []),
    enqueueBatch: vi.fn(async () => []),
    enqueueInactiveProjectBatch: vi.fn(async () => []),
    discardInactiveProjectTasksForSources: vi.fn(async () => 0),
    setBackgroundMultiProjectIngestEnabled: vi.fn(),
    wakeBackgroundProjectQueue: vi.fn(async () => undefined),
    getRecentProjects: vi.fn(async (): Promise<Array<{
      id: string
      name: string
      path: string
    }>> => []),
    loadSourceWatchConfig: vi.fn(async () => ({
      enabled: true,
      autoIngest: true,
      persistExtractedMarkdown: false,
      parsingConcurrency: 2,
      ingestConcurrency: 1,
      includeExtensions: ["md", "pdf"],
      excludeExtensions: [],
      excludeDirs: [],
      excludeGlobs: [],
      maxFileSizeMb: 100,
    })),
    removeFromIngestCache: vi.fn(async () => undefined),
    moveIngestCacheEntry: vi.fn(async () => undefined),
    removePageEmbedding: vi.fn(async () => undefined),
    wikiPageIdFromPath: vi.fn((projectPath: string, pagePath: string) => {
      const normalizedProject = projectPath.replace(/\\/g, "/").replace(/\/$/, "")
      const normalizedPage = pagePath.replace(/\\/g, "/")
      const relative = normalizedPage.startsWith(`${normalizedProject}/`)
        ? normalizedPage.slice(normalizedProject.length + 1)
        : normalizedPage
      return relative.replace(/^wiki\//i, "").replace(/\.md$/i, "")
    }),
    cascadeDeleteWikiPagesWithRefs: vi.fn(async () => ({
      deletedPaths: [] as string[],
      rewrittenFiles: 0,
    })),
  }
})

vi.mock("@tauri-apps/api/event", () => ({
  listen: mocks.listen,
}))

vi.mock("@/commands/file-sync", () => ({
  invalidateProjectFileSnapshotPaths: mocks.invalidateProjectFileSnapshotPaths,
  rescanProjectFiles: mocks.rescanProjectFiles,
  startProjectFileWatcher: mocks.startProjectFileWatcher,
  stopProjectFileWatcher: mocks.stopProjectFileWatcher,
}))

vi.mock("@/commands/fs", () => ({
  listDirectory: mocks.listDirectory,
  readFile: mocks.readFile,
  getFileSize: mocks.getFileSize,
  preprocessFile: mocks.preprocessFile,
  fileExists: mocks.fileExists,
  writeFile: mocks.writeFile,
  deleteFile: mocks.deleteFile,
  findRelatedWikiPages: mocks.findRelatedWikiPages,
}))

vi.mock("@/lib/ingest-queue", () => ({
  enqueueBatch: mocks.enqueueBatch,
  enqueueInactiveProjectBatch: mocks.enqueueInactiveProjectBatch,
  discardInactiveProjectTasksForSources: mocks.discardInactiveProjectTasksForSources,
  setBackgroundMultiProjectIngestEnabled: mocks.setBackgroundMultiProjectIngestEnabled,
  wakeBackgroundProjectQueue: mocks.wakeBackgroundProjectQueue,
}))

vi.mock("@/lib/project-store", () => ({
  getRecentProjects: mocks.getRecentProjects,
  loadSourceWatchConfig: mocks.loadSourceWatchConfig,
}))

vi.mock("@/lib/ingest-cache", () => ({
  removeFromIngestCache: mocks.removeFromIngestCache,
  moveIngestCacheEntry: mocks.moveIngestCacheEntry,
}))

vi.mock("@/lib/embedding", () => ({
  removePageEmbedding: mocks.removePageEmbedding,
  wikiPageIdFromPath: mocks.wikiPageIdFromPath,
}))

vi.mock("@/lib/wiki-page-delete", () => ({
  cascadeDeleteWikiPagesWithRefs: mocks.cascadeDeleteWikiPagesWithRefs,
}))

describe("project file sync", () => {
  beforeEach(async () => {
    vi.useRealTimers()
    vi.clearAllMocks()
    mocks.clearResolvers()
    mocks.rescanProjectFiles.mockImplementation(async (projectId: string) => {
      void projectId
      return {
        queue: {
          version: 1,
          tasks: [],
        },
        changedTasks: [],
      }
    })
    mocks.listDirectory.mockImplementation(async (_path?: string) => [])
    mocks.readFile.mockImplementation(async (_path?: string) => "")
    mocks.getFileSize.mockImplementation(async (_path?: string) => 1024)
    mocks.preprocessFile.mockImplementation(async (path: string) => path)
    mocks.fileExists.mockImplementation(async (_path?: string) => false)
    mocks.writeFile.mockImplementation(async () => undefined)
    mocks.deleteFile.mockImplementation(async () => undefined)
    mocks.findRelatedWikiPages.mockImplementation(async () => [])
    mocks.enqueueBatch.mockImplementation(async () => [])
    mocks.removeFromIngestCache.mockImplementation(async () => undefined)
    mocks.moveIngestCacheEntry.mockImplementation(async () => undefined)
    mocks.removePageEmbedding.mockImplementation(async () => undefined)
    mocks.cascadeDeleteWikiPagesWithRefs.mockImplementation(async () => ({
      deletedPaths: [] as string[],
      rewrittenFiles: 0,
    }))
    const { useWikiStore } = await import("@/stores/wiki-store")
    const { useFileSyncStore } = await import("@/stores/file-sync-store")
    await import("@/lib/project-file-sync").then((m) => {
      m.stopAllProjectFileSync()
      return m.stopProjectFileSync()
    })
    mocks.getRecentProjects.mockResolvedValue([])
    mocks.loadSourceWatchConfig.mockResolvedValue({
      enabled: true,
      autoIngest: true,
      persistExtractedMarkdown: false,
      parsingConcurrency: 2,
      ingestConcurrency: 1,
      includeExtensions: ["md", "pdf"],
      excludeExtensions: [],
      excludeDirs: [],
      excludeGlobs: [],
      maxFileSizeMb: 100,
    })
    mocks.enqueueInactiveProjectBatch.mockResolvedValue([])
    mocks.invalidateProjectFileSnapshotPaths.mockResolvedValue(undefined)
    mocks.discardInactiveProjectTasksForSources.mockResolvedValue(0)
    useWikiStore.getState().setProject(null)
    useWikiStore.getState().setLlmConfig({
      provider: "openai",
      apiKey: "k",
      model: "m",
      ollamaUrl: "",
      customEndpoint: "",
      maxContextSize: 128000,
    })
    useFileSyncStore.getState().clear()
  })

  it("does not apply a stale start result after the active project changes", async () => {
    const { startProjectFileSync, stopProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")
    const { useFileSyncStore } = await import("@/stores/file-sync-store")

    const projectA = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(projectA)
    const start = startProjectFileSync(projectA)

    await vi.waitFor(() => {
      expect(mocks.startProjectFileWatcher).toHaveBeenCalledTimes(1)
    })
    const projectB = { id: "B", name: "B", path: "/tmp/b" }
    useWikiStore.getState().setProject(projectB)
    await stopProjectFileSync()
    mocks.resolveStart(0, "A")
    await start

    expect(useFileSyncStore.getState().tasks).toEqual([])
  })

  it("enqueues created and modified raw source files for ingest", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    void startProjectFileSync(project)

    await vi.waitFor(() => {
      expect(mocks.listen).toHaveBeenCalledTimes(2)
    })

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        {
          id: "t1",
          projectId: "A",
          path: "raw/sources/report.pdf",
          kind: "created",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
        {
          id: "t2",
          projectId: "A",
          path: "raw/sources/image.png",
          kind: "created",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
        {
          id: "t3",
          projectId: "A",
          path: "wiki/index.md",
          kind: "modified",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    })

    await vi.advanceTimersByTimeAsync(250)

    expect(mocks.enqueueBatch).toHaveBeenCalledWith("A", [
      { sourcePath: "raw/sources/report.pdf", folderContext: "" },
      { sourcePath: "raw/sources/image.png", folderContext: "" },
    ])
  })

  it("migrates an unchanged source move without deleting or re-ingesting it", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")
    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.listDirectory.mockResolvedValue([
      { name: "topic.md", path: "/tmp/a/wiki/topic.md", is_dir: false },
    ])
    mocks.readFile.mockResolvedValue("---\nsources: [old/report.md]\n---\n# Topic")
    void startProjectFileSync(project)
    await vi.waitFor(() => expect(mocks.listen).toHaveBeenCalledTimes(2))

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        { id: "d", projectId: "A", path: "raw/sources/old/report.md", kind: "deleted", status: "done", hashBefore: "same", size: 100, createdAt: 1, updatedAt: 1, retryCount: 0, needsRerun: false },
        { id: "c", projectId: "A", path: "raw/sources/new/report.md", kind: "created", status: "done", hashAfter: "same", size: 100, createdAt: 1, updatedAt: 1, retryCount: 0, needsRerun: false },
      ],
    })
    await vi.advanceTimersByTimeAsync(300)

    expect(mocks.writeFile).toHaveBeenCalledWith(
      "/tmp/a/wiki/topic.md",
      expect.stringContaining('sources: ["new/report.md"]'),
    )
    expect(mocks.moveIngestCacheEntry).toHaveBeenCalledWith(
      "/tmp/a",
      "old/report.md",
      "new/report.md",
      expect.any(Map),
    )
    expect(mocks.enqueueBatch).not.toHaveBeenCalled()
    expect(mocks.deleteFile).not.toHaveBeenCalled()
  })

  it("does not infer a move when either hash side is ambiguous", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")
    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    void startProjectFileSync(project)
    await vi.waitFor(() => expect(mocks.listen).toHaveBeenCalledTimes(2))

    const base = { projectId: "A", status: "done", size: 100, createdAt: 1, updatedAt: 1, retryCount: 0, needsRerun: false } as const
    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        { ...base, id: "d1", path: "raw/sources/a.md", kind: "deleted", hashBefore: "same" },
        { ...base, id: "d2", path: "raw/sources/b.md", kind: "deleted", hashBefore: "same" },
        { ...base, id: "c", path: "raw/sources/c.md", kind: "created", hashAfter: "same" },
      ],
    })
    await vi.advanceTimersByTimeAsync(300)

    expect(mocks.moveIngestCacheEntry).not.toHaveBeenCalled()
    expect(mocks.enqueueBatch).toHaveBeenCalledWith("A", [
      { sourcePath: "raw/sources/c.md", folderContext: "" },
    ])
  })

  it("does not infer moves for tiny identical files", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")
    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    void startProjectFileSync(project)
    await vi.waitFor(() => expect(mocks.listen).toHaveBeenCalledTimes(2))
    const base = { projectId: "A", status: "done", size: 0, createdAt: 1, updatedAt: 1, retryCount: 0, needsRerun: false } as const
    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        { ...base, id: "d", path: "raw/sources/empty-a.md", kind: "deleted", hashBefore: "empty" },
        { ...base, id: "c", path: "raw/sources/empty-b.md", kind: "created", hashAfter: "empty" },
      ],
    })
    await vi.advanceTimersByTimeAsync(300)
    expect(mocks.moveIngestCacheEntry).not.toHaveBeenCalled()
  })

  it("consumes a proven move even when one wiki reference cannot be rewritten", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")
    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.listDirectory.mockResolvedValue([
      { name: "locked.md", path: "/tmp/a/wiki/locked.md", is_dir: false },
    ])
    mocks.readFile.mockResolvedValue("---\nsources: [old.md]\n---\n# Locked")
    mocks.writeFile.mockRejectedValueOnce(new Error("permission denied"))
    void startProjectFileSync(project)
    await vi.waitFor(() => expect(mocks.listen).toHaveBeenCalledTimes(2))
    const base = { projectId: "A", status: "done", size: 100, createdAt: 1, updatedAt: 1, retryCount: 0, needsRerun: false } as const
    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        { ...base, id: "d", path: "raw/sources/old.md", kind: "deleted", hashBefore: "same" },
        { ...base, id: "c", path: "raw/sources/new.md", kind: "created", hashAfter: "same" },
      ],
    })
    await vi.advanceTimersByTimeAsync(300)

    expect(mocks.moveIngestCacheEntry).not.toHaveBeenCalled()
    expect(mocks.enqueueBatch).not.toHaveBeenCalled()
    expect(mocks.deleteFile).not.toHaveBeenCalled()
  })

  it("does not ingest preprocessed cache files from raw/sources/.cache", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    void startProjectFileSync(project)

    await vi.waitFor(() => {
      expect(mocks.listen).toHaveBeenCalledTimes(2)
    })

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        {
          id: "t1",
          projectId: "A",
          path: "raw/sources/.cache/report.pdf.txt",
          kind: "created",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    })

    await vi.advanceTimersByTimeAsync(250)

    expect(mocks.enqueueBatch).not.toHaveBeenCalled()
  })

  it("manual rescan uses the same source ingest flow when the watcher is stopped", async () => {
    const { rescanProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.rescanProjectFiles.mockImplementation(async (projectId: string) => {
      return {
        queue: { version: 1, tasks: [] },
        changedTasks: [
          {
            id: "t1",
            projectId,
            path: "raw/sources/manual.pdf",
            kind: "created",
            status: "done",
            createdAt: 1,
            updatedAt: 1,
            retryCount: 0,
            needsRerun: false,
          },
        ],
      }
    })

    await rescanProjectFileSync(project)

    expect(mocks.rescanProjectFiles).toHaveBeenCalledWith(
      "A",
      "/tmp/a",
      expect.objectContaining({ enabled: true, autoIngest: true }),
    )
    expect(mocks.enqueueBatch).toHaveBeenCalledWith("A", [
      { sourcePath: "raw/sources/manual.pdf", folderContext: "" },
    ])
  })

  it("enqueues existing XML when source watch restarts with xml newly allowed", async () => {
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.startProjectFileWatcher.mockImplementationOnce(async () => ({
      queue: {
        version: 1,
        tasks: [],
      },
      changedTasks: [
        {
          id: "t1",
          projectId: "A",
          path: "raw/sources/existing.xml",
          kind: "created",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    }) as never)

    await startProjectFileSync(project, {
      enabled: true,
      autoIngest: true,
      persistExtractedMarkdown: false,
      parsingConcurrency: 2,
      ingestConcurrency: 1,
      includeExtensions: ["md", "xml"],
      excludeExtensions: [],
      excludeDirs: [],
      excludeGlobs: [],
      maxFileSizeMb: 100,
    })

    expect(mocks.startProjectFileWatcher).toHaveBeenCalledWith(
      "A",
      "/tmp/a",
      expect.objectContaining({
        includeExtensions: expect.arrayContaining(["xml"]),
      }),
    )
    expect(mocks.enqueueBatch).toHaveBeenCalledWith("A", [
      { sourcePath: "raw/sources/existing.xml", folderContext: "" },
    ])
  })

  it("does not suppress a retried file-change task that reuses the same id", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    void startProjectFileSync(project)

    await vi.waitFor(() => {
      expect(mocks.listen).toHaveBeenCalledTimes(2)
    })

    const baseTask = {
      id: "retryable-task",
      projectId: "A",
      path: "raw/sources/retry.pdf",
      kind: "modified" as const,
      status: "done" as const,
      createdAt: 1,
      retryCount: 0,
      needsRerun: false,
    }

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [{ ...baseTask, updatedAt: 1 }],
    })
    await vi.advanceTimersByTimeAsync(300)
    expect(mocks.enqueueBatch).toHaveBeenCalledTimes(1)

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [{ ...baseTask, updatedAt: 2 }],
    })
    await vi.advanceTimersByTimeAsync(300)

    expect(mocks.enqueueBatch).toHaveBeenCalledTimes(2)
  })

  it("manual rescan uses returned changed tasks while the watcher is running", async () => {
    const { startProjectFileSync, rescanProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    void startProjectFileSync(project)
    await vi.waitFor(() => {
      expect(mocks.listen).toHaveBeenCalledTimes(2)
    })

    mocks.rescanProjectFiles.mockImplementation(async (projectId: string) => ({
      queue: { version: 1, tasks: [] },
      changedTasks: [
        {
          id: "t1",
          projectId,
          path: "raw/sources/watcher-running.pdf",
          kind: "created",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    }))

    await rescanProjectFileSync(project)

    expect(mocks.enqueueBatch).toHaveBeenCalledWith("A", [
      { sourcePath: "raw/sources/watcher-running.pdf", folderContext: "" },
    ])
  })

  it("manual rescan ignores changed tasks after project switch", async () => {
    const { rescanProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const projectA = { id: "A", name: "A", path: "/tmp/a" }
    const projectB = { id: "B", name: "B", path: "/tmp/b" }
    useWikiStore.getState().setProject(projectA)
    mocks.rescanProjectFiles.mockImplementation(async (projectId: string) => {
      useWikiStore.getState().setProject(projectB)
      return {
        queue: { version: 1, tasks: [] },
        changedTasks: [
          {
            id: "t1",
            projectId,
            path: "raw/sources/stale.pdf",
            kind: "created",
            status: "done",
            createdAt: 1,
            updatedAt: 1,
            retryCount: 0,
            needsRerun: false,
          },
        ],
      }
    })

    await rescanProjectFileSync(projectA)

    expect(mocks.enqueueBatch).not.toHaveBeenCalled()
  })

  it("manual rescan refreshes the file tree when no files changed", async () => {
    const { rescanProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)

    await rescanProjectFileSync(project)

    expect(mocks.listDirectory).toHaveBeenNthCalledWith(1, "/tmp/a", { maxDepth: 2 })
    expect(mocks.listDirectory).toHaveBeenNthCalledWith(2, "/tmp/a", undefined)
  })

  it("manual rescan respects auto ingest disabled", async () => {
    const { rescanProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.rescanProjectFiles.mockImplementation(async (projectId: string) => ({
      queue: { version: 1, tasks: [] },
      changedTasks: [
        {
          id: "t1",
          projectId,
          path: "raw/sources/manual.pdf",
          kind: "created",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    }))

    await rescanProjectFileSync(project, { autoIngest: false } as never)

    expect(mocks.enqueueBatch).not.toHaveBeenCalled()
  })

  it("removes an externally deleted raw source from every wiki page sources field", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.listDirectory.mockImplementation(async (path?: string) => {
      if (path === "/tmp/a/wiki") {
        return [
          {
            name: "concepts",
            path: "/tmp/a/wiki/concepts",
            is_dir: true,
            children: [
              {
                name: "mind.md",
                path: "/tmp/a/wiki/concepts/mind.md",
                is_dir: false,
              },
            ],
          },
        ]
      }
      return []
    })
    mocks.readFile.mockImplementation(async (path?: string) => {
      if (path === "/tmp/a/wiki/concepts/mind.md") {
        return [
          "---",
          'sources: ["life_is_a_mind_game.md", "other.md"]',
          "---",
          "# Mind",
        ].join("\n")
      }
      if (path === "/tmp/a/wiki/log.md") return "# Wiki Log\n"
      return ""
    })

    void startProjectFileSync(project)
    await vi.waitFor(() => {
      expect(mocks.listen).toHaveBeenCalledTimes(2)
    })

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        {
          id: "t1",
          projectId: "A",
          path: "raw/sources/life_is_a_mind_game.md",
          kind: "deleted",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    })

    await vi.advanceTimersByTimeAsync(250)
    await vi.waitFor(() => {
      expect(mocks.writeFile).toHaveBeenCalledWith(
        "/tmp/a/wiki/concepts/mind.md",
        expect.stringContaining('sources: ["other.md"]'),
      )
    })
  })

  it("cascades delete for wiki pages whose only source was externally deleted", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.listDirectory.mockImplementation(async (path?: string) => {
      if (path === "/tmp/a/wiki") {
        return [
          {
            name: "sources",
            path: "/tmp/a/wiki/sources",
            is_dir: true,
            children: [
              {
                name: "life.md",
                path: "/tmp/a/wiki/sources/life.md",
                is_dir: false,
              },
            ],
          },
        ]
      }
      return []
    })
    mocks.readFile.mockImplementation(async (path?: string) => {
      if (path === "/tmp/a/wiki/sources/life.md") {
        return "---\nsources: [life_is_a_mind_game.md]\n---\n# Life\n"
      }
      if (path === "/tmp/a/wiki/log.md") return "# Wiki Log\n"
      return ""
    })
    mocks.cascadeDeleteWikiPagesWithRefs.mockResolvedValueOnce({
      deletedPaths: ["/tmp/a/wiki/sources/life.md"],
      rewrittenFiles: 1,
    })

    void startProjectFileSync(project)
    await vi.waitFor(() => {
      expect(mocks.listen).toHaveBeenCalledTimes(2)
    })

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        {
          id: "t1",
          projectId: "A",
          path: "raw/sources/life_is_a_mind_game.md",
          kind: "deleted",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    })

    await vi.advanceTimersByTimeAsync(250)

    await vi.waitFor(() => {
      expect(mocks.cascadeDeleteWikiPagesWithRefs).toHaveBeenCalledWith(
        "/tmp/a",
        ["/tmp/a/wiki/sources/life.md"],
      )
    })
  })

  it("processes external batch source deletion with one wiki scan and one cascade", async () => {
    vi.useFakeTimers()
    const { startProjectFileSync } = await import("@/lib/project-file-sync")
    const { useWikiStore } = await import("@/stores/wiki-store")

    const project = { id: "A", name: "A", path: "/tmp/a" }
    useWikiStore.getState().setProject(project)
    mocks.listDirectory.mockImplementation(async (path?: string) => {
      if (path === "/tmp/a/wiki") {
        return [
          {
            name: "sources",
            path: "/tmp/a/wiki/sources",
            is_dir: true,
            children: [
              { name: "one.md", path: "/tmp/a/wiki/sources/one.md", is_dir: false },
              { name: "two.md", path: "/tmp/a/wiki/sources/two.md", is_dir: false },
            ],
          },
        ]
      }
      return []
    })
    mocks.readFile.mockImplementation(async (path?: string) => {
      if (path === "/tmp/a/wiki/sources/one.md") return "---\nsources: [one.pdf]\n---\n# One\n"
      if (path === "/tmp/a/wiki/sources/two.md") return "---\nsources: [two.pdf]\n---\n# Two\n"
      if (path === "/tmp/a/wiki/log.md") return "# Wiki Log\n"
      return ""
    })
    mocks.cascadeDeleteWikiPagesWithRefs.mockResolvedValueOnce({
      deletedPaths: ["/tmp/a/wiki/sources/one.md", "/tmp/a/wiki/sources/two.md"],
      rewrittenFiles: 2,
    })

    void startProjectFileSync(project)
    await vi.waitFor(() => {
      expect(mocks.listen).toHaveBeenCalledTimes(2)
    })

    mocks.emit("file-sync://changed", {
      projectId: "A",
      tasks: [
        {
          id: "t1",
          projectId: "A",
          path: "raw/sources/one.pdf",
          kind: "deleted",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
        {
          id: "t2",
          projectId: "A",
          path: "raw/sources/two.pdf",
          kind: "deleted",
          status: "done",
          createdAt: 1,
          updatedAt: 1,
          retryCount: 0,
          needsRerun: false,
        },
      ],
    })

    await vi.advanceTimersByTimeAsync(250)

    await vi.waitFor(() => {
      expect(mocks.cascadeDeleteWikiPagesWithRefs).toHaveBeenCalledTimes(1)
    })
    expect(mocks.listDirectory.mock.calls.filter(([path]) => path === "/tmp/a/wiki")).toHaveLength(1)
  })

  it("monitors enabled inactive projects and queues their source changes separately", async () => {
    const { startAllProjectFileSync, stopAllProjectFileSync } = await import("@/lib/project-file-sync")
    const active = { id: "A", name: "A", path: "/tmp/a" }
    const inactive = { id: "B", name: "B", path: "/tmp/b" }
    mocks.getRecentProjects.mockResolvedValue([active, inactive])
    mocks.rescanProjectFiles.mockImplementation(async (projectId: string) => ({
      queue: { version: 1, tasks: [] },
      changedTasks: projectId === "B" ? [{
        id: "background-created",
        projectId: "B",
        path: "raw/sources/chapter 2.pdf",
        kind: "created" as const,
        status: "done" as const,
        createdAt: 1,
        updatedAt: 1,
        retryCount: 0,
        needsRerun: false,
      }] : [],
    }))

    startAllProjectFileSync(active)

    await vi.waitFor(() => {
      expect(mocks.enqueueInactiveProjectBatch).toHaveBeenCalledWith(
        "B",
        "/tmp/b",
        [{ sourcePath: "raw/sources/chapter 2.pdf", folderContext: "" }],
      )
    })
    expect(mocks.rescanProjectFiles).not.toHaveBeenCalledWith(
      "A",
      expect.anything(),
      expect.anything(),
      expect.anything(),
    )
    expect(mocks.rescanProjectFiles).toHaveBeenCalledWith(
      "B",
      "/tmp/b",
      expect.objectContaining({ enabled: true }),
      true,
    )
    stopAllProjectFileSync()
  })

  it("skips inactive projects whose source monitoring is disabled", async () => {
    const { startAllProjectFileSync, stopAllProjectFileSync } = await import("@/lib/project-file-sync")
    const active = { id: "A", name: "A", path: "/tmp/a" }
    const inactive = { id: "B", name: "B", path: "/tmp/b" }
    mocks.getRecentProjects.mockResolvedValue([inactive])
    mocks.loadSourceWatchConfig.mockResolvedValue({
      enabled: false,
      autoIngest: true,
      persistExtractedMarkdown: false,
      parsingConcurrency: 2,
      ingestConcurrency: 1,
      includeExtensions: ["pdf"],
      excludeExtensions: [],
      excludeDirs: [],
      excludeGlobs: [],
      maxFileSizeMb: 100,
    })

    startAllProjectFileSync(active)
    await vi.waitFor(() => expect(mocks.loadSourceWatchConfig).toHaveBeenCalledWith("B"))

    expect(mocks.rescanProjectFiles).not.toHaveBeenCalled()
    expect(mocks.enqueueInactiveProjectBatch).not.toHaveBeenCalled()
    stopAllProjectFileSync()
  })

  it("removes stale inactive ingest tasks when a source is deleted", async () => {
    const { startAllProjectFileSync, stopAllProjectFileSync } = await import("@/lib/project-file-sync")
    const active = { id: "A", name: "A", path: "/tmp/a" }
    const inactive = { id: "B", name: "B", path: "/tmp/b" }
    mocks.getRecentProjects.mockResolvedValue([inactive])
    mocks.rescanProjectFiles.mockResolvedValue({
      queue: { version: 1, tasks: [] },
      changedTasks: [{
        id: "background-deleted",
        projectId: "B",
        path: "raw/sources/old.pdf",
        kind: "deleted",
        status: "done",
        createdAt: 1,
        updatedAt: 1,
        retryCount: 0,
        needsRerun: false,
      }],
    })

    startAllProjectFileSync(active)
    await vi.waitFor(() => {
      expect(mocks.discardInactiveProjectTasksForSources).toHaveBeenCalledWith(
        "B",
        "/tmp/b",
        ["raw/sources/old.pdf"],
      )
    })
    expect(mocks.enqueueInactiveProjectBatch).not.toHaveBeenCalled()
    stopAllProjectFileSync()
  })

  it("invalidates the background snapshot when inactive enqueue persistence fails", async () => {
    const { startAllProjectFileSync, stopAllProjectFileSync } = await import("@/lib/project-file-sync")
    const active = { id: "A", name: "A", path: "/tmp/a" }
    const inactive = { id: "B", name: "B", path: "/tmp/b" }
    mocks.getRecentProjects.mockResolvedValue([inactive])
    mocks.rescanProjectFiles.mockResolvedValue({
      queue: { version: 1, tasks: [] },
      changedTasks: [{
        id: "background-created",
        projectId: "B",
        path: "raw/sources/retry.pdf",
        kind: "created",
        status: "done",
        createdAt: 1,
        updatedAt: 1,
        retryCount: 0,
        needsRerun: false,
      }],
    })
    mocks.enqueueInactiveProjectBatch.mockRejectedValueOnce(new Error("disk full"))

    startAllProjectFileSync(active)
    await vi.waitFor(() => {
      expect(mocks.invalidateProjectFileSnapshotPaths).toHaveBeenCalledWith(
        "/tmp/b",
        ["raw/sources/retry.pdf"],
      )
    })
    stopAllProjectFileSync()
  })

  it("deduplicates recent projects that point to the same path", async () => {
    const { startAllProjectFileSync, stopAllProjectFileSync } = await import("@/lib/project-file-sync")
    const active = { id: "A", name: "A", path: "/tmp/a" }
    mocks.getRecentProjects.mockResolvedValue([
      { id: "B", name: "B", path: "/tmp/shared" },
      { id: "C", name: "C", path: "/tmp/shared" },
    ])

    startAllProjectFileSync(active)
    await vi.waitFor(() => expect(mocks.rescanProjectFiles).toHaveBeenCalledTimes(1))
    expect(mocks.rescanProjectFiles).toHaveBeenCalledWith(
      "B",
      "/tmp/shared",
      expect.anything(),
      true,
    )
    stopAllProjectFileSync()
  })

  it("immediately rescans for the latest active project after a switch", async () => {
    const { startAllProjectFileSync, stopAllProjectFileSync } = await import("@/lib/project-file-sync")
    const projectA = { id: "A", name: "A", path: "/tmp/a" }
    const projectB = { id: "B", name: "B", path: "/tmp/b" }
    let releaseFirstScan: (() => void) | undefined
    const firstScan = new Promise<void>((resolve) => {
      releaseFirstScan = resolve
    })
    mocks.getRecentProjects.mockResolvedValue([projectA, projectB])
    mocks.rescanProjectFiles.mockImplementationOnce(async () => {
      await firstScan
      return { queue: { version: 1, tasks: [] }, changedTasks: [] }
    })

    startAllProjectFileSync(projectA)
    await vi.waitFor(() => expect(mocks.rescanProjectFiles).toHaveBeenCalledTimes(1))
    startAllProjectFileSync(projectB)
    releaseFirstScan?.()

    await vi.waitFor(() => expect(mocks.rescanProjectFiles).toHaveBeenCalledTimes(2))
    expect(mocks.rescanProjectFiles).toHaveBeenLastCalledWith(
      "A",
      "/tmp/a",
      expect.anything(),
      true,
    )
    stopAllProjectFileSync()
  })

  it("does not stop the active project watcher when saving settings with multi-project sync enabled", async () => {
    const g = globalThis as unknown as { window?: Record<string, unknown> }
    const hadWindow = "window" in g && g.window !== undefined
    const prevWindow = g.window
    g.window = { ...(prevWindow ?? {}), __TAURI_INTERNALS__: {} }
    try {
      const {
        startProjectFileSync,
        startAllProjectFileSync,
        stopAllProjectFileSync,
      } = await import("@/lib/project-file-sync")
      const { normalizeSourceWatchConfig } = await import("@/lib/source-watch-config")
      const { useWikiStore } = await import("@/stores/wiki-store")
      const projectA = { id: "A", name: "A", path: "/tmp/a" }
      const projectB = { id: "B", name: "B", path: "/tmp/b" }
      const enabledCfg = normalizeSourceWatchConfig({ enabled: true, autoIngest: true })
      useWikiStore.getState().setProject(projectA)
      mocks.getRecentProjects.mockResolvedValue([projectA, projectB])
      mocks.startProjectFileWatcher.mockResolvedValue({
        queue: { version: 1, tasks: [] },
        changedTasks: [],
      })

      await startProjectFileSync(projectA, enabledCfg)
      startAllProjectFileSync(projectA)
      await vi.waitFor(() =>
        expect(mocks.startProjectFileWatcher).toHaveBeenCalledWith(
          "B",
          "/tmp/b",
          expect.anything(),
          true,
        ),
      )

      mocks.stopProjectFileWatcher.mockClear()

      // Simulate saving Settings on active project A while multi-project sync is on
      await startProjectFileSync(projectA, enabledCfg)
      startAllProjectFileSync(projectA)

      expect(mocks.stopProjectFileWatcher).not.toHaveBeenCalledWith("A")
      stopAllProjectFileSync()
    } finally {
      if (hadWindow) {
        g.window = prevWindow
      } else {
        delete g.window
      }
    }
  })

  it("rolls back handled task keys when background enqueue fails so retries are not swallowed", async () => {
    const { startAllProjectFileSync, stopAllProjectFileSync } = await import("@/lib/project-file-sync")
    const active = { id: "A", name: "A", path: "/tmp/a" }
    const inactive = { id: "B", name: "B", path: "/tmp/b" }
    const sameTask = {
      id: "bg-retry-1",
      projectId: "B",
      path: "raw/sources/flaky.pdf",
      kind: "created" as const,
      status: "done" as const,
      createdAt: 1,
      updatedAt: 1,
      retryCount: 0,
      needsRerun: false,
    }
    mocks.getRecentProjects.mockResolvedValue([inactive])
    mocks.rescanProjectFiles.mockResolvedValue({
      queue: { version: 1, tasks: [] },
      changedTasks: [sameTask],
    })
    mocks.enqueueInactiveProjectBatch
      .mockRejectedValueOnce(new Error("transient io error"))
      .mockResolvedValueOnce([])

    startAllProjectFileSync(active)
    await vi.waitFor(() => {
      expect(mocks.invalidateProjectFileSnapshotPaths).toHaveBeenCalledWith(
        "/tmp/b",
        ["raw/sources/flaky.pdf"],
      )
    })

    // Restarting background sync / next scan with the exact same id:version must retry
    startAllProjectFileSync(active)
    await vi.waitFor(() => {
      expect(mocks.enqueueInactiveProjectBatch).toHaveBeenCalledTimes(2)
    })
    stopAllProjectFileSync()
  })
})
