//! Short text answers of the lasting memory: which fields each tool shows.
use mmu_core::answer::{Layout, Section};

const fn head_only(tool: &'static str, head: &'static [&'static str]) -> Layout {
    Layout {
        tool,
        head,
        sections: &[],
        body: &[],
    }
}

const fn table_only(tool: &'static str, sections: &'static [Section]) -> Layout {
    Layout {
        tool,
        head: &[],
        sections,
        body: &[],
    }
}

const WRITTEN: &[&str] = &["action", "path", "revision", "token_estimate"];
const MOVED: &[&str] = &["action", "path", "from_path", "to_path", "trashed_path"];
const LIST_HEAD: &[&str] = &[
    "direct_dir_count",
    "direct_memory_count",
    "recursive_tokens",
];
const LIST_ROWS: &[Section] = &[Section::Table {
    key: "entries",
    columns: &[
        "name",
        "kind",
        "revision",
        "tokens",
        "last_write",
        "summary",
    ],
}];

pub(crate) const LAYOUTS: &[Layout] = &[
    Layout {
        tool: "memory_search",
        head: &["corrected"],
        sections: &[Section::Blocks {
            key: "hits",
            title: &["path", "revision", "status", "date"],
            body: &["summary", "snippet", "content"],
        }],
        body: &[],
    },
    Layout {
        tool: "memory_context_pack",
        head: &["estimated_tokens", "corrected"],
        sections: &[Section::Blocks {
            key: "chunks",
            title: &["path", "revision", "status", "date", "partial"],
            body: &["summary", "excerpt"],
        }],
        body: &[],
    },
    Layout {
        tool: "memory_read",
        head: &[
            "path",
            "revision",
            "status",
            "date",
            "last_write",
            "token_estimate",
            "tags",
            "content_sha256",
            "content_bytes",
            "last_read",
            "last_read_by",
        ],
        sections: &[
            Section::Blocks {
                key: "records",
                title: &[
                    "path",
                    "revision",
                    "status",
                    "date",
                    "truncated",
                    "next_cursor",
                ],
                body: &["summary", "content"],
            },
            Section::Table {
                key: "failed",
                columns: &["path", "error"],
            },
        ],
        body: &["summary", "content"],
    },
    head_only("memory_write", WRITTEN),
    head_only("memory_append", WRITTEN),
    head_only("memory_update", WRITTEN),
    head_only("memory_move", MOVED),
    head_only("memory_delete", MOVED),
    head_only("memory_restore", MOVED),
    head_only("memory_purge", MOVED),
    Layout {
        tool: "memory_list",
        head: LIST_HEAD,
        sections: LIST_ROWS,
        body: &[],
    },
    Layout {
        tool: "memory_get_index",
        head: LIST_HEAD,
        sections: LIST_ROWS,
        body: &[],
    },
    table_only(
        "memory_changes",
        &[Section::Table {
            key: "changes",
            columns: &["path", "revision", "last_write", "summary"],
        }],
    ),
    Layout {
        tool: "memory_agenda",
        head: &["today"],
        sections: &[Section::Table {
            key: "tasks",
            columns: &["date", "overdue", "path", "summary"],
        }],
        body: &[],
    },
    table_only(
        "memory_duplicates",
        &[Section::Table {
            key: "pairs",
            columns: &["similarity", "a", "b"],
        }],
    ),
    table_only(
        "memory_history",
        &[Section::Table {
            key: "entries",
            columns: &["timestamp", "operation", "agent", "new_revision", "result"],
        }],
    ),
    head_only(
        "memory_stats",
        &[
            "recursive_memory_count",
            "recursive_bytes",
            "recursive_tokens",
            "direct_dir_count",
            "direct_memory_count",
        ],
    ),
    head_only("memory_initialize", &["root", "version"]),
    Layout {
        tool: "memory_graph",
        head: &[],
        sections: &[],
        body: &["graph"],
    },
];
