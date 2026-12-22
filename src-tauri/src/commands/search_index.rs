use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tantivy::collector::{Count, TopDocs};
use tantivy::query::{BooleanQuery, Occur, Query, TermQuery};
use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, Value, STORED, STRING,
};
use tantivy::tokenizer::{Token, TokenStream, Tokenizer};
use tantivy::{doc, Index, IndexReader, ReloadPolicy, TantivyDocument, Term};
use uuid::Uuid;
use walkdir::WalkDir;

use super::search::{extract_graph_links, extract_title, normalize_graph_alias};

const MAX_INDEXED_FILES: usize = 100_000;
const TOKENIZER_NAME: &str = "hybrid_cjk_code";
const TANTIVY_SCHEMA_VERSION: u32 = 1;

#[cfg(not(test))]
const SYNC_TTL: Duration = Duration::from_secs(2);
#[cfg(test)]
const SYNC_TTL: Duration = Duration::ZERO;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct IndexedPageMeta {
    pub path: String,
    pub abs_path: PathBuf,
    pub title: String,
    pub page_type: String,
    pub tags: Vec<String>,
    pub origin: Option<String>,
    pub sources: Vec<String>,
    pub links: Vec<String>,
    pub vector_id: Option<String>,
    pub stem: Option<String>,
    pub mtime_nanos: u128,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CachedPageMaps {
    pub pages: BTreeMap<String, IndexedPageMeta>,
    pub page_paths_by_vector_id: BTreeMap<String, String>,
    pub legacy_page_paths: BTreeMap<String, String>,
    pub reader_by_filename: HashMap<String, String>,
    pub reader_backlinks: HashMap<String, Vec<String>>,
    pub graph_adjacency: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone)]
pub(crate) struct SearchIndexSnapshot {
    pub candidates: Vec<String>,
    pub total_matched: usize,
    pub maps: Arc<CachedPageMaps>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WikiPageMetadataEntry {
    pub path: String,
    pub title: String,
    #[serde(rename = "type")]
    pub page_type: String,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub sources: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedIndexMeta {
    schema_version: u32,
    pages: BTreeMap<String, IndexedPageMeta>,
}

struct ProjectIndexState {
    index: Index,
    reader: IndexReader,
    path_field: Field,
    title_field: Field,
    path_text_field: Field,
    body_field: Field,
    pages: BTreeMap<String, IndexedPageMeta>,
    unreadable_files: HashMap<String, (u128, u64)>,
    cached_maps: Arc<CachedPageMaps>,
    meta_file: Option<PathBuf>,
    last_synced: Option<Instant>,
}

static PROJECT_INDEXES: OnceLock<Mutex<HashMap<String, Arc<Mutex<ProjectIndexState>>>>> =
    OnceLock::new();
static PROJECT_INIT_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

#[derive(Clone, Default)]
struct HybridCjkCodeTokenizer;

struct HybridTokenStream {
    tokens: Vec<Token>,
    index: usize,
}

impl TokenStream for HybridTokenStream {
    fn advance(&mut self) -> bool {
        if self.index < self.tokens.len() {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn token(&self) -> &Token {
        &self.tokens[self.index - 1]
    }

    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.index - 1]
    }
}

fn extract_hybrid_query_terms(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;

    while i < chars.len() {
        let (byte_start, ch) = chars[i];
        if is_cjk(ch) {
            let mut j = i;
            while j < chars.len() && is_cjk(chars[j].1) {
                j += 1;
            }
            if j - i == 1 {
                out.push(ch.to_string());
            } else {
                // For >=2-char CJK runs, emit bigrams only at query time so
                // high-frequency single chars ("的", "是") do not flood TopDocs.
                for k in i..(j - 1) {
                    let c1 = chars[k].1;
                    let c2 = chars[k + 1].1;
                    let mut bg = String::with_capacity(c1.len_utf8() + c2.len_utf8());
                    bg.push(c1);
                    bg.push(c2);
                    out.push(bg);
                }
            }
            i = j;
            continue;
        }

        if ch.is_alphanumeric() {
            let mut j = i;
            while j < chars.len()
                && (chars[j].1.is_alphanumeric()
                    || (is_code_word_char(chars[j].1) && j > i))
            {
                if is_cjk(chars[j].1) {
                    break;
                }
                j += 1;
            }
            let byte_end = if j < chars.len() {
                chars[j].0
            } else {
                text.len()
            };
            let raw = text[byte_start..byte_end].trim_matches(|c: char| !c.is_alphanumeric());
            if !raw.is_empty() {
                let lower = raw.to_lowercase();
                out.push(lower.clone());
                if lower.contains(['-', '_', '/', '.']) {
                    for part in lower.split(['-', '_', '/', '.']) {
                        if !part.is_empty()
                            && part != lower
                            && !(part.len() == 1 && part.is_ascii())
                        {
                            out.push(part.to_string());
                        }
                    }
                }
            }
            i = j;
            continue;
        }

        i += 1;
    }

    out
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

fn is_code_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')
}

fn extract_hybrid_terms(text: &str) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;

    while i < chars.len() {
        let (byte_start, ch) = chars[i];
        if is_cjk(ch) {
            let mut j = i;
            while j < chars.len() && is_cjk(chars[j].1) {
                j += 1;
            }
            for k in i..j {
                let (s, c1) = chars[k];
                let e1 = s + c1.len_utf8();
                out.push((c1.to_string(), s, e1));
                if k + 1 < j {
                    let (_, c2) = chars[k + 1];
                    let e2 = chars[k + 1].0 + c2.len_utf8();
                    let mut bg = String::with_capacity(c1.len_utf8() + c2.len_utf8());
                    bg.push(c1);
                    bg.push(c2);
                    out.push((bg, s, e2));
                }
            }
            i = j;
            continue;
        }

        if ch.is_alphanumeric() {
            let mut j = i;
            while j < chars.len()
                && (chars[j].1.is_alphanumeric()
                    || (is_code_word_char(chars[j].1) && j > i))
            {
                if is_cjk(chars[j].1) {
                    break;
                }
                j += 1;
            }
            let byte_end = if j < chars.len() {
                chars[j].0
            } else {
                text.len()
            };
            let raw = text[byte_start..byte_end]
                .trim_matches(|c: char| !c.is_alphanumeric());
            if !raw.is_empty() {
                let lower = raw.to_lowercase();
                out.push((lower.clone(), byte_start, byte_end));
                // Also split hyphen/underscore/slash/dot model numbers so both
                // `lm2596-5.0` and `lm2596` match accurately.
                if lower.contains(['-', '_', '/', '.']) {
                    for part in lower.split(['-', '_', '/', '.']) {
                        if !part.is_empty()
                            && part != lower
                            && !(part.len() == 1 && part.is_ascii())
                        {
                            out.push((part.to_string(), byte_start, byte_end));
                        }
                    }
                }
            }
            i = j;
            continue;
        }

        i += 1;
    }

    out
}

impl Tokenizer for HybridCjkCodeTokenizer {
    type TokenStream<'a> = HybridTokenStream;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> Self::TokenStream<'a> {
        let terms = extract_hybrid_terms(text);
        let tokens = terms
            .into_iter()
            .enumerate()
            .map(|(pos, (text, offset_from, offset_to))| Token {
                offset_from,
                offset_to,
                position: pos,
                text,
                position_length: 1,
            })
            .collect();
        HybridTokenStream { tokens, index: 0 }
    }
}

fn build_schema() -> (Schema, Field, Field, Field, Field) {
    let mut builder = Schema::builder();
    let text_indexing = TextFieldIndexing::default()
        .set_tokenizer(TOKENIZER_NAME)
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let text_options = TextOptions::default().set_indexing_options(text_indexing);

    let path_field = builder.add_text_field("path", STRING | STORED);
    let title_field = builder.add_text_field("title", text_options.clone());
    let path_text_field = builder.add_text_field("path_text", text_options.clone());
    let body_field = builder.add_text_field("body", text_options);
    (
        builder.build(),
        path_field,
        title_field,
        path_text_field,
        body_field,
    )
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_string()
}

fn relative_to_project(project_path: &str, full_path: &Path) -> String {
    let base = Path::new(project_path);
    full_path
        .strip_prefix(base)
        .map(|p| normalize_path(&p.to_string_lossy()))
        .unwrap_or_else(|_| normalize_path(&full_path.to_string_lossy()))
}

fn vector_page_id(relative_path: &str) -> Option<String> {
    let normalized = normalize_path(relative_path);
    let without_prefix = normalized.strip_prefix("wiki/")?;
    let without_ext = without_prefix
        .strip_suffix(".md")
        .or_else(|| without_prefix.strip_suffix(".MD"))?;
    (!without_ext.is_empty()).then(|| without_ext.to_string())
}

fn parse_frontmatter_metadata(
    content: &str,
    rel_path: &str,
    file_name: &str,
) -> (String, Vec<String>, Option<String>, Vec<String>) {
    let mut page_type: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut origin: Option<String> = None;
    let mut sources: Vec<String> = Vec::new();

    let normalized = content.replace("\r\n", "\n");
    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end_idx) = rest.find("\n---") {
            let fm = &rest[..end_idx];
            let mut in_sources_block = false;
            let mut in_tags_block = false;
            for raw_line in fm.lines() {
                let trimmed = raw_line.trim();
                let is_indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');

                if in_sources_block {
                    if is_indented || trimmed.starts_with("- ") {
                        if let Some(item) = trimmed.strip_prefix("- ") {
                            let val = item.trim().trim_matches('"').trim_matches('\'').trim();
                            if !val.is_empty() {
                                sources.push(val.to_string());
                            }
                        }
                        continue;
                    } else if !trimmed.is_empty() {
                        in_sources_block = false;
                    }
                }
                if in_tags_block {
                    if is_indented || trimmed.starts_with("- ") {
                        if let Some(item) = trimmed.strip_prefix("- ") {
                            let val = item.trim().trim_matches('"').trim_matches('\'').trim();
                            if !val.is_empty() {
                                tags.push(val.to_string());
                            }
                        }
                        continue;
                    } else if !trimmed.is_empty() {
                        in_tags_block = false;
                    }
                }

                if let Some(v) = trimmed.strip_prefix("type:") {
                    let cleaned = v.trim().trim_matches('"').trim_matches('\'').to_lowercase();
                    if !cleaned.is_empty() {
                        page_type = Some(cleaned);
                    }
                } else if let Some(v) = trimmed.strip_prefix("origin:") {
                    let cleaned = v.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !cleaned.is_empty() {
                        origin = Some(cleaned);
                    }
                } else if let Some(v) = trimmed.strip_prefix("tags:") {
                    let val = v.trim();
                    if val.starts_with('[') && val.ends_with(']') {
                        for item in val[1..val.len() - 1].split(',') {
                            let t = item.trim().trim_matches('"').trim_matches('\'').trim();
                            if !t.is_empty() {
                                tags.push(t.to_string());
                            }
                        }
                    } else if val.is_empty() {
                        in_tags_block = true;
                    }
                } else if let Some(v) = trimmed.strip_prefix("sources:") {
                    let val = v.trim();
                    if val.starts_with('[') && val.ends_with(']') {
                        for item in val[1..val.len() - 1].split(',') {
                            let s = item.trim().trim_matches('"').trim_matches('\'').trim();
                            if !s.is_empty() {
                                sources.push(s.to_string());
                            }
                        }
                    } else if val.is_empty() {
                        in_sources_block = true;
                    } else {
                        let s = val.trim_matches('"').trim_matches('\'').trim();
                        if !s.is_empty() {
                            sources.push(s.to_string());
                        }
                    }
                }
            }
        }
    }

    let resolved_type = page_type.unwrap_or_else(|| infer_wiki_type_from_path(rel_path, file_name));
    (resolved_type, tags, origin, sources)
}

fn infer_wiki_type_from_path(rel_path: &str, file_name: &str) -> String {
    if file_name.eq_ignore_ascii_case("overview.md") {
        return "overview".to_string();
    }
    let norm = normalize_path(rel_path).to_lowercase();
    let after_wiki = norm.strip_prefix("wiki/").unwrap_or(&norm);
    if let Some((folder, _)) = after_wiki.split_once('/') {
        match folder {
            "entities" => return "entity".to_string(),
            "concepts" => return "concept".to_string(),
            "sources" => return "source".to_string(),
            "synthesis" | "syntheses" => return "synthesis".to_string(),
            "findings" => return "finding".to_string(),
            "theses" => return "thesis".to_string(),
            "methodologies" => return "methodology".to_string(),
            "comparisons" => return "comparison".to_string(),
            "queries" => return "query".to_string(),
            _ => {}
        }
    }
    "other".to_string()
}

fn rebuild_cached_maps(pages: &BTreeMap<String, IndexedPageMeta>) -> Arc<CachedPageMaps> {
    let mut page_paths_by_vector_id = BTreeMap::new();
    let mut legacy_stem_candidates = BTreeMap::<String, Vec<String>>::new();
    let mut reader_by_filename = HashMap::<String, String>::with_capacity(pages.len());
    let mut aliases = HashMap::<String, String>::with_capacity(pages.len() * 4);

    for (norm, meta) in pages {
        if let Some(vid) = &meta.vector_id {
            page_paths_by_vector_id.insert(vid.clone(), meta.path.clone());
        }
        if let Some(stem) = &meta.stem {
            legacy_stem_candidates
                .entry(stem.clone())
                .or_default()
                .push(meta.path.clone());
        }
        if let Some(fname) = Path::new(norm.as_str()).file_name().and_then(|s| s.to_str()) {
            // Preserve first-match semantics of BTreeMap::keys().find(...)
            reader_by_filename
                .entry(fname.to_string())
                .or_insert_with(|| norm.clone());
        }

        let wiki_relative = meta.path.strip_prefix("wiki/").unwrap_or(&meta.path);
        let stem_str = meta.stem.as_deref().unwrap_or("");
        for alias in [meta.path.as_str(), wiki_relative, stem_str, meta.title.as_str()] {
            if !alias.is_empty() {
                aliases.insert(normalize_graph_alias(alias), norm.clone());
            }
        }
    }

    let legacy_page_paths = legacy_stem_candidates
        .into_iter()
        .filter_map(|(stem, paths)| (paths.len() == 1).then(|| (stem, paths[0].clone())))
        .collect();

    // Precompute O(1) reader backlinks and undirected graph adjacency
    let mut reader_backlinks_sets = HashMap::<String, BTreeSet<String>>::new();
    let mut adjacency_sets = HashMap::<String, BTreeSet<String>>::new();

    for (source, meta) in pages {
        for link in &meta.links {
            // Reader exact/filename backlinks
            let trimmed = link.trim().replace('\\', "/");
            let reader_target = if trimmed.contains('/') {
                pages.contains_key(&trimmed).then_some(trimmed.as_str())
            } else {
                let fname = if trimmed.ends_with(".md") {
                    trimmed
                } else {
                    format!("{trimmed}.md")
                };
                reader_by_filename.get(&fname).map(String::as_str)
            };
            if let Some(target) = reader_target {
                if target != source.as_str() {
                    reader_backlinks_sets
                        .entry(target.to_string())
                        .or_default()
                        .insert(source.clone());
                }
            }

            // Undirected search graph adjacency
            if let Some(target) = aliases.get(&normalize_graph_alias(link)) {
                if source != target {
                    adjacency_sets
                        .entry(source.clone())
                        .or_default()
                        .insert(target.clone());
                    adjacency_sets
                        .entry(target.clone())
                        .or_default()
                        .insert(source.clone());
                }
            }
        }
    }

    let reader_backlinks = reader_backlinks_sets
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();
    let graph_adjacency = adjacency_sets
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    Arc::new(CachedPageMaps {
        pages: pages.clone(),
        page_paths_by_vector_id,
        legacy_page_paths,
        reader_by_filename,
        reader_backlinks,
        graph_adjacency,
    })
}

fn tantivy_dir_for_project(project_path: &str) -> PathBuf {
    Path::new(project_path).join(".llm-wiki").join("tantivy")
}

fn save_persisted_meta(meta_file: &Path, pages: &BTreeMap<String, IndexedPageMeta>) {
    let payload = PersistedIndexMeta {
        schema_version: TANTIVY_SCHEMA_VERSION,
        pages: pages.clone(),
    };
    let Ok(bytes) = serde_json::to_vec(&payload) else {
        return;
    };
    let tmp = meta_file.with_extension(format!("json.tmp.{}", Uuid::new_v4().simple()));
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, meta_file);
    }
}

fn is_safe_relative_page_path(rel: &str) -> bool {
    let p = Path::new(rel);
    if rel.is_empty() || p.is_absolute() {
        return false;
    }
    p.components().all(|c| matches!(c, Component::Normal(_)))
}

fn load_persisted_meta(
    meta_file: &Path,
    project_path: &str,
) -> Option<BTreeMap<String, IndexedPageMeta>> {
    let raw = fs::read(meta_file).ok()?;
    let mut parsed: PersistedIndexMeta = serde_json::from_slice(&raw).ok()?;
    if parsed.schema_version != TANTIVY_SCHEMA_VERSION {
        return None;
    }
    // Always re-bind abs_path to the current project root so moving/renaming a
    // vault directory or syncing .llm-wiki across machines never leaves stale
    // absolute paths in memory. Reject unsafe absolute or `..` paths.
    let base = Path::new(project_path);
    parsed.pages.retain(|_, meta| {
        if !is_safe_relative_page_path(&meta.path) {
            return false;
        }
        meta.abs_path = base.join(&meta.path);
        true
    });
    Some(parsed.pages)
}

fn open_or_create_project_state(project_path: &str) -> Result<ProjectIndexState, String> {
    let (schema, path_field, title_field, path_text_field, body_field) = build_schema();
    let tantivy_dir = tantivy_dir_for_project(project_path);
    let meta_path = tantivy_dir.join("meta_v1.json");

    let mut pages = BTreeMap::new();
    let mut meta_file: Option<PathBuf> = None;

    let index = if let Some(loaded_pages) = load_persisted_meta(&meta_path, project_path) {
        match Index::open_in_dir(&tantivy_dir) {
            Ok(existing_index) => {
                pages = loaded_pages;
                meta_file = Some(meta_path.clone());
                existing_index
            }
            Err(_) => {
                let _ = fs::remove_dir_all(&tantivy_dir);
                if fs::create_dir_all(&tantivy_dir).is_ok() {
                    match Index::create_in_dir(&tantivy_dir, schema.clone()) {
                        Ok(created) => {
                            meta_file = Some(meta_path.clone());
                            created
                        }
                        Err(_) => Index::create_in_ram(schema),
                    }
                } else {
                    Index::create_in_ram(schema)
                }
            }
        }
    } else {
        let _ = fs::remove_dir_all(&tantivy_dir);
        if fs::create_dir_all(&tantivy_dir).is_ok() {
            match Index::create_in_dir(&tantivy_dir, schema.clone()) {
                Ok(created) => {
                    meta_file = Some(meta_path.clone());
                    created
                }
                Err(_) => Index::create_in_ram(schema),
            }
        } else {
            Index::create_in_ram(schema)
        }
    };

    index
        .tokenizers()
        .register(TOKENIZER_NAME, HybridCjkCodeTokenizer);
    let reader = index
        .reader_builder()
        .reload_policy(ReloadPolicy::Manual)
        .try_into()
        .map_err(|e| format!("Failed to create search index reader: {e}"))?;

    let cached_maps = if pages.is_empty() {
        Arc::new(CachedPageMaps::default())
    } else {
        rebuild_cached_maps(&pages)
    };

    let mut state = ProjectIndexState {
        index,
        reader,
        path_field,
        title_field,
        path_text_field,
        body_field,
        pages,
        unreadable_files: HashMap::new(),
        cached_maps,
        meta_file,
        last_synced: None,
    };
    sync_state_with_disk(&mut state, project_path)?;
    Ok(state)
}

fn file_mtime_nanos(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn sync_state_with_disk(state: &mut ProjectIndexState, project_path: &str) -> Result<(), String> {
    if let Some(last) = state.last_synced {
        if last.elapsed() < SYNC_TTL {
            return Ok(());
        }
    }

    let wiki_root = Path::new(project_path).join("wiki");
    let mut seen_paths = HashSet::with_capacity(state.pages.len().max(64));
    let mut changed: Vec<(String, PathBuf, u128, u64)> = Vec::new();

    if wiki_root.exists() {
        let mut count = 0usize;
        for entry in WalkDir::new(&wiki_root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file()
                || !entry
                    .path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            {
                continue;
            }
            count += 1;
            if count > MAX_INDEXED_FILES {
                eprintln!(
                    "[SearchIndex] stopped indexing '{}' after {} markdown files",
                    project_path, MAX_INDEXED_FILES
                );
                break;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let rel = relative_to_project(project_path, entry.path());
            let norm = normalize_path(&rel);
            let mtime_nanos = file_mtime_nanos(&meta);
            let size = meta.len();
            seen_paths.insert(norm.clone());

            let unchanged = state
                .pages
                .get(&norm)
                .is_some_and(|p| {
                    p.mtime_nanos == mtime_nanos
                        && p.size == size
                        && p.abs_path == entry.path()
                })
                || (!state.pages.contains_key(&norm)
                    && state.unreadable_files.get(&norm) == Some(&(mtime_nanos, size)));
            if !unchanged {
                changed.push((norm, entry.path().to_path_buf(), mtime_nanos, size));
            }
        }
    }

    state
        .unreadable_files
        .retain(|k, _| seen_paths.contains(k));

    let removed: Vec<String> = state
        .pages
        .keys()
        .filter(|k| !seen_paths.contains(*k))
        .cloned()
        .collect();

    if changed.is_empty() && removed.is_empty() {
        state.last_synced = Some(Instant::now());
        return Ok(());
    }

    let mut writer = state
        .index
        .writer::<TantivyDocument>(15_000_000)
        .map_err(|e| format!("Failed to acquire search writer: {e}"))?;

    let mut did_mutate = !removed.is_empty();
    for norm in &removed {
        writer.delete_term(Term::from_field_text(state.path_field, norm));
        state.pages.remove(norm);
    }

    for (norm, abs_path, mtime_nanos, size) in changed {
        let Ok(content) = fs::read_to_string(&abs_path) else {
            state
                .unreadable_files
                .insert(norm.clone(), (mtime_nanos, size));
            if state.pages.remove(&norm).is_some() {
                writer.delete_term(Term::from_field_text(state.path_field, &norm));
                did_mutate = true;
            }
            continue;
        };
        state.unreadable_files.remove(&norm);
        did_mutate = true;
        let file_name = abs_path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        let title = extract_title(&content, file_name);
        let (page_type, tags, origin, sources) =
            parse_frontmatter_metadata(&content, &norm, file_name);
        let links = extract_graph_links(&content);
        let vector_id = vector_page_id(&norm);
        let stem = abs_path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(ToString::to_string);

        writer.delete_term(Term::from_field_text(state.path_field, &norm));
        writer
            .add_document(doc!(
                state.path_field => norm.as_str(),
                state.title_field => title.as_str(),
                state.path_text_field => norm.as_str(),
                state.body_field => content.as_str(),
            ))
            .map_err(|e| format!("Failed to add document to index: {e}"))?;

        state.pages.insert(
            norm.clone(),
            IndexedPageMeta {
                path: norm,
                abs_path,
                title,
                page_type,
                tags,
                origin,
                sources,
                links,
                vector_id,
                stem,
                mtime_nanos,
                size,
            },
        );
    }

    if did_mutate {
        writer
            .commit()
            .map_err(|e| format!("Failed to commit search index: {e}"))?;
        state
            .reader
            .reload()
            .map_err(|e| format!("Failed to reload search index: {e}"))?;
        state.cached_maps = rebuild_cached_maps(&state.pages);
        if let Some(ref meta_file) = state.meta_file {
            save_persisted_meta(meta_file, &state.pages);
        }
    }
    state.last_synced = Some(Instant::now());
    Ok(())
}

fn project_index_key(project_path: &str) -> String {
    let resolved = fs::canonicalize(project_path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| project_path.to_string());
    normalize_path(&resolved).trim_end_matches('/').to_string()
}

pub(crate) fn invalidate_project_index_for_path(path: &Path) {
    crate::api_server::invalidate_graph_cache_for_path(path);
    let Some(registry) = PROJECT_INDEXES.get() else {
        return;
    };
    let norm_raw = normalize_path(&path.to_string_lossy());
    let norm_canon = fs::canonicalize(path)
        .ok()
        .map(|p| normalize_path(&p.to_string_lossy()));
    let matches_prefix = |target: &str, prefix: &str| {
        let p = prefix.trim_end_matches('/');
        target == p || target.starts_with(&format!("{p}/"))
    };
    let handles: Vec<Arc<Mutex<ProjectIndexState>>> = {
        let Ok(guard) = registry.lock() else {
            return;
        };
        guard
            .iter()
            .filter(|(proj_key, _)| {
                matches_prefix(&norm_raw, proj_key)
                    || norm_canon
                        .as_deref()
                        .is_some_and(|ct| matches_prefix(ct, proj_key))
            })
            .map(|(_, h)| Arc::clone(h))
            .collect()
    };
    for handle in handles {
        if let Ok(mut state) = handle.lock() {
            state.last_synced = None;
        }
    }
}

fn get_or_init_project_index(project_path: &str) -> Result<Arc<Mutex<ProjectIndexState>>, String> {
    let key = project_index_key(project_path);
    let registry = PROJECT_INDEXES.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let guard = registry
            .lock()
            .map_err(|_| "Search index registry lock poisoned".to_string())?;
        if let Some(existing) = guard.get(&key) {
            return Ok(Arc::clone(existing));
        }
    }

    // Per-project singleflight guard: prevents concurrent startup calls
    // (list_wiki_page_metadata + search + graph) from building the same index twice.
    let init_locks = PROJECT_INIT_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let project_init_lock = {
        let mut locks = init_locks
            .lock()
            .map_err(|_| "Search index init lock map poisoned".to_string())?;
        Arc::clone(
            locks
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    };
    let _init_guard = project_init_lock
        .lock()
        .map_err(|_| "Project search index init lock poisoned".to_string())?;

    {
        let guard = registry
            .lock()
            .map_err(|_| "Search index registry lock poisoned".to_string())?;
        if let Some(existing) = guard.get(&key) {
            return Ok(Arc::clone(existing));
        }
    }

    let created = Arc::new(Mutex::new(open_or_create_project_state(project_path)?));
    let mut guard = registry
        .lock()
        .map_err(|_| "Search index registry lock poisoned".to_string())?;
    if guard.len() >= 16 && !guard.contains_key(&key) {
        guard.clear();
    }
    Ok(Arc::clone(guard.entry(key).or_insert(created)))
}

pub(crate) fn sync_and_get_cached_maps(project_path: &str) -> Result<Arc<CachedPageMaps>, String> {
    let handle = get_or_init_project_index(project_path)?;
    let mut state = handle
        .lock()
        .map_err(|_| "Project search index lock poisoned".to_string())?;
    sync_state_with_disk(&mut state, project_path)?;
    Ok(Arc::clone(&state.cached_maps))
}

#[tauri::command]
pub async fn list_wiki_page_metadata(
    project_path: String,
) -> Result<Vec<WikiPageMetadataEntry>, String> {
    tokio::task::spawn_blocking(move || {
        let maps = sync_and_get_cached_maps(&project_path)?;
        let base = Path::new(&project_path);
        let mut out = Vec::with_capacity(maps.pages.len());
        for meta in maps.pages.values() {
            let file_name = meta
                .abs_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if file_name.eq_ignore_ascii_case("index.md")
                || file_name.eq_ignore_ascii_case("log.md")
            {
                continue;
            }
            let abs_str = normalize_path(&base.join(&meta.path).to_string_lossy());
            out.push(WikiPageMetadataEntry {
                path: abs_str,
                title: meta.title.clone(),
                page_type: meta.page_type.clone(),
                tags: meta.tags.clone(),
                origin: meta.origin.clone(),
                sources: meta.sources.clone(),
            });
        }
        Ok(out)
    })
    .await
    .map_err(|e| format!("list_wiki_page_metadata worker failed: {e}"))?
}

pub(crate) fn sync_and_query_candidates(
    project_path: &str,
    query: &str,
    effective_tokens: &[String],
    max_candidates: usize,
) -> Result<SearchIndexSnapshot, String> {
    let handle = get_or_init_project_index(project_path)?;
    let mut state = handle
        .lock()
        .map_err(|_| "Project search index lock poisoned".to_string())?;
    sync_state_with_disk(&mut state, project_path)?;

    let mut candidate_set = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut total_matched = 0usize;

    // 1) Fast Tantivy inverted-index lookup across path_text, title, and body.
    let mut raw_terms = extract_hybrid_query_terms(query);
    for tok in effective_tokens {
        let lower = tok.to_lowercase();
        if !lower.is_empty() {
            // Skip single CJK characters when the query already has multi-char
            // CJK bigrams so common single characters do not flood TopDocs.
            let is_single_cjk = lower.chars().count() == 1 && lower.chars().all(is_cjk);
            if !is_single_cjk || raw_terms.is_empty() {
                raw_terms.push(lower);
            }
        }
    }
    raw_terms.sort();
    raw_terms.dedup();

    let limit = max_candidates.max(200);
    let mut tantivy_returned = 0usize;
    if !raw_terms.is_empty() && !state.pages.is_empty() {
        let searcher = state.reader.searcher();
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for term in &raw_terms {
            for field in [state.path_text_field, state.title_field, state.body_field] {
                clauses.push((
                    Occur::Should,
                    Box::new(TermQuery::new(
                        Term::from_field_text(field, term),
                        IndexRecordOption::WithFreqs,
                    )),
                ));
            }
        }
        let bool_query = BooleanQuery::new(clauses);
        if let Ok((top_docs, matched_count)) =
            searcher.search(&bool_query, &(TopDocs::with_limit(limit), Count))
        {
            total_matched = matched_count;
            for (_score, addr) in top_docs {
                if let Ok(doc) = searcher.doc::<TantivyDocument>(addr) {
                    if let Some(path) = doc
                        .get_first(state.path_field)
                        .and_then(|v| v.as_str())
                    {
                        if candidate_set.insert(path.to_string()) {
                            candidates.push(path.to_string());
                        }
                    }
                }
            }
            tantivy_returned = candidates.len();
        }
    }

    // 2) Bounded metadata-only fallback for filename stem/title substring matches
    //    (handles partial prefixes/punctuation without pulling all 100k docs into
    //    synchronous disk reads when queries contain common path segments like "wiki"/"md").
    let query_lower = query.trim().to_lowercase();
    if !query_lower.is_empty() && candidates.len() < limit {
        let fallback_tokens: Vec<&str> = effective_tokens
            .iter()
            .map(String::as_str)
            .filter(|t| t.chars().count() >= 2)
            .collect();
        let remaining_slots = limit.saturating_sub(candidates.len());
        let mut exact_matches = Vec::new();
        let mut token_matches = Vec::new();
        for (norm, meta) in &state.pages {
            if candidate_set.contains(norm) {
                continue;
            }
            let stem_lower = meta
                .stem
                .as_deref()
                .unwrap_or_default()
                .to_lowercase();
            let title_lower = meta.title.to_lowercase();
            if stem_lower.contains(&query_lower) || title_lower.contains(&query_lower) {
                exact_matches.push(norm.clone());
            } else if token_matches.len() < remaining_slots
                && fallback_tokens
                    .iter()
                    .any(|t| stem_lower.contains(t) || title_lower.contains(t))
            {
                token_matches.push(norm.clone());
            }
        }
        let extra_matches = exact_matches.len().saturating_add(token_matches.len());
        for norm in exact_matches.into_iter().chain(token_matches) {
            if candidates.len() >= limit {
                break;
            }
            if candidate_set.insert(norm.clone()) {
                candidates.push(norm);
            }
        }
        if total_matched <= tantivy_returned {
            total_matched = total_matched.saturating_add(extra_matches);
        } else {
            total_matched = total_matched.max(candidates.len());
        }
    }

    Ok(SearchIndexSnapshot {
        candidates,
        total_matched,
        maps: Arc::clone(&state.cached_maps),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn cjk_query_terms_emit_bigrams_only_for_multi_char_runs() {
        let terms = extract_hybrid_query_terms("反激变压器设计 SW1121");
        assert!(terms.contains(&"反激".to_string()));
        assert!(terms.contains(&"变压".to_string()));
        assert!(terms.contains(&"sw1121".to_string()));
        assert!(!terms.contains(&"反".to_string()));
        assert!(!terms.contains(&"的".to_string()));

        let single = extract_hybrid_query_terms("压");
        assert_eq!(single, vec!["压".to_string()]);
    }

    #[test]
    fn persisted_tantivy_index_reloads_and_bounds_fallback_count() {
        let root = std::env::temp_dir().join(format!("llm-wiki-search-idx-{}", Uuid::new_v4()));
        let concepts = root.join("wiki").join("concepts");
        fs::create_dir_all(&concepts).unwrap();
        fs::write(
            concepts.join("sw1121-flyback.md"),
            "---\ntitle: SW1121 Flyback Controller\n---\n# SW1121\nQR flyback spec.\n",
        )
        .unwrap();
        fs::write(
            concepts.join("atq18-core.md"),
            "---\ntitle: ATQ18 Transformer Core\n---\n# ATQ18\nCore spec.\n",
        )
        .unwrap();

        let pp = root.to_string_lossy().to_string();
        let snap1 = sync_and_query_candidates(&pp, "SW1121", &["sw1121".into()], 20).unwrap();
        assert_eq!(snap1.candidates.len(), 1);
        assert_eq!(snap1.total_matched, 1);
        assert!(tantivy_dir_for_project(&pp).join("meta_v1.json").is_file());

        // Common path word "wiki" should NOT pull every page via metadata fallback.
        let snap_wiki = sync_and_query_candidates(&pp, "wiki", &["wiki".into()], 20).unwrap();
        assert!(snap_wiki.total_matched <= snap_wiki.maps.pages.len());

        // Evict in-memory handle and reopen from persisted on-disk Tantivy index.
        if let Some(reg) = PROJECT_INDEXES.get() {
            if let Ok(mut guard) = reg.lock() {
                guard.remove(&project_index_key(&pp));
            }
        }
        let snap2 = sync_and_query_candidates(&pp, "ATQ18", &["atq18".into()], 20).unwrap();
        assert_eq!(snap2.candidates.len(), 1);
        assert_eq!(snap2.total_matched, 1);

        // Move/rename the vault directory (preserving file mtime/size) and verify
        // re-bound abs_path still resolves to readable files on disk.
        let moved_root =
            std::env::temp_dir().join(format!("llm-wiki-search-idx-moved-{}", Uuid::new_v4()));
        fs::rename(&root, &moved_root).unwrap();
        let moved_pp = moved_root.to_string_lossy().to_string();
        let snap_moved =
            sync_and_query_candidates(&moved_pp, "SW1121", &["sw1121".into()], 20).unwrap();
        assert_eq!(snap_moved.candidates.len(), 1);
        let moved_meta = snap_moved
            .maps
            .pages
            .get(&snap_moved.candidates[0])
            .expect("moved page meta");
        assert!(
            moved_meta.abs_path.starts_with(&moved_root) && moved_meta.abs_path.is_file(),
            "abs_path must re-bind to moved vault root: {:?}",
            moved_meta.abs_path
        );

        let _ = fs::remove_dir_all(&moved_root);
    }

    #[test]
    fn model_number_splits_skip_single_ascii_noise_and_unreadable_md_is_negatively_cached() {
        let terms = extract_hybrid_query_terms("SW3518-S LM2596-5.0");
        assert!(terms.contains(&"sw3518-s".to_string()));
        assert!(terms.contains(&"sw3518".to_string()));
        assert!(!terms.contains(&"s".to_string()));

        assert!(!is_safe_relative_page_path("../outside.md"));
        assert!(!is_safe_relative_page_path("/etc/passwd"));
        assert!(is_safe_relative_page_path("wiki/concepts/sw3518.md"));

        let root = std::env::temp_dir().join(format!("llm-wiki-unreadable-{}", Uuid::new_v4()));
        let concepts = root.join("wiki").join("concepts");
        fs::create_dir_all(&concepts).unwrap();
        fs::write(concepts.join("good.md"), "# Good Page\nSW3518S").unwrap();
        fs::write(concepts.join("broken.md"), [0xff_u8, 0xfe, 0xfd]).unwrap();

        let pp = root.to_string_lossy().to_string();
        let meta_path = tantivy_dir_for_project(&pp).join("meta_v1.json");
        let snap1 = sync_and_query_candidates(&pp, "SW3518S", &["sw3518s".into()], 10).unwrap();
        assert_eq!(snap1.candidates.len(), 1);
        let mtime1 = fs::metadata(&meta_path).unwrap().modified().unwrap();

        // Second sync sees unchanged unreadable file in negative cache and avoids rewriting meta_v1.json.
        std::thread::sleep(Duration::from_millis(20));
        let snap2 = sync_and_query_candidates(&pp, "SW3518S", &["sw3518s".into()], 10).unwrap();
        assert_eq!(snap2.candidates.len(), 1);
        let mtime2 = fs::metadata(&meta_path).unwrap().modified().unwrap();
        assert_eq!(mtime1, mtime2);

        let _ = fs::remove_dir_all(&root);
    }
}
