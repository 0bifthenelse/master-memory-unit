use super::picture::{draw_graph, Glyphs};
use super::*;
use unicode_width::UnicodeWidthStr;

fn index_of(records: &[(&str, &str)]) -> SearchIndex {
    let mut index = SearchIndex::default();
    for (path, content) in records {
        let record = crate::record::MemoryRecord::new(
            path.to_string(),
            "agent:test".to_string(),
            "a summary with an accent \u{e9} and a wide \u{4f60}\u{597d} text for the picture"
                .to_string(),
            vec![],
            content.to_string(),
        );
        index.insert(PathMeta::from_record(path, &record));
    }
    index
}

fn shop() -> SearchIndex {
    index_of(&[
        ("knowledge/rust/DECIMAL_TYPE", "money as integer cents"),
        (
            "project/shop/CART_TOTAL",
            "see Knowledge/Rust/decimal-type, and project/shop/OLD_PRICE or project/other/OLD_PRICE",
        ),
        ("project/shop/CHECKOUT_FLOW", "after CART_TOTAL comes NOTE_A"),
        ("project/shop/NOTE_A", "quokka wombat numbat"),
        ("user/NOTE_A", "quokka wombat numbat bilby"),
    ])
}

fn tie_paths(graph: &Graph) -> Vec<(&str, &str, bool)> {
    let path = |node: usize| graph.nodes[node].path.as_str();
    graph
        .ties
        .iter()
        .map(|tie| (path(tie.from), path(tie.to), tie.kind == TieKind::Names))
        .collect()
}

#[test]
fn records_are_named_by_path_or_by_a_unique_name() {
    let index = shop();
    let graph = build_graph(&index, Scope::Folder("project/shop"), 60);
    let named: Vec<_> = tie_paths(&graph).into_iter().filter(|t| t.2).collect();
    assert_eq!(
        named,
        [
            (
                "project/shop/CART_TOTAL",
                "knowledge/rust/DECIMAL_TYPE",
                true
            ),
            (
                "project/shop/CHECKOUT_FLOW",
                "project/shop/CART_TOTAL",
                true
            ),
        ],
        "NOTE_A exists twice"
    );
    assert_eq!(graph.missing.len(), 1);
    assert_eq!(graph.missing[0].path, "project/shop/OLD_PRICE");

    let around = build_graph(&index, Scope::Record("project/shop/NOTE_A"), 60);
    assert!(tie_paths(&around).contains(&("user/NOTE_A", "project/shop/NOTE_A", false)));
    let store = build_graph(&index, Scope::Store, 60);
    assert_eq!(store.nodes.len(), 3);
    assert!(tie_paths(&store).contains(&("project/shop", "knowledge/rust", true)));
}

#[test]
fn words_that_many_records_have_make_no_tie() {
    let mut records: Vec<(String, String)> = (0..40)
        .map(|n| (format!("a/R{n}"), format!("common words here own{n}")))
        .collect();
    records[3].1.push_str(" quokka wombat");
    records[7].1.push_str(" quokka wombat");
    let borrowed: Vec<(&str, &str)> = records
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let index = index_of(&borrowed);
    let ties = index.word_ties();
    let alike = ties.alike("a/R3");
    assert_eq!(alike.len(), 1);
    assert_eq!(alike[0].meta.path, "a/R7");
    assert_eq!(alike[0].words, ["quokka", "wombat"]);
    assert!(ties.alike("a/R5").is_empty());
}

#[test]
fn a_picture_keeps_its_width_and_marks_each_tied_row() {
    let index = shop();
    let graph = build_graph(&index, Scope::Folder("project"), 60);
    for width in [28, 71, 80, 96, 120, 200] {
        for glyphs in [Glyphs::ASCII, Glyphs::LINES] {
            let picture = draw_graph(&graph, width, glyphs).unwrap();
            for line in picture.to_text().lines() {
                assert!(line.width() <= width, "{width}: {line}");
            }
            let drawn: usize = picture.rails.iter().map(|rail| rail.members.len()).sum();
            assert!(!picture.header.contains("not drawn"));
            assert_eq!(drawn == graph.ties.len(), width > 28);
            for line in &picture.lines {
                let Some(node) = line.node else { continue };
                let cells: String = line.text.chars().rev().collect();
                for (number, rail) in picture.rails.iter().enumerate() {
                    let is_here = line.rails.contains(&Some(number));
                    assert!(is_here || !rail.touches(node));
                }
                let owned = picture.rails.iter().any(|rail| rail.owner == node);
                assert_eq!(cells.contains(glyphs.owner), owned);
            }
        }
    }
    assert!(draw_graph(&graph, 27, Glyphs::ASCII).is_err());
}
