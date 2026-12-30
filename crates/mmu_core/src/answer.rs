//! How a server answers: JSON for programs, or short text for agents (`MMU_ANSWER=text`). Also `MMU_TOOLS`.
use serde_json::{json, Value};

const SHORT_KEY_PREFIX: &str = "MMU:V1:SHORT:";
/// These values explain themselves, so they come without their name.
const NAMELESS: [&str; 3] = ["action", "path", "redis_key"];
const TIMES: [&str; 7] = [
    "last_write",
    "created_at",
    "last_access",
    "last_seen",
    "last_read",
    "ts",
    "timestamp",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnswerFormat {
    #[default]
    Json,
    Text,
}

impl AnswerFormat {
    /// `MMU_ANSWER=text` gives `Text`, everything else `Json`.
    pub fn from_env() -> Self {
        match std::env::var("MMU_ANSWER").as_deref() {
            Ok("text") => AnswerFormat::Text,
            _ => AnswerFormat::Json,
        }
    }
}

/// What the environment of a server asks for. The default suits every client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServerSettings {
    pub format: AnswerFormat,
    /// `MMU_TOOLS=daily`: `tools/list` leaves out the maintenance tools. Calls to them still work.
    pub is_daily: bool,
}

impl ServerSettings {
    pub fn from_env() -> Self {
        ServerSettings {
            format: AnswerFormat::from_env(),
            is_daily: std::env::var("MMU_TOOLS").as_deref() == Ok("daily"),
        }
    }

    /// Answer of `tools/list`.
    pub fn list_tools(&self, mut tools: Vec<Value>, maintenance_tools: &[&str]) -> Value {
        if self.is_daily {
            let is_maintenance = |tool: &Value| {
                let name = tool["name"].as_str().unwrap_or_default();
                maintenance_tools.contains(&name)
            };
            tools.retain(|tool| !is_maintenance(tool));
        }
        let mut answer = json!({});
        answer["tools"] = Value::Array(tools);
        answer
    }

    /// Answer of `tools/call`. Errors are always plain text.
    pub fn answer_tool(
        &self,
        layouts: &[Layout],
        tool: &str,
        result: &Result<Value, String>,
    ) -> Value {
        let text = match result {
            Ok(payload) => render(self.format, layouts, tool, payload),
            Err(message) => message.clone(),
        };
        // Moved, because `json!` copies the values it gets.
        let mut content = json!({"type": "text"});
        content["text"] = Value::String(text);
        let mut answer = json!({"isError": result.is_err()});
        answer["content"] = Value::Array(vec![content]);
        answer
    }
}

/// A list in the payload.
pub enum Section {
    /// One line of column names, then one line for each row.
    Table {
        key: &'static str,
        columns: &'static [&'static str],
    },
    /// For rows with long texts: a `##` line with the title fields, then the body fields as they are.
    Blocks {
        key: &'static str,
        title: &'static [&'static str],
        body: &'static [&'static str],
    },
}

/// Which fields of a payload the text shows, and where. Fields without a place are left out.
pub struct Layout {
    pub tool: &'static str,
    pub head: &'static [&'static str],
    pub sections: &'static [Section],
    pub body: &'static [&'static str],
}

/// A tool without a layout answers in JSON.
pub fn render(format: AnswerFormat, layouts: &[Layout], tool: &str, payload: &Value) -> String {
    let layout = match format {
        AnswerFormat::Json => None,
        AnswerFormat::Text => layouts.iter().find(|layout| layout.tool == tool),
    };
    match layout {
        Some(layout) => render_text(layout, payload),
        None => render_json(payload),
    }
}

fn render_json(payload: &Value) -> String {
    // Most answers fit, so the text does not move while it grows.
    let mut text = Vec::with_capacity(16 * 1024);
    match serde_json::to_writer(&mut text, payload) {
        Ok(()) => String::from_utf8(text).unwrap_or_default(),
        Err(_) => payload.to_string(),
    }
}

fn render_text(layout: &Layout, payload: &Value) -> String {
    let mut lines: Vec<String> = Vec::new();
    let paging = ["next_cursor", "truncated"];
    lines.extend(named_values(
        payload,
        layout.head.iter().chain(paging.iter()),
    ));
    let tables = |section: &&Section| matches!(section, Section::Table { .. });
    let has_many_tables = layout.sections.iter().filter(tables).count() > 1;
    for section in layout.sections {
        match section {
            Section::Table { key, columns } => {
                let rows = rows_of(payload, key);
                if rows.is_empty() {
                    continue;
                }
                let names = columns.join("\t");
                lines.push(if has_many_tables {
                    format!("{key}: {names}")
                } else {
                    names
                });
                for row in rows {
                    let cells: Vec<String> = columns
                        .iter()
                        .map(|name| value_text(name, &row[*name]).unwrap_or_default())
                        .collect();
                    lines.push(cells.join("\t"));
                }
            }
            Section::Blocks { key, title, body } => {
                for row in rows_of(payload, key) {
                    let title = named_values(row, title.iter()).unwrap_or_default();
                    lines.push(format!("## {title}"));
                    lines.extend(texts(row, body));
                }
            }
        }
    }
    lines.extend(texts(payload, layout.body));
    if lines.is_empty() {
        "(none)".to_string()
    } else {
        lines.join("\n")
    }
}

fn rows_of<'a>(payload: &'a Value, key: &str) -> &'a [Value] {
    payload[key].as_array().map_or(&[], Vec::as_slice)
}

/// Fields with a text, unchanged.
fn texts<'a>(row: &'a Value, names: &'a [&str]) -> impl Iterator<Item = String> + 'a {
    names
        .iter()
        .filter_map(|name| row[*name].as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// One line of `name=value`. `None` when no field has a value.
fn named_values<'a>(row: &Value, names: impl Iterator<Item = &'a &'a str>) -> Option<String> {
    let parts: Vec<String> = names
        .filter_map(|name| {
            let value = value_text(name, &row[*name])?;
            let is_nameless = NAMELESS.contains(name) || *name == "revision";
            Some(if is_nameless {
                value
            } else {
                format!("{name}={value}")
            })
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The value on one line. `None` for a missing, null or empty value.
fn value_text(name: &str, value: &Value) -> Option<String> {
    let text = match value {
        Value::Null => return None,
        Value::String(text) if name == "redis_key" => {
            one_line(text.strip_prefix(SHORT_KEY_PREFIX).unwrap_or(text))
        }
        Value::String(text) if TIMES.contains(&name) => whole_seconds(text),
        Value::String(text) => one_line(text),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().filter_map(|v| value_text("", v)).collect();
            items.join(",")
        }
        other if name == "revision" => format!("r{other}"),
        other => other.to_string(),
    };
    (!text.is_empty()).then_some(text)
}

fn one_line(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// Cuts the fraction of a UTC time.
fn whole_seconds(time: &str) -> String {
    match time.split_once('.') {
        Some((seconds, _)) if time.ends_with('Z') => format!("{seconds}Z"),
        _ => one_line(time),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUTS: &[Layout] = &[Layout {
        tool: "t",
        head: &["action", "path", "revision", "is_new", "note"],
        sections: &[
            Section::Table {
                key: "rows",
                columns: &["name", "revision", "tags", "last_write"],
            },
            Section::Blocks {
                key: "hits",
                title: &["path", "date"],
                body: &["summary", "content"],
            },
        ],
        body: &["content"],
    }];

    #[test]
    fn text_shows_every_value_once_and_leaves_out_empty_ones() {
        let payload = json!({
            "action": "updated", "path": "a/B", "revision": 8, "is_new": false, "note": "",
            "truncated": true, "next_cursor": 5,
            "rows": [
                {"name": "x\ty\nz", "revision": 2, "tags": ["a", "b"], "last_write": "2026-01-02T03:04:05.678Z"},
                {"name": "w", "revision": null},
            ],
            "hits": [{"path": "a/C", "date": null, "summary": "S", "content": "one\ntwo"}],
            "content": "end",
        });
        let expected = "updated a/B r8 is_new=false next_cursor=5 truncated=true\n\
            name\trevision\ttags\tlast_write\n\
            x y z\tr2\ta,b\t2026-01-02T03:04:05Z\n\
            w\t\t\t\n\
            ## a/C\nS\none\ntwo\n\
            end";
        assert_eq!(render(AnswerFormat::Text, LAYOUTS, "t", &payload), expected);
        assert_eq!(
            render(AnswerFormat::Text, LAYOUTS, "t", &json!({"rows": []})),
            "(none)"
        );
        for (format, tool) in [(AnswerFormat::Json, "t"), (AnswerFormat::Text, "other")] {
            assert_eq!(render(format, LAYOUTS, tool, &payload), payload.to_string());
        }
    }
}
