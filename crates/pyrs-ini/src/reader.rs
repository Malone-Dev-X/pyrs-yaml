//! The INI reader, migrated verbatim from `crates/pyrs-yaml-cli/src/lib.rs`.
//!
//! Hard constraint (charter §5.2 / AC-7): parsing rules, dedup semantics, and
//! **error strings** are byte-for-byte the originals. This module owns no new
//! behavior; the writer's normalization lives in [`crate::writer`].

use pyrs_ast::ast::{CustomNode, NodeMap};

/// `{section: {key: str}}` as an all-quoted AST, mirroring `load_ini`
/// output (strings must never re-resolve).
pub fn ini_to_node(src: &str) -> Result<CustomNode, Box<dyn std::error::Error>> {
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut current: Option<usize> = None;
    for line in src.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
            continue;
        }
        if let Some(rest) = t.strip_prefix('[') {
            let name = rest.trim_end_matches(']').trim();
            sections.push((name.to_string(), Vec::new()));
            current = Some(sections.len() - 1);
            continue;
        }
        let Some(idx) = current else {
            return Err(format!("INI key before any section: {t}").into());
        };
        let Some((k, v)) = t.split_once(['=', ':']) else {
            return Err(format!("malformed INI line: {t}").into());
        };
        sections[idx]
            .1
            .push((k.trim().to_string(), v.trim().to_string()));
    }
    let mut map: NodeMap<CustomNode, CustomNode> = NodeMap::default();
    for (name, pairs) in sections {
        let mut vals: NodeMap<CustomNode, CustomNode> = NodeMap::default();
        for (k, v) in pairs {
            vals.insert(
                CustomNode::double_quoted_scalar(k),
                CustomNode::double_quoted_scalar(v),
            );
        }
        map.insert(
            CustomNode::plain_scalar(name),
            CustomNode::plain_mapping(vals),
        );
    }
    Ok(CustomNode::plain_mapping(map))
}

#[cfg(test)]
mod tests;
