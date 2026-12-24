use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::model::{ChatOutcome, ChatRequest};

struct Entry {
    created: Instant,
    outcome: ChatOutcome,
}

/// Exact-match response cache. It short-circuits repeated requests (retries,
/// replayed turns, UI refreshes) without touching provider state.
pub struct ResponseCache {
    inner: Mutex<HashMap<[u8; 32], Entry>>,
    cap: usize,
    ttl: Duration,
}

impl ResponseCache {
    pub fn new(cap: usize, ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            cap,
            ttl,
        }
    }

    pub fn disabled() -> Self {
        Self::new(0, Duration::ZERO)
    }

    pub fn key(provider: &str, req: &ChatRequest) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(provider.as_bytes());
        h.update(req.model.as_bytes());
        h.update(format!("{:?} {:?}", req.max_tokens, req.reasoning_effort).as_bytes());
        for m in &req.messages {
            h.update(m.role.as_str().as_bytes());
            h.update(m.content.as_bytes());
            h.update(m.tool_call_id.as_deref().unwrap_or_default().as_bytes());
            for a in &m.attachments {
                h.update(a.path.as_bytes());
            }
            for t in &m.tool_calls {
                h.update(t.id.as_bytes());
                h.update(t.name.as_bytes());
                h.update(t.arguments.as_bytes());
            }
        }
        for t in &req.tools {
            h.update(t.name.as_bytes());
            h.update(t.parameters.to_string().as_bytes());
        }
        if let Some(t) = req.temperature {
            h.update(t.to_le_bytes());
        }
        h.finalize().into()
    }

    pub fn get(&self, key: &[u8; 32]) -> Option<ChatOutcome> {
        if self.cap == 0 {
            return None;
        }
        let mut map = self.inner.lock().ok()?;
        let entry = map.get(key)?;
        if entry.created.elapsed() > self.ttl {
            map.remove(key);
            return None;
        }
        Some(entry.outcome.clone())
    }

    pub fn put(&self, key: [u8; 32], outcome: ChatOutcome) {
        if self.cap == 0 || !outcome.tool_calls.is_empty() {
            return;
        }
        let Ok(mut map) = self.inner.lock() else {
            return;
        };
        if map.len() >= self.cap {
            map.retain(|_, e| e.created.elapsed() <= self.ttl);
            if map.len() >= self.cap {
                map.clear();
            }
        }
        map.insert(
            key,
            Entry {
                created: Instant::now(),
                outcome,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|m| m.len()).unwrap_or(0)
    }
}
