use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const LEDGER_DB_REL: &str = ".llm-wiki/ledger.db";
const LEGACY_CACHE_REL: &str = ".llm-wiki/ingest-cache.json";
const LARGE_LEDGER_MIRROR_THRESHOLD: i64 = 5_000;
const LARGE_LEDGER_MIRROR_INTERVAL_MS: i64 = 30_000;

static PROJECT_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
static LAST_MIRROR_MS: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyCacheEntry {
    hash: String,
    #[serde(default)]
    timestamp: i64,
    #[serde(default)]
    files_written: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct LegacyCacheData {
    #[serde(default)]
    entries: BTreeMap<String, LegacyCacheEntry>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn normalize_path_key(project_path: &str) -> String {
    project_path.replace('\\', "/").trim_end_matches('/').to_string()
}

fn project_lock(project_path: &str) -> Arc<Mutex<()>> {
    let key = normalize_path_key(project_path);
    let map = PROJECT_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn with_project_lock<T>(
    project_path: &str,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let lock = project_lock(project_path);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

fn ledger_db_path(project_path: &str) -> PathBuf {
    Path::new(project_path).join(LEDGER_DB_REL)
}

fn legacy_cache_path(project_path: &str) -> PathBuf {
    Path::new(project_path).join(LEGACY_CACHE_REL)
}

fn open_ledger_db(project_path: &str) -> Result<Connection, String> {
    let db_path = ledger_db_path(project_path);
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create ledger directory '{}': {e}", parent.display()))?;
    }

    let conn = Connection::open(&db_path)
        .map_err(|e| format!("Failed to open ledger database '{}': {e}", db_path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         CREATE TABLE IF NOT EXISTS ingest_records (
             source_identity TEXT PRIMARY KEY,
             content_sha256 TEXT NOT NULL,
             binary_sha256 TEXT,
             source_size INTEGER,
             source_mtime_ms INTEGER,
             files_written_json TEXT NOT NULL,
             updated_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_ingest_records_binary_sha256
             ON ingest_records(binary_sha256);
         CREATE TABLE IF NOT EXISTS ledger_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );",
    )
    .map_err(|e| format!("Failed to initialize ledger schema: {e}"))?;

    maybe_import_legacy_json(&conn, project_path)?;
    Ok(conn)
}

fn maybe_import_legacy_json(conn: &Connection, project_path: &str) -> Result<(), String> {
    let already_imported: Option<String> = conn
        .query_row(
            "SELECT value FROM ledger_meta WHERE key = 'legacy_json_imported'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("Failed to read ledger_meta: {e}"))?;
    if already_imported.is_some() {
        return Ok(());
    }

    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM ingest_records", [], |row| row.get(0))
        .map_err(|e| format!("Failed to count ledger records: {e}"))?;
    if count > 0 {
        let _ = conn.execute(
            "INSERT OR REPLACE INTO ledger_meta (key, value) VALUES ('legacy_json_imported', 'existing')",
            [],
        );
        return Ok(());
    }

    let legacy_path = legacy_cache_path(project_path);
    if !legacy_path.is_file() {
        let _ = conn.execute(
            "INSERT OR REPLACE INTO ledger_meta (key, value) VALUES ('legacy_json_imported', 'absent')",
            [],
        );
        return Ok(());
    }
    let raw = match fs::read_to_string(&legacy_path) {
        Ok(content) => content,
        Err(_) => return Ok(()),
    };
    let parsed: LegacyCacheData = match serde_json::from_str(&raw) {
        Ok(data) => data,
        Err(_) => {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO ledger_meta (key, value) VALUES ('legacy_json_imported', 'invalid')",
                [],
            );
            return Ok(());
        }
    };
    if parsed.entries.is_empty() {
        let _ = conn.execute(
            "INSERT OR REPLACE INTO ledger_meta (key, value) VALUES ('legacy_json_imported', '0')",
            [],
        );
        return Ok(());
    }

    let imported_count = parsed.entries.len();
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to start legacy ledger import tx: {e}"))?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT OR IGNORE INTO ingest_records (
                    source_identity, content_sha256, binary_sha256,
                    source_size, source_mtime_ms, files_written_json, updated_at
                 ) VALUES (?1, ?2, NULL, NULL, NULL, ?3, ?4)",
            )
            .map_err(|e| format!("Failed to prepare legacy ledger import: {e}"))?;
        for (identity, entry) in parsed.entries {
            let files_json = serde_json::to_string(&entry.files_written)
                .unwrap_or_else(|_| "[]".to_string());
            let ts = if entry.timestamp > 0 {
                entry.timestamp
            } else {
                now_ms()
            };
            let _ = stmt.execute(params![identity, entry.hash, files_json, ts]);
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO ledger_meta (key, value) VALUES ('legacy_json_imported', ?1)",
        params![imported_count.to_string()],
    )
    .map_err(|e| format!("Failed to mark legacy ledger import: {e}"))?;
    tx.commit()
        .map_err(|e| format!("Failed to commit legacy ledger import: {e}"))?;
    Ok(())
}

fn mirror_legacy_json(conn: &Connection, project_path: &str) {
    let record_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM ingest_records", [], |r| r.get(0))
        .unwrap_or(0);
    if record_count > LARGE_LEDGER_MIRROR_THRESHOLD {
        let key = normalize_path_key(project_path);
        let now = now_ms();
        let map = LAST_MIRROR_MS.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(mut guard) = map.lock() {
            if let Some(&prev) = guard.get(&key) {
                if now.saturating_sub(prev) < LARGE_LEDGER_MIRROR_INTERVAL_MS {
                    return;
                }
            }
            guard.insert(key, now);
        }
    }
    let mut stmt = match conn.prepare(
        "SELECT source_identity, content_sha256, updated_at, files_written_json
         FROM ingest_records ORDER BY source_identity ASC",
    ) {
        Ok(s) => s,
        Err(_) => return,
    };

    let rows = match stmt.query_map([], |row| {
        let identity: String = row.get(0)?;
        let hash: String = row.get(1)?;
        let timestamp: i64 = row.get(2)?;
        let files_json: String = row.get(3)?;
        let files_written: Vec<String> =
            serde_json::from_str(&files_json).unwrap_or_default();
        Ok((
            identity,
            LegacyCacheEntry {
                hash,
                timestamp,
                files_written,
            },
        ))
    }) {
        Ok(r) => r,
        Err(_) => return,
    };

    let mut data = LegacyCacheData::default();
    for item in rows.flatten() {
        data.entries.insert(item.0, item.1);
    }

    let serialized = match serde_json::to_string_pretty(&data) {
        Ok(s) => s,
        Err(_) => return,
    };
    let target = legacy_cache_path(project_path);
    let tmp = target.with_extension(format!("json.tmp.{}", Uuid::new_v4().simple()));
    if fs::write(&tmp, serialized).is_ok() {
        let _ = fs::rename(&tmp, &target);
    }
}

fn compute_file_fingerprint(abs_path: &Path) -> Result<(String, i64, i64), String> {
    let meta = fs::metadata(abs_path)
        .map_err(|e| format!("Failed to stat '{}': {e}", abs_path.display()))?;
    let size = meta.len() as i64;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut file = File::open(abs_path)
        .map_err(|e| format!("Failed to open '{}': {e}", abs_path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed to read '{}': {e}", abs_path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let hex = format!("{:x}", hasher.finalize());
    Ok((hex, size, mtime_ms))
}

fn read_file_size_mtime(abs_path: &Path) -> Option<(i64, i64)> {
    let meta = fs::metadata(abs_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let size = meta.len() as i64;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Some((size, mtime_ms))
}

fn all_written_files_exist(project_path: &str, files_written: &[String]) -> bool {
    let base = Path::new(project_path);
    for file_path in files_written {
        let candidate = Path::new(file_path);
        let full_path = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            base.join(file_path)
        };
        if !full_path.exists() {
            return false;
        }
    }
    true
}

fn ledger_list_identities_sync(project_path: String) -> Result<Vec<String>, String> {
    with_project_lock(&project_path, || {
        let conn = open_ledger_db(&project_path)?;
        let mut stmt = conn
            .prepare("SELECT source_identity FROM ingest_records ORDER BY source_identity ASC")
            .map_err(|e| format!("Failed to query ledger identities: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| format!("Failed to iterate ledger identities: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("Failed to decode ledger identity: {e}"))?);
        }
        Ok(out)
    })
}

#[tauri::command]
pub async fn ledger_list_identities(project_path: String) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || ledger_list_identities_sync(project_path))
        .await
        .map_err(|e| format!("ledger_list_identities worker failed: {e}"))?
}

fn ledger_check_source_file_sync(
    project_path: String,
    source_identity: String,
    source_abs_path: String,
) -> Result<Option<Vec<String>>, String> {
    with_project_lock(&project_path, || {
        let abs_path = Path::new(&source_abs_path);
        let Some((cur_size, cur_mtime_ms)) = read_file_size_mtime(abs_path) else {
            return Ok(None);
        };

        let conn = open_ledger_db(&project_path)?;
        let row: Option<(Option<String>, Option<i64>, Option<i64>, String)> = conn
            .query_row(
                "SELECT binary_sha256, source_size, source_mtime_ms, files_written_json
                 FROM ingest_records WHERE source_identity = ?1",
                params![&source_identity],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| format!("Failed to check ledger source file: {e}"))?;

        let Some((stored_bin_hash, stored_size, stored_mtime_ms, files_json)) = row else {
            return Ok(None);
        };
        let Some(expected_bin_hash) = stored_bin_hash.filter(|h| !h.is_empty()) else {
            return Ok(None);
        };

        let fast_match =
            stored_size == Some(cur_size) && stored_mtime_ms == Some(cur_mtime_ms);
        if !fast_match {
            let (actual_hash, actual_size, actual_mtime) = compute_file_fingerprint(abs_path)?;
            if actual_hash != expected_bin_hash {
                return Ok(None);
            }
            // Same exact bytes (e.g. file was re-touched/copied without edits);
            // refresh size/mtime so subsequent checks take the O(1) fast path.
            let _ = conn.execute(
                "UPDATE ingest_records
                 SET source_size = ?1, source_mtime_ms = ?2, updated_at = ?3
                 WHERE source_identity = ?4",
                params![actual_size, actual_mtime, now_ms(), &source_identity],
            );
        }

        let files_written: Vec<String> =
            serde_json::from_str(&files_json).unwrap_or_default();
        if !all_written_files_exist(&project_path, &files_written) {
            return Ok(None);
        }

        Ok(Some(files_written))
    })
}

#[tauri::command]
pub async fn ledger_check_source_file(
    project_path: String,
    source_identity: String,
    source_abs_path: String,
) -> Result<Option<Vec<String>>, String> {
    tokio::task::spawn_blocking(move || {
        ledger_check_source_file_sync(project_path, source_identity, source_abs_path)
    })
    .await
    .map_err(|e| format!("ledger_check_source_file worker failed: {e}"))?
}

fn ledger_check_content_hash_sync(
    project_path: String,
    source_identity: String,
    content_sha256: String,
    source_abs_path: Option<String>,
) -> Result<Option<Vec<String>>, String> {
    with_project_lock(&project_path, || {
        let conn = open_ledger_db(&project_path)?;
        let row: Option<(String, Option<String>, String)> = conn
            .query_row(
                "SELECT content_sha256, binary_sha256, files_written_json
                 FROM ingest_records WHERE source_identity = ?1",
                params![&source_identity],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| format!("Failed to check ledger content hash: {e}"))?;

        let Some((stored_hash, stored_bin_hash, files_json)) = row else {
            return Ok(None);
        };
        if stored_hash != content_sha256 {
            return Ok(None);
        }

        let files_written: Vec<String> =
            serde_json::from_str(&files_json).unwrap_or_default();
        if !all_written_files_exist(&project_path, &files_written) {
            return Ok(None);
        }

        // Backfill binary fingerprint for records migrated from legacy JSON.
        if stored_bin_hash.as_deref().unwrap_or("").is_empty() {
            if let Some(abs_str) = source_abs_path.as_deref() {
                if let Ok((bin_hash, size, mtime_ms)) = compute_file_fingerprint(Path::new(abs_str)) {
                    let _ = conn.execute(
                        "UPDATE ingest_records
                         SET binary_sha256 = ?1, source_size = ?2, source_mtime_ms = ?3
                         WHERE source_identity = ?4",
                        params![bin_hash, size, mtime_ms, &source_identity],
                    );
                }
            }
        }

        Ok(Some(files_written))
    })
}

#[tauri::command]
pub async fn ledger_check_content_hash(
    project_path: String,
    source_identity: String,
    content_sha256: String,
    source_abs_path: Option<String>,
) -> Result<Option<Vec<String>>, String> {
    tokio::task::spawn_blocking(move || {
        ledger_check_content_hash_sync(
            project_path,
            source_identity,
            content_sha256,
            source_abs_path,
        )
    })
    .await
    .map_err(|e| format!("ledger_check_content_hash worker failed: {e}"))?
}

fn ledger_save_record_sync(
    project_path: String,
    source_identity: String,
    content_sha256: String,
    files_written: Vec<String>,
    source_abs_path: Option<String>,
) -> Result<(), String> {
    with_project_lock(&project_path, || {
        let conn = open_ledger_db(&project_path)?;
        let fingerprint = source_abs_path
            .as_deref()
            .and_then(|p| compute_file_fingerprint(Path::new(p)).ok());
        let (bin_hash, size, mtime_ms) = match fingerprint {
            Some((h, s, m)) => (Some(h), Some(s), Some(m)),
            None => (None, None, None),
        };
        let files_json = serde_json::to_string(&files_written)
            .map_err(|e| format!("Failed to serialize files_written: {e}"))?;
        let ts = now_ms();

        // Only carry forward the previous binary fingerprint when content_sha256
        // is unchanged. If content_sha256 changed and we could not hash the new
        // binary file, clear the stale binary metadata to prevent false hits.
        conn.execute(
            "INSERT INTO ingest_records (
                source_identity, content_sha256, binary_sha256,
                source_size, source_mtime_ms, files_written_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(source_identity) DO UPDATE SET
                content_sha256 = excluded.content_sha256,
                binary_sha256 = CASE
                    WHEN excluded.binary_sha256 IS NOT NULL THEN excluded.binary_sha256
                    WHEN excluded.content_sha256 = ingest_records.content_sha256 THEN ingest_records.binary_sha256
                    ELSE NULL
                END,
                source_size = CASE
                    WHEN excluded.binary_sha256 IS NOT NULL THEN excluded.source_size
                    WHEN excluded.content_sha256 = ingest_records.content_sha256 THEN ingest_records.source_size
                    ELSE NULL
                END,
                source_mtime_ms = CASE
                    WHEN excluded.binary_sha256 IS NOT NULL THEN excluded.source_mtime_ms
                    WHEN excluded.content_sha256 = ingest_records.content_sha256 THEN ingest_records.source_mtime_ms
                    ELSE NULL
                END,
                files_written_json = excluded.files_written_json,
                updated_at = excluded.updated_at",
            params![
                source_identity,
                content_sha256,
                bin_hash,
                size,
                mtime_ms,
                files_json,
                ts,
            ],
        )
        .map_err(|e| format!("Failed to upsert ledger record: {e}"))?;

        mirror_legacy_json(&conn, &project_path);
        Ok(())
    })
}

#[tauri::command]
pub async fn ledger_save_record(
    project_path: String,
    source_identity: String,
    content_sha256: String,
    files_written: Vec<String>,
    source_abs_path: Option<String>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        ledger_save_record_sync(
            project_path,
            source_identity,
            content_sha256,
            files_written,
            source_abs_path,
        )
    })
    .await
    .map_err(|e| format!("ledger_save_record worker failed: {e}"))?
}

fn ledger_remove_record_sync(project_path: String, source_identity: String) -> Result<(), String> {
    with_project_lock(&project_path, || {
        let conn = open_ledger_db(&project_path)?;
        conn.execute(
            "DELETE FROM ingest_records WHERE source_identity = ?1",
            params![source_identity],
        )
        .map_err(|e| format!("Failed to remove ledger record: {e}"))?;
        mirror_legacy_json(&conn, &project_path);
        Ok(())
    })
}

#[tauri::command]
pub async fn ledger_remove_record(
    project_path: String,
    source_identity: String,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || ledger_remove_record_sync(project_path, source_identity))
        .await
        .map_err(|e| format!("ledger_remove_record worker failed: {e}"))?
}

fn ledger_move_record_sync(
    project_path: String,
    old_source_identity: String,
    new_source_identity: String,
    moved_files: HashMap<String, String>,
) -> Result<(), String> {
    if old_source_identity == new_source_identity {
        return Ok(());
    }
    with_project_lock(&project_path, || {
        let conn = open_ledger_db(&project_path)?;
        let row: Option<(String, Option<String>, Option<i64>, Option<i64>, String, i64)> = conn
            .query_row(
                "SELECT content_sha256, binary_sha256, source_size, source_mtime_ms, files_written_json, updated_at
                 FROM ingest_records WHERE source_identity = ?1",
                params![&old_source_identity],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .map_err(|e| format!("Failed to load ledger record for move: {e}"))?;

        let Some((content_sha256, binary_sha256, size, mtime_ms, files_json, updated_at)) = row
        else {
            return Ok(());
        };

        let files_written: Vec<String> = serde_json::from_str(&files_json).unwrap_or_default();
        let migrated_files: Vec<String> = files_written
            .into_iter()
            .map(|p| moved_files.get(&p).cloned().unwrap_or(p))
            .collect();
        let migrated_json = serde_json::to_string(&migrated_files)
            .map_err(|e| format!("Failed to serialize moved files: {e}"))?;

        let tx = conn
            .unchecked_transaction()
            .map_err(|e| format!("Failed to start move transaction: {e}"))?;
        tx.execute(
            "INSERT OR REPLACE INTO ingest_records (
                source_identity, content_sha256, binary_sha256,
                source_size, source_mtime_ms, files_written_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                &new_source_identity,
                content_sha256,
                binary_sha256,
                size,
                mtime_ms,
                migrated_json,
                updated_at,
            ],
        )
        .map_err(|e| format!("Failed to insert moved ledger record: {e}"))?;
        tx.execute(
            "DELETE FROM ingest_records WHERE source_identity = ?1",
            params![&old_source_identity],
        )
        .map_err(|e| format!("Failed to delete old ledger record: {e}"))?;
        tx.commit()
            .map_err(|e| format!("Failed to commit moved ledger record: {e}"))?;

        mirror_legacy_json(&conn, &project_path);
        Ok(())
    })
}

#[tauri::command]
pub async fn ledger_move_record(
    project_path: String,
    old_source_identity: String,
    new_source_identity: String,
    moved_files: HashMap<String, String>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        ledger_move_record_sync(
            project_path,
            old_source_identity,
            new_source_identity,
            moved_files,
        )
    })
    .await
    .map_err(|e| format!("ledger_move_record worker failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_project_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "llm-wiki-ledger-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("raw/sources")).unwrap();
        fs::create_dir_all(dir.join("wiki/sources")).unwrap();
        dir
    }

    #[test]
    fn migrates_legacy_ingest_cache_json_and_backfills_binary_fingerprint() {
        let dir = temp_project_dir("migrate");
        let pp = dir.to_string_lossy().to_string();
        fs::create_dir_all(dir.join(".llm-wiki")).unwrap();
        fs::write(dir.join("raw/sources/spec.pdf"), b"%PDF-1.7-demo").unwrap();
        fs::write(dir.join("wiki/sources/spec.md"), "# Spec").unwrap();
        fs::write(
            dir.join(LEGACY_CACHE_REL),
            r#"{"entries":{"spec.pdf":{"hash":"abc123","timestamp":1000,"filesWritten":["wiki/sources/spec.md"]}}}"#,
        )
        .unwrap();

        let ids = ledger_list_identities_sync(pp.clone()).unwrap();
        assert_eq!(ids, vec!["spec.pdf".to_string()]);

        // Content hash hit backfills binary fingerprint
        let source_abs = dir.join("raw/sources/spec.pdf").to_string_lossy().to_string();
        let hit = ledger_check_content_hash_sync(
            pp.clone(),
            "spec.pdf".into(),
            "abc123".into(),
            Some(source_abs.clone()),
        )
        .unwrap();
        assert_eq!(hit, Some(vec!["wiki/sources/spec.md".to_string()]));

        // Subsequent binary check hits directly without needing text extraction
        let fast_hit =
            ledger_check_source_file_sync(pp.clone(), "spec.pdf".into(), source_abs).unwrap();
        assert_eq!(fast_hit, Some(vec!["wiki/sources/spec.md".to_string()]));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_ledger_invalidates_when_source_bytes_or_output_page_changes() {
        let dir = temp_project_dir("invalidate");
        let pp = dir.to_string_lossy().to_string();
        let source_path = dir.join("raw/sources/chip.pdf");
        let wiki_path = dir.join("wiki/sources/chip.md");
        fs::write(&source_path, b"version-1-bytes").unwrap();
        fs::write(&wiki_path, "# Chip v1").unwrap();

        let source_abs = source_path.to_string_lossy().to_string();
        ledger_save_record_sync(
            pp.clone(),
            "chip.pdf".into(),
            "text-hash-1".into(),
            vec!["wiki/sources/chip.md".into()],
            Some(source_abs.clone()),
        )
        .unwrap();

        // Hit when unchanged
        assert!(ledger_check_source_file_sync(pp.clone(), "chip.pdf".into(), source_abs.clone())
            .unwrap()
            .is_some());

        // Miss when output page deleted
        fs::remove_file(&wiki_path).unwrap();
        assert!(ledger_check_source_file_sync(pp.clone(), "chip.pdf".into(), source_abs.clone())
            .unwrap()
            .is_none());

        // Restoring output page makes it hit again
        fs::write(&wiki_path, "# Chip v1").unwrap();
        assert!(ledger_check_source_file_sync(pp.clone(), "chip.pdf".into(), source_abs.clone())
            .unwrap()
            .is_some());

        // Miss when source bytes change
        fs::write(&source_path, b"version-2-bytes-updated").unwrap();
        assert!(ledger_check_source_file_sync(pp.clone(), "chip.pdf".into(), source_abs)
            .unwrap()
            .is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_writes_preserve_every_record_without_lost_updates() {
        let dir = temp_project_dir("concurrent");
        let pp = dir.to_string_lossy().to_string();
        let mut handles = Vec::new();
        for i in 0..16 {
            let pp_clone = pp.clone();
            handles.push(std::thread::spawn(move || {
                ledger_save_record_sync(
                    pp_clone,
                    format!("doc-{i:02}.pdf"),
                    format!("hash-{i:02}"),
                    vec![format!("wiki/sources/doc-{i:02}.md")],
                    None,
                )
                .unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let ids = ledger_list_identities_sync(pp).unwrap();
        assert_eq!(ids.len(), 16);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_and_remove_update_ledger_atomically() {
        let dir = temp_project_dir("move");
        let pp = dir.to_string_lossy().to_string();
        ledger_save_record_sync(
            pp.clone(),
            "old/spec.pdf".into(),
            "h1".into(),
            vec!["wiki/sources/old-spec.md".into()],
            None,
        )
        .unwrap();

        let mut moved = HashMap::new();
        moved.insert(
            "wiki/sources/old-spec.md".into(),
            "wiki/sources/new-spec.md".into(),
        );
        ledger_move_record_sync(
            pp.clone(),
            "old/spec.pdf".into(),
            "new/spec.pdf".into(),
            moved,
        )
        .unwrap();

        let ids = ledger_list_identities_sync(pp.clone()).unwrap();
        assert_eq!(ids, vec!["new/spec.pdf".to_string()]);

        ledger_remove_record_sync(pp.clone(), "new/spec.pdf".into()).unwrap();
        assert!(ledger_list_identities_sync(pp).unwrap().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn updating_content_hash_without_binary_clears_stale_fingerprint_and_no_legacy_resurrection() {
        let dir = temp_project_dir("stale-bin-and-marker");
        let pp = dir.to_string_lossy().to_string();
        let source_path = dir.join("raw/sources/spec.pdf");
        let wiki_path = dir.join("wiki/sources/spec.md");
        fs::write(&source_path, b"v1-bytes").unwrap();
        fs::write(&wiki_path, "# Spec").unwrap();
        let source_abs = source_path.to_string_lossy().to_string();

        ledger_save_record_sync(
            pp.clone(),
            "spec.pdf".into(),
            "content-v1".into(),
            vec!["wiki/sources/spec.md".into()],
            Some(source_abs.clone()),
        )
        .unwrap();
        assert!(ledger_check_source_file_sync(pp.clone(), "spec.pdf".into(), source_abs.clone())
            .unwrap()
            .is_some());

        // Saving updated content_sha256 with source_abs_path = None must clear
        // the stale binary fingerprint so old v1 bytes never falsely match v2.
        ledger_save_record_sync(
            pp.clone(),
            "spec.pdf".into(),
            "content-v2".into(),
            vec!["wiki/sources/spec.md".into()],
            None,
        )
        .unwrap();
        assert!(ledger_check_source_file_sync(pp.clone(), "spec.pdf".into(), source_abs)
            .unwrap()
            .is_none());

        // Removing the record while a stale legacy json exists must not resurrect it.
        ledger_remove_record_sync(pp.clone(), "spec.pdf".into()).unwrap();
        fs::write(
            dir.join(LEGACY_CACHE_REL),
            r#"{"entries":{"ghost.pdf":{"hash":"old","timestamp":1,"filesWritten":["wiki/sources/spec.md"]}}}"#,
        )
        .unwrap();
        assert!(ledger_list_identities_sync(pp).unwrap().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
