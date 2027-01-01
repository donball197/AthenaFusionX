use super::types::{StudyEntity, StudyFunction};
use crate::polyglot::SupportedLanguage;
use tree_sitter::{Parser, Query, QueryCursor};

pub(super) fn discover_functions(
    source: &str,
    language: SupportedLanguage,
    relative: &str,
) -> Vec<StudyFunction> {
    let mut parser = Parser::new();
    let ts_lang = language.tree_sitter_language();

    if parser.set_language(&ts_lang).is_err() {
        return Vec::new();
    }

    let Some(tree) = parser.parse(source, None) else {
        return Vec::new();
    };

    let Ok(query) = Query::new(&ts_lang, language.symbol_query()) else {
        return Vec::new();
    };

    let mut cursor = QueryCursor::new();
    let mut functions = Vec::new();

    for query_match in cursor.matches(&query, tree.root_node(), source.as_bytes()) {
        for capture in query_match.captures {
            let Ok(name) = capture.node.utf8_text(source.as_bytes()) else {
                continue;
            };

            let range = capture.node.range();

            functions.push(StudyFunction {
                path: relative.to_string(),
                language: format!("{language:?}"),
                name: name.to_string(),
                start_line: range.start_point.row + 1,
                end_line: range.end_point.row + 1,
            });
        }
    }

    functions
}

pub(super) fn discover_entities(
    source: &str,
    language: SupportedLanguage,
    relative: &str,
) -> Vec<StudyEntity> {
    let mut parser = Parser::new();
    let ts_lang = language.tree_sitter_language();

    if parser.set_language(&ts_lang).is_err() {
        return Vec::new();
    }

    let Some(tree) = parser.parse(source, None) else {
        return Vec::new();
    };

    let mut entities = Vec::new();
    collect_entities(tree.root_node(), source, language, relative, &mut entities);

    entities
}

fn collect_entities(
    node: tree_sitter::Node<'_>,
    source: &str,
    language: SupportedLanguage,
    relative: &str,
    entities: &mut Vec<StudyEntity>,
) {
    let kind = node.kind();

    let entity_kind = match language {
        SupportedLanguage::Rust => match kind {
            "struct_item" => Some("struct"),
            "enum_item" => Some("enum"),
            "trait_item" => Some("trait"),
            "impl_item" => Some("impl"),
            "mod_item" => Some("module"),
            _ => None,
        },
        SupportedLanguage::Python => match kind {
            "class_definition" => Some("class"),
            _ => None,
        },
        SupportedLanguage::JavaScript | SupportedLanguage::TypeScript => match kind {
            "class_declaration" => Some("class"),
            "interface_declaration" => Some("interface"),
            _ => None,
        },
        SupportedLanguage::C | SupportedLanguage::Cpp => match kind {
            "struct_specifier" => Some("struct"),
            "class_specifier" => Some("class"),
            _ => None,
        },
        SupportedLanguage::Go => match kind {
            "type_spec" => Some("type"),
            _ => None,
        },
        SupportedLanguage::PHP => match kind {
            "class_declaration" => Some("class"),
            "interface_declaration" => Some("interface"),
            "trait_declaration" => Some("trait"),
            _ => None,
        },
        SupportedLanguage::Zig => None,
    };

    if let Some(entity_kind) = entity_kind {
        if let Some(name) = entity_name(node, source, language, entity_kind) {
            let range = node.range();

            entities.push(StudyEntity {
                path: relative.to_string(),
                language: format!("{language:?}"),
                kind: entity_kind.to_string(),
                name,
                start_line: range.start_point.row + 1,
                end_line: range.end_point.row + 1,
            });
        }
    }

    let mut cursor = node.walk();

    for child in node.children(&mut cursor) {
        collect_entities(child, source, language, relative, entities);
    }
}

fn entity_name(
    node: tree_sitter::Node<'_>,
    source: &str,
    language: SupportedLanguage,
    entity_kind: &str,
) -> Option<String> {
    if let Some(name_node) = node.child_by_field_name("name") {
        return name_node.utf8_text(source.as_bytes()).ok().map(str::to_owned);
    }

    if matches!(language, SupportedLanguage::Rust) && entity_kind == "impl" {
        let type_node =
            node.child_by_field_name("type").or_else(|| node.child_by_field_name("trait"));

        if let Some(type_node) = type_node {
            let type_name = type_node.utf8_text(source.as_bytes()).ok()?;
            return Some(format!("impl {type_name}"));
        }

        return Some("impl".to_string());
    }

    Some(format!("<anonymous {entity_kind}>"))
}
