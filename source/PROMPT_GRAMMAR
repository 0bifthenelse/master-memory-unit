#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptCommand {
    List {
        namespace: String,
    },
    Show {
        path: String,
    },
    Find {
        term: String,
    },
    Search {
        terms: String,
    },
    WhatDoIKnowAbout {
        term: String,
    },
    WhereIsStored {
        term: String,
    },
    Remember {
        namespace: String,
        name: String,
        content: String,
    },
    Append {
        path: String,
        content: String,
    },
    Forget {
        path: String,
    },
    Restore {
        path: String,
    },
    Index {
        namespace: String,
    },
    Stats,
    CacheStats,
    Help,
    Exit,
    Unrecognized {
        raw: String,
    },
}

fn strip_prefix_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() < prefix.len() {
        return None;
    }
    let (head, tail) = input.split_at(prefix.len());
    if head.eq_ignore_ascii_case(prefix) {
        Some(tail)
    } else {
        None
    }
}

fn strip_suffix_ci<'a>(input: &'a str, suffix: &str) -> Option<&'a str> {
    if input.len() < suffix.len() {
        return None;
    }
    let (head, tail) = input.split_at(input.len() - suffix.len());
    if tail.eq_ignore_ascii_case(suffix) {
        Some(head)
    } else {
        None
    }
}

/// Parses one line of deterministic prompt input into a `PromptCommand`.
/// This performs no inference: unrecognized input is returned verbatim as
/// `Unrecognized` rather than guessed at.
pub fn parse_prompt_line(raw: &str) -> PromptCommand {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_suffix('?').unwrap_or(trimmed).trim_end();

    if trimmed.eq_ignore_ascii_case("stats") {
        return PromptCommand::Stats;
    }
    if trimmed.eq_ignore_ascii_case("cache stats") {
        return PromptCommand::CacheStats;
    }
    if trimmed.eq_ignore_ascii_case("help") {
        return PromptCommand::Help;
    }
    if trimmed.eq_ignore_ascii_case("exit") || trimmed.eq_ignore_ascii_case("quit") {
        return PromptCommand::Exit;
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "what do i know about ") {
        return PromptCommand::WhatDoIKnowAbout {
            term: rest.trim().to_string(),
        };
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "where is ") {
        if let Some(term) = strip_suffix_ci(rest.trim_end(), " stored") {
            return PromptCommand::WhereIsStored {
                term: term.trim().to_string(),
            };
        }
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "remember ") {
        let mut parts = rest.trim_start().splitn(3, ' ');
        let namespace = parts.next().unwrap_or("").to_string();
        let name = parts.next().unwrap_or("").to_string();
        let content = parts.next().unwrap_or("").to_string();
        if !namespace.is_empty() && !name.is_empty() {
            return PromptCommand::Remember {
                namespace,
                name,
                content,
            };
        }
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "append ") {
        let mut parts = rest.trim_start().splitn(2, ' ');
        let path = parts.next().unwrap_or("").to_string();
        let content = parts.next().unwrap_or("").to_string();
        if !path.is_empty() {
            return PromptCommand::Append { path, content };
        }
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "forget ") {
        return PromptCommand::Forget {
            path: rest.trim().to_string(),
        };
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "restore ") {
        return PromptCommand::Restore {
            path: rest.trim().to_string(),
        };
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "list ") {
        return PromptCommand::List {
            namespace: rest.trim().to_string(),
        };
    }
    if trimmed.eq_ignore_ascii_case("list") {
        return PromptCommand::List {
            namespace: String::new(),
        };
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "show ") {
        return PromptCommand::Show {
            path: rest.trim().to_string(),
        };
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "find ") {
        return PromptCommand::Find {
            term: rest.trim().to_string(),
        };
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "search ") {
        return PromptCommand::Search {
            terms: rest.trim().to_string(),
        };
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "index ") {
        return PromptCommand::Index {
            namespace: rest.trim().to_string(),
        };
    }
    if trimmed.eq_ignore_ascii_case("index") {
        return PromptCommand::Index {
            namespace: String::new(),
        };
    }

    PromptCommand::Unrecognized {
        raw: raw.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_list_with_namespace() {
        assert_eq!(
            parse_prompt_line("list blockchain/security"),
            PromptCommand::List {
                namespace: "blockchain/security".to_string()
            }
        );
    }

    #[test]
    fn parses_bare_list() {
        assert_eq!(
            parse_prompt_line("list"),
            PromptCommand::List {
                namespace: String::new()
            }
        );
    }

    #[test]
    fn parses_show() {
        assert_eq!(
            parse_prompt_line("show blockchain/security/audit/REENTRANCY"),
            PromptCommand::Show {
                path: "blockchain/security/audit/REENTRANCY".to_string()
            }
        );
    }

    #[test]
    fn parses_find() {
        assert_eq!(
            parse_prompt_line("find reentrancy"),
            PromptCommand::Find {
                term: "reentrancy".to_string()
            }
        );
    }

    #[test]
    fn parses_search() {
        assert_eq!(
            parse_prompt_line("search security audit"),
            PromptCommand::Search {
                terms: "security audit".to_string()
            }
        );
    }

    #[test]
    fn parses_what_do_i_know_about_with_question_mark() {
        assert_eq!(
            parse_prompt_line("what do I know about reentrancy?"),
            PromptCommand::WhatDoIKnowAbout {
                term: "reentrancy".to_string()
            }
        );
    }

    #[test]
    fn parses_where_is_stored_with_question_mark() {
        assert_eq!(
            parse_prompt_line("where is access control stored?"),
            PromptCommand::WhereIsStored {
                term: "access control".to_string()
            }
        );
    }

    #[test]
    fn parses_remember_with_namespace_name_content() {
        assert_eq!(
            parse_prompt_line(
                "remember blockchain/security/audit REENTRANCY attacker re-enters withdraw"
            ),
            PromptCommand::Remember {
                namespace: "blockchain/security/audit".to_string(),
                name: "REENTRANCY".to_string(),
                content: "attacker re-enters withdraw".to_string(),
            }
        );
    }

    #[test]
    fn parses_append() {
        assert_eq!(
            parse_prompt_line("append blockchain/security/audit/REENTRANCY more detail here"),
            PromptCommand::Append {
                path: "blockchain/security/audit/REENTRANCY".to_string(),
                content: "more detail here".to_string(),
            }
        );
    }

    #[test]
    fn parses_forget_and_restore() {
        assert_eq!(
            parse_prompt_line("forget blockchain/security/audit/REENTRANCY"),
            PromptCommand::Forget {
                path: "blockchain/security/audit/REENTRANCY".to_string()
            }
        );
        assert_eq!(
            parse_prompt_line("restore blockchain/security/audit/REENTRANCY"),
            PromptCommand::Restore {
                path: "blockchain/security/audit/REENTRANCY".to_string()
            }
        );
    }

    #[test]
    fn parses_index_with_and_without_namespace() {
        assert_eq!(
            parse_prompt_line("index blockchain/security/audit"),
            PromptCommand::Index {
                namespace: "blockchain/security/audit".to_string()
            }
        );
        assert_eq!(
            parse_prompt_line("index"),
            PromptCommand::Index {
                namespace: String::new()
            }
        );
    }

    #[test]
    fn parses_stats_cache_stats_help_exit_case_insensitively() {
        assert_eq!(parse_prompt_line("stats"), PromptCommand::Stats);
        assert_eq!(parse_prompt_line("Stats"), PromptCommand::Stats);
        assert_eq!(parse_prompt_line("cache stats"), PromptCommand::CacheStats);
        assert_eq!(parse_prompt_line("Cache Stats"), PromptCommand::CacheStats);
        assert_eq!(parse_prompt_line("help"), PromptCommand::Help);
        assert_eq!(parse_prompt_line("exit"), PromptCommand::Exit);
        assert_eq!(parse_prompt_line("quit"), PromptCommand::Exit);
    }

    #[test]
    fn unrecognized_input_is_returned_verbatim_not_guessed() {
        assert_eq!(
            parse_prompt_line("do a barrel roll"),
            PromptCommand::Unrecognized {
                raw: "do a barrel roll".to_string()
            }
        );
    }
}
