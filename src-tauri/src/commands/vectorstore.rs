use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::panic_guard::run_guarded_async;

/// v1 per-page result (legacy — kept so pre-0.3.11 projects still load).
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct VectorSearchResult {
    pub page_id: String,
    pub score: f32,
}

/// v2 per-chunk result. Surfaces the matching chunk's text + heading path
/// so the chat UI can show "matched in this section" and aggregators on
/// the TS side can group by page_id.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ChunkSearchResult {
    pub chunk_id: String,
    pub page_id: String,
    pub chunk_index: u32,
    pub chunk_text: String,
    pub heading_path: String,
    pub score: f32,
}

/// Input row for `vector_upsert_chunks`. TypeScript side owns the
/// chunk_index / chunk_text / heading_path; the Rust side is purely
/// storage. `chunk_id` is always derived as `${page_id}#${chunk_index}`
/// so we don't trust a client-supplied id.
#[derive(Debug, Deserialize)]
pub struct ChunkUpsertInput {
    pub chunk_index: u32,
    pub chunk_text: String,
    pub heading_path: String,
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone)]
struct CachedChunkRow {
    chunk_id: String,
    page_id: String,
    chunk_index: u32,
    vector: Vec<f32>,
}

#[derive(Debug, Clone)]
struct CachedV2Store {
    rows: Vec<CachedChunkRow>,
}

const MAX_PAGE_ID_CHARS: usize = 256;
static VECTORSTORE_V2_LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::RwLock<()>>>>> =
    OnceLock::new();
static V2_CACHE: OnceLock<Mutex<HashMap<String, Arc<CachedV2Store>>>> = OnceLock::new();

fn db_file_path(project_path: &str) -> PathBuf {
    Path::new(project_path)
        .join(".llm-wiki")
        .join("vectors.db")
}

fn cache_key(project_path: &str) -> String {
    let normalized = project_path.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() && normalized.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn vectorstore_v2_lock(project_path: &str) -> Arc<tokio::sync::RwLock<()>> {
    let key = cache_key(project_path);
    let locks = VECTORSTORE_V2_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = locks.lock().expect("vectorstore lock map poisoned");
    locks
        .entry(key)
        .or_insert_with(|| Arc::new(tokio::sync::RwLock::new(())))
        .clone()
}

fn invalidate_v2_cache(project_path: &str) {
    let key = cache_key(project_path);
    if let Some(cache) = V2_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            guard.remove(&key);
        }
    }
}

fn open_db(project_path: &str) -> Result<Connection, String> {
    let path = db_file_path(project_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("DB dir create error: {e}"))?;
    }
    let conn = Connection::open(&path).map_err(|e| format!("DB connect error: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         CREATE TABLE IF NOT EXISTS wiki_vectors_v1 (
             page_id TEXT PRIMARY KEY,
             dim INTEGER NOT NULL,
             vector BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS wiki_chunks_v2 (
             chunk_id TEXT PRIMARY KEY,
             page_id TEXT NOT NULL,
             chunk_index INTEGER NOT NULL,
             chunk_text TEXT NOT NULL,
             heading_path TEXT NOT NULL,
             dim INTEGER NOT NULL,
             vector BLOB NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_wiki_chunks_v2_page_id
             ON wiki_chunks_v2(page_id);
         CREATE TABLE IF NOT EXISTS vector_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );",
    )
    .map_err(|e| format!("DB init error: {e}"))?;
    maybe_import_lancedb_export(&conn, project_path);
    Ok(conn)
}

#[derive(Deserialize)]
struct LegacyExportChunk {
    page_id: String,
    chunk_index: u32,
    #[serde(default)]
    chunk_text: String,
    #[serde(default)]
    heading_path: String,
    vector: Vec<f32>,
}

/// If a user exported legacy LanceDB vectors via `scripts/export_lancedb_vectors.py`
/// into `.llm-wiki/lancedb_export.jsonl`, import them once automatically when v2 is empty.
fn maybe_import_lancedb_export(conn: &Connection, project_path: &str) {
    let export_path = Path::new(project_path)
        .join(".llm-wiki")
        .join("lancedb_export.jsonl");
    if !export_path.is_file() {
        return;
    }
    let already_imported: Option<String> = conn
        .query_row(
            "SELECT value FROM vector_meta WHERE key = 'lancedb_jsonl_imported'",
            [],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    if already_imported.is_some() {
        return;
    }
    let existing_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM wiki_chunks_v2", [], |r| r.get(0))
        .unwrap_or(0);
    if existing_count > 0 {
        return;
    }
    let Ok(file) = fs::File::open(&export_path) else {
        return;
    };
    let reader = BufReader::new(file);
    let mut imported = 0usize;
    let Ok(tx) = conn.unchecked_transaction() else {
        return;
    };
    {
        let Ok(mut stmt) = tx.prepare(
            "INSERT OR REPLACE INTO wiki_chunks_v2
             (chunk_id, page_id, chunk_index, chunk_text, heading_path, dim, vector)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        ) else {
            return;
        };
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<LegacyExportChunk>(trimmed) else {
                continue;
            };
            if row.vector.is_empty() || validate_page_id_common(&row.page_id).is_err() {
                continue;
            }
            let chunk_id = format!("{}#{}", row.page_id, row.chunk_index);
            let blob = encode_f32_le(&row.vector);
            if stmt
                .execute(params![
                    chunk_id,
                    row.page_id,
                    row.chunk_index,
                    row.chunk_text,
                    row.heading_path,
                    row.vector.len() as i64,
                    blob
                ])
                .is_ok()
            {
                imported += 1;
            }
        }
    }
    let _ = tx.execute(
        "INSERT OR REPLACE INTO vector_meta (key, value) VALUES ('lancedb_jsonl_imported', ?1)",
        params![imported.to_string()],
    );
    if tx.commit().is_ok() && imported > 0 {
        eprintln!(
            "[vectorstore] auto-imported {imported} legacy LanceDB chunks for {project_path}"
        );
    }
}

fn encode_f32_le(values: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() * 4);
    for &v in values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

fn decode_f32_le(bytes: &[u8]) -> Vec<f32> {
    if bytes.len() % 4 != 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    out
}

#[inline]
fn squared_l2_distance(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = 0.0f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let d = x - y;
        sum += d * d;
    }
    sum
}

/// Validate page_id to prevent filter/path injection without rejecting
/// legitimate Unicode wiki filenames.
fn validate_page_id_common(page_id: &str) -> Result<(), String> {
    if page_id.is_empty() {
        return Err("Invalid page_id: empty or too long".to_string());
    }

    let mut char_count = 0usize;
    for c in page_id.chars() {
        char_count += 1;
        if char_count > MAX_PAGE_ID_CHARS {
            return Err("Invalid page_id: empty or too long".to_string());
        }
        if is_disallowed_page_id_char(c) {
            return Err(format!(
                "Invalid page_id: contains disallowed character {:?}: {}",
                c, page_id
            ));
        }
    }
    Ok(())
}

fn is_disallowed_page_id_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\\' | '\''
                | '"'
                | '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

fn validate_page_id(page_id: &str) -> Result<(), String> {
    validate_page_id_common(page_id)
}

pub(crate) fn validate_page_id_for_v2(page_id: &str) -> Result<(), String> {
    validate_page_id_common(page_id)
}

fn load_v2_cache(project_path: &str) -> Result<Arc<CachedV2Store>, String> {
    let key = cache_key(project_path);
    let cache = V2_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(existing) = guard.get(&key) {
            return Ok(Arc::clone(existing));
        }
    }

    let db_path = db_file_path(project_path);
    if !db_path.is_file() {
        // Also check if an export JSONL exists to trigger automatic import.
        let export_path = Path::new(project_path)
            .join(".llm-wiki")
            .join("lancedb_export.jsonl");
        if !export_path.is_file() {
            return Ok(Arc::new(CachedV2Store {
                rows: Vec::new(),
            }));
        }
    }

    let conn = open_db(project_path)?;
    let mut stmt = conn
        .prepare(
            "SELECT chunk_id, page_id, chunk_index, vector
             FROM wiki_chunks_v2",
        )
        .map_err(|e| format!("Query error: {e}"))?;

    let mut rows = Vec::new();
    let iter = stmt
        .query_map([], |row| {
            let chunk_id: String = row.get(0)?;
            let page_id: String = row.get(1)?;
            let chunk_index: u32 = row.get(2)?;
            let blob: Vec<u8> = row.get(3)?;
            Ok((chunk_id, page_id, chunk_index, blob))
        })
        .map_err(|e| format!("Query map error: {e}"))?;

    for item in iter {
        let (chunk_id, page_id, chunk_index, blob) =
            item.map_err(|e| format!("Row decode error: {e}"))?;
        let vector = decode_f32_le(&blob);
        if vector.is_empty() {
            continue;
        }
        rows.push(CachedChunkRow {
            chunk_id,
            page_id,
            chunk_index,
            vector,
        });
    }

    let store = Arc::new(CachedV2Store { rows });
    if let Ok(mut guard) = cache.lock() {
        // Cap cached projects to keep memory bounded in multi-project workflows.
        if guard.len() >= 16 && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&store));
    }
    Ok(store)
}

/// Upsert a page embedding into v1 table
#[tauri::command]
pub async fn vector_upsert(
    project_path: String,
    page_id: String,
    embedding: Vec<f32>,
) -> Result<(), String> {
    run_guarded_async("vector_upsert", async move {
        validate_page_id(&page_id)?;
        if embedding.is_empty() {
            return Err("Embedding cannot be empty".to_string());
        }
        tokio::task::spawn_blocking(move || {
            let conn = open_db(&project_path)?;
            let blob = encode_f32_le(&embedding);
            conn.execute(
                "INSERT OR REPLACE INTO wiki_vectors_v1 (page_id, dim, vector)
                 VALUES (?1, ?2, ?3)",
                params![page_id, embedding.len() as i64, blob],
            )
            .map_err(|e| format!("Upsert error: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Search for similar pages by embedding vector (v1)
#[tauri::command]
pub async fn vector_search(
    project_path: String,
    query_embedding: Vec<f32>,
    top_k: usize,
) -> Result<Vec<VectorSearchResult>, String> {
    run_guarded_async("vector_search", async move {
        if query_embedding.is_empty() || top_k == 0 {
            return Ok(vec![]);
        }
        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                return Ok(vec![]);
            }
            let conn = open_db(&project_path)?;
            let mut stmt = conn
                .prepare("SELECT page_id, vector FROM wiki_vectors_v1 WHERE dim = ?1")
                .map_err(|e| format!("Search query error: {e}"))?;

            let mut scored = Vec::new();
            let iter = stmt
                .query_map(params![query_embedding.len() as i64], |row| {
                    let page_id: String = row.get(0)?;
                    let blob: Vec<u8> = row.get(1)?;
                    Ok((page_id, blob))
                })
                .map_err(|e| format!("Search execute error: {e}"))?;

            for item in iter {
                let (page_id, blob) = item.map_err(|e| format!("Row read error: {e}"))?;
                let vec = decode_f32_le(&blob);
                if vec.len() != query_embedding.len() {
                    continue;
                }
                let dist = squared_l2_distance(&query_embedding, &vec);
                let score = 1.0 / (1.0 + dist);
                scored.push(VectorSearchResult { page_id, score });
            }

            scored.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.page_id.cmp(&b.page_id))
            });
            scored.truncate(top_k);
            Ok(scored)
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Delete a page from the v1 vector index
#[tauri::command]
pub async fn vector_delete(project_path: String, page_id: String) -> Result<(), String> {
    run_guarded_async("vector_delete", async move {
        validate_page_id(&page_id)?;
        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                return Ok(());
            }
            let conn = open_db(&project_path)?;
            conn.execute(
                "DELETE FROM wiki_vectors_v1 WHERE page_id = ?1",
                params![page_id],
            )
            .map_err(|e| format!("Delete error: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Get count of indexed v1 vectors
#[tauri::command]
pub async fn vector_count(project_path: String) -> Result<usize, String> {
    run_guarded_async("vector_count", async move {
        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                return Ok(0);
            }
            let conn = open_db(&project_path)?;
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM wiki_vectors_v1", [], |r| r.get(0))
                .map_err(|e| format!("Count error: {e}"))?;
            Ok(count.max(0) as usize)
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Upsert a batch of chunks for a single page (v2).
#[tauri::command]
pub async fn vector_upsert_chunks(
    project_path: String,
    page_id: String,
    chunks: Vec<ChunkUpsertInput>,
) -> Result<(), String> {
    run_guarded_async("vector_upsert_chunks", async move {
        vector_upsert_chunks_inner(&project_path, &page_id, chunks, None).await
    })
    .await
}

pub(crate) async fn vector_upsert_chunks_with_revision(
    project_path: &str,
    page_id: &str,
    chunks: Vec<ChunkUpsertInput>,
    fingerprint: &str,
) -> Result<(), String> {
    vector_upsert_chunks_inner(project_path, page_id, chunks, Some(fingerprint)).await
}

async fn vector_upsert_chunks_inner(
    project_path: &str,
    page_id: &str,
    chunks: Vec<ChunkUpsertInput>,
    revision: Option<&str>,
) -> Result<(), String> {
    validate_page_id_for_v2(page_id)?;
    let lock = vectorstore_v2_lock(project_path);
    let _guard = lock.write().await;

    if chunks.is_empty() {
        return Ok(());
    }

    let dim = chunks[0].embedding.len();
    if dim == 0 {
        return Err("Chunk #0 has empty embedding".to_string());
    }
    for c in &chunks {
        if c.embedding.len() != dim {
            return Err(format!(
                "Chunk #{} has embedding dim {} but batch dim is {}",
                c.chunk_index,
                c.embedding.len(),
                dim
            ));
        }
        if !c.embedding.iter().all(|v| v.is_finite()) {
            return Err(format!(
                "Chunk #{} contains non-finite embedding values (NaN/Inf)",
                c.chunk_index
            ));
        }
    }

    let project_path_owned = project_path.to_string();
    let page_id_owned = page_id.to_string();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut conn = open_db(&project_path_owned)?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("Transaction begin error: {e}"))?;
        tx.execute(
            "DELETE FROM wiki_chunks_v2 WHERE page_id = ?1",
            params![page_id_owned],
        )
        .map_err(|e| format!("Delete old chunks error: {e}"))?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO wiki_chunks_v2
                     (chunk_id, page_id, chunk_index, chunk_text, heading_path, dim, vector)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(|e| format!("Prepare insert error: {e}"))?;
            for c in &chunks {
                let chunk_id = format!("{}#{}", page_id_owned, c.chunk_index);
                let blob = encode_f32_le(&c.embedding);
                stmt.execute(params![
                    chunk_id,
                    page_id_owned,
                    c.chunk_index,
                    c.chunk_text,
                    c.heading_path,
                    dim as i64,
                    blob
                ])
                .map_err(|e| format!("Insert chunk error: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("Atomic page upsert commit failed: {e}"))?;
        invalidate_v2_cache(&project_path_owned);
        Ok(())
    })
    .await
    .map_err(|e| format!("Task join error: {e}"))??;

    if let Some(fingerprint) = revision {
        if let Err(err) = super::page_embedding::save_revision(project_path, page_id, fingerprint) {
            let _ = super::page_embedding::invalidate_page_revision(project_path, page_id);
            eprintln!("[page-embedding] failed to save revision metadata: {err}");
        }
    } else {
        let _ = super::page_embedding::invalidate_page_revision(project_path, page_id);
    }

    Ok(())
}

pub(crate) async fn vector_page_revision_match(
    project_path: &str,
    page_id: &str,
    fingerprint: &str,
) -> Result<Option<usize>, String> {
    validate_page_id_for_v2(page_id)?;
    let lock = vectorstore_v2_lock(project_path);
    let _guard = lock.read().await;
    if super::page_embedding::load_revision(project_path, page_id).as_deref() != Some(fingerprint) {
        return Ok(None);
    }

    let project_path_owned = project_path.to_string();
    let page_id_owned = page_id.to_string();
    let count = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        if !db_file_path(&project_path_owned).is_file() {
            return Ok(0);
        }
        let conn = open_db(&project_path_owned)?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wiki_chunks_v2 WHERE page_id = ?1",
                params![page_id_owned],
                |r| r.get(0),
            )
            .map_err(|e| format!("Count page chunks error: {e}"))?;
        Ok(count.max(0) as usize)
    })
    .await
    .map_err(|e| format!("Task join error: {e}"))??;

    Ok((count > 0).then_some(count))
}

/// Top-K chunk search using in-memory cached SQLite chunks.
#[tauri::command]
pub async fn vector_search_chunks(
    project_path: String,
    query_embedding: Vec<f32>,
    top_k: usize,
) -> Result<Vec<ChunkSearchResult>, String> {
    run_guarded_async("vector_search_chunks", async move {
        if query_embedding.is_empty() || top_k == 0 {
            return Ok(vec![]);
        }
        if !query_embedding.iter().all(|v| v.is_finite()) {
            return Err("Query embedding contains non-finite values (NaN/Inf)".to_string());
        }
        let lock = vectorstore_v2_lock(&project_path);
        let _guard = lock.read().await;

        let out = tokio::task::spawn_blocking(move || -> Result<Vec<ChunkSearchResult>, String> {
            let store = load_v2_cache(&project_path)?;
            if store.rows.is_empty() {
                return Ok(vec![]);
            }

            // Maintain a bounded min-heap of size `top_k` (worst of the top_k sits on top)
            // so 100k+ chunk scans stay O(N log K) with O(K) temporary memory.
            #[derive(Eq, PartialEq)]
            struct TopCandidate {
                score_bits: u32,
                idx: usize,
                chunk_id: String,
            }
            impl Ord for TopCandidate {
                fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                    // Reverse score order so the *smallest* score sits at the top of BinaryHeap.
                    // On score ties, larger chunk_id is worse and should be evicted first.
                    let a = f32::from_bits(self.score_bits);
                    let b = f32::from_bits(other.score_bits);
                    b.total_cmp(&a).then_with(|| self.chunk_id.cmp(&other.chunk_id))
                }
            }
            impl PartialOrd for TopCandidate {
                fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                    Some(self.cmp(other))
                }
            }

            let mut heap = std::collections::BinaryHeap::<TopCandidate>::with_capacity(top_k + 1);
            let mut matched_any_dim = false;
            let mut first_other_dim = 0usize;
            for (idx, row) in store.rows.iter().enumerate() {
                if row.vector.len() != query_embedding.len() {
                    if first_other_dim == 0 {
                        first_other_dim = row.vector.len();
                    }
                    continue;
                }
                matched_any_dim = true;
                let dist = squared_l2_distance(&query_embedding, &row.vector);
                let score = 1.0 / (1.0 + dist);
                if !score.is_finite() {
                    continue;
                }
                heap.push(TopCandidate {
                    score_bits: score.to_bits(),
                    idx,
                    chunk_id: row.chunk_id.clone(),
                });
                if heap.len() > top_k {
                    heap.pop();
                }
            }

            if !matched_any_dim && first_other_dim != 0 {
                return Err(format!(
                    "Query embedding dim {} does not match index dim {}",
                    query_embedding.len(),
                    first_other_dim
                ));
            }

            let mut top_items: Vec<(f32, usize)> = heap
                .into_iter()
                .map(|c| (f32::from_bits(c.score_bits), c.idx))
                .collect();
            top_items.sort_by(|a, b| {
                b.0.total_cmp(&a.0)
                    .then_with(|| store.rows[a.1].chunk_id.cmp(&store.rows[b.1].chunk_id))
            });

            // Hydrate chunk_text and heading_path for Top-K rows only from SQLite so
            // 100k-doc vaults do not keep gigabytes of raw chunk prose resident in RAM.
            let conn = open_db(&project_path)?;
            let mut stmt = conn
                .prepare_cached(
                    "SELECT chunk_text, heading_path FROM wiki_chunks_v2 WHERE chunk_id = ?1",
                )
                .map_err(|e| format!("Hydrate prepare error: {e}"))?;
            let mut results = Vec::with_capacity(top_items.len());
            for (score, idx) in top_items {
                let row = &store.rows[idx];
                let (chunk_text, heading_path): (String, String) = stmt
                    .query_row(params![&row.chunk_id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap_or_default();
                results.push(ChunkSearchResult {
                    chunk_id: row.chunk_id.clone(),
                    page_id: row.page_id.clone(),
                    chunk_index: row.chunk_index,
                    chunk_text,
                    heading_path,
                    score,
                });
            }
            Ok(results)
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))??;

        Ok(out)
    })
    .await
}

/// Delete every chunk belonging to a page.
#[tauri::command]
pub async fn vector_delete_page(project_path: String, page_id: String) -> Result<(), String> {
    run_guarded_async("vector_delete_page", async move {
        validate_page_id_for_v2(&page_id)?;
        let lock = vectorstore_v2_lock(&project_path);
        let _guard = lock.write().await;

        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                return Ok(());
            }
            let conn = open_db(&project_path)?;
            conn.execute(
                "DELETE FROM wiki_chunks_v2 WHERE page_id = ?1",
                params![page_id],
            )
            .map_err(|e| format!("Delete error: {e}"))?;
            invalidate_v2_cache(&project_path);
            Ok(())
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Total chunk count in the v2 table.
#[tauri::command]
pub async fn vector_count_chunks(project_path: String) -> Result<usize, String> {
    run_guarded_async("vector_count_chunks", async move {
        let lock = vectorstore_v2_lock(&project_path);
        let _guard = lock.read().await;

        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                let export_path = Path::new(&project_path)
                    .join(".llm-wiki")
                    .join("lancedb_export.jsonl");
                if !export_path.is_file() {
                    return Ok(0);
                }
            }
            let conn = open_db(&project_path)?;
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM wiki_chunks_v2", [], |r| r.get(0))
                .map_err(|e| format!("Count error: {e}"))?;
            Ok(count.max(0) as usize)
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Clear the v2 chunk table entirely.
#[tauri::command]
pub async fn vector_clear_chunks(project_path: String) -> Result<(), String> {
    run_guarded_async("vector_clear_chunks", async move {
        let lock = vectorstore_v2_lock(&project_path);
        let _guard = lock.write().await;

        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                invalidate_v2_cache(&project_path);
                return Ok(());
            }
            let conn = open_db(&project_path)?;
            conn.execute("DELETE FROM wiki_chunks_v2", [])
                .map_err(|e| format!("Clear chunk table error: {e}"))?;
            // Record cleared state so a lingering legacy lancedb_export.jsonl
            // is never silently re-imported on the next open.
            let _ = conn.execute(
                "INSERT OR REPLACE INTO vector_meta (key, value) VALUES ('lancedb_jsonl_imported', 'cleared')",
                [],
            );
            invalidate_v2_cache(&project_path);
            Ok(())
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Compact the SQLite WAL and vacuum storage after bulk embedding writes.
#[tauri::command]
pub async fn vector_optimize_chunks(project_path: String) -> Result<(), String> {
    run_guarded_async("vector_optimize_chunks", async move {
        let lock = vectorstore_v2_lock(&project_path);
        let _guard = lock.write().await;

        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                return Ok(());
            }
            let conn = open_db(&project_path)?;
            conn.execute_batch(
                "PRAGMA wal_checkpoint(TRUNCATE);
                 VACUUM;
                 ANALYZE;",
            )
            .map_err(|e| format!("Optimize chunks error: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Report whether the legacy per-page v1 table exists with any rows.
#[tauri::command]
pub async fn vector_legacy_row_count(project_path: String) -> Result<usize, String> {
    run_guarded_async("vector_legacy_row_count", async move {
        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                return Ok(0);
            }
            let conn = open_db(&project_path)?;
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM wiki_vectors_v1", [], |r| r.get(0))
                .map_err(|e| format!("Count error: {e}"))?;
            Ok(count.max(0) as usize)
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

/// Drop the legacy v1 rows.
#[tauri::command]
pub async fn vector_drop_legacy(project_path: String) -> Result<(), String> {
    run_guarded_async("vector_drop_legacy", async move {
        tokio::task::spawn_blocking(move || {
            if !db_file_path(&project_path).is_file() {
                return Ok(());
            }
            let conn = open_db(&project_path)?;
            conn.execute("DELETE FROM wiki_vectors_v1", [])
                .map_err(|e| format!("Drop legacy error: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("Task join error: {e}"))?
    })
    .await
}

// ──────────────────────────────────────────────────────────────────────────
// Tests
// ──────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests_v2 {
    use super::*;
    use std::path::PathBuf;

    fn tmp_project() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("llm-wiki-vtest-{}-{}", ts, id));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn fake_embedding(seed: u32, dim: usize) -> Vec<f32> {
        (0..dim)
            .map(|i| {
                let x = ((seed.wrapping_mul(2654435761)) ^ (i as u32)) as f32;
                (x / u32::MAX as f32).sin()
            })
            .collect()
    }

    fn make_chunks(page_id: &str, n: u32, dim: usize) -> Vec<ChunkUpsertInput> {
        (0..n)
            .map(|i| ChunkUpsertInput {
                chunk_index: i,
                chunk_text: format!("{} chunk {}", page_id, i),
                heading_path: format!("## Heading {}", i),
                embedding: fake_embedding(i, dim),
            })
            .collect()
    }

    #[test]
    fn page_id_validation_allows_unicode_wiki_stems() {
        let page_id = "concepts/反硝化除磷·A2O：DPAO + 50% & x（测试），v1.2";
        assert!(validate_page_id(page_id).is_ok());
        assert!(validate_page_id_for_v2(page_id).is_ok());
    }

    #[test]
    fn page_id_validation_rejects_filter_and_path_footguns() {
        for page_id in [
            "bad'quote",
            "bad\"quote",
            "bad\\slash",
            "bad\nnewline",
            "bad\ttab",
            "bad\0nul",
            "soft\u{00AD}hyphen",
            "arabic\u{061C}mark",
            "zero\u{200B}width",
            "line\u{2028}sep",
            "para\u{2029}sep",
            "bidi\u{202E}override",
            "\u{FEFF}bom",
            "annotation\u{FFF9}mark",
            "tag\u{E0041}char",
        ] {
            assert!(
                validate_page_id(page_id).is_err(),
                "{page_id:?} should be rejected"
            );
            assert!(
                validate_page_id_for_v2(page_id).is_err(),
                "{page_id:?} should be rejected"
            );
        }
    }

    #[test]
    fn page_id_validation_rejects_empty_and_overlong_ids() {
        assert!(validate_page_id("").is_err());
        assert!(validate_page_id_for_v2("").is_err());

        let ascii_boundary = "a".repeat(MAX_PAGE_ID_CHARS);
        assert!(validate_page_id(&ascii_boundary).is_ok());
        assert!(validate_page_id_for_v2(&ascii_boundary).is_ok());

        let cjk_boundary = "测".repeat(MAX_PAGE_ID_CHARS);
        assert!(validate_page_id(&cjk_boundary).is_ok());
        assert!(validate_page_id_for_v2(&cjk_boundary).is_ok());

        let too_long = "测".repeat(MAX_PAGE_ID_CHARS + 1);
        assert!(validate_page_id(&too_long).is_err());
        assert!(validate_page_id_for_v2(&too_long).is_err());
    }

    #[test]
    fn page_id_validation_allows_hash_in_debug_chunk_ids() {
        let page_id = "source#section";
        assert!(validate_page_id(page_id).is_ok());
        assert!(validate_page_id_for_v2(page_id).is_ok());
    }

    #[tokio::test]
    async fn v2_upsert_then_count() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        let chunks = make_chunks("my-page", 3, 16);
        vector_upsert_chunks(pp.clone(), "my-page".into(), chunks)
            .await
            .unwrap();

        let count = vector_count_chunks(pp.clone()).await.unwrap();
        assert_eq!(count, 3);
    }

    #[tokio::test]
    async fn v2_upsert_replaces_existing_chunks_for_page() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 5, 16))
            .await
            .unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 5);

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 2, 16))
            .await
            .unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn v2_different_pages_coexist() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 3, 16))
            .await
            .unwrap();
        vector_upsert_chunks(pp.clone(), "page-b".into(), make_chunks("page-b", 4, 16))
            .await
            .unwrap();

        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 7);
    }

    #[tokio::test]
    async fn v2_delete_page_removes_only_its_chunks() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 3, 16))
            .await
            .unwrap();
        vector_upsert_chunks(pp.clone(), "page-b".into(), make_chunks("page-b", 2, 16))
            .await
            .unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 5);

        vector_delete_page(pp.clone(), "page-a".into())
            .await
            .unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn v2_search_returns_chunks_with_metadata() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 3, 16))
            .await
            .unwrap();

        let query = fake_embedding(1, 16);
        let results = vector_search_chunks(pp.clone(), query, 10).await.unwrap();
        assert!(!results.is_empty());
        assert_eq!(results[0].chunk_id, "page-a#1");
        assert!((results[0].score - 1.0).abs() < 1e-5);
        for r in &results {
            assert_eq!(r.page_id, "page-a");
            assert!(r.chunk_id.starts_with("page-a#"));
            assert!(r.chunk_text.contains("chunk"));
            assert!(r.heading_path.starts_with("## Heading"));
        }
    }

    #[tokio::test]
    async fn v2_empty_upsert_is_a_noop_not_an_error() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 3, 16))
            .await
            .unwrap();
        vector_upsert_chunks(pp.clone(), "page-a".into(), vec![])
            .await
            .unwrap();

        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 3);
    }

    #[tokio::test]
    async fn v2_search_on_missing_table_returns_empty() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        let query = fake_embedding(1, 16);
        let results = vector_search_chunks(pp, query, 10).await.unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn v2_count_on_missing_table_returns_zero() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        assert_eq!(vector_count_chunks(pp).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn v2_delete_page_is_idempotent() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_delete_page(pp.clone(), "never-existed".into())
            .await
            .unwrap();

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 2, 16))
            .await
            .unwrap();
        vector_delete_page(pp.clone(), "page-a".into())
            .await
            .unwrap();
        vector_delete_page(pp.clone(), "page-a".into())
            .await
            .unwrap();

        assert_eq!(vector_count_chunks(pp).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn v2_clear_chunks_drops_entire_chunk_table_and_is_idempotent() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert_chunks(pp.clone(), "page-a".into(), make_chunks("page-a", 3, 16))
            .await
            .unwrap();
        vector_upsert_chunks(pp.clone(), "page-b".into(), make_chunks("page-b", 4, 16))
            .await
            .unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 7);

        vector_clear_chunks(pp.clone()).await.unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 0);

        vector_clear_chunks(pp.clone()).await.unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn v2_optimize_chunks_compacts_and_preserves_rows() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_optimize_chunks(pp.clone()).await.unwrap();

        for i in 0..6 {
            let page_id = format!("page-{i}");
            vector_upsert_chunks(pp.clone(), page_id.clone(), make_chunks(&page_id, 2, 16))
                .await
                .unwrap();
        }
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 12);

        vector_optimize_chunks(pp.clone()).await.unwrap();
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 12);
    }

    #[tokio::test]
    async fn v2_rejects_mismatched_embedding_dimensions() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        let bad = vec![
            ChunkUpsertInput {
                chunk_index: 0,
                chunk_text: "ok".into(),
                heading_path: "".into(),
                embedding: fake_embedding(0, 16),
            },
            ChunkUpsertInput {
                chunk_index: 1,
                chunk_text: "bad".into(),
                heading_path: "".into(),
                embedding: fake_embedding(1, 8),
            },
        ];
        let result = vector_upsert_chunks(pp, "page-a".into(), bad).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_lowercase().contains("dim"));
    }

    #[tokio::test]
    async fn v2_rejects_invalid_page_id() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        let result = vector_upsert_chunks(pp, "bad'; DROP".into(), make_chunks("x", 1, 16)).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn legacy_row_count_returns_zero_when_absent() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        assert_eq!(vector_legacy_row_count(pp).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn legacy_row_count_sees_v1_rows() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert(pp.clone(), "old-page".into(), fake_embedding(0, 16))
            .await
            .unwrap();

        let count = vector_legacy_row_count(pp.clone()).await.unwrap();
        assert_eq!(count, 1);
        assert_eq!(vector_count_chunks(pp).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn drop_legacy_removes_v1_but_leaves_v2() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert(pp.clone(), "old-page".into(), fake_embedding(0, 16))
            .await
            .unwrap();
        vector_upsert_chunks(
            pp.clone(),
            "new-page".into(),
            make_chunks("new-page", 2, 16),
        )
        .await
        .unwrap();

        assert_eq!(vector_legacy_row_count(pp.clone()).await.unwrap(), 1);
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 2);

        vector_drop_legacy(pp.clone()).await.unwrap();

        assert_eq!(vector_legacy_row_count(pp.clone()).await.unwrap(), 0);
        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn drop_legacy_is_noop_when_v1_missing() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_drop_legacy(pp).await.unwrap();
    }

    #[tokio::test]
    async fn v2_mixed_dimensions_searches_matching_rows_and_hydrates_text() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();

        vector_upsert_chunks(pp.clone(), "old-dim-page".into(), make_chunks("old-dim", 1, 8))
            .await
            .unwrap();
        vector_upsert_chunks(pp.clone(), "new-dim-page".into(), make_chunks("new-dim", 2, 16))
            .await
            .unwrap();

        let hits = vector_search_chunks(pp.clone(), fake_embedding(0, 16), 5)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.page_id == "new-dim-page"));
        assert!(hits[0].chunk_text.contains("new-dim"));

        let mismatch = vector_search_chunks(pp, fake_embedding(0, 32), 5).await;
        assert!(mismatch.is_err());
    }

    #[tokio::test]
    async fn v2_clear_chunks_prevents_legacy_jsonl_reimport() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();
        fs::create_dir_all(p.join(".llm-wiki")).unwrap();
        let jsonl = serde_json::json!({
            "page_id": "legacy-page",
            "chunk_index": 0,
            "chunk_text": "old export",
            "heading_path": "H1",
            "vector": fake_embedding(0, 8),
        });
        fs::write(
            p.join(".llm-wiki").join("lancedb_export.jsonl"),
            format!("{jsonl}\n"),
        )
        .unwrap();

        vector_upsert_chunks(pp.clone(), "live-page".into(), make_chunks("live", 1, 8))
            .await
            .unwrap();
        vector_clear_chunks(pp.clone()).await.unwrap();
        assert_eq!(vector_count_chunks(pp).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn v2_rejects_non_finite_embeddings_and_marks_empty_jsonl_imported() {
        let p = tmp_project();
        let pp = p.to_string_lossy().to_string();
        fs::create_dir_all(p.join(".llm-wiki")).unwrap();
        fs::write(p.join(".llm-wiki").join("lancedb_export.jsonl"), "\nnot-json\n").unwrap();

        assert_eq!(vector_count_chunks(pp.clone()).await.unwrap(), 0);
        let conn = open_db(&pp).unwrap();
        let marker: Option<String> = conn
            .query_row(
                "SELECT value FROM vector_meta WHERE key = 'lancedb_jsonl_imported'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(marker.as_deref(), Some("0"));

        let mut bad = make_chunks("nan-page", 1, 4);
        bad[0].embedding[1] = f32::NAN;
        assert!(vector_upsert_chunks(pp.clone(), "nan-page".into(), bad)
            .await
            .is_err());
        assert!(vector_search_chunks(pp, vec![0.1, f32::INFINITY, 0.2, 0.3], 3)
            .await
            .is_err());
    }
}
