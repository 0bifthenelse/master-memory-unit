//! Short text answers of the messages: which fields each tool shows.
use mmu_core::answer::{Layout, Section};

const fn layout(
    tool: &'static str,
    head: &'static [&'static str],
    sections: &'static [Section],
) -> Layout {
    Layout {
        tool,
        head,
        sections,
        body: &[],
    }
}

const MESSAGES: &[Section] = &[Section::Blocks {
    key: "messages",
    title: &["agent", "from", "room", "created_at", "ts"],
    body: &["text"],
}];
const ONLINE: &[Section] = &[Section::Table {
    key: "online",
    columns: &["agent", "status", "idle_seconds"],
}];

pub(crate) const LAYOUTS: &[Layout] = &[
    layout(
        "imc_dashboard",
        &["room", "agent", "status", "unread", "more", "done_notes"],
        &[
            Section::Table {
                key: "agents",
                columns: &["agent", "status", "idle_seconds", "task", "parent"],
            },
            Section::Table {
                key: "locks",
                columns: &["resource", "holder", "note", "expires_in_seconds"],
            },
            Section::Table {
                key: "notes",
                columns: &["id", "state", "from", "by", "to", "text"],
            },
            Section::Blocks {
                key: "messages",
                title: &["from", "to", "created_at"],
                body: &["text"],
            },
        ],
    ),
    layout("imc_note", &["id", "room", "state", "by"], &[]),
    layout("imc_post", &["message_id"], &[]),
    layout("imc_dm", &["message_id"], &[]),
    // The agent of an inbox is the caller, who knows its name.
    layout("imc_board", &[], MESSAGES),
    layout("imc_inbox", &[], MESSAGES),
    layout("imc_online", &["agent", "status"], ONLINE),
    layout("imc_presence", &["agent", "status"], ONLINE),
];
