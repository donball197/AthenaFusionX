use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use tree_sitter::{Language, Query, QueryError};

/// Compiled-query cache, keyed on (tag + grammar fingerprint, query text).
pub struct QueryCache {
    map: RwLock<HashMap<(String, String), Arc<Query>>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl QueryCache {
    pub fn global() -> &'static QueryCache {
        static G: OnceLock<QueryCache> = OnceLock::new();
        G.get_or_init(|| QueryCache {
            map: RwLock::new(HashMap::new()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        })
    }

    pub fn get_or_compile(
        &self,
        ts_lang: &Language,
        tag: &str,
        qsrc: &str,
    ) -> Result<Arc<Query>, QueryError> {
        // Fingerprint distinguishes grammars (e.g. typescript vs tsx) even if the tag is shared.
        let fp = format!("{}:{}:{}", tag, ts_lang.node_kind_count(), ts_lang.field_count());
        let key = (fp, qsrc.to_string());
        if let Some(q) = self.map.read().unwrap().get(&key) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(q.clone());
        }
        let q = Arc::new(Query::new(ts_lang, qsrc)?);
        self.misses.fetch_add(1, Ordering::Relaxed);
        self.map.write().unwrap().entry(key).or_insert_with(|| q.clone());
        Ok(q)
    }

    pub fn stats(&self) -> (u64, u64) {
        (self.hits.load(Ordering::Relaxed), self.misses.load(Ordering::Relaxed))
    }
}

pub fn cached(ts_lang: &Language, tag: &str, qsrc: &str) -> Result<Arc<Query>, QueryError> {
    QueryCache::global().get_or_compile(ts_lang, tag, qsrc)
}
