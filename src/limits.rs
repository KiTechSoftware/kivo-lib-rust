//! Scoped resource budgets for synchronous Kivo operations.
use crate::native::{Result, fail};
use serde::{Deserialize, Serialize};
use std::cell::Cell;

/// Per-operation resource budgets. Defaults are recommendations, not language limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub source_bytes: usize,
    pub nesting: usize,
    pub tokens: usize,
    pub visits: usize,
    pub expansion_bytes: usize,
    pub numeric_digits: usize,
    pub decimal_exponent: usize,
    pub comment_depth: usize,
    pub imported_documents: usize,
    pub import_depth: usize,
    pub aggregate_bytes: usize,
    pub aggregate_tokens: usize,
    pub pattern_length: usize,
    pub pattern_repetition: usize,
    pub pattern_work: usize,
    pub schema_applications: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            source_bytes: 1 << 20,
            nesting: 128,
            tokens: 100000,
            visits: 100000,
            expansion_bytes: 8 << 20,
            numeric_digits: 4096,
            decimal_exponent: 10000,
            comment_depth: 64,
            imported_documents: 256,
            import_depth: 32,
            aggregate_bytes: 8 << 20,
            aggregate_tokens: 800000,
            pattern_length: 4096,
            pattern_repetition: 1000,
            pattern_work: 1000000,
            schema_applications: 100000,
        }
    }
}
impl Limits {
    /// Supported safety ceilings for this implementation.
    pub const fn maximum() -> Self {
        Self {
            source_bytes: 16 << 20,
            nesting: 128,
            tokens: 1000000,
            visits: 1000000,
            expansion_bytes: 64 << 20,
            numeric_digits: 4096,
            decimal_exponent: 10000,
            comment_depth: 256,
            imported_documents: 1024,
            import_depth: 64,
            aggregate_bytes: 128 << 20,
            aggregate_tokens: 8000000,
            pattern_length: 16384,
            pattern_repetition: 1000,
            pattern_work: 100000000,
            schema_applications: 1000000,
        }
    }
    fn valid(self) -> bool {
        let m = Self::maximum();
        [
            (self.source_bytes, m.source_bytes),
            (self.nesting, m.nesting),
            (self.tokens, m.tokens),
            (self.visits, m.visits),
            (self.expansion_bytes, m.expansion_bytes),
            (self.numeric_digits, m.numeric_digits),
            (self.decimal_exponent, m.decimal_exponent),
            (self.comment_depth, m.comment_depth),
            (self.imported_documents, m.imported_documents),
            (self.import_depth, m.import_depth),
            (self.aggregate_bytes, m.aggregate_bytes),
            (self.aggregate_tokens, m.aggregate_tokens),
            (self.pattern_length, m.pattern_length),
            (self.pattern_repetition, m.pattern_repetition),
            (self.pattern_work, m.pattern_work),
            (self.schema_applications, m.schema_applications),
        ]
        .iter()
        .all(|&(v, max)| v > 0 && v <= max)
    }
}
thread_local! { static CURRENT: Cell<Option<Limits>> = const { Cell::new(None) }; }
pub(crate) fn current() -> Limits {
    CURRENT.with(|c| c.get().unwrap_or_default())
}
struct Restore(Option<Limits>);
impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.0));
        #[cfg(feature = "serde")]
        crate::serde_native::update_budget_limits(current());
    }
}
/// Run synchronous operations with explicit limits on the current thread.
/// The previous scope is restored on return or unwinding. Wrap validation in the
/// same scope as reading when both operations should use the same limits.
pub fn with_limits<T>(limits: Limits, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if !limits.valid() {
        return Err(fail(
            "KIVO_RESOURCE",
            "resolve",
            "unsupported resource limits",
        ));
    }
    let _restore = Restore(CURRENT.with(|c| c.replace(Some(limits))));
    #[cfg(feature = "serde")]
    crate::serde_native::update_budget_limits(limits);
    f()
}

// Check source spelling independently of the fixed canonical numeric profile.
pub(crate) fn check_number(raw: &str) -> Result<()> {
    if crate::native::canonical_integer(raw) {
        let digits = raw.strip_prefix('-').unwrap_or(raw).len();
        return if digits > current().numeric_digits {
            Err(fail("KIVO_RESOURCE", "lex", "numeric digit limit"))
        } else {
            Ok(())
        };
    }
    let s = raw.replace('_', "").to_ascii_lowercase();
    let u = s.trim_start_matches(['+', '-']);
    let l = current();
    let digits = if u.starts_with("0x") || u.starts_with("0b") || u.starts_with("0o") {
        u.len().saturating_sub(2)
    } else {
        if let Some((_, e)) = u.split_once('e') {
            if e.parse::<i64>()
                .map_or(true, |n| n.unsigned_abs() > l.decimal_exponent as u64)
            {
                return Err(fail("KIVO_RESOURCE", "lex", "decimal exponent limit"));
            }
        }
        u.bytes().filter(|c| c.is_ascii_digit()).count()
    };
    if digits > l.numeric_digits {
        return Err(fail("KIVO_RESOURCE", "lex", "numeric digit limit"));
    }
    Ok(())
}
