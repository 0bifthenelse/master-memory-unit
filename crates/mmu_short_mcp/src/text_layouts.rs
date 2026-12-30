//! Short text answers of the short memory: which fields each tool shows.
use mmu_core::answer::{Layout, Section};

const fn head_only(tool: &'static str, head: &'static [&'static str]) -> Layout {
    Layout {
        tool,
        head,
        sections: &[],
        body: &[],
    }
}

const CHANGED: &[&str] = &["action", "token_estimate", "removed"];

pub(crate) const LAYOUTS: &[Layout] = &[
    head_only("short_put", CHANGED),
    head_only("short_append", CHANGED),
    head_only("short_touch", CHANGED),
    head_only("short_delete", CHANGED),
    Layout {
        tool: "short_get",
        head: &["agent", "created_at", "ttl_seconds"],
        sections: &[],
        body: &["content"],
    },
    Layout {
        tool: "short_list",
        head: &[],
        sections: &[Section::Table {
            key: "entries",
            columns: &[
                "redis_key",
                "agent",
                "created_at",
                "token_estimate",
                "ttl_seconds",
            ],
        }],
        body: &[],
    },
    Layout {
        tool: "short_search",
        head: &[],
        sections: &[Section::Blocks {
            key: "hits",
            title: &["redis_key", "score"],
            body: &["excerpt"],
        }],
        body: &[],
    },
    head_only("short_cleanup", &["removed_count"]),
    head_only("short_promote", &["action", "persistent_path", "revision"]),
    head_only(
        "short_lock",
        &["acquired", "holder", "note", "expires_in_seconds"],
    ),
    head_only("short_unlock", &["released"]),
];
