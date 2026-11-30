//! Temporary parity harness for the task-1.1 parser swap (deleted by 1.2).
//!
//! The retired html5gum builder and the html5ever sink produce intentionally
//! different arenas: the sink concatenates adjacent text nodes, creates
//! comment and doctype nodes, applies implied elements, foster parenting,
//! and the adoption agency. Raw dumps therefore differ by design. This
//! module normalizes both trees into an element skeleton - tag hierarchy
//! plus whitespace-collapsed text content - so the fixture-level assertion
//! is about structure and visible text, not node identities.
//!
//! Skeleton rules:
//! - Elements contribute `<tag>`...`</tag>` around their children.
//! - Text contributes its whitespace-collapsed, trimmed content.
//! - Comments and doctypes are skipped (absent from the legacy tree).
//! - Contents of `script`, `style`, `template`, and `noscript` are skipped:
//!   the legacy builder dropped or re-routed those contents, while the sink
//!   stores raw text children (script/style/noscript) or inert template
//!   content per spec.

use crate::dom::{Document, Node, NodeId};

pub(crate) fn normalized_skeleton(document: &Document) -> String {
    let mut output = String::new();
    walk(document, document.root_id, &mut output);
    output
}

fn walk(document: &Document, node_id: NodeId, output: &mut String) {
    let Some(node) = document.nodes.get(node_id) else {
        return;
    };
    match node {
        Node::Root(_) => {
            let mut child = document.first_child_of(node_id);
            while let Some(c) = child {
                walk(document, c, output);
                child = document.next_sibling_of(c);
            }
        }
        Node::Element(element) => {
            output.push('<');
            output.push_str(&element.tag_name);
            output.push('>');
            let skip_contents =
                matches!(&*element.tag_name, "script" | "style" | "template" | "noscript");
            if !skip_contents {
                let mut child = document.first_child_of(node_id);
                while let Some(c) = child {
                    walk(document, c, output);
                    child = document.next_sibling_of(c);
                }
            }
            output.push_str("</");
            output.push_str(&element.tag_name);
            output.push('>');
        }
        Node::Text(text) => {
            let collapsed = text.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !collapsed.is_empty() {
                output.push_str(&collapsed);
            }
        }
        Node::Comment(_) | Node::Doctype(_) => {}
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fixture_a1_skeleton_parity_with_legacy_builder() {
        let source =
            include_str!("../../../fixtures/a/A-1-wikipedia-mobile-feature-phone/index.html");
        let legacy = super::super::legacy::parse_html_legacy(source);
        let modern = crate::html::parse_html(source);
        let legacy_skeleton = super::normalized_skeleton(&legacy);
        let modern_skeleton = super::normalized_skeleton(&modern);

        assert_eq!(
            legacy_skeleton,
            modern_skeleton,
            "normalized element skeleton diverged on fixture A-1; first divergence: {}",
            first_divergence(&legacy_skeleton, &modern_skeleton)
        );
    }

    /// Returns a bounded context around the first byte difference so a
    /// failure names the divergence instead of dumping 300 KB of skeleton.
    fn first_divergence(legacy: &str, modern: &str) -> String {
        let common = legacy
            .as_bytes()
            .iter()
            .zip(modern.as_bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let start = common.saturating_sub(120);
        let end = |s: &str| (common + 120).min(s.len());
        format!(
            "at byte {} legacy={:?} modern={:?}",
            common,
            &legacy[start..end(legacy)],
            &modern[start..end(modern)]
        )
    }
}



