//! The INI writer: a deterministic reverse projection of the shared AST.
//!
//! # What the writer writes
//!
//! The input is an all-quoted `CustomNode` tree (the shape `ini_to_node`
//! produces, or the YAML hub's parse of a `{section: {key: value}}` document).
//! Every section is `[` + name + `]` (one extra space is inserted before the
//! closing bracket when `name` ends in `]`, so the reader reads the name back
//! unchanged), every pair is `key = value`, both followed by a single LF.
//! Scalar *styles* are decoration and are stripped: the `.value` is the data.
//! There is no escaping, no BOM, no comment, no blank separator line, and no
//! continuation line. `DEFAULT` is an ordinary section.
//!
//! # What the writer refuses
//!
//! A shape the reader could not read back byte-for-byte is refused with an
//! `IniError` (never skipped, never "written as best it can"): see W1–W6 in
//! `.workbuddy/ini-writer-design.md` §2.4. In particular a key holding `=` /
//! `:`, a key starting with `[` / `;` / `#`, an unspellable edge blank, and
//! a value or name holding `\n`. Internal `\r`, `]` in the middle of a key,
//! and a non-leading `[` are **data** and are written verbatim (charter
//! D2/D3). An empty section name is spellable as `[]` (charter D1), and a
//! name ending in `]` is spelled with a trailing space (`a]` → `[a] ]`) so
//! the reader returns the original name (charter D4).

use pyrs_ast::ast::{CustomNode, NodeMap};

use crate::error::IniError;

/// Render an all-quoted tree as canonical INI text.
///
/// The result is deterministic: section and key order follow the `NodeMap`
/// insertion order, the separator is exactly `" = "`, and every line ends in
/// LF. Re-reading the output with [`crate::reader::ini_to_node`] yields [`canonicalize`] of
/// the input tree (contract C1).
///
/// ```
/// use pyrs_ini::{ini_to_node, to_ini};
/// let node = ini_to_node("[s]\na=1\n").unwrap();
/// assert_eq!(to_ini(&node).unwrap(), "[s]\na = 1\n");
/// ```
pub fn to_ini(node: &CustomNode) -> Result<String, IniError> {
    let CustomNode::Mapping { pairs, .. } = node else {
        return Err(IniError::UnsupportedRoot {
            path: "$".to_string(),
            detail: "the document root must be a mapping of sections".to_string(),
        });
    };

    let mut out = String::new();
    for (section_key, body) in pairs.iter() {
        let name = section_name(section_key)?;
        emit_section(&mut out, name, body)?;
    }
    Ok(out)
}

/// The scalar text of a section key, ignoring its style (C_R N1).
fn section_name(key: &CustomNode) -> Result<&str, IniError> {
    match key {
        CustomNode::Scalar { value, .. } => Ok(value.as_ref()),
        CustomNode::Mapping { .. }
        | CustomNode::Sequence { .. }
        | CustomNode::Null { .. }
        | CustomNode::Alias { .. } => Err(IniError::UnsupportedSection {
            path: "$".to_string(),
            detail: "a section name must be a scalar".to_string(),
        }),
    }
}

/// Spell a section header so that the reader returns `name` unchanged.
///
/// The reader strips *trailing* `]` characters off a header (`trim_end_matches`
/// followed by `trim`). A name that already ends in `]` therefore needs one
/// separating space before the closing bracket: `a]` → `[a] ]`, `a]]` →
/// `[a]] ]`, `]` → `[] ]`. An empty name stays `[]` (D1), and a name that
/// does not end in `]` uses the ordinary `[name]` form.
fn section_header(name: &str) -> String {
    if name.ends_with(']') {
        format!("[{name} ]\n")
    } else {
        format!("[{name}]\n")
    }
}

/// Emit one `[section]` and all of its pairs.
fn emit_section(out: &mut String, name: &str, body: &CustomNode) -> Result<(), IniError> {
    let path = format!("$.{name}");
    check_section_name(name, &path)?;

    out.push_str(&section_header(name));

    match body {
        CustomNode::Mapping { pairs, .. } => {
            for (key, value) in pairs.iter() {
                emit_pair(out, key, value, &path)?;
            }
            Ok(())
        }
        // A null body is an empty section: the reader reads it back as an
        // empty mapping, which is the C_R N2 normalization of Null.
        CustomNode::Null { .. } => Ok(()),
        CustomNode::Scalar { .. } | CustomNode::Sequence { .. } | CustomNode::Alias { .. } => {
            Err(IniError::UnsupportedRoot {
                path,
                detail: "a section body must be a mapping or null".to_string(),
            })
        }
    }
}

/// W5: reject a section name the reader could not return unchanged.
///
/// D1: an empty name is fine (`[]` reads back as `""`). D3: an internal `\r`
/// is data, so only *edge* whitespace is refused. D4: a trailing `]` is no
/// longer a refusal — [`section_header`] spells it with a separating space
/// and the reader returns the original name.
fn check_section_name(name: &str, path: &str) -> Result<(), IniError> {
    if name.contains('\n') {
        return Err(IniError::UnsupportedSection {
            path: path.to_string(),
            detail: "a section name cannot hold a line break".to_string(),
        });
    }
    if has_edge_blank(name) {
        return Err(IniError::UnsupportedSection {
            path: path.to_string(),
            detail: "a section name cannot have leading or trailing whitespace".to_string(),
        });
    }
    Ok(())
}

/// Emit one `key = value` line.
fn emit_pair(
    out: &mut String,
    key: &CustomNode,
    value: &CustomNode,
    section_path: &str,
) -> Result<(), IniError> {
    let CustomNode::Scalar {
        value: key_text, ..
    } = key
    else {
        return Err(IniError::UnsupportedKey {
            path: section_path.to_string(),
            detail: "a key must be a scalar".to_string(),
        });
    };
    let path = format!("{section_path}.{key_text}");
    check_key(key_text.as_ref(), &path)?;
    let value_text = pair_value(value, &path)?;

    out.push_str(key_text.as_ref());
    out.push_str(" = ");
    out.push_str(value_text);
    out.push('\n');
    Ok(())
}

/// W3: reject a key that would be truncated, split, or read as a section.
///
/// D2 narrows the old "contains `[` or `]`" rule: only a **leading** `[` is
/// section syntax; `x]y` and `a[b` are spellable and are written verbatim.
fn check_key(key: &str, path: &str) -> Result<(), IniError> {
    if key.contains('=') || key.contains(':') {
        return Err(IniError::UnsupportedKey {
            path: path.to_string(),
            detail: "a key cannot hold `=` or `:` (the reader splits there)".to_string(),
        });
    }
    if key.contains('\n') {
        return Err(IniError::UnsupportedKey {
            path: path.to_string(),
            detail: "a key cannot hold a line break".to_string(),
        });
    }
    if key.starts_with('[') || key.starts_with(';') || key.starts_with('#') {
        return Err(IniError::UnsupportedKey {
            path: path.to_string(),
            detail: "a key cannot start with `[`, `;` or `#`".to_string(),
        });
    }
    if has_edge_blank(key) {
        return Err(IniError::UnsupportedKey {
            path: path.to_string(),
            detail: "a key cannot have leading or trailing whitespace".to_string(),
        });
    }
    Ok(())
}

/// W4: the value text, with Null spelled as the empty string (C_R N4).
fn pair_value<'a>(value: &'a CustomNode, path: &str) -> Result<&'a str, IniError> {
    match value {
        CustomNode::Scalar { value, .. } => {
            check_value(value.as_ref(), path)?;
            Ok(value.as_ref())
        }
        CustomNode::Null { .. } => Ok(""),
        CustomNode::Mapping { .. } | CustomNode::Sequence { .. } | CustomNode::Alias { .. } => {
            Err(IniError::UnsupportedValue {
                path: path.to_string(),
                detail: "a value must be a scalar or null".to_string(),
            })
        }
    }
}

/// W4: reject a value the reader would trim or split across lines.
///
/// D3: internal `\r` is data (the reader's `lines()` only consumes a `\r`
/// immediately before a `\n`), so it is not a refusal.
fn check_value(value: &str, path: &str) -> Result<(), IniError> {
    if value.contains('\n') {
        return Err(IniError::UnsupportedValue {
            path: path.to_string(),
            detail: "a value cannot hold a line break (continuations are outside the domain)"
                .to_string(),
        });
    }
    if has_edge_blank(value) {
        return Err(IniError::UnsupportedValue {
            path: path.to_string(),
            detail: "a value cannot have leading or trailing whitespace".to_string(),
        });
    }
    Ok(())
}

/// Whether the text has whitespace at either edge.
///
/// This is exactly the predicate `str::trim()` uses (`char::is_whitespace`),
/// so a shape passing this check survives the reader's `trim()` unchanged.
fn has_edge_blank(text: &str) -> bool {
    text.chars().next().is_some_and(char::is_whitespace)
        || text.chars().next_back().is_some_and(char::is_whitespace)
}

/// The closed normalization `C_R`: the unique tree `R(W(t))` produces.
///
/// This is an independent oracle for contract C1, *not* a call to the
/// write/read cycle. It implements N1–N6 directly:
///
/// - N1: section keys become `plain_scalar(value)`, style/meta ignored.
/// - N2: a section body becomes `plain_mapping(pairs)`; Null becomes empty.
/// - N3: keys and values become `double_quoted_scalar(value)`.
/// - N4: a Null value becomes the empty string.
/// - N5: repeated names/keys are last-wins at the first insertion position
///   (`NodeMap::insert` semantics).
/// - N6: insertion order is preserved; nothing is sorted.
///
/// Shapes the writer refuses are reported as `Err` with the same refusal
/// code, so the oracle stays closed — no open guard, no silent tolerance.
pub fn canonicalize(node: &CustomNode) -> Result<CustomNode, IniError> {
    let CustomNode::Mapping { pairs, .. } = node else {
        return Err(IniError::UnsupportedRoot {
            path: "$".to_string(),
            detail: "the document root must be a mapping of sections".to_string(),
        });
    };

    let mut sections: NodeMap<CustomNode, CustomNode> = NodeMap::default();
    for (section_key, body) in pairs.iter() {
        let name = section_name(section_key)?;
        let path = format!("$.{name}");
        check_section_name(name, &path)?;
        let canon_body = canonical_body(body, &path)?;
        sections.insert(CustomNode::plain_scalar(name), canon_body);
    }
    Ok(CustomNode::plain_mapping(sections))
}

/// C_R N2/N3/N4/N5 for one section body.
fn canonical_body(body: &CustomNode, path: &str) -> Result<CustomNode, IniError> {
    match body {
        CustomNode::Null { .. } => Ok(CustomNode::plain_mapping(NodeMap::default())),
        CustomNode::Mapping { pairs, .. } => {
            let mut values: NodeMap<CustomNode, CustomNode> = NodeMap::default();
            for (key, value) in pairs.iter() {
                let CustomNode::Scalar {
                    value: key_text, ..
                } = key
                else {
                    return Err(IniError::UnsupportedKey {
                        path: path.to_string(),
                        detail: "a key must be a scalar".to_string(),
                    });
                };
                let key_path = format!("{path}.{key_text}");
                check_key(key_text.as_ref(), &key_path)?;
                let value_text = pair_value(value, &key_path)?;
                values.insert(
                    CustomNode::double_quoted_scalar(key_text.as_ref()),
                    CustomNode::double_quoted_scalar(value_text),
                );
            }
            Ok(CustomNode::plain_mapping(values))
        }
        CustomNode::Scalar { .. } | CustomNode::Sequence { .. } | CustomNode::Alias { .. } => {
            Err(IniError::UnsupportedRoot {
                path: path.to_string(),
                detail: "a section body must be a mapping or null".to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests;
