//! Transactional em-dash normalization tool and its helpers.
use crate::arguments::arg_str;
use mmu_core::{map_parallel, normalize_human_readable, MemoryRecord};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

impl crate::McpHandler {
    pub(crate) fn tool_memory_normalize(&mut self, args: &Value) -> Result<Value, String> {
        let action = arg_str(args, "action")?;
        if !matches!(action.as_str(), "dry_run" | "apply" | "recover") {
            return Err("action must be one of dry_run, apply, recover".to_string());
        }
        if action == "recover" {
            let transaction_id = arg_str(args, "transaction_id")?;
            return self.recover_normalization(&transaction_id);
        }

        let namespaces = if let Some(values) = args.get("namespaces").and_then(Value::as_array) {
            values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "namespace must be a string".to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            discover_normalization_namespaces(self.store.root())?
        };
        validate_normalization_namespaces(self.store.root(), &namespaces)?;

        let mut entries = collect_normalization_entries(self.store.root(), &namespaces)?;
        resolve_normalization_collisions(&mut entries);
        let manifest_sha256 = normalization_manifest_hash(&entries);
        let changed = entries.iter().filter(|e| e.changed).count();
        let literal = entries
            .iter()
            .map(|e| e.literal_em_dash_count)
            .sum::<usize>();
        let entities = entries
            .iter()
            .map(|e| e.em_dash_entity_count)
            .sum::<usize>();
        let protected = entries
            .iter()
            .map(|e| e.protected_token_count)
            .sum::<usize>();

        if action == "dry_run" {
            return Ok(json!({
                "action": "dry_run",
                "namespaces": namespaces,
                "manifest_sha256": manifest_sha256,
                "record_count": entries.len(),
                "changed_records": changed,
                "unchanged_records": entries.len() - changed,
                "failed_records": 0,
                "skipped_records": 0,
                "renamed_records": 0,
                "case_collision_count": 0,
                "literal_u2014_count": literal,
                "em_dash_entity_count": entities,
                "protected_token_count": protected,
                "diagnostics": [],
                "records": entries.iter().map(NormalizationEntry::summary_json).collect::<Vec<_>>()
            }));
        }

        let expected = arg_str(args, "expected_manifest_sha256")?;
        if expected != manifest_sha256 {
            return Err(format!(
                "manifest mismatch: expected {expected}, current {manifest_sha256}"
            ));
        }
        let agent = arg_str(args, "agent")?;
        let txid = format!("NORMALIZE_{manifest_sha256}");
        let repair_dir = self.store.root().join("internal").join("repair");
        fs::create_dir_all(&repair_dir).map_err(|e| e.to_string())?;
        let snapshots = entries
            .iter()
            .map(|e| {
                json!({
                    "path": e.path.clone(),
                    "serialized": e.original_serialized.clone(),
                    "sha256": e.original_serialized_sha256.clone()
                })
            })
            .collect::<Vec<_>>();
        let wrapper = json!({
            "STATUS": "PREPARED",
            "TRANSACTION_ID": txid,
            "MANIFEST_SHA256": manifest_sha256,
            "SNAPSHOTS": snapshots
        });
        let wrapper_bytes = serde_json::to_vec(&wrapper).map_err(|e| e.to_string())?;
        mmu_core::atomic_write_bytes(&repair_dir, &txid, &wrapper_bytes)
            .map_err(|e| e.to_string())?;

        let mut written = Vec::new();
        for entry in entries.iter().filter(|entry| entry.changed) {
            if entry.duplicate {
                self.store
                    .repair_move_record(Path::new(&entry.path), Path::new(&entry.destination))
                    .map_err(|error| error.to_string())?;
                written.push(entry.destination.clone());
                continue;
            }
            if entry.destination != entry.path {
                self.store
                    .repair_move_record(Path::new(&entry.path), Path::new(&entry.destination))
                    .map_err(|error| error.to_string())?;
            }
            let current_path = if entry.destination != entry.path {
                &entry.destination
            } else {
                &entry.path
            };
            let raw = fs::read_to_string(self.store.root().join(current_path))
                .map_err(|error| error.to_string())?;
            let mut record = MemoryRecord::parse(&raw).map_err(|error| error.to_string())?;
            record.path = entry.destination.clone();
            record.apply_normalization(
                entry.proposed_summary.clone(),
                entry.proposed_content.clone(),
                &agent,
            );
            if let Err(error) = self
                .store
                .write_record_atomic(Path::new(&entry.destination), &record)
            {
                for path in written.iter().rev() {
                    if let Some(snapshot) = entries.iter().find(|item| &item.path == path) {
                        let _ = self.store.restore_exact_snapshot(
                            Path::new(path),
                            &snapshot.original_serialized,
                            &snapshot.original_serialized_sha256,
                        );
                    }
                }
                return Err(format!("normalization failed: {error}; rollback attempted"));
            }
            written.push(entry.destination.clone());
        }
        let _ = self.tool_memory_reindex(&json!({"namespace": ""}))?;
        let committed = json!({"STATUS":"COMMITTED","TRANSACTION_ID":txid,"MANIFEST_SHA256":manifest_sha256,"SNAPSHOTS":snapshots});
        let committed_bytes = serde_json::to_vec(&committed).map_err(|e| e.to_string())?;
        mmu_core::atomic_write_bytes(&repair_dir, &txid, &committed_bytes)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "action":"apply", "transaction_id": txid, "recovery_path": format!("internal/repair/{txid}"),
            "manifest_sha256": manifest_sha256, "record_count": entries.len(), "changed_records": changed,
            "unchanged_records": entries.len() - changed, "failed_records": 0, "renamed_records": 0,
            "literal_u2014_count": literal, "em_dash_entity_count": entities,
            "protected_token_count": protected
        }))
    }

    fn recover_normalization(&self, transaction_id: &str) -> Result<Value, String> {
        if !transaction_id.starts_with("NORMALIZE_")
            || transaction_id.contains('/')
            || transaction_id.contains('\\')
        {
            return Err("invalid transaction_id".to_string());
        }
        let path = self
            .store
            .root()
            .join("internal")
            .join("repair")
            .join(transaction_id);
        let value: Value = serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let snapshots = value
            .get("SNAPSHOTS")
            .and_then(Value::as_array)
            .ok_or_else(|| "malformed transaction".to_string())?;
        for snapshot in snapshots.iter().rev() {
            let rel = snapshot
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "malformed snapshot".to_string())?;
            let serialized = snapshot
                .get("serialized")
                .and_then(Value::as_str)
                .ok_or_else(|| "malformed snapshot".to_string())?;
            let hash = snapshot
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| "malformed snapshot".to_string())?;
            if sha256_hex(serialized.as_bytes()) != hash {
                return Err(format!("tampered backup: {rel}"));
            }
            self.store
                .restore_exact_snapshot(Path::new(rel), serialized, hash)
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({"action":"recover","transaction_id":transaction_id,"status":"RECOVERED"}))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
#[derive(Debug, Clone)]
struct NormalizationEntry {
    path: String,
    destination: String,
    original_serialized: String,
    original_serialized_sha256: String,
    proposed_serialized_sha256: String,
    semantic_hash: String,
    proposed_summary: String,
    proposed_content: String,
    changed: bool,
    duplicate: bool,
    literal_em_dash_count: usize,
    em_dash_entity_count: usize,
    protected_token_count: usize,
    protected_token_fingerprint: String,
    correction_reasons: Vec<String>,
}

impl NormalizationEntry {
    fn summary_json(&self) -> Value {
        json!({
            "path": self.path,
        "semantic_hash": self.semantic_hash,
        "duplicate": self.duplicate,
            "original_path": self.path,
            "canonical_path": self.destination,
            "proposed_destination": self.destination,
            "changed": self.changed,
            "original_serialized_sha256": self.original_serialized_sha256,
            "proposed_serialized_sha256": self.proposed_serialized_sha256,
            "correction_reasons": self.correction_reasons,
            "literal_u2014_count": self.literal_em_dash_count,
            "em_dash_entity_count": self.em_dash_entity_count,
            "protected_token_count": self.protected_token_count,
            "protected_token_fingerprint": self.protected_token_fingerprint
        })
    }
}

fn normalization_manifest_hash(entries: &[NormalizationEntry]) -> String {
    let mut bytes = Vec::new();
    for entry in entries {
        bytes.extend_from_slice(entry.path.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(entry.destination.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(entry.original_serialized_sha256.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(entry.proposed_serialized_sha256.as_bytes());
        bytes.push(b'\n');
    }
    sha256_hex(&bytes)
}

fn discover_normalization_namespaces(root: &Path) -> Result<Vec<String>, String> {
    let mut namespaces = fs::read_dir(root)
        .map_err(|e| format!("cannot enumerate memory root: {e}"))?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            let file_type = entry.file_type().ok()?;
            (file_type.is_dir()
                && !file_type.is_symlink()
                && !mmu_core::default_skip_top_level_dirs().contains(&name.as_str()))
            .then_some(name)
        })
        .collect::<Vec<_>>();
    namespaces.sort();
    Ok(namespaces)
}

fn validate_normalization_namespaces(root: &Path, namespaces: &[String]) -> Result<(), String> {
    if namespaces.is_empty() {
        return Err("namespaces must be non-empty".to_string());
    }
    let mut sorted = namespaces.to_vec();
    sorted.sort();
    if sorted != namespaces || namespaces.windows(2).any(|w| w[0] == w[1]) {
        return Err("namespaces must be sorted and unique".to_string());
    }
    for namespace in namespaces {
        if namespace.is_empty()
            || namespace.contains('/')
            || !mmu_core::is_valid_dir_name(namespace)
        {
            return Err(format!("invalid first-level namespace '{namespace}'"));
        }
        if mmu_core::default_skip_top_level_dirs().contains(&namespace.as_str()) {
            return Err(format!("reserved namespace '{namespace}'"));
        }
        let metadata = fs::symlink_metadata(root.join(namespace))
            .map_err(|e| format!("cannot inspect {namespace}: {e}"))?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(format!("namespace is not a regular directory: {namespace}"));
        }
    }
    Ok(())
}
fn collect_normalization_entries(
    root: &Path,
    namespaces: &[String],
) -> Result<Vec<NormalizationEntry>, String> {
    let mut paths = Vec::new();
    for namespace in namespaces {
        collect_record_paths(root.join(namespace), namespace, &mut paths)?;
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    let mut entries = Vec::new();
    let texts = map_parallel(&paths, |(_, full)| fs::read_to_string(full));
    for ((path, _), text) in paths.into_iter().zip(texts) {
        let original_serialized = text.map_err(|e| format!("cannot read {path}: {e}"))?;
        let record = match MemoryRecord::parse(&original_serialized) {
            Ok(record) => record,
            Err(_) => continue,
        };
        let destination = mmu_core::canonicalize_memory_path(Path::new(&path), true)
            .map_err(|e| format!("cannot canonicalize {path}: {e}"))?
            .to_string_lossy()
            .to_string();
        let summary = normalize_human_readable("summary", &path, &record.summary)
            .map_err(|e| e.to_string())?;
        let content = normalize_human_readable("content", &path, &record.content)
            .map_err(|e| e.to_string())?;
        let mut proposed = record.clone();
        proposed.path = destination.clone();
        proposed.summary = summary.text.clone();
        proposed.content = content.text.clone();
        let semantic_hash = sha256_hex(
            format!(
                "{}\0{}\0{}",
                proposed.summary,
                proposed.tags.join(","),
                proposed.content
            )
            .as_bytes(),
        );
        let changed = proposed.path != record.path
            || destination != path
            || proposed.summary != record.summary
            || proposed.content != record.content;
        let proposed_serialized = if changed {
            proposed.serialize()
        } else {
            original_serialized.clone()
        };
        let mut correction_reasons = Vec::new();
        if destination != path {
            correction_reasons.push("canonical_path".to_string());
        }
        if proposed.path != record.path {
            correction_reasons.push("stale_envelope_path".to_string());
        }
        if proposed.summary != record.summary || proposed.content != record.content {
            correction_reasons.push("human_readable_normalization".to_string());
        }
        entries.push(NormalizationEntry {
            path,
            destination,
            original_serialized_sha256: sha256_hex(original_serialized.as_bytes()),
            proposed_serialized_sha256: sha256_hex(proposed_serialized.as_bytes()),
            semantic_hash,
            original_serialized,
            proposed_summary: summary.text,
            proposed_content: content.text,
            changed,
            duplicate: false,
            literal_em_dash_count: summary.literal_em_dash_count + content.literal_em_dash_count,
            em_dash_entity_count: summary.em_dash_entity_count + content.em_dash_entity_count,
            protected_token_count: summary.protected_token_count + content.protected_token_count,
            protected_token_fingerprint: format!(
                "{}:{}",
                summary.protected_token_fingerprint, content.protected_token_fingerprint
            ),
            correction_reasons,
        });
    }
    Ok(entries)
}

fn collect_record_paths(
    dir: PathBuf,
    relative: &str,
    paths: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries = fs::read_dir(&dir)
        .map_err(|e| format!("cannot read {relative}: {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cannot enumerate {relative}: {e}"))?;

    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
        let child = format!("{relative}/{name}");
        if file_type.is_symlink() {
            return Err(format!("symlink encountered: {child}"));
        }
        if file_type.is_dir() {
            if !mmu_core::is_valid_dir_name(&name) {
                return Err(format!("invalid directory name: {child}"));
            }
            collect_record_paths(path, &child, paths)?;
        } else if file_type.is_file() && name != "INDEX" {
            if !mmu_core::is_valid_file_name(&name) {
                return Err(format!("invalid record name: {child}"));
            }
            paths.push((child, path));
        } else if !file_type.is_file() {
            return Err(format!("unsupported filesystem item: {child}"));
        }
    }
    Ok(())
}
fn resolve_normalization_collisions(entries: &mut [NormalizationEntry]) {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        groups
            .entry(entry.destination.clone())
            .or_default()
            .push(index);
    }
    for (destination, mut indexes) in groups {
        if indexes.len() < 2 {
            continue;
        }
        indexes.sort_by(|left, right| {
            let left_canonical = entries[*left].path == destination;
            let right_canonical = entries[*right].path == destination;
            right_canonical
                .cmp(&left_canonical)
                .then_with(|| entries[*left].path.cmp(&entries[*right].path))
        });
        let preferred = indexes[0];
        let preferred_hash = entries[preferred].semantic_hash.clone();
        let mut used = BTreeMap::new();
        used.insert(destination.clone(), preferred);
        for index in indexes.into_iter().skip(1) {
            if entries[index].semantic_hash == preferred_hash {
                entries[index].duplicate = true;
                entries[index].destination = format!("trash/{}", entries[index].path);
                entries[index].changed = true;
                entries[index]
                    .correction_reasons
                    .push("semantic_duplicate".to_string());
                continue;
            }
            let destination_path = Path::new(&destination);
            let parent = destination_path.parent().unwrap_or(Path::new(""));
            let filename = destination_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("RECORD");
            let mut prefix_len = 8;
            loop {
                let prefix: String = entries[index]
                    .semantic_hash
                    .chars()
                    .take(prefix_len)
                    .collect::<String>()
                    .to_ascii_uppercase();
                let candidate = parent.join(format!("{filename}_{prefix}"));
                let candidate = candidate.to_string_lossy().to_string();
                if let Entry::Vacant(slot) = used.entry(candidate.clone()) {
                    entries[index].destination = candidate.clone();
                    entries[index].changed = true;
                    entries[index]
                        .correction_reasons
                        .push("hash_suffix_collision".to_string());
                    slot.insert(index);
                    break;
                }
                prefix_len += 4;
            }
        }
    }
}
