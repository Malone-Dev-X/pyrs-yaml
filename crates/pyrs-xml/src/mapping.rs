//! `XmlNode` -> shared `CustomNode` (the YAML side of the bridge).
//!
//! This is where the `+` convention lives. Structure that is not an element
//! name is prefixed with `+`, a character outside both the YAML plain-scalar
//! indicators and the XML `Name` production, so a reserved key can never
//! collide with a real element name. A text-only element with no attributes
//! short-circuits to a plain scalar instead of a `{+content: ...}` wrapper.

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use pyrs_ast::ast::{Chomping, CustomNode, NodeMap, NodeMeta, ScalarStyle};

use crate::error::XmlError;
use crate::model::{XmlNode, build};
use crate::scanner::{is_xml_whitespace, scan};

/// How the XML text is read. The two content switches default to `true`; the
/// two caps default to 256 and 1,000,000 and are validated before input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlOptions {
    /// Retain comments inside the root as `+c_<n>` parts (default `true`).
    pub comments: bool,
    /// Retain processing instructions inside the root as `+p_<n>` parts
    /// (default `true`).
    pub processing_instructions: bool,
    /// Maximum element nesting depth (default 256, must be `>= 1`).
    pub max_depth: usize,
    /// Maximum number of materialised nodes (default 1,000,000, `>= 1`).
    pub max_nodes: usize,
}

impl Default for XmlOptions {
    fn default() -> Self {
        Self {
            comments: true,
            processing_instructions: true,
            max_depth: 256,
            max_nodes: 1_000_000,
        }
    }
}

impl XmlOptions {
    /// Resolve the explicit options before a single byte of input is read.
    /// A zero cap is a configuration error, never a silent "unlimited".
    pub fn validate(&self) -> Result<(), XmlError> {
        if self.max_depth == 0 {
            return Err(XmlError::InvalidOptions {
                field: "max_depth",
                detail: "must be at least 1; 0 is not unlimited".to_string(),
            });
        }
        if self.max_nodes == 0 {
            return Err(XmlError::InvalidOptions {
                field: "max_nodes",
                detail: "must be at least 1; 0 is not unlimited".to_string(),
            });
        }
        Ok(())
    }
}

/// Read XML text into the shared AST with default options.
pub fn from_xml(text: &str) -> Result<CustomNode, XmlError> {
    from_xml_with_options(text, &XmlOptions::default())
}

/// Read XML text into the shared AST with explicit options.
///
/// Options are validated, then the text is scanned and refused at the `<!`
/// boundary for DTD/entity declarations, then built and mapped. No partial
/// tree is ever returned: the result is a node or a refusal.
pub fn from_xml_with_options(text: &str, options: &XmlOptions) -> Result<CustomNode, XmlError> {
    options.validate()?;
    let tokens = scan(text)?;
    let root = build(tokens, options.max_depth, options.max_nodes)?;
    let mut occurrence = 0usize;
    Ok(map_document(&root, options, &mut occurrence))
}

/// The document is a single mapping with the root element's QName as its one
/// key. There is no `+doc` wrapper — XML has exactly one root element, and a
/// wrapper would make every output less readable for no added information.
fn map_document(root: &XmlNode, options: &XmlOptions, occurrence: &mut usize) -> CustomNode {
    let (name, _, _) = element_parts(root);
    let mut pairs = NodeMap::default();
    pairs.insert(name_key(name), element_value(root, options, occurrence));
    CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: NodeMeta::default(),
    }
}

fn element_parts(node: &XmlNode) -> (&str, &[(String, String)], &[XmlNode]) {
    match node {
        XmlNode::Element {
            name,
            attrs,
            children,
            ..
        } => (name, attrs, children),
        // `build` guarantees the root and every child element node are
        // `Element`; this arm is unreachable for trees it produced.
        _ => ("", &[], &[]),
    }
}

/// A content part after §4.1 preprocessing (adjacent text merged, whitespace
/// dropped when there is an element child, comments/PIs optionally dropped).
enum Part<'a> {
    Text(String),
    Element(&'a XmlNode),
    /// The `usize` is the global occurrence index among preserved comments.
    Comment(String, usize),
    /// The `usize` is the global occurrence index among preserved PIs.
    Pi(String, String, usize),
}

fn build_parts<'a>(
    children: &'a [XmlNode],
    options: &XmlOptions,
    occurrence: &mut usize,
) -> Vec<Part<'a>> {
    let has_element_child = children
        .iter()
        .any(|child| matches!(child, XmlNode::Element { .. }));
    let mut parts: Vec<Part<'a>> = Vec::with_capacity(children.len());

    for child in children {
        match child {
            XmlNode::Text(text) => match parts.last_mut() {
                Some(Part::Text(last)) => last.push_str(text),
                _ => parts.push(Part::Text(text.clone())),
            },
            XmlNode::Element { .. } => parts.push(Part::Element(child)),
            XmlNode::Comment(body) => {
                if options.comments {
                    let index = *occurrence;
                    *occurrence += 1;
                    parts.push(Part::Comment(body.clone(), index));
                }
            }
            XmlNode::Pi { target, data } => {
                if options.processing_instructions {
                    let index = *occurrence;
                    *occurrence += 1;
                    parts.push(Part::Pi(target.clone(), data.clone(), index));
                }
            }
        }
    }

    if has_element_child {
        parts.retain(|part| match part {
            Part::Text(text) => !text.chars().all(is_xml_whitespace),
            _ => true,
        });
    }
    parts
}

/// The YAML value of an element, per the five shape rules in the spec.
fn element_value(node: &XmlNode, options: &XmlOptions, occurrence: &mut usize) -> CustomNode {
    let (_, attrs, children) = element_parts(node);
    let parts = build_parts(children, options, occurrence);

    let mut pairs = NodeMap::default();
    for (name, value) in attrs {
        pairs.insert(attr_key(name), xml_scalar(value));
    }

    if parts.is_empty() {
        return if pairs.is_empty() {
            null_node()
        } else {
            mapping(pairs)
        };
    }

    let only_elements = parts.iter().all(|part| matches!(part, Part::Element(_)));

    if parts.len() == 1 && matches!(parts[0], Part::Text(_)) {
        let Part::Text(text) = &parts[0] else {
            unreachable!("guarded above")
        };
        let value = xml_scalar(text);
        if pairs.is_empty() {
            return value;
        }
        pairs.insert(reserved_key("+content"), value);
        return mapping(pairs);
    }

    if only_elements {
        for part in parts {
            if let Part::Element(child) = part {
                insert_child(&mut pairs, child, options, occurrence);
            }
        }
        return mapping(pairs);
    }

    let items = parts
        .into_iter()
        .map(|part| part_node(part, options, occurrence))
        .collect::<Vec<_>>();
    pairs.insert(
        reserved_key("+content"),
        CustomNode::Sequence {
            items,
            flow_style: false,
            meta: NodeMeta::default(),
        },
    );
    mapping(pairs)
}

/// A child element under its QName; repeated siblings gather into a sequence
/// under that one key, in document order.
fn insert_child(
    pairs: &mut NodeMap<CustomNode, CustomNode>,
    child: &XmlNode,
    options: &XmlOptions,
    occurrence: &mut usize,
) {
    let (name, _, _) = element_parts(child);
    let key = name_key(name);
    let value = element_value(child, options, occurrence);
    match pairs.get_mut(&key) {
        Some(CustomNode::Sequence { items, .. }) => items.push(value),
        Some(existing) => {
            let first = core::mem::replace(existing, null_node());
            *existing = CustomNode::Sequence {
                items: vec![first, value],
                flow_style: false,
                meta: NodeMeta::default(),
            };
        }
        None => {
            pairs.insert(key, value);
        }
    }
}

/// One part of a `+content` sequence.
fn part_node(part: Part<'_>, options: &XmlOptions, occurrence: &mut usize) -> CustomNode {
    match part {
        Part::Text(text) => xml_scalar(&text),
        Part::Element(child) => {
            let (name, _, _) = element_parts(child);
            let value = element_value(child, options, occurrence);
            let mut pair = NodeMap::default();
            pair.insert(name_key(name), value);
            mapping(pair)
        }
        Part::Comment(body, index) => {
            let mut pair = NodeMap::default();
            pair.insert(
                reserved_key(&alloc::format!("+c_{index}")),
                xml_scalar(&body),
            );
            mapping(pair)
        }
        Part::Pi(target, data, index) => {
            let mut pi = NodeMap::default();
            pi.insert(reserved_key("target"), xml_scalar(&target));
            pi.insert(reserved_key("data"), xml_scalar(&data));
            let mut pair = NodeMap::default();
            pair.insert(reserved_key(&alloc::format!("+p_{index}")), mapping(pi));
            mapping(pair)
        }
    }
}

fn mapping(pairs: NodeMap<CustomNode, CustomNode>) -> CustomNode {
    CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: NodeMeta::default(),
    }
}

fn null_node() -> CustomNode {
    CustomNode::Null {
        meta: NodeMeta::default(),
    }
}

/// A scalar node with an explicit style.
fn scalar(value: &str, quoted: bool) -> CustomNode {
    CustomNode::Scalar {
        value: Arc::from(value),
        style: if quoted {
            ScalarStyle::DoubleQuoted
        } else {
            ScalarStyle::Plain
        },
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta::default(),
    }
}

/// The first character of a YAML plain scalar may not be one of these. `+`
/// deliberately is not among them: that is why the reserved keys work.
fn is_yaml_indicator(c: char) -> bool {
    matches!(
        c,
        '-' | '?'
            | ':'
            | ','
            | '['
            | ']'
            | '{'
            | '}'
            | '#'
            | '&'
            | '*'
            | '!'
            | '|'
            | '>'
            | '\''
            | '"'
            | '%'
            | '@'
            | '`'
            | '\u{feff}'
    )
}

/// Whether a value must be quoted so YAML reads it back as the same string.
fn needs_quotes(s: &str) -> bool {
    s.is_empty()
        || pyrs_schema::schema::plain_text_is_typed(s)
        || s.chars().next().is_some_and(is_yaml_indicator)
        || s.chars().next().is_some_and(is_xml_whitespace)
        || s.chars().last().is_some_and(is_xml_whitespace)
        || s.contains(['\n', '\r', '\t'])
}

/// A character-data / attribute value scalar. Typed-looking text (`007`,
/// `true`, `null`, `+7`, `yes`) and indicator-leading text stay strings.
pub(crate) fn xml_scalar(text: &str) -> CustomNode {
    scalar(text, needs_quotes(text))
}

/// Reserved keys are plain-safe by construction: `+` is not a YAML indicator,
/// and none of the reserved spellings is a core/1.1 typed lexeme.
pub(crate) fn reserved_key(name: &str) -> CustomNode {
    scalar(name, false)
}

fn attr_key(name: &str) -> CustomNode {
    reserved_key(&alloc::format!("+@{name}"))
}

/// An element name is a real name and may need quoting: a colon inside a
/// QName, a leading indicator, or a typed-looking spelling would all change
/// meaning if emitted plain.
pub(crate) fn name_key(name: &str) -> CustomNode {
    let quoted = name.is_empty()
        || name.contains(':')
        || is_yaml_indicator(name.chars().next().expect("names are non-empty"))
        || pyrs_schema::schema::plain_text_is_typed(name);
    scalar(name, quoted)
}

#[cfg(test)]
mod tests;
