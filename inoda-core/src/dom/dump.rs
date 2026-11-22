//! Diagnostic HTML serialization of the arena DOM.
//!
//! The output reflects the current arena, not the original source bytes. Class
//! and recognized inline-style declarations are reconstructed from their
//! dedicated fields. Comments and doctypes have no DOM representation.

use super::{Document, Node, NodeId, StyleValue};

enum DumpEvent {
    Node(NodeId, usize),
    Close(NodeId, usize),
}

/// Serialize the root's children as indented HTML using an explicit stack.
pub fn dump_dom(document: &Document) -> String {
    let mut output = String::new();
    let mut stack = Vec::new();
    push_children(document, document.root_id, 0, &mut stack);

    while let Some(event) = stack.pop() {
        match event {
            DumpEvent::Close(node_id, depth) => {
                if let Some(Node::Element(element)) = document.nodes.get(node_id) {
                    indent(&mut output, depth);
                    output.push_str("</");
                    output.push_str(&element.tag_name);
                    output.push_str(">\n");
                }
            }
            DumpEvent::Node(node_id, depth) => match document.nodes.get(node_id) {
                Some(Node::Text(text)) => {
                    indent(&mut output, depth);
                    push_escaped(&mut output, &text.text, false);
                    output.push('\n');
                }
                Some(Node::Element(element)) => {
                    indent(&mut output, depth);
                    output.push('<');
                    output.push_str(&element.tag_name);
                    for (name, value) in &element.attributes {
                        push_attribute(&mut output, name, value);
                    }
                    if !element.classes.is_empty() {
                        push_attribute(&mut output, "class", &element.classes);
                    }
                    if let Some(declarations) = &element.cached_inline_styles {
                        let style = declarations
                            .iter()
                            .map(|(name, value)| {
                                format!("{}:{}", name.as_str(), style_value_css(value))
                            })
                            .collect::<Vec<_>>()
                            .join(";");
                        if !style.is_empty() {
                            push_attribute(&mut output, "style", &style);
                        }
                    }
                    output.push_str(">\n");

                    if !is_void_element(&element.tag_name) {
                        stack.push(DumpEvent::Close(node_id, depth));
                        push_children(document, node_id, depth + 1, &mut stack);
                    }
                }
                Some(Node::Root(_)) => {
                    push_children(document, node_id, depth, &mut stack);
                }
                None => {}
            },
        }
    }

    output
}

fn push_children(document: &Document, parent: NodeId, depth: usize, stack: &mut Vec<DumpEvent>) {
    let mut children = Vec::new();
    let mut child = document.first_child_of(parent);
    while let Some(node_id) = child {
        children.push(node_id);
        child = document.next_sibling_of(node_id);
    }
    for node_id in children.into_iter().rev() {
        stack.push(DumpEvent::Node(node_id, depth));
    }
}

fn indent(output: &mut String, depth: usize) {
    for _ in 0..depth {
        output.push_str("  ");
    }
}

fn push_attribute(output: &mut String, name: &str, value: &str) {
    output.push(' ');
    output.push_str(name);
    output.push_str("=\"");
    push_escaped(output, value, true);
    output.push('"');
}

fn push_escaped(output: &mut String, value: &str, attribute: bool) {
    for ch in value.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' if attribute => output.push_str("&quot;"),
            _ => output.push(ch),
        }
    }
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn style_value_css(value: &StyleValue) -> String {
    match value {
        StyleValue::Keyword(keyword) => keyword.to_string(),
        StyleValue::LengthPx(number) => format!("{number}px"),
        StyleValue::Percent(number) => format!("{number}%"),
        StyleValue::ViewportWidth(number) => format!("{number}vw"),
        StyleValue::ViewportHeight(number) => format!("{number}vh"),
        StyleValue::Em(number) => format!("{number}em"),
        StyleValue::Rem(number) => format!("{number}rem"),
        StyleValue::Number(number) => number.to_string(),
        StyleValue::Color(red, green, blue, alpha) => {
            if *alpha == 255 {
                format!("#{red:02x}{green:02x}{blue:02x}")
            } else {
                format!("rgba({red},{green},{blue},{})", *alpha as f32 / 255.0)
            }
        }
        StyleValue::Auto => "auto".to_string(),
        StyleValue::None => "none".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::dump_dom;
    use crate::html;

    #[test]
    fn dump_escapes_text_and_attributes() {
        let document = html::parse_html(
            "<div id=\"a&amp;b&quot;c&lt;d&gt;e\" class=\"x&amp;y\">5 &lt; 6 &amp; 7 &gt; 4<br></div>",
        );
        let dump = dump_dom(&document);
        assert_eq!(
            dump,
            "<div id=\"a&amp;b&quot;c&lt;d&gt;e\" class=\"x&amp;y\">\n  5 &lt; 6 &amp; 7 &gt; 4\n  <br>\n</div>\n"
        );
    }

    #[test]
    fn dump_reconstructs_recognized_inline_styles() {
        let document =
            html::parse_html("<p style=\"color: red; width: 25%; unsupported: value\">x</p>");
        assert_eq!(
            dump_dom(&document),
            "<p style=\"color:#ff0000;width:25%\">\n  x\n</p>\n"
        );
    }

    #[test]
    fn dump_handles_deep_trees_without_recursion() {
        const DEPTH: usize = 2_048;
        let mut source = "<div>".repeat(DEPTH);
        source.push('x');
        source.push_str(&"</div>".repeat(DEPTH));
        let dump = dump_dom(&html::parse_html(&source));
        assert_eq!(dump.matches("<div>").count(), DEPTH);
        assert_eq!(dump.matches("</div>").count(), DEPTH);
        assert!(dump.contains("x\n"));
    }
}
