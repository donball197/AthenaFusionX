use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use tree_sitter::{Language, Query, QueryError};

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
        lang_key: &str,
        src: &str,
    ) -> Result<Arc<Query>, QueryError> {
        let key = (lang_key.to_string(), src.to_string());
        if let Some(q) = self.map.read().unwrap().get(&key) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(q.clone());
        }
        let q = Arc::new(Query::new(ts_lang, src)?);
        self.misses.fetch_add(1, Ordering::Relaxed);
        self.map.write().unwrap().entry(key).or_insert(q.clone());
        Ok(q)
    }

    pub fn stats(&self) -> (u64, u64) {
        (self.hits.load(Ordering::Relaxed), self.misses.load(Ordering::Relaxed))
    }
}

pub fn cached(ts_lang: &Language, lang_key: &str, src: &str) -> Result<Arc<Query>, QueryError> {
    QueryCache::global().get_or_compile(ts_lang, lang_key, src)
}

/// Cache key: language + file extension (ts vs tsx use different grammars).
pub fn key_for(lang: &impl std::fmt::Debug, path: &std::path::Path) -> String {
    format!("{:?}:{}", lang, path.extension().and_then(|s| s.to_str()).unwrap_or(""))
}
