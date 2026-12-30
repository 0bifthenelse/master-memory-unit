//! `memory_duplicates`: pairs of records that share most of their words.
use mmu_core::search::for_each_term;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

const MAX_RECORDS: usize = 3000;

/// Terms in both sorted lists.
fn shared_terms(a: &[u32], b: &[u32]) -> usize {
    let (mut i, mut j, mut shared) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
            Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
        }
    }
    shared
}

impl crate::McpHandler {
    pub(crate) fn tool_memory_duplicates(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace_filter").and_then(Value::as_str);
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(20) as usize;
        let threshold = match args.get("threshold") {
            None | Some(Value::Null) => Some(0.8),
            Some(value) => value.as_f64(),
        }
        .filter(|threshold| (0.5..=1.0).contains(threshold))
        .ok_or("INVALID_THRESHOLD: use a number from 0.5 to 1.0")?;

        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;
        // Numbers in place of words keep the comparison of each pair cheap.
        let mut numbers: HashMap<String, u32> = HashMap::new();
        let mut records: Vec<(&str, Vec<u32>)> = Vec::new();
        for meta in index.records().filter(|meta| meta.is_below(namespace)) {
            if records.len() == MAX_RECORDS {
                return Err(format!(
                    "NAMESPACE_FILTER_REQUIRED: more than {MAX_RECORDS} records in scope"
                ));
            }
            let mut terms: Vec<u32> = Vec::new();
            for_each_term(&meta.content, |term, _| {
                let number = numbers.get(term).copied().unwrap_or_else(|| {
                    let next = numbers.len() as u32;
                    numbers.insert(term.to_string(), next);
                    next
                });
                terms.push(number);
            });
            terms.sort_unstable();
            terms.dedup();
            if !terms.is_empty() {
                records.push((&meta.path, terms));
            }
        }
        records.sort_by_key(|(_, terms)| terms.len());

        let mut pairs: Vec<(f64, &str, &str)> = Vec::new();
        for (i, (path, terms)) in records.iter().enumerate() {
            for (other_path, other) in &records[i + 1..] {
                // The similarity is at most the ratio of the sizes, and later records are larger.
                if (terms.len() as f64) < threshold * other.len() as f64 {
                    break;
                }
                let shared = shared_terms(terms, other);
                let similarity = shared as f64 / (terms.len() + other.len() - shared) as f64;
                if similarity >= threshold {
                    pairs.push((similarity, path.min(other_path), path.max(other_path)));
                }
            }
        }
        pairs.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| (a.1, a.2).cmp(&(b.1, b.2)))
        });

        Ok(json!({
            "pairs": pairs.iter().take(max_results).map(|(similarity, a, b)| json!({
                "a": a,
                "b": b,
                "similarity": (similarity * 100.0).round() / 100.0,
            })).collect::<Vec<_>>(),
        }))
    }
}
