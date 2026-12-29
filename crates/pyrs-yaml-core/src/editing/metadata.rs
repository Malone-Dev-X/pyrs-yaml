//! Metadata preservation during edits.
//!
//! Pure Rust implementation — no PyO3 dependencies.

use crate::ast::{CustomNode, NodeMeta, ScalarStyle};

/// ```
/// use pyrs_yaml_core::ast::CustomNode;
/// use pyrs_yaml_core::editing::with_metadata_from;
/// let target = CustomNode::plain_scalar("new_val");
/// let src = CustomNode::quoted_scalar("old_val");
/// let result = with_metadata_from(&target, &src);
/// ```
pub fn with_metadata_from(target: &CustomNode, src: &CustomNode) -> CustomNode {
    match (target, src) {
        (
            CustomNode::Scalar {
                value,
                style,
                block_indent,
                meta: new_meta,
                ..
            },
            CustomNode::Scalar {
                style: src_style,
                meta: src_meta,
                chomping,
                block_indent: src_block_indent,
                ..
            },
        ) => {
            let new_style = if *style == ScalarStyle::Plain
                && *src_style != ScalarStyle::Plain
                && !needs_quoting(value)
            {
                *src_style
            } else {
                *style
            };
            CustomNode::Scalar {
                value: value.clone(),
                style: new_style,
                meta: merged_meta(new_meta, src_meta),
                chomping: *chomping,
                // An explicit block indent only means something next to a
                // `|`/`>` header. Once the edit re-styles the node to a plain
                // or quoted scalar, carrying the old number would be dead
                // state that later re-emits a stray `|2`.
                block_indent: match new_style {
                    ScalarStyle::Literal | ScalarStyle::Folded => {
                        block_indent.or(*src_block_indent)
                    }
                    _ => None,
                },
            }
        }
        (
            CustomNode::Mapping {
                pairs,
                flow_style,
                meta: new_meta,
                ..
            },
            CustomNode::Mapping {
                meta: src_meta,
                flow_style: src_flow_style,
                ..
            },
        ) => CustomNode::Mapping {
            pairs: pairs.clone(),
            meta: merged_meta(new_meta, src_meta),
            flow_style: *flow_style || *src_flow_style,
        },
        (
            CustomNode::Sequence {
                items,
                flow_style,
                meta: new_meta,
                ..
            },
            CustomNode::Sequence {
                meta: src_meta,
                flow_style: src_flow_style,
                ..
            },
        ) => CustomNode::Sequence {
            items: items.clone(),
            meta: merged_meta(new_meta, src_meta),
            flow_style: *flow_style || *src_flow_style,
        },
        (CustomNode::Null { meta: new_meta }, CustomNode::Null { meta: src_meta }) => {
            CustomNode::Null {
                meta: merged_meta(new_meta, src_meta),
            }
        }
        _ => target.clone(),
    }
}

/// The metadata a replacement node ends up carrying, decided per field.
///
/// The direction is not the same for every field, and the reason is the difference between the note on
/// a line and the type of the value on it:
///
/// - `comment` and `anchor` belong to the **document**. A note is the line's, and an anchor is a name
///   other nodes already refer to - replacing a value must not orphan a `*defaults` that still names
///   it. The replaced node wins; the incoming one fills a gap.
/// - `tag` states the type of the value that sits there **now**. The value is exactly what is being
///   replaced, so the incoming tag is the truth about it, and the old tag survives only when the
///   incoming node carries none (`port: !!int 8080` set to `9090` keeps the author's spelling).
///
/// Taking the old tag unconditionally is what made `doc.set("$.d", b"hi")` emit `d: aGk=` - a base64
/// *string* where bytes had been assigned, in the one function whose name promises preservation.
/// `decor` and `source_range` describe the old node's place in the source text, so neither travels;
/// the region writer re-derives both.
fn merged_meta(incoming: &NodeMeta, replaced: &NodeMeta) -> NodeMeta {
    let mut meta = NodeMeta::default();
    if let Some(comment) = replaced.comment().or_else(|| incoming.comment()) {
        meta.set_comment(comment.clone());
    }
    if let Some(anchor) = replaced.anchor().or_else(|| incoming.anchor()) {
        meta.set_anchor(anchor);
    }
    if let Some(tag) = incoming.tag().or_else(|| replaced.tag()) {
        meta.set_tag(tag.clone());
    }
    meta
}

fn needs_quoting(value: &str) -> bool {
    value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || ":{}[],&#*!|>".contains(c))
}

#[cfg(test)]
mod tests;
