//! Prune, validate, reindex and leak-audit tools and their directory walkers.
use crate::arguments::arg_str;
use mmu_core::{regenerate_index, MemoryRecord, MemoryStore, SearchIndex, SearchSnapshot};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Arc;

const ABANDONED_LOCK_MAX_AGE_SECONDS: u64 = 300;

impl crate::McpHandler {
    pub(crate) fn tool_memory_prune_empty(&self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.check_namespace_not_reserved(namespace)?;
        let confirm = args
            .get("confirm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirm {
            return Err(
                "confirmation required: pass confirm=true to remove index-only empty namespaces"
                    .to_string(),
            );
        }

        let normalized = namespace.trim_matches('/');
        if normalized
            .split('/')
            .next()
            .is_some_and(|name| mmu_core::default_skip_top_level_dirs().contains(&name))
        {
            return Err(format!(
                "RESERVED_PATH: namespace '{namespace}' is operational and cannot be pruned"
            ));
        }

        let target = self
            .store
            .resolve_dir(Path::new(normalized))
            .map_err(|e| e.to_string())?;
        let mut pruned = Vec::new();
        prune_index_only_namespaces(
            self.store.root(),
            &target,
            normalized.is_empty(),
            normalized.is_empty(),
            &mut pruned,
        )?;
        pruned.sort();

        let reindexed = self.tool_memory_reindex(&json!({"namespace": ""}))?;
        Ok(json!({
            "namespace": normalized,
            "pruned_count": pruned.len(),
            "pruned_namespaces": pruned,
            "indexed_paths": reindexed["indexed_paths"],
            "action": "pruned_empty_namespaces",
        }))
    }

    pub(crate) fn tool_memory_validate(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let dir = if namespace.is_empty() {
            self.store.root().to_path_buf()
        } else {
            self.store.root().join(&namespace)
        };
        if !dir.is_dir() {
            return Err(format!("namespace not found: {namespace}"));
        }

        let mut violations = Vec::new();
        validate_dir_recursive(&dir, namespace.is_empty(), &mut violations);
        let diagnostics = violations
            .iter()
            .map(|message| json!({"kind": "violation", "message": message}))
            .collect::<Vec<_>>();

        Ok(json!({
            "namespace": namespace,
            "valid": violations.is_empty(),
            "violations": violations,
            "diagnostics": diagnostics,
        }))
    }

    pub(crate) fn tool_memory_reindex(&self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.check_namespace_not_reserved(namespace)?;

        let _rebuild_guard = self
            .search_rebuild_lock
            .lock()
            .expect("search rebuild lock poisoned");
        self.wait_for_clean_search()?;
        let recovered_locks =
            mmu_core::recover_abandoned_locks(&self.store, ABANDONED_LOCK_MAX_AGE_SECONDS)
                .unwrap_or(0);
        let search_dir = self.store.root().join("internal").join("search");

        for _attempt in 0..3 {
            let generation = self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?;
            rebuild_indexes_recursive(&self.store, self.store.root(), Path::new(""))?;
            let search_index = SearchIndex::build_from_store_with_policy(&self.store, &self.policy)
                .map_err(|error| error.to_string())?;
            if self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?
                != generation
            {
                continue;
            }
            self.wait_for_clean_search()?;
            if self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?
                != generation
            {
                continue;
            }
            fs::create_dir_all(&search_dir).map_err(|error| error.to_string())?;
            SearchSnapshot::new(generation, search_index.clone())
                .save(&search_dir)
                .map_err(|error| error.to_string())?;
            let search_index = Arc::new(search_index);
            self.publish_search_state(search_index.clone(), generation, "rebuilt");
            return Ok(json!({
                "namespace": namespace,
                "indexed_paths": search_index.paths.len(),
                "generation": generation,
                "recovered_abandoned_locks": recovered_locks,
                "action": "reindexed",
            }));
        }
        Err("SEARCH_INDEX_BUSY".to_string())
    }

    pub(crate) fn tool_memory_leak_audit(&self, args: &Value) -> Result<Value, String> {
        let max_depth = args.get("max_depth").and_then(Value::as_u64).unwrap_or(6) as usize;
        let scan_dirs: Vec<std::path::PathBuf> =
            match args.get("scan_dirs").and_then(Value::as_array) {
                Some(dirs) => dirs
                    .iter()
                    .filter_map(|value| value.as_str().map(std::path::PathBuf::from))
                    .collect(),
                None => mmu_core::default_risk_dirs(),
            };
        let hits = mmu_core::scan_for_leaks(&scan_dirs, self.store.root(), max_depth);
        Ok(json!({
            "scanned_dirs": scan_dirs.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>(),
            "confinement_root": self.store.root().display().to_string(),
            "leak_count": hits.len(),
            "leaks": hits.iter().map(|hit| json!({
                "path": hit.path.display().to_string(),
                "marker": hit.marker,
            })).collect::<Vec<_>>(),
        }))
    }
}

fn rebuild_indexes_recursive(
    store: &MemoryStore,
    dir: &Path,
    relative: &Path,
) -> Result<(), String> {
    regenerate_index(store, relative).map_err(|error| error.to_string())?;
    let entries =
        fs::read_dir(dir).map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        // The root and nested stores (a directory owning `internal/`) keep
        // their operational namespaces out of the INDEX tree.
        if (relative.as_os_str().is_empty() || dir.join("internal").is_dir())
            && mmu_core::default_skip_top_level_dirs().contains(&name.as_str())
        {
            continue;
        }
        // Like regenerate_index: directories with non-canonical names (e.g. a
        // nested store such as `ccunit-remote`) are not namespaces here.
        if !mmu_core::is_valid_dir_name(&name) || !mmu_core::is_singular_name(&name) {
            continue;
        }
        let child = relative.join(&name);
        rebuild_indexes_recursive(store, &entry.path(), &child)?;
    }
    Ok(())
}

fn prune_index_only_namespaces(
    root: &Path,
    dir: &Path,
    is_store_root: bool,
    keep_self: bool,
    pruned: &mut Vec<String>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read namespace {}: {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cannot enumerate namespace {}: {e}", dir.display()))?;

    for entry in entries {
        let file_type = entry
            .file_type()
            .map_err(|e| format!("cannot inspect {}: {e}", entry.path().display()))?;
        if !file_type.is_dir() {
            continue;
        }
        if is_store_root && mmu_core::is_top_level_reserved_dir(&entry.path()) {
            continue;
        }
        prune_index_only_namespaces(root, &entry.path(), false, false, pruned)?;
    }

    if keep_self {
        return Ok(());
    }

    let remaining = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot re-read namespace {}: {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cannot enumerate namespace {}: {e}", dir.display()))?;
    let removable = remaining.iter().all(|entry| {
        entry.file_type().is_ok_and(|file_type| file_type.is_file()) && entry.file_name() == "INDEX"
    });
    if !removable {
        return Ok(());
    }

    let index_path = dir.join("INDEX");
    if index_path.exists() {
        std::fs::remove_file(&index_path).map_err(|e| {
            format!(
                "cannot remove generated index {}: {e}",
                index_path.display()
            )
        })?;
    }
    std::fs::remove_dir(dir)
        .map_err(|e| format!("cannot remove empty namespace {}: {e}", dir.display()))?;
    if let Some(parent) = dir.parent() {
        if let Ok(handle) = std::fs::File::open(parent) {
            handle
                .sync_all()
                .map_err(|e| format!("cannot sync namespace {}: {e}", parent.display()))?;
        }
    }
    let relative = dir
        .strip_prefix(root)
        .map_err(|e| format!("cannot relativize namespace {}: {e}", dir.display()))?
        .to_string_lossy()
        .replace('\\', "/");
    pruned.push(relative);
    Ok(())
}

/// Validates one namespace directory. `is_top_level` restricts skipping
/// operational top-level namespaces to the store root. A same-named
/// directory deeper in the tree remains a legitimate memory namespace.
fn validate_dir_recursive(dir: &Path, is_top_level: bool, violations: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            violations.push(format!("cannot read directory {}: {e}", dir.display()));
            return;
        }
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let file_type = match entry.file_type() {
            Ok(t) => t,
            Err(e) => {
                violations.push(format!("cannot stat {}: {e}", entry.path().display()));
                continue;
            }
        };
        if file_type.is_symlink() {
            violations.push(format!(
                "symlink is not permitted: {}",
                entry.path().display()
            ));
            continue;
        }

        if file_type.is_dir() {
            if is_top_level && mmu_core::is_top_level_reserved_dir(&entry.path()) {
                continue;
            }
            if !mmu_core::is_valid_dir_name(&name) {
                violations.push(format!(
                    "invalid directory name: {}",
                    entry.path().display()
                ));
                continue;
            }
            if !mmu_core::is_singular_name(&name) {
                violations.push(format!(
                    "non-singular directory name '{}' suggests '{}'",
                    name,
                    mmu_core::singularize_name(&name)
                ));
            }
            if !entry.path().join("INDEX").is_file() {
                violations.push(format!("missing INDEX in {}", entry.path().display()));
            }
            validate_dir_recursive(&entry.path(), false, violations);
        } else if file_type.is_file() {
            if name == "INDEX" {
                continue;
            }
            if !mmu_core::is_valid_file_name(&name) {
                violations.push(format!("invalid file name: {}", entry.path().display()));
                continue;
            }
            match std::fs::read_to_string(entry.path()) {
                Ok(raw) => match MemoryRecord::parse(&raw) {
                    Ok(record) => {
                        if !mmu_core::is_singular_name(&name) {
                            violations.push(format!(
                                "non-singular file name '{}' suggests '{}'",
                                name,
                                mmu_core::singularize_name(&name)
                            ));
                        }
                        if let Err(error) = mmu_core::validate_record_fields(
                            &record.path,
                            &record.summary,
                            &record.content,
                        ) {
                            violations.push(error.to_string());
                        }
                        if let Err(mmu_core::StoreError::RecordTooLarge { tokens }) =
                            mmu_core::persistent::check_record_size(
                                Path::new(&record.path),
                                &record.content,
                            )
                        {
                            violations.push(format!("RECORD_TOO_LARGE {} {tokens}", record.path));
                        }
                    }
                    Err(error) => violations.push(format!(
                        "malformed record {}: {error}",
                        entry.path().display()
                    )),
                },
                Err(error) => {
                    violations.push(format!("cannot read {}: {error}", entry.path().display()))
                }
            }
        }
    }
}
