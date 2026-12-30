use super::*;
use alloc::vec;
use alloc::{format, vec::Vec};

#[test]
fn the_node_map_hashes_with_the_crates_own_hasher_whatever_the_features_say() {
    // docs/dev/perf.md prices what the default hasher costs on the read path - 10,214,000
    // counted instructions, 8.98% of `from_json_medium`, over 180,000 key hashes - so a map
    // that quietly went back to `RandomState` is a measured regression, not a style choice.
    // This is the only place the choice is observable: nothing else in the API can tell a
    // SipHash table from an FxHash one, because both look up the same keys.
    let map: NodeMap<CustomNode, u8> = NodeMap::default();
    use core::hash::BuildHasher as _;
    let key = CustomNode::plain_scalar("a_key_long_enough_to_feed_more_than_one_round");
    let via_fx = BuildHasherDefault::<FxHasher>::default().hash_one(&key);
    assert_eq!(
        map.hasher().hash_one(&key),
        via_fx,
        "the node map is not hashing with FxHasher on this side of the feature split"
    );
}

#[test]
fn node_layout_is_part_of_the_hot_path_contract() {
    // docs/dev/perf.md prices the node size three times over (default-write, memcpy, drop walk),
    // so a change to this layout is a change to a measured number, not an implementation detail.
    assert_eq!(core::mem::size_of::<Fidelity>(), 72);
    assert_eq!(core::mem::size_of::<NodeMeta>(), 64);
    // One hasher on both sides of the feature split means one layout: the node map used to be
    // 16 bytes wider under `std` (RandomState) than under `no_std` (fixed-seed FxHash), and
    // that difference was 144 against 128. `Alias` grew a `NodeMeta` (24 + 64 = 88 bytes,
    // still under the widest `Mapping` arm), so the enum keeps this size - this assertion
    // passing is the layout contract re-proving itself after the alias-meta change.
    assert_eq!(core::mem::size_of::<CustomNode>(), 128);
}

#[test]
fn node_meta_equality_normalises_standalone_across_slots() {
    // PR #117: a hand-built node carrying `comment(standalone =
    // true)` compares equal to a parser that produced the same
    // note in `decor.leading_comment`. This is the invariant that
    // lets us migrate the YAML receiver's write path without
    // breaking every existing round-trip assertion.
    let legacy = NodeMeta {
        comment: Some(crate::ast::Comment {
            text: Arc::from("hello"),
            standalone: true,
        }),
        ..Default::default()
    };
    let migrated = NodeMeta::with_decor(NodeDecor {
        leading_comments: vec![crate::ast::Comment {
            text: Arc::from("hello"),
            standalone: true,
        }],
        ..Default::default()
    });
    assert_eq!(legacy, migrated, "standalone slot mismatch");
}

#[test]
fn push_leading_comment_keeps_every_stacked_note_in_order() {
    // The reason the slot became a list: a document may stack any number of
    // comment lines above one key, and a single slot kept only the last one.
    let mut node = CustomNode::plain_scalar("k");
    for text in ["first", "second", "third"] {
        node.push_leading_comment(crate::ast::Comment {
            text: Arc::from(text),
            standalone: true,
        });
    }
    assert_eq!(
        node.leading_comments()
            .iter()
            .map(|c| &*c.text)
            .collect::<Vec<_>>(),
        ["first", "second", "third"],
        "every note survives, in source order"
    );
    assert_eq!(
        node.leading_comment().map(|c| &*c.text).unwrap(),
        "first",
        "the singular accessor reports the first note, as before"
    );
}

#[test]
fn push_leading_comment_migrates_a_legacy_standalone_note() {
    // Appending must never drop a note a hand-built node recorded the older
    // way: the legacy `comment(standalone = true)` moves into the list first.
    let mut node = CustomNode::plain_scalar("k");
    node.set_comment(crate::ast::Comment {
        text: Arc::from("legacy"),
        standalone: true,
    });
    node.push_leading_comment(crate::ast::Comment {
        text: Arc::from("appended"),
        standalone: true,
    });
    assert_eq!(
        node.leading_comments()
            .iter()
            .map(|c| &*c.text)
            .collect::<Vec<_>>(),
        ["legacy", "appended"]
    );
}

#[test]
fn a_second_stacked_note_changes_meta_identity() {
    // `NodeMeta` equality reads every note: losing the second one was the
    // defect, so a stack and a single note are different metadata. The legacy
    // one-note spelling still normalises to the same thing, and `CustomNode`
    // equality deliberately keeps ignoring decorations — this is a metadata
    // invariant, not a node-identity one.
    let note = |text: &str| Comment {
        text: Arc::from(text),
        standalone: true,
    };
    let one = NodeMeta::with_decor(NodeDecor {
        leading_comments: vec![note("a")],
        blank_before: false,
    });
    let stacked = NodeMeta::with_decor(NodeDecor {
        leading_comments: vec![note("a"), note("b")],
        blank_before: false,
    });
    let legacy = NodeMeta {
        comment: Some(note("a")),
        ..Default::default()
    };
    assert_ne!(one, stacked, "a stacked note is content, not noise");
    assert_eq!(legacy, one, "the older slot describes the same single note");
}

#[test]
fn set_leading_comment_clears_legacy_standalone() {
    // Symmetric setter invariant: writing to the new slot also
    // clears the older `comment(standalone = true)` so the two
    // never carry conflicting text.
    let mut n = CustomNode::plain_scalar("v");
    n.set_comment(crate::ast::Comment {
        text: Arc::from("legacy"),
        standalone: true,
    });
    n.set_leading_comment(crate::ast::Comment {
        text: Arc::from("new"),
        standalone: true,
    });
    assert_eq!(n.leading_comment().map(|c| &*c.text).unwrap(), "new");
    // The legacy slot is cleared. `node.comment()` returns None
    // because it only sees the `comment` field.
    assert!(n.comment().is_none());
}

#[test]
fn remove_leading_comment_clears_both_slots() {
    let mut n = CustomNode::plain_scalar("v");
    n.set_comment(crate::ast::Comment {
        text: Arc::from("legacy"),
        standalone: true,
    });
    n.remove_leading_comment();
    assert!(n.leading_comment().is_none());
    assert!(n.comment().is_none());
}

#[test]
fn set_leading_comment_preserves_inline_trailing_note() {
    // Inline notes ride on `comment(standalone = false)` and must
    // survive a set_leading_comment on the same node.
    let mut n = CustomNode::plain_scalar("v");
    n.set_comment(crate::ast::Comment {
        text: Arc::from("inline"),
        standalone: false,
    });
    n.set_leading_comment(crate::ast::Comment {
        text: Arc::from("above"),
        standalone: true,
    });
    assert_eq!(n.leading_comment().map(|c| &*c.text).unwrap(), "above");
    // The `comment()` accessor still exposes the inline note.
    let inline = n.comment().expect("inline note lost");
    assert_eq!(&*inline.text, "inline");
    assert!(!inline.standalone);
}

#[test]
fn test_scalar_creation() {
    let node = CustomNode::Scalar {
        value: Arc::from("hello"),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: Default::default(),
    };
    assert_eq!(node.comment(), None);
    assert_eq!(node.anchor(), None);
    assert_eq!(node.tag(), None);
}

#[test]
fn test_scalar_with_tag() {
    let node = CustomNode::Scalar {
        value: Arc::from("42"),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta::with_tag(Tag::primary("int")),
    };
    assert_eq!(node.tag().unwrap().suffix, "int");
}

#[test]
fn test_scalar_with_comment() {
    let node = CustomNode::Scalar {
        value: Arc::from("world"),
        style: ScalarStyle::DoubleQuoted,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta {
            comment: Some(Comment {
                text: Arc::from("a greeting"),
                standalone: false,
            }),
            ..Default::default()
        },
    };
    assert_eq!(node.comment().unwrap().text.as_ref(), "a greeting");
    assert!(!node.comment().unwrap().standalone);
}

#[test]
fn test_mapping_preserves_order() {
    let key1 = CustomNode::Scalar {
        value: Arc::from("b"),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: Default::default(),
    };
    let key2 = CustomNode::Scalar {
        value: Arc::from("a"),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: Default::default(),
    };
    let val = CustomNode::Scalar {
        value: Arc::from("1"),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: Default::default(),
    };

    let mut pairs = NodeMap::default();
    pairs.insert(key1.clone(), val.clone());
    pairs.insert(key2.clone(), val.clone());

    let mapping = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };

    // Verify order is preserved (insertion order)
    if let CustomNode::Mapping { pairs, .. } = &mapping {
        let keys: Vec<&CustomNode> = pairs.keys().collect();
        assert_eq!(keys[0].clone(), key1);
        assert_eq!(keys[1].clone(), key2);
    }
}

#[test]
fn test_tag_formatting() {
    assert_eq!(Tag::primary("str").to_string(), "!!str");
    assert_eq!(Tag::local("custom").to_string(), "!custom");
    assert_eq!(
        Tag {
            handle: "!".to_string(),
            suffix: "".to_string()
        }
        .to_string(),
        "!"
    );
    assert_eq!(
        Tag::verbatim("tag:yaml.org,2002:str").to_string(),
        "!<tag:yaml.org,2002:str>"
    );
    assert_eq!(
        Tag {
            handle: String::new(),
            suffix: "!".to_string()
        }
        .to_string(),
        "!"
    );
}

#[test]
fn test_scalar_style_getter_setter() {
    let mut node = CustomNode::plain_scalar("val");
    assert_eq!(node.scalar_style(), Some(ScalarStyle::Plain));
    node.set_scalar_style(ScalarStyle::SingleQuoted);
    assert_eq!(node.scalar_style(), Some(ScalarStyle::SingleQuoted));
    // Non-scalar nodes return None and set is no-op
    let mut map = CustomNode::plain_mapping(NodeMap::default());
    assert_eq!(map.scalar_style(), None);
    map.set_scalar_style(ScalarStyle::DoubleQuoted);
    assert_eq!(map.scalar_style(), None);
}

#[test]
fn test_flow_style_getter_setter() {
    let mut map = CustomNode::plain_mapping(NodeMap::default());
    assert_eq!(map.flow_style(), Some(false));
    map.set_flow_style(true);
    assert_eq!(map.flow_style(), Some(true));

    let mut seq = CustomNode::plain_sequence(Vec::new());
    assert_eq!(seq.flow_style(), Some(false));
    seq.set_flow_style(true);
    assert_eq!(seq.flow_style(), Some(true));

    // Non-container nodes return None and set is no-op
    let mut scalar = CustomNode::plain_scalar("val");
    assert_eq!(scalar.flow_style(), None);
    scalar.set_flow_style(true);
    assert_eq!(scalar.flow_style(), None);
}

#[test]
fn test_chomping_getter_setter() {
    let mut node = CustomNode::plain_scalar("val");
    assert_eq!(node.chomping(), Some(Chomping::Clip));
    node.set_chomping(Chomping::Strip);
    assert_eq!(node.chomping(), Some(Chomping::Strip));
    // Non-scalar nodes return None and set is no-op
    let mut map = CustomNode::plain_mapping(NodeMap::default());
    assert_eq!(map.chomping(), None);
    map.set_chomping(Chomping::Keep);
    assert_eq!(map.chomping(), None);
}

/// A node whose only decoration is a leading note in the `decor` slot, and
/// the same node without it. `NodeDecor` is documented as excluded from
/// `Hash` / `PartialEq`, and `CustomNode`'s structural equality compares the
/// raw `comment` field, so these two must be equal *and* hash equally.
///
/// Built through `push_leading_comment` rather than by naming `NodeDecor`'s
/// fields: this case already went stale once when the single
/// `leading_comment` became a `leading_comments` list, and the writer API is
/// the one that keeps meaning across that kind of change.
fn plain_and_noted() -> (CustomNode, CustomNode) {
    let plain = CustomNode::plain_scalar("key");
    let mut noted = CustomNode::plain_scalar("key");
    noted.push_leading_comment(Comment {
        text: Arc::from("a note above the key"),
        standalone: true,
    });
    (plain, noted)
}

/// A `core`-only hasher, because `DefaultHasher` is `std` and these tests
/// must also build under `--no-default-features` (the `no_std` gate).
/// Any deterministic hasher works: the assertion is that equal nodes agree,
/// not that the digest is good.
#[derive(Default)]
struct EchoHasher(u64);

impl Hasher for EchoHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*byte);
        }
    }
}

fn hash_of(node: &CustomNode) -> u64 {
    let mut h = EchoHasher::default();
    node.hash(&mut h);
    h.finish()
}

#[test]
fn equal_nodes_hash_alike_when_a_note_sits_in_the_decor_slot() {
    let (plain, noted) = plain_and_noted();
    assert_eq!(plain, noted, "decorations in `decor` are invisible to eq");
    assert_eq!(
        hash_of(&plain),
        hash_of(&noted),
        "equal values must hash equally, or every `IndexMap` keyed on them \
         gains a key that cannot be found"
    );
}

#[test]
fn equal_nodes_hash_alike_when_only_the_block_indent_differs() {
    // `CustomNode::eq` compares value, style, chomping and the three identity
    // metadata fields; the explicit indentation indicator is not among them, so
    // `|2` and `|` over one body are the same key. `Hash` hashed it anyway, which
    // is the contract violation `plain_and_noted` already records for the other
    // field: equal nodes, two digests, an entry that cannot be found.
    let keyed = |indent: Option<u8>| CustomNode::Scalar {
        value: Arc::from("body"),
        style: ScalarStyle::Literal,
        chomping: Chomping::Clip,
        block_indent: indent,
        meta: NodeMeta::default(),
    };
    let (indicated, bare) = (keyed(Some(2)), keyed(None));
    assert_eq!(indicated, bare, "eq ignores the indentation indicator");
    assert_eq!(
        hash_of(&indicated),
        hash_of(&bare),
        "so Hash has to ignore it too, or a table keyed on one loses the other"
    );
}

#[test]
fn a_noted_key_is_still_found_by_an_equal_plain_key() {
    // A one-entry table is not a test: hashbrown's smallest table has three
    // buckets, so two differing hashes routinely collide and `eq` still finds
    // the entry. This passed with the contract violation fully in place, which
    // is why it is written against a table large enough for the hashes to route
    // apart — the same reason the engine-side measurement needed 64 keys.
    let mut map: NodeMap<CustomNode, u8> = NodeMap::default();
    for i in 0..64u32 {
        let mut key = CustomNode::plain_scalar(format!("k{i}"));
        key.push_leading_comment(Comment {
            text: Arc::from("a note above the key"),
            standalone: true,
        });
        map.insert(key, i as u8);
    }
    let missed: Vec<u32> = (0..64u32)
        .filter(|i| map.get(&CustomNode::plain_scalar(format!("k{i}"))) != Some(&(*i as u8)))
        .collect();
    assert!(
        missed.is_empty(),
        "{} of 64 equal-but-noted keys were not found: {missed:?}",
        missed.len()
    );
}
