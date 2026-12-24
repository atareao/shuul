//! # Log Collector — In-memory ring buffer for frontend log viewer
//!
//! Provides a global ring buffer (`LOG_COLLECTOR`) that captures WAF/Jail events
//! emitted by the `audit_log!` macro. Capacity is configurable at runtime.
//!
//! The macro both logs to `tracing::info!` (stdout, existing behavior) and pushes
//! a `LogEntry` to the ring buffer for the frontend.

use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

/// A single log entry captured from the WAF/Jail pipelines.
#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub ts: String,
    pub event: String,
    pub pipeline: String,
    pub ip: Option<String>,
    pub country: Option<String>,
    pub rule_id: Option<i32>,
    pub rule_name: Option<String>,
    pub path: Option<String>,
    pub method: Option<String>,
    pub query: Option<String>,
    pub ua: Option<String>,
    pub fqdn: Option<String>,
    pub referer: Option<String>,
    pub status_code: Option<i32>,
    pub profile: Option<String>,
    pub reason: Option<String>,
    /// La evidencia del matcheo del WAF: por cada campo que la regla restringe
    /// y que casó, el valor **transformado** que se comparó. Es `None` cuando
    /// no procede (la regla **no casa**, pipeline vacía o ningún campo de los 14
    /// restringido).
    pub matched: Option<std::collections::BTreeMap<String, String>>,
}

/// Ring buffer collector with configurable capacity.
pub struct LogCollector {
    buffer: VecDeque<LogEntry>,
    capacity: usize,
}

impl LogCollector {
    /// Create a new `LogCollector` with the given capacity.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn push(&mut self, entry: LogEntry) {
        if self.buffer.len() >= self.capacity {
            self.buffer.pop_front();
        }
        self.buffer.push_back(entry);
    }

    /// Returns all entries (front-to-back, oldest first).
    #[must_use]
    pub fn all(&self) -> Vec<LogEntry> {
        self.buffer.iter().cloned().collect()
    }

    pub fn set_capacity(&mut self, new_cap: usize) {
        self.capacity = new_cap;
        while self.buffer.len() > self.capacity {
            self.buffer.pop_front();
        }
    }

    /// Returns the current capacity.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of entries in the buffer.
    #[must_use]
    #[allow(clippy::missing_const_for_fn)]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    /// Whether the buffer is empty.
    #[must_use]
    #[allow(dead_code, clippy::missing_const_for_fn)]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }
}

// ── Global singleton ──

pub static LOG_COLLECTOR: LazyLock<Mutex<LogCollector>> =
    LazyLock::new(|| Mutex::new(LogCollector::new(1000)));

/// Serializa los tests que reinician o consultan el colector global.
///
/// `LOG_COLLECTOR` es un singleton de proceso: sin este cerrojo, dos tests en
/// paralelo se pisan las entradas y los asserts fallan de forma intermitente.
/// Todo test, en cualquier módulo, que reinicie o lea el colector debe
/// adquirirlo.
#[cfg(test)]
pub(crate) static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Push a log entry into the global ring buffer (fire-and-forget).
pub fn push_log(entry: LogEntry) {
    if let Ok(mut collector) = LOG_COLLECTOR.lock() {
        collector.push(entry);
    }
}

/// Log an audit event to both stdout (tracing) and the frontend ring buffer.
///
/// # Usage
///
/// ```ignore
/// audit_log!("block",
///     "pipeline": "waf",
///     "rule_id": 42,
///     "rule_name": "Block bad IPs",
///     "ip": "1.2.3.4",
/// );
/// ```
///
/// The macro:
/// 1. Builds a JSON object from the event category and key-value arguments
/// 2. Emits a `tracing::info!` line with `[CATEGORY] ...` (preserving existing stdout logging)
/// 3. Constructs a `LogEntry` from the JSON fields and pushes it into `LOG_COLLECTOR`
#[macro_export]
macro_rules! audit_log {
    ($category:expr, $($arg:tt)*) => {{
        let json_value = serde_json::json!({
            "event": $category,
            "ts": chrono::Utc::now().to_rfc3339(),
            $($arg)*
        });
        tracing::info!("[{}] {}", $category.to_uppercase(), json_value);

        let _ts = json_value["ts"].as_str().unwrap_or("").to_string();
        let entry = $crate::models::log_collector::LogEntry {
            ts: _ts,
            event: $category.to_lowercase(),
            pipeline: json_value
                .get("pipeline")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            ip: json_value.get("ip").and_then(|v| v.as_str()).map(|s| s.to_string()),
            country: json_value
                .get("country")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            rule_id: json_value
                .get("rule_id")
                .and_then(|v| v.as_i64())
                .map(|n| {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = n as i32;
                    n
                }),
            rule_name: json_value
                .get("rule_name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            path: json_value
                .get("path")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            method: json_value
                .get("method")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            query: json_value
                .get("query")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            ua: json_value.get("ua").and_then(|v| v.as_str()).map(|s| s.to_string()),
            fqdn: json_value
                .get("fqdn")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            referer: json_value
                .get("referer")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            status_code: json_value
                .get("status_code")
                .and_then(|v| v.as_i64())
                .map(|n| {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = n as i32;
                    n
                }),
            profile: json_value
                .get("profile")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            reason: json_value
                .get("reason")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            // La evidencia del matcheo, con tres resoluciones:
            // - clave ausente → `Value::Null`, que no deserializa a un mapa → `None`;
            // - objeto vacío → se colapsa a `None` con el `filter`, porque el
            //   contrato prohíbe emitir evidencia sin ningún campo restringido
            //   (un objeto vacío en el evento sería ruido);
            // - objeto con entradas → `Some(mapa)`.
            matched: serde_json::from_value(json_value["matched"].clone())
                .ok()
                .filter(|m: &std::collections::BTreeMap<String, String>| !m.is_empty()),
        };
        $crate::models::log_collector::push_log(entry);
    }};
}
