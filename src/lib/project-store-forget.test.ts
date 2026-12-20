import { beforeEach, describe, expect, it, vi } from "vitest"
import type { ProjectLlmOverride } from "@/stores/wiki-store"
import type { WikiProject } from "@/types/wiki"
import { fileExists } from "@/commands/fs"

const storage = vi.hoisted(() => new Map<string, unknown>())
// When set, the next write to `projectLlmOverrides` waits for it, so a
// test can hold a save mid-write.
const overrideWriteGate = vi.hoisted(() => ({ wait: null as Promise<void> | null }))

// Reads / writes of these keys throw, to simulate store failures.
const failingReads = vi.hoisted(() => new Set<string>())
const failingWrites = vi.hoisted(() => new Set<string>())

vi.mock("@tauri-apps/plugin-store", () => ({
  load: vi.fn(async () => ({
    get: async <T>(key: string) => {
      if (failingReads.has(key)) throw new Error(`cannot read ${key}`)
      return storage.get(key) as T | undefined
    },
    set: async (key: string, value: unknown) => {
      if (failingWrites.has(key)) throw new Error(`cannot write ${key}`)
      if (key === "projectLlmOverrides" && overrideWriteGate.wait) {
        const wait = overrideWriteGate.wait
        overrideWriteGate.wait = null
        await wait
      }
      storage.set(key, value)
    },
    delete: async (key: string) => {
      storage.delete(key)
    },
    save: async () => undefined,
  })),
}))

vi.mock("@/commands/fs", () => ({
  fileExists: vi.fn(),
  readFile: vi.fn(),
  writeFile: vi.fn(),
}))

const A: WikiProject = { id: "a", name: "A", path: "/p/a" }
const B: WikiProject = { id: "b", name: "B", path: "/p/b" }

function seed() {
  storage.set("recentProjects", [A, B])
  storage.set("lastProject", A)
  storage.set("projectRegistry", {
    a: { id: "a", path: "/p/a", name: "A", lastOpened: 1 },
    b: { id: "b", path: "/p/b", name: "B", lastOpened: 2 },
  })
  storage.set("projectLlmOverrides", { a: { enabled: true }, b: { enabled: true } })
  storage.set("projectOutputLanguages", { a: "Chinese", b: "English" })
  storage.set("projectFileSyncEnabled", { a: true, b: true, default: false })
  storage.set("sourceWatchConfig", { a: { enabled: true }, b: { enabled: true }, default: { enabled: false } })
  storage.set("scheduledImportConfig:/p/a", { enabled: false })
  storage.set("scheduledImportConfig:/p/b", { enabled: false })
}

function keysOf(key: string): string[] {
  return Object.keys(storage.get(key) as Record<string, unknown>).sort()
}

beforeEach(() => {
  storage.clear()
  failingReads.clear()
  failingWrites.clear()
  vi.mocked(fileExists).mockReset().mockResolvedValue(false)
})

describe("findMissingProjectPaths", () => {
  it("reports only projects whose folder is gone", async () => {
    const { findMissingProjectPaths } = await import("./project-store")
    vi.mocked(fileExists).mockImplementation(async (path) => path === "/p/a")

    expect(await findMissingProjectPaths([A, B])).toEqual(new Set(["/p/b"]))
  })

  it("treats a failed check as present", async () => {
    const { findMissingProjectPaths } = await import("./project-store")
    vi.mocked(fileExists).mockRejectedValue(new Error("drive offline"))

    expect(await findMissingProjectPaths([A])).toEqual(new Set())
  })

  it("does not write to the store", async () => {
    const { findMissingProjectPaths } = await import("./project-store")
    seed()
    const before = new Map(storage)
    vi.mocked(fileExists).mockImplementation(async (path) => path !== "/p/a")

    await findMissingProjectPaths([A, B])

    expect(storage).toEqual(before)
  })
})

describe("forgetProject", () => {
  it("removes the project's records and settings and nothing else", async () => {
    const { forgetProject } = await import("./project-store")
    seed()

    await forgetProject(A)

    expect(storage.get("recentProjects")).toEqual([B])
    expect(storage.has("lastProject")).toBe(false)
    expect(keysOf("projectRegistry")).toEqual(["b"])
    expect(keysOf("projectLlmOverrides")).toEqual(["b"])
    expect(keysOf("projectOutputLanguages")).toEqual(["b"])
    expect(keysOf("projectFileSyncEnabled")).toEqual(["b", "default"])
    expect(keysOf("sourceWatchConfig")).toEqual(["b", "default"])
    expect(storage.has("scheduledImportConfig:/p/a")).toBe(false)
    expect(storage.has("scheduledImportConfig:/p/b")).toBe(true)
  })

  it("keeps a moved project's settings when forgetting its old path", async () => {
    const { forgetProject } = await import("./project-store")
    seed()
    // The project was reopened at /new/a, so the registry points there.
    storage.set("projectRegistry", { a: { id: "a", path: "/new/a", name: "A", lastOpened: 3 } })

    await forgetProject(A)

    expect(storage.get("recentProjects")).toEqual([B])
    expect(storage.has("scheduledImportConfig:/p/a")).toBe(false)
    expect(keysOf("projectRegistry")).toEqual(["a"])
    expect(keysOf("projectLlmOverrides")).toContain("a")
    expect(keysOf("projectOutputLanguages")).toContain("a")
    expect(keysOf("sourceWatchConfig")).toContain("a")
  })

  it("keeps settings shared with a live copy that has the same id", async () => {
    const { forgetProject } = await import("./project-store")
    seed()
    // A copied folder carries the same .llm-wiki/project.json id.
    const copy: WikiProject = { id: "a", name: "A copy", path: "/p/a-copy" }
    storage.set("recentProjects", [A, copy, B])
    vi.mocked(fileExists).mockImplementation(async (path) => path !== "/p/a")

    await forgetProject(A)

    expect(storage.get("recentProjects")).toEqual([copy, B])
    expect(keysOf("projectRegistry")).toContain("a")
    expect(keysOf("projectLlmOverrides")).toContain("a")
    expect(keysOf("sourceWatchConfig")).toContain("a")
  })

  it("stops without writing the registry when it cannot be read", async () => {
    const { forgetProject } = await import("./project-store")
    seed()
    failingReads.add("projectRegistry")

    await expect(forgetProject(A)).rejects.toThrow()

    failingReads.clear()
    expect(keysOf("projectRegistry")).toEqual(["a", "b"])
    expect(keysOf("projectLlmOverrides")).toEqual(["a", "b"])
    // Nothing changed, so the row stays and X can be retried.
    expect(storage.get("recentProjects")).toEqual([A, B])
    expect(storage.get("lastProject")).toEqual(A)
    expect(storage.has("scheduledImportConfig:/p/a")).toBe(true)
  })

  it("keeps the recent entry when a settings write fails, so it can be retried", async () => {
    const { forgetProject } = await import("./project-store")
    seed()
    failingWrites.add("sourceWatchConfig")

    await expect(forgetProject(A)).rejects.toThrow()
    expect(storage.get("recentProjects")).toEqual([A, B])
    expect(storage.get("lastProject")).toEqual(A)

    failingWrites.clear()
    await forgetProject(A)
    expect(storage.get("recentProjects")).toEqual([B])
    expect(keysOf("sourceWatchConfig")).toEqual(["b", "default"])
    expect(keysOf("projectRegistry")).toEqual(["b"])
  })

  it("only drops the recent entry when the folder has come back", async () => {
    const { forgetProject } = await import("./project-store")
    seed()
    vi.mocked(fileExists).mockResolvedValue(true)

    await forgetProject(A)

    expect(storage.get("recentProjects")).toEqual([B])
    expect(storage.has("scheduledImportConfig:/p/a")).toBe(true)
    expect(keysOf("projectRegistry")).toContain("a")
    expect(keysOf("projectLlmOverrides")).toContain("a")
  })

  it("clears only path-keyed state for a legacy entry without an id", async () => {
    const { forgetProject } = await import("./project-store")
    seed()

    await forgetProject({ ...A, id: undefined as unknown as string })

    expect(storage.get("recentProjects")).toEqual([B])
    expect(storage.has("scheduledImportConfig:/p/a")).toBe(false)
    expect(keysOf("projectRegistry")).toContain("a")
    expect(keysOf("projectLlmOverrides")).toContain("a")
  })

  it("matches the normalized scheduled-import key for Windows paths", async () => {
    const { forgetProject } = await import("./project-store")
    const W: WikiProject = { id: "w", name: "W", path: "C:\\w\\a" }
    storage.set("recentProjects", [W])
    storage.set("scheduledImportConfig:C:/w/a", { enabled: false })

    await forgetProject(W)

    expect(storage.has("scheduledImportConfig:C:/w/a")).toBe(false)
  })

  it("does not lose the deletion to an in-flight override save", async () => {
    const { forgetProject, saveProjectLlmOverride } = await import("./project-store")
    seed()
    let releaseSave = () => {}
    overrideWriteGate.wait = new Promise<void>((resolve) => {
      releaseSave = resolve
    })

    const pendingSave = saveProjectLlmOverride("a", { enabled: true } as ProjectLlmOverride)
    const forgetting = forgetProject(A)
    // Let forgetProject run as far as it can while the save is held.
    await new Promise((resolve) => setTimeout(resolve, 0))
    releaseSave()
    await Promise.all([pendingSave, forgetting])

    expect(keysOf("projectLlmOverrides")).toEqual(["b"])
  })
})
