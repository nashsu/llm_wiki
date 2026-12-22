use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, TermQuery};
use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, Value, STORED, STRING,
};
use tantivy::tokenizer::{Token, TokenStream, Tokenizer};
use tantivy::{doc, Index, IndexReader, ReloadPolicy, TantivyDocument, Term};
use walkdir::WalkDir;

use super::search::{extract_graph_links, extract_title};

const MAX_INDEXED_FILES: usize = 10_000;
const TOKENIZER_NAME: &str = "hybrid_cjk_code";

#[derive(Debug, Clone)]
pub(crate) struct IndexedPageMeta {
    pub path: String,
    pub abs_path: PathBuf,
    pub title: String,
    pub links: Vec<String>,
    pub vector_id: Option<String>,
    pub stem: Option<String>,
    pub mtime_nanos: u128,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct SearchIndexSnapshot {
    pub candidates: Vec<String>,
    pub pages: BTreeMap<String, IndexedPageMeta>,
    pub page_paths_by_vector_id: BTreeMap<String, String>,
    pub legacy_page_paths: BTreeMap<String, String>,
}

struct ProjectIndexState {
    index: Index,
    reader: IndexReader,
    path_field: Field,
    title_field: Field,
    path_text_field: Field,
    body_field: Field,
    pages: BTreeMap<String, IndexedPageMeta>,
}

static PROJECT_INDEXES: OnceLock<Mutex<HashMap<String, Arc<Mutex<ProjectIndexState>>>>> =
    OnceLock::new();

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
                        if !part.is_empty() && part != lower {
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

fn open_or_create_project_state(project_path: &str) -> Result<ProjectIndexState, String> {
    let (schema, path_field, title_field, path_text_field, body_field) = build_schema();
    // Use an in-memory Tantivy index backed by incremental disk metadata sync.
    // This avoids cross-process file lock conflicts on `.llm-wiki/` while keeping
    // startup instant and indexing purely incremental per changed markdown file.
    let index = Index::create_in_ram(schema);
    index
        .tokenizers()
        .register(TOKENIZER_NAME, HybridCjkCodeTokenizer);
    let reader = index
        .reader_builder()
        .reload_policy(ReloadPolicy::Manual)
        .try_into()
        .map_err(|e| format!("Failed to create search index reader: {e}"))?;

    let mut state = ProjectIndexState {
        index,
        reader,
        path_field,
        title_field,
        path_text_field,
        body_field,
        pages: BTreeMap::new(),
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
    let wiki_root = Path::new(project_path).join("wiki");
    let mut seen_paths = HashSet::new();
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
                .is_some_and(|p| p.mtime_nanos == mtime_nanos && p.size == size);
            if !unchanged {
                changed.push((norm, entry.path().to_path_buf(), mtime_nanos, size));
            }
        }
    }

    let removed: Vec<String> = state
        .pages
        .keys()
        .filter(|k| !seen_paths.contains(*k))
        .cloned()
        .collect();

    if changed.is_empty() && removed.is_empty() {
        return Ok(());
    }

    let mut writer = state
        .index
        .writer::<TantivyDocument>(15_000_000)
        .map_err(|e| format!("Failed to acquire search writer: {e}"))?;

    for norm in &removed {
        writer.delete_term(Term::from_field_text(state.path_field, norm));
        state.pages.remove(norm);
    }

    for (norm, abs_path, mtime_nanos, size) in changed {
        let Ok(content) = fs::read_to_string(&abs_path) else {
            writer.delete_term(Term::from_field_text(state.path_field, &norm));
            state.pages.remove(&norm);
            continue;
        };
        let file_name = abs_path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        let title = extract_title(&content, file_name);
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
                links,
                vector_id,
                stem,
                mtime_nanos,
                size,
            },
        );
    }

    writer
        .commit()
        .map_err(|e| format!("Failed to commit search index: {e}"))?;
    state
        .reader
        .reload()
        .map_err(|e| format!("Failed to reload search index: {e}"))?;
    Ok(())
}

fn get_or_init_project_index(project_path: &str) -> Result<Arc<Mutex<ProjectIndexState>>, String> {
    let key = normalize_path(project_path);
    let registry = PROJECT_INDEXES.get_or_init(|| Mutex::new(HashMap::new()));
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

pub(crate) fn sync_and_list_pages(
    project_path: &str,
) -> Result<BTreeMap<String, IndexedPageMeta>, String> {
    let handle = get_or_init_project_index(project_path)?;
    let mut state = handle
        .lock()
        .map_err(|_| "Project search index lock poisoned".to_string())?;
    sync_state_with_disk(&mut state, project_path)?;
    Ok(state.pages.clone())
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

    // 1) Fast Tantivy inverted-index lookup across path_text, title, and body.
    let mut raw_terms = Vec::new();
    for (term, _, _) in extract_hybrid_terms(query) {
        raw_terms.push(term);
    }
    for tok in effective_tokens {
        let lower = tok.to_lowercase();
        if !lower.is_empty() {
            raw_terms.push(lower);
        }
    }
    raw_terms.sort();
    raw_terms.dedup();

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
        let limit = max_candidates.max(80);
        if let Ok(top_docs) = searcher.search(&bool_query, &TopDocs::with_limit(limit)) {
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
        }
    }

    // 2) Metadata-only fallback for filename/title substring matches (handles
    //    partial prefixes or punctuation-heavy queries with zero disk reads).
    let query_lower = query.trim().to_lowercase();
    if !query_lower.is_empty() {
        for (norm, meta) in &state.pages {
            if candidate_set.contains(norm) {
                continue;
            }
            let path_lower = norm.to_lowercase();
            let title_lower = meta.title.to_lowercase();
            if path_lower.contains(&query_lower)
                || title_lower.contains(&query_lower)
                || effective_tokens
                    .iter()
                    .any(|t| !t.is_empty() && (path_lower.contains(t) || title_lower.contains(t)))
            {
                candidate_set.insert(norm.clone());
                candidates.push(norm.clone());
            }
        }
    }

    // Build lookup maps directly from cached metadata (zero disk I/O).
    let mut page_paths_by_vector_id = BTreeMap::new();
    let mut legacy_stem_candidates = BTreeMap::<String, Vec<String>>::new();
    for meta in state.pages.values() {
        if let Some(vid) = &meta.vector_id {
            page_paths_by_vector_id.insert(vid.clone(), meta.path.clone());
        }
        if let Some(stem) = &meta.stem {
            legacy_stem_candidates
                .entry(stem.clone())
                .or_default()
                .push(meta.path.clone());
        }
    }
    let legacy_page_paths = legacy_stem_candidates
        .into_iter()
        .filter_map(|(stem, paths)| (paths.len() == 1).then(|| (stem, paths[0].clone())))
        .collect();

    Ok(SearchIndexSnapshot {
        candidates,
        pages: state.pages.clone(),
        page_paths_by_vector_id,
        legacy_page_paths,
    })
}
