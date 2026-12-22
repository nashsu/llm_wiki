import { invoke } from "@tauri-apps/api/core"
import { readFile, writeFile, fileExists } from "@/commands/fs"
import { normalizePath, isAbsolutePath } from "@/lib/path-utils"

function isTauriLedgerRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window
}

/**
 * SHA256-based ingest cache.
 * Stores hash of source file content → skips re-ingest if unchanged.
 * Cache file: .llm-wiki/ingest-cache.json
 */

interface CacheEntry {
  hash: string
  timestamp: number
  filesWritten: string[]
}

interface CacheData {
  entries: Record<string, CacheEntry> // keyed by source filename
}

async function sha256(content: string): Promise<string> {
  const encoder = new TextEncoder()
  const data = encoder.encode(content)
  const hashBuffer = await crypto.subtle.digest("SHA-256", data)
  const hashArray = Array.from(new Uint8Array(hashBuffer))
  return hashArray.map((b) => b.toString(16).padStart(2, "0")).join("")
}

function cachePath(projectPath: string): string {
  return `${normalizePath(projectPath)}/.llm-wiki/ingest-cache.json`
}

async function loadCache(projectPath: string): Promise<CacheData> {
  try {
    const raw = await readFile(cachePath(projectPath))
    return JSON.parse(raw) as CacheData
  } catch {
    return { entries: {} }
  }
}

/** Source identities with a recorded successful ingest result. */
export async function listIngestedSourceIdentities(projectPath: string): Promise<string[]> {
  if (isTauriLedgerRuntime()) {
    try {
      return await invoke<string[]>("ledger_list_identities", {
        projectPath: normalizePath(projectPath),
      })
    } catch {
      // Fall back to JSON cache if the SQLite command is unavailable.
    }
  }
  const cache = await loadCache(projectPath)
  return Object.keys(cache.entries)
}

async function saveCache(projectPath: string, cache: CacheData): Promise<void> {
  try {
    await writeFile(cachePath(projectPath), JSON.stringify(cache, null, 2))
  } catch {
    // non-critical
  }
}

/**
 * Check if a source file has already been ingested with the same content.
 * Returns the list of previously written files if cached, or null if ingest
 * is needed.
 *
 * IMPORTANT: a cache hit is only returned if every previously-written file
 * still exists on disk. Otherwise we treat the cache as stale and fall
 * through to a full re-ingest. Historically we returned the cached list
 * blindly, which surfaced ghost entries in the activity panel — clicking
 * them gave the preview panel a missing file, and the auto-save path then
 * materialized a `[Binary file: ...]` stub at the now-empty location.
 */
/**
 * Fast binary fingerprint check against the SQLite WAL ledger BEFORE running
 * expensive extractors (MinerU / pdfium). Returns cached output file list when
 * the raw source file bytes are unchanged and all output wiki pages still exist.
 */
export async function checkSourceFileIngestLedger(
  projectPath: string,
  sourceFileName: string,
  sourceAbsPath: string,
): Promise<string[] | null> {
  if (!isTauriLedgerRuntime()) return null
  try {
    return await invoke<string[] | null>("ledger_check_source_file", {
      projectPath: normalizePath(projectPath),
      sourceIdentity: sourceFileName,
      sourceAbsPath: normalizePath(sourceAbsPath),
    })
  } catch {
    return null
  }
}

export async function checkIngestCache(
  projectPath: string,
  sourceFileName: string,
  sourceContent: string,
  sourceAbsPath?: string,
): Promise<string[] | null> {
  const currentHash = await sha256(sourceContent)
  if (isTauriLedgerRuntime()) {
    try {
      return await invoke<string[] | null>("ledger_check_content_hash", {
        projectPath: normalizePath(projectPath),
        sourceIdentity: sourceFileName,
        contentSha256: currentHash,
        sourceAbsPath: sourceAbsPath ? normalizePath(sourceAbsPath) : null,
      })
    } catch {
      // Fall back to JSON cache below.
    }
  }

  const cache = await loadCache(projectPath)
  const entry = cache.entries[sourceFileName]
  if (!entry) return null

  if (entry.hash !== currentHash) return null

  const pp = normalizePath(projectPath)
  for (const filePath of entry.filesWritten) {
    const fullPath = isAbsolutePath(filePath)
      ? normalizePath(filePath)
      : `${pp}/${filePath}`
    try {
      if (!(await fileExists(fullPath))) {
        console.log(
          `[ingest-cache] cache miss for ${sourceFileName}: ${filePath} no longer on disk`,
        )
        return null
      }
    } catch {
      // If the existence check itself fails, fall back to re-ingest —
      // safer than trusting a stale cache entry.
      return null
    }
  }

  return entry.filesWritten
}

/**
 * Save ingest result to cache after successful ingest.
 */
export async function saveIngestCache(
  projectPath: string,
  sourceFileName: string,
  sourceContent: string,
  filesWritten: string[],
  sourceAbsPath?: string,
): Promise<void> {
  const hash = await sha256(sourceContent)
  if (isTauriLedgerRuntime()) {
    try {
      await invoke<void>("ledger_save_record", {
        projectPath: normalizePath(projectPath),
        sourceIdentity: sourceFileName,
        contentSha256: hash,
        filesWritten,
        sourceAbsPath: sourceAbsPath ? normalizePath(sourceAbsPath) : null,
      })
      return
    } catch {
      // Fall back to JSON cache below.
    }
  }
  const cache = await loadCache(projectPath)
  const newEntries = { ...cache.entries }
  newEntries[sourceFileName] = {
    hash,
    timestamp: Date.now(),
    filesWritten,
  }
  await saveCache(projectPath, { entries: newEntries })
}

/**
 * Remove a source file entry from cache (e.g., when source is deleted).
 */
export async function removeFromIngestCache(
  projectPath: string,
  sourceFileName: string,
): Promise<void> {
  if (isTauriLedgerRuntime()) {
    try {
      await invoke<void>("ledger_remove_record", {
        projectPath: normalizePath(projectPath),
        sourceIdentity: sourceFileName,
      })
      return
    } catch {
      // Fall back to JSON cache below.
    }
  }
  const cache = await loadCache(projectPath)
  const newEntries = { ...cache.entries }
  delete newEntries[sourceFileName]
  await saveCache(projectPath, { entries: newEntries })
}

/** Move a cache entry when an unchanged source is renamed inside raw/sources. */
export async function moveIngestCacheEntry(
  projectPath: string,
  oldSourceIdentity: string,
  newSourceIdentity: string,
  movedFiles: ReadonlyMap<string, string> = new Map(),
): Promise<void> {
  if (oldSourceIdentity === newSourceIdentity) return
  if (isTauriLedgerRuntime()) {
    try {
      await invoke<void>("ledger_move_record", {
        projectPath: normalizePath(projectPath),
        oldSourceIdentity,
        newSourceIdentity,
        movedFiles: Object.fromEntries(movedFiles.entries()),
      })
      return
    } catch {
      // Fall back to JSON cache below.
    }
  }
  const cache = await loadCache(projectPath)
  const entry = cache.entries[oldSourceIdentity]
  if (!entry) return
  const migratedEntry: CacheEntry = {
    ...entry,
    filesWritten: entry.filesWritten.map((path) => movedFiles.get(path) ?? path),
  }
  const newEntries = { ...cache.entries, [newSourceIdentity]: migratedEntry }
  delete newEntries[oldSourceIdentity]
  await saveCache(projectPath, { entries: newEntries })
}
