//! The XML writer: shared `CustomNode` back to XML text.
//!
//! `R` denotes [`crate::from_xml`] and `W` this module. The round-trip contract
//! is deliberately layered:
//!
//! - **C0**: byte-exact `W(R(x)) == x` is not promised. The declaration, BOM,
//!   CDATA delimiters, entity spelling, self-closing vs explicit end tags,
//!   attribute quote style and inter-attribute whitespace are all absent from
//!   the tree, so no writer can reconstruct them.
//! - **C1**: for every tree `W` accepts, `R(W(t)) == C(t)`, where `C` is the
//!   closed eight-rule normalisation N1–N8 (see `canonicalize` in the test
//!   module).
//! - **C2**: `W(R(W(R(x)))) == W(R(x))`, and `W`'s output is always accepted
//!   by `R`. Both are enforced unconditionally in fuzz and property tiers.
//!
//! The output is deterministic: one line, no indentation, attributes in
//! insertion order separated by exactly one space, always double-quoted, and
//! every empty element spelled `<e/>`.
//!
//! # What the writer refuses
//!
//! A document that is not one scalar-keyed mapping (`E-XML-015`), a shape the
//! `+` convention cannot spell (`E-XML-016`), an invalid or unbound QName
//! (`E-XML-017`), and a value that would make the reader reject the output or
//! that exceeds an output cap (`E-XML-018`).

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use pyrs_ast::ast::{CustomNode, NodeMap, ScalarStyle};
use pyrs_schema::types::YamlType;

use crate::error::XmlError;
use crate::mapping::XmlOptions;
use crate::scanner::{is_name_char, is_name_start, is_valid_xml_char};

/// Render a document with the default options.
///
/// The input must be the shape `from_xml` returns: one mapping pair whose
/// scalar key is the root element's QName. A bare scalar has no XML spelling
/// as a document, so it is refused with `E-XML-015` rather than given a
/// synthesised root name.
///
/// ```
/// use pyrs_xml::{from_xml, to_xml};
/// let tree = from_xml("<a b='1'/>").unwrap();
/// assert_eq!(to_xml(&tree).unwrap(), "<a b=\"1\"/>");
/// ```
pub fn to_xml(node: &CustomNode) -> Result<String, XmlError> {
    to_xml_with_options(node, &XmlOptions::default())
}

/// Render a document with explicit options.
///
/// `comments = false` / `processing_instructions = false` drop the matching
/// `+c_*` / `+p_*` parts, and `max_depth` / `max_nodes` bound the emitted tree
/// so the output stays inside the reader's limits.
///
/// **Contract boundary**: C1 and C2 hold for the default options only. With
/// non-default content switches this function promises two narrower things:
/// the output is accepted by a reader configured with the *same* options, and
/// the pair is idempotent (`W_opts(R_opts(W_opts(R_opts(x)))) ==
/// W_opts(R_opts(x))`). Dropped `+c_/+p_` parts are intentionally outside
/// the default canonicalisation, so applying the default `C` here would
/// produce false failures.
pub fn to_xml_with_options(node: &CustomNode, options: &XmlOptions) -> Result<String, XmlError> {
    options.validate()?;
    let mut ctx = WriteContext::new(options.clone());
    emit_document(node, &mut ctx)
}

/// The writer's running state: prefix scopes copied from the reader's model,
/// plus the output caps.
struct WriteContext {
    options: XmlOptions,
    /// Declared prefixes of ancestor elements, outermost first. The element's
    /// own declarations are pushed before its QName is validated, just as
    /// `model::build` does.
    scopes: Vec<BTreeSet<String>>,
    depth: usize,
    nodes: usize,
}

impl WriteContext {
    fn new(options: XmlOptions) -> Self {
        Self {
            options,
            scopes: Vec::new(),
            depth: 0,
            nodes: 0,
        }
    }

    fn bump_node(&mut self, path: &str) -> Result<(), XmlError> {
        self.nodes += 1;
        if self.nodes > self.options.max_nodes {
            return Err(XmlError::UnspellableValue {
                path: path.to_string(),
                detail: format!("max_nodes {} exceeded", self.options.max_nodes),
            });
        }
        Ok(())
    }

    fn enter_depth(&mut self, path: &str) -> Result<(), XmlError> {
        if self.depth + 1 > self.options.max_depth {
            return Err(XmlError::UnspellableValue {
                path: path.to_string(),
                detail: format!("max_depth {} exceeded", self.options.max_depth),
            });
        }
        self.depth += 1;
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth -= 1;
    }

    fn push_scope(&mut self, attrs: &[(String, &str)]) {
        let mut own = BTreeSet::new();
        for (name, _) in attrs {
            if let Some(prefix) = name.strip_prefix("xmlns:") {
                own.insert(prefix.to_string());
            }
        }
        self.scopes.push(own);
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    /// `xml` and `xmlns` are bound by the specification; every other prefix
    /// must be declared on the element itself or on an ancestor.
    fn prefix_is_bound(&self, prefix: &str) -> bool {
        prefix == "xml"
            || prefix == "xmlns"
            || self.scopes.iter().rev().any(|scope| scope.contains(prefix))
    }
}

/// Whether a node is the hub's null shape.
///
/// The core parser keeps a plain `null` / `~` / empty scalar as a `Scalar`
/// (TOML's writer resolves it the same way); only an explicitly quoted node is
/// text. Treating plain null as empty is what makes
/// `W(safe_dump(load_xml(x))) == W(from_xml(x))` hold for a hub edit.
fn is_null_like(node: &CustomNode) -> bool {
    match node {
        CustomNode::Null { .. } => true,
        CustomNode::Scalar {
            value,
            style: ScalarStyle::Plain,
            ..
        } => matches!(
            pyrs_schema::schema::resolve_core_type(value.as_ref()),
            YamlType::Null
        ),
        _ => false,
    }
}

/// The classified contents of one element mapping.
struct Shape<'a> {
    /// `(attribute QName, value)` pairs in insertion order.
    attrs: Vec<(String, &'a str)>,
    /// The `+content` value, if present.
    content: Option<&'a CustomNode>,
    /// Ordinary element keys in insertion order. The value may be a sequence,
    /// which means repeated siblings.
    elements: Vec<(&'a str, &'a CustomNode)>,
}

/// Validate that `node` is exactly the document shape the reader produces and
/// render its single root element.
fn emit_document(node: &CustomNode, ctx: &mut WriteContext) -> Result<String, XmlError> {
    let CustomNode::Mapping { pairs, .. } = node else {
        return Err(XmlError::UnsupportedRoot {
            detail: "expected a single-key document mapping with a scalar root name".to_string(),
        });
    };
    if pairs.len() != 1 {
        return Err(XmlError::UnsupportedRoot {
            detail: format!(
                "document mapping must have exactly one root key, found {}",
                pairs.len()
            ),
        });
    }
    let Some((key, value)) = pairs.iter().next() else {
        return Err(XmlError::UnsupportedRoot {
            detail: "document mapping has no root key".to_string(),
        });
    };
    let CustomNode::Scalar { value: name, .. } = key else {
        return Err(XmlError::UnsupportedRoot {
            detail: "the root key must be a scalar QName".to_string(),
        });
    };
    if name.starts_with('+') {
        return Err(XmlError::UnsupportedRoot {
            detail: "a reserved key cannot be the document root".to_string(),
        });
    }
    emit_element(name.as_ref(), value, "$", ctx)
}

/// Split an element mapping into attributes, content and child elements,
/// enforcing the closed reserved-key whitelist (§2.4 of the design).
fn classify<'a>(value: &'a CustomNode, path: &str) -> Result<Shape<'a>, XmlError> {
    let mut shape = Shape {
        attrs: Vec::new(),
        content: None,
        elements: Vec::new(),
    };
    let pairs = match value {
        CustomNode::Mapping { pairs, .. } => pairs,
        CustomNode::Null { .. } | CustomNode::Scalar { .. } => {
            // A bare scalar/null element value is the reader's short-circuit
            // shape: it behaves exactly like a content-only mapping (N1/N8).
            // A plain YAML null is the hub's Null, not the text "null".
            if !is_null_like(value) {
                shape.content = Some(value);
            }
            return Ok(shape);
        }
        CustomNode::Sequence { .. } | CustomNode::Alias { .. } => {
            return Err(XmlError::UnsupportedRoot {
                detail: format!(
                    "{path} is a sequence or alias; XML has no element spelling for it"
                ),
            });
        }
    };

    let mut attr_names: BTreeSet<String> = BTreeSet::new();
    for (key, val) in pairs {
        let CustomNode::Scalar { value: word, .. } = key else {
            return Err(XmlError::UnsupportedShape {
                path: path.to_string(),
                detail: "a mapping key must be a scalar QName".to_string(),
            });
        };
        let word = word.as_ref();
        if let Some(attr) = word.strip_prefix("+@") {
            if attr_names.contains(attr) {
                return Err(XmlError::UnsupportedShape {
                    path: path.to_string(),
                    detail: format!("duplicate attribute name {attr:?}"),
                });
            }
            attr_names.insert(attr.to_string());
            let CustomNode::Scalar { value: text, .. } = val else {
                return Err(XmlError::UnsupportedShape {
                    path: path.to_string(),
                    detail: format!("attribute +@{attr} must be a scalar"),
                });
            };
            if is_null_like(val) {
                return Err(XmlError::UnsupportedShape {
                    path: path.to_string(),
                    detail: format!("attribute +@{attr} cannot be null"),
                });
            }
            shape.attrs.push((attr.to_string(), text.as_ref()));
        } else if word == "+content" {
            if shape.content.is_some() {
                return Err(XmlError::UnsupportedShape {
                    path: path.to_string(),
                    detail: "duplicate +content key".to_string(),
                });
            }
            shape.content = Some(val);
        } else if word.starts_with('+') {
            return Err(XmlError::UnsupportedShape {
                path: path.to_string(),
                detail: format!(
                    "unknown or misplaced reserved key {word:?}; +c_/+p_ are only valid inside +content"
                ),
            });
        } else {
            shape.elements.push((word, val));
        }
    }
    if shape.content.is_some() && !shape.elements.is_empty() {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "element keys cannot be combined with +content".to_string(),
        });
    }
    Ok(shape)
}

/// Validate an XML `Name` and its in-scope prefix.
fn validate_name(name: &str, _path: &str, ctx: &WriteContext) -> Result<(), XmlError> {
    let mut chars = name.chars();
    let bad = match chars.next() {
        Some(first) => !is_name_start(first) || chars.any(|c| !is_name_char(c)),
        None => true,
    };
    if bad {
        return Err(XmlError::InvalidName {
            name: name.to_string(),
            detail: "not an XML 1.0 Name".to_string(),
        });
    }
    if let Some((prefix, _)) = name.split_once(':')
        && !ctx.prefix_is_bound(prefix)
    {
        return Err(XmlError::InvalidName {
            name: name.to_string(),
            detail: format!("namespace prefix {prefix:?} is not declared"),
        });
    }
    Ok(())
}

/// Render one element and its whole subtree.
fn emit_element(
    name: &str,
    value: &CustomNode,
    path: &str,
    ctx: &mut WriteContext,
) -> Result<String, XmlError> {
    ctx.bump_node(path)?;
    ctx.enter_depth(path)?;

    let shape = classify(value, path)?;
    ctx.push_scope(&shape.attrs);
    let result = emit_element_body(name, &shape, path, ctx);
    ctx.pop_scope();
    ctx.leave_depth();
    result
}

fn emit_element_body(
    name: &str,
    shape: &Shape<'_>,
    path: &str,
    ctx: &mut WriteContext,
) -> Result<String, XmlError> {
    validate_name(name, path, ctx)?;
    let mut out = String::new();
    out.push('<');
    out.push_str(name);
    for (attr, value) in &shape.attrs {
        validate_name(attr, path, ctx)?;
        out.push(' ');
        out.push_str(attr);
        out.push_str("=\"");
        out.push_str(&escape(value, path, EscapeTarget::Attribute)?);
        out.push('"');
    }

    let has_elements = !shape.elements.is_empty();
    let empty = match shape.content {
        None | Some(CustomNode::Null { .. }) => !has_elements,
        Some(CustomNode::Scalar { value, .. }) => {
            (value.is_empty() || is_null_like(shape.content.unwrap())) && !has_elements
        }
        Some(_) => false,
    };
    if empty {
        out.push_str("/>");
        return Ok(out);
    }

    out.push('>');
    if let Some(content) = shape.content {
        emit_content(content, path, ctx, &mut out)?;
    }
    for (child_name, child_value) in &shape.elements {
        let child_path = format!("{path}.{child_name}");
        match child_value {
            CustomNode::Sequence { items, .. } => {
                for (index, item) in items.iter().enumerate() {
                    let item_path = format!("{child_path}[{index}]");
                    out.push_str(&emit_element(child_name, item, &item_path, ctx)?);
                }
            }
            other => out.push_str(&emit_element(child_name, other, &child_path, ctx)?),
        }
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
    Ok(out)
}

/// Emit the `+content` value of an element.
fn emit_content(
    content: &CustomNode,
    path: &str,
    ctx: &mut WriteContext,
    out: &mut String,
) -> Result<(), XmlError> {
    match content {
        CustomNode::Null { .. } => Ok(()),
        CustomNode::Scalar { value, .. } => {
            if value.is_empty() || is_null_like(content) {
                return Ok(());
            }
            flush_text(value.as_ref(), path, ctx, out)
        }
        CustomNode::Sequence { items, .. } => emit_parts(items, path, ctx, out),
        CustomNode::Mapping { .. } | CustomNode::Alias { .. } => Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "+content must be a scalar, null or sequence of parts".to_string(),
        }),
    }
}

/// Emit `+content` sequence parts. Adjacent scalars are joined into one text
/// run so the reader sees the same number of text tokens (and therefore the
/// same node count) as the writer counted.
fn emit_parts(
    items: &[CustomNode],
    path: &str,
    ctx: &mut WriteContext,
    out: &mut String,
) -> Result<(), XmlError> {
    let mut pending = String::new();
    for (index, item) in items.iter().enumerate() {
        let item_path = format!("{path}[+content][{index}]");
        match item {
            CustomNode::Scalar { value, .. } => {
                if !value.is_empty() && !is_null_like(item) {
                    pending.push_str(value.as_ref());
                }
            }
            CustomNode::Mapping { pairs, .. } => {
                if let Some((key, val)) = part_key(pairs, &item_path)? {
                    if key.starts_with("+c_") {
                        if !ctx.options.comments {
                            continue;
                        }
                        flush_pending(&mut pending, &item_path, ctx, out)?;
                        emit_comment(val, &item_path, ctx, out)?;
                    } else if key.starts_with("+p_") {
                        if !ctx.options.processing_instructions {
                            continue;
                        }
                        flush_pending(&mut pending, &item_path, ctx, out)?;
                        emit_pi(val, &item_path, ctx, out)?;
                    } else {
                        flush_pending(&mut pending, &item_path, ctx, out)?;
                        out.push_str(&emit_element(key, val, &item_path, ctx)?);
                    }
                }
            }
            CustomNode::Null { .. } | CustomNode::Sequence { .. } | CustomNode::Alias { .. } => {
                return Err(XmlError::UnsupportedShape {
                    path: item_path,
                    detail: "a +content part must be a scalar or a single-key mapping".to_string(),
                });
            }
        }
    }
    flush_pending(&mut pending, path, ctx, out)
}

/// A part mapping must carry exactly one scalar key. The `+c_<n>` / `+p_<n>`
/// subscript is accepted in any decimal form and ignored: the reader regenerates
/// it in document order (O5).
fn part_key<'a>(
    pairs: &'a NodeMap<CustomNode, CustomNode>,
    path: &str,
) -> Result<Option<(&'a str, &'a CustomNode)>, XmlError> {
    if pairs.len() != 1 {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "a +content part mapping must have exactly one key".to_string(),
        });
    }
    let Some((key, val)) = pairs.iter().next() else {
        return Ok(None);
    };
    let CustomNode::Scalar { value: word, .. } = key else {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "a +content part key must be a scalar".to_string(),
        });
    };
    let word = word.as_ref();
    if let Some(rest) = word
        .strip_prefix("+c_")
        .or_else(|| word.strip_prefix("+p_"))
        && (rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: format!("{word:?} must end in decimal digits"),
        });
    }
    Ok(Some((word, val)))
}

fn flush_pending(
    pending: &mut String,
    path: &str,
    ctx: &mut WriteContext,
    out: &mut String,
) -> Result<(), XmlError> {
    if !pending.is_empty() {
        let text = core::mem::take(pending);
        flush_text(&text, path, ctx, out)?;
    }
    Ok(())
}

fn flush_text(
    text: &str,
    path: &str,
    ctx: &mut WriteContext,
    out: &mut String,
) -> Result<(), XmlError> {
    ctx.bump_node(path)?;
    out.push_str(&escape(text, path, EscapeTarget::Text)?);
    Ok(())
}

/// Emit a comment part, refusing a body the reader would reject.
fn emit_comment(
    value: &CustomNode,
    path: &str,
    ctx: &mut WriteContext,
    out: &mut String,
) -> Result<(), XmlError> {
    let CustomNode::Scalar { value: body, .. } = value else {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "a +c_ part must hold a scalar body".to_string(),
        });
    };
    let body = body.as_ref();
    check_chars(body, path)?;
    if body.contains("--") {
        return Err(XmlError::UnspellableValue {
            path: path.to_string(),
            detail: "a comment body cannot contain '--'".to_string(),
        });
    }
    ctx.bump_node(path)?;
    out.push_str("<!--");
    out.push_str(body);
    out.push_str("-->");
    Ok(())
}

/// Emit a processing-instruction part: `<?target data?>` or `<?target?>`.
fn emit_pi(
    value: &CustomNode,
    path: &str,
    ctx: &mut WriteContext,
    out: &mut String,
) -> Result<(), XmlError> {
    let CustomNode::Mapping { pairs, .. } = value else {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "a +p_ part must be a mapping with target and data".to_string(),
        });
    };
    if pairs.len() != 2 {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "a +p_ part must have exactly target and data".to_string(),
        });
    }
    let mut target: Option<&str> = None;
    let mut data: Option<&str> = None;
    for (key, val) in pairs {
        let CustomNode::Scalar { value: word, .. } = key else {
            return Err(XmlError::UnsupportedShape {
                path: path.to_string(),
                detail: "a +p_ part key must be a scalar".to_string(),
            });
        };
        let CustomNode::Scalar { value: text, .. } = val else {
            return Err(XmlError::UnsupportedShape {
                path: path.to_string(),
                detail: "a +p_ part value must be a scalar".to_string(),
            });
        };
        match word.as_ref() {
            "target" => target = Some(text.as_ref()),
            "data" => data = Some(text.as_ref()),
            other => {
                return Err(XmlError::UnsupportedShape {
                    path: path.to_string(),
                    detail: format!("unknown +p_ part key {other:?}"),
                });
            }
        }
    }
    let (Some(target), Some(data)) = (target, data) else {
        return Err(XmlError::UnsupportedShape {
            path: path.to_string(),
            detail: "a +p_ part must have both target and data".to_string(),
        });
    };
    if target.is_empty() || !target.chars().all(is_name_char) || target.eq_ignore_ascii_case("xml")
    {
        return Err(XmlError::UnspellableValue {
            path: path.to_string(),
            detail: format!("{target:?} is not a legal processing-instruction target"),
        });
    }
    check_chars(target, path)?;
    check_chars(data, path)?;
    if data.contains("?>") {
        return Err(XmlError::UnspellableValue {
            path: path.to_string(),
            detail: "processing-instruction data cannot contain '?>'".to_string(),
        });
    }
    ctx.bump_node(path)?;
    out.push_str("<?");
    out.push_str(target);
    if !data.is_empty() {
        out.push(' ');
        out.push_str(data);
    }
    out.push_str("?>");
    Ok(())
}

#[derive(Clone, Copy)]
enum EscapeTarget {
    Text,
    Attribute,
}

/// Escape the four characters the reader decodes, and refuse any code point
/// outside XML 1.0's `Char` production — numeric character references would
/// still be refused by the reader, so there is no escape hatch here.
fn escape(value: &str, path: &str, target: EscapeTarget) -> Result<String, XmlError> {
    check_chars(value, path)?;
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match (c, target) {
            ('&', _) => out.push_str("&amp;"),
            ('<', _) => out.push_str("&lt;"),
            ('>', _) => out.push_str("&gt;"),
            ('"', EscapeTarget::Attribute) => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    Ok(out)
}

fn check_chars(value: &str, path: &str) -> Result<(), XmlError> {
    for c in value.chars() {
        if !is_valid_xml_char(c as u32) {
            return Err(XmlError::UnspellableValue {
                path: path.to_string(),
                detail: format!("U+{:04X} is not an XML 1.0 character", c as u32),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
