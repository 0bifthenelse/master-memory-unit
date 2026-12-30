pub mod activity;
pub mod activity_bus;
pub mod answer;
pub mod context;
pub mod graph;
pub mod index;
pub mod leak_audit;
pub mod parallel;
pub mod path_policy;
pub mod paths;
pub mod persistent;
pub mod record;
pub mod rpc;
pub mod search;
pub mod short_memory;
pub mod validation;

pub use activity::{ActivityEvent, ActivityEventType, OpIdGen};
pub use activity_bus::{ActivityPublisher, ActivityScope, ActivitySubscriber, ActivityWireEvent};
pub use answer::{AnswerFormat, ServerSettings};
pub use context::{build_context_pack, ContextChunk, ContextPack};
pub use index::{
    aggregate_index, regenerate_index, update_indexes, EntryKind, IndexEntry, IndexFile,
};
pub use leak_audit::{default_risk_dirs, scan_default_risk_dirs, scan_for_leaks, LeakHit};
pub use parallel::map_parallel;
pub use path_policy::{
    default_skip_top_level_dirs, is_top_level_reserved_dir, PathClassification, PathPolicy,
    PathPolicyError,
};
pub use paths::{
    canonical_case, canonicalize_memory_path, confine_to_root, is_singular_name, is_valid_dir_name,
    is_valid_file_name, memory_root, resolve_input_path, singularize_name, suggest_memory_path,
    validate_relative_path, PathError,
};
pub use persistent::editing::{ContentEdit, EditedRecord, RecordEdit};
pub use persistent::journal::{append_journal_entry, history_for_path, read_journal, JournalEntry};
pub use persistent::locks::{recover_abandoned_locks, RecordLock, LOCK_MAX_AGE_SECONDS};
pub use persistent::owner::{is_owner_gone, owner_line};
pub use persistent::{atomic_write_bytes, FileMetadata, MemoryStore, StoreError};
pub use record::{
    normalize_tags, validate_task_fields, MemoryRecord, RecordError, MAX_RECORD_TOKENS,
};
pub use search::cache::SearchCache;
pub use search::{matching_lines, PathMeta, QueryTerm, SearchHit, SearchIndex, SearchResults};
pub use short_memory::dedicated::redis_addr;
pub use short_memory::locks::HeldLock;
pub use short_memory::{
    lock_key, meta_key, result_key, session_key, short_key, ShortEntry, ShortEntryType,
    ShortMemoryClient, ShortMemoryStats,
};
pub use validation::{
    normalize_human_readable, normalize_record_input, validate_human_readable,
    validate_record_fields, NormalizationError, NormalizedRecordInput, RULE_EM_DASH_BANNED,
    RULE_UNSAFE_TECHNICAL_EM_DASH,
};
