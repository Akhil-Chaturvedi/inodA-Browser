//! Diagnostic HTML and computed-style serialization of the arena DOM.
//!
//! The output reflects the current arena, not the original source bytes. Class
//! and recognized inline-style declarations are reconstructed from their
//! dedicated fields, but stored `class`/`style` attributes take precedence so
//! setAttribute state is not serialized twice. Comments and doctypes are
//! serialized like browser `outerHTML` (raw comment data, `<!DOCTYPE name
//! [PUBLIC|SYSTEM ids]>`). Indentation is bounded for pathological nesting and a
//! hard output cap prevents unbounded diagnostic allocation. JSON output uses
//! `index:generation` node IDs so style and layout dumps can be joined without
//! depending on arena allocation order.

use super::{
    AlignItemsKeyword, ComputedStyle, DisplayKeyword, Document, FlexDirectionKeyword,
    FlexWrapKeyword, JustifyContentKeyword, Node, NodeId, PositionKeyword, StyleValue,
    TextComputedStyle,
};

enum DumpEvent {
    Node(NodeId, usize),
    Close(NodeId, usize),
}

/// Keep diagnostic indentation bounded for pathological nesting.
const MAX_INDENT_DEPTH: usize = 64;
/// Hard cap for one diagnostic dump; allocator growth must not be unbounded.
const MAX_DUMP_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// Serialize the root's children as indented HTML using an explicit stack.
pub fn dump_dom(document: &Document) -> String {
    let mut output = String::new();
    let mut stack = Vec::new();
    push_children(document, document.root_id, 0, &mut stack);

    while let Some(event) = stack.pop() {
        if output.len() >= MAX_DUMP_OUTPUT_BYTES {
            output.push_str("\n<!-- dump truncated at output limit -->\n");
            break;
        }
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
                    let stored_class = has_attribute(element, "class");
                    let stored_style = has_attribute(element, "style");
                    indent(&mut output, depth);
                    output.push('<');
                    output.push_str(&element.tag_name);
                    for (name, value) in &element.attributes {
                        push_attribute(&mut output, name, value);
                    }
                    if !stored_class && !element.classes.is_empty() {
                        push_attribute(&mut output, "class", &element.classes);
                    }
                    if !stored_style {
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
                    }
                    output.push_str(">\n");

                    if !is_void_element(&element.tag_name) {
                        stack.push(DumpEvent::Close(node_id, depth));
                        push_children(document, node_id, depth + 1, &mut stack);
                    }
                }
                Some(Node::Comment(comment)) => {
                    indent(&mut output, depth);
                    output.push_str("<!--");
                    output.push_str(&comment.text);
                    output.push_str("-->\n");
                }
                Some(Node::Doctype(doctype)) => {
                    indent(&mut output, depth);
                    output.push_str("<!DOCTYPE ");
                    output.push_str(doctype.name.as_deref().unwrap_or(""));
                    match (&doctype.public_id, &doctype.system_id) {
                        (Some(public), Some(system)) => {
                            output.push_str(" PUBLIC \"");
                            output.push_str(public);
                            output.push_str("\" \"");
                            output.push_str(system);
                            output.push('"');
                        }
                        (None, Some(system)) => {
                            output.push_str(" SYSTEM \"");
                            output.push_str(system);
                            output.push('"');
                        }
                        _ => {}
                    }
                    output.push_str(">\n");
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

fn has_attribute(element: &super::ElementData, name: &str) -> bool {
    element
        .attributes
        .iter()
        .any(|(stored_name, _)| stored_name.eq_ignore_ascii_case(name))
}

fn indent(output: &mut String, depth: usize) {
    for _ in 0..depth.min(MAX_INDENT_DEPTH) {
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

/// Serialize each node's resolved style as JSON in document order.
///
/// Element objects contain every field currently retained by `ComputedStyle`;
/// text objects contain its inherited font size and color. The root has an
/// empty style object. IDs use `index:generation` and match the layout dump.
pub fn dump_styles(document: &Document) -> String {
    let nodes = document_order(document);
    let mut output = String::from("{\n  \"nodes\": [\n");
    let count = nodes.len();

    for (position, node_id) in nodes.into_iter().enumerate() {
        let Some(node) = document.nodes.get(node_id) else {
            continue;
        };
        output.push_str("    {\"id\":");
        push_json_string(&mut output, &node_key(node_id));
        output.push_str(",\"parent\":");
        match document.parent_of(node_id) {
            Some(parent) => push_json_string(&mut output, &node_key(parent)),
            None => output.push_str("null"),
        }
        match node {
            Node::Root(_) => {
                output.push_str(",\"kind\":\"root\",\"styles\":{}");
            }
            Node::Element(element) => {
                output.push_str(",\"kind\":\"element\",\"tag\":");
                push_json_string(&mut output, &element.tag_name);
                output.push_str(",\"styles\":");
                push_computed_style(&mut output, &element.computed);
            }
            Node::Text(text) => {
                output.push_str(",\"kind\":\"text\",\"text\":");
                push_json_string(&mut output, &text.text);
                output.push_str(",\"styles\":");
                push_text_style(&mut output, &text.computed);
            }
            Node::Comment(_) => {
                output.push_str(",\"kind\":\"comment\",\"styles\":{}");
            }
            Node::Doctype(_) => {
                output.push_str(",\"kind\":\"doctype\",\"styles\":{}");
            }
        }
        output.push('}');
        if position + 1 < count {
            output.push(',');
        }
        output.push('\n');
    }

    output.push_str("  ]\n}\n");
    output
}

pub(crate) fn document_order(document: &Document) -> Vec<NodeId> {
    let mut ordered = Vec::new();
    let mut stack = vec![document.root_id];
    while let Some(node_id) = stack.pop() {
        if !document.nodes.contains(node_id) {
            continue;
        }
        ordered.push(node_id);
        let mut children = Vec::new();
        let mut child = document.first_child_of(node_id);
        while let Some(child_id) = child {
            children.push(child_id);
            child = document.next_sibling_of(child_id);
        }
        stack.extend(children.into_iter().rev());
    }
    ordered
}

pub(crate) fn node_key(node_id: NodeId) -> String {
    let (index, generation) = node_id.into_raw_parts();
    format!("{index}:{generation}")
}

fn push_computed_style(output: &mut String, style: &ComputedStyle) {
    output.push('{');
    let mut first = true;
    push_keyword_field(
        output,
        &mut first,
        "display",
        match style.display {
            DisplayKeyword::Block => "block",
            DisplayKeyword::Inline => "inline",
            DisplayKeyword::InlineBlock => "inline-block",
            DisplayKeyword::Flex => "flex",
            DisplayKeyword::Grid => "grid",
            DisplayKeyword::None => "none",
            DisplayKeyword::ListItem => "list-item",
        },
    );
    push_keyword_field(
        output,
        &mut first,
        "flex-direction",
        match style.flex_direction {
            FlexDirectionKeyword::Row => "row",
            FlexDirectionKeyword::Column => "column",
        },
    );
    push_keyword_field(
        output,
        &mut first,
        "align-items",
        match style.align_items {
            AlignItemsKeyword::FlexStart => "flex-start",
            AlignItemsKeyword::FlexEnd => "flex-end",
            AlignItemsKeyword::Center => "center",
            AlignItemsKeyword::Baseline => "baseline",
            AlignItemsKeyword::Stretch => "stretch",
        },
    );
    push_keyword_field(
        output,
        &mut first,
        "justify-content",
        match style.justify_content {
            JustifyContentKeyword::FlexStart => "flex-start",
            JustifyContentKeyword::FlexEnd => "flex-end",
            JustifyContentKeyword::Center => "center",
            JustifyContentKeyword::SpaceBetween => "space-between",
            JustifyContentKeyword::SpaceAround => "space-around",
            JustifyContentKeyword::SpaceEvenly => "space-evenly",
        },
    );
    push_keyword_field(
        output,
        &mut first,
        "flex-wrap",
        match style.flex_wrap {
            FlexWrapKeyword::Wrap => "wrap",
            FlexWrapKeyword::WrapReverse => "wrap-reverse",
            FlexWrapKeyword::NoWrap => "nowrap",
        },
    );

    push_style_field(output, &mut first, "width", &style.width);
    push_style_field(output, &mut first, "height", &style.height);
    push_style_field(output, &mut first, "min-width", &style.min_width);
    push_style_field(output, &mut first, "max-width", &style.max_width);
    push_style_field(output, &mut first, "min-height", &style.min_height);
    push_style_field(output, &mut first, "max-height", &style.max_height);
    push_style_array_fields(
        output,
        &mut first,
        &["margin-top", "margin-right", "margin-bottom", "margin-left"],
        &style.margin,
    );
    push_style_array_fields(
        output,
        &mut first,
        &[
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ],
        &style.padding,
    );
    push_style_array_fields(
        output,
        &mut first,
        &[
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ],
        &style.border_width,
    );
    push_style_field(output, &mut first, "row-gap", &style.row_gap);
    push_style_field(output, &mut first, "column-gap", &style.column_gap);
    push_optional_color_field(output, &mut first, "background-color", style.bg_color);
    push_optional_color_field(output, &mut first, "border-color", style.border_color);
    push_number_field(output, &mut first, "font-size", style.font_size);
    push_color_field(output, &mut first, "color", style.color);
    push_number_field(output, &mut first, "flex-grow", style.flex_grow);
    push_number_field(output, &mut first, "flex-shrink", style.flex_shrink);
    push_keyword_field(
        output,
        &mut first,
        "position",
        match style.position {
            PositionKeyword::Static => "static",
            PositionKeyword::Relative => "relative",
            PositionKeyword::Absolute => "absolute",
        },
    );
    push_style_array_fields(
        output,
        &mut first,
        &["top", "right", "bottom", "left"],
        &style.inset,
    );
    output.push('}');
}

fn push_text_style(output: &mut String, style: &TextComputedStyle) {
    output.push('{');
    let mut first = true;
    push_number_field(output, &mut first, "font-size", style.font_size);
    push_color_field(output, &mut first, "color", style.color);
    output.push('}');
}

fn push_style_array_fields(
    output: &mut String,
    first: &mut bool,
    names: &[&str; 4],
    values: &[StyleValue; 4],
) {
    for (name, value) in names.iter().zip(values) {
        push_style_field(output, first, name, value);
    }
}

fn push_style_field(output: &mut String, first: &mut bool, name: &str, value: &StyleValue) {
    push_keyword_field(output, first, name, &style_value_css(value));
}

fn push_keyword_field(output: &mut String, first: &mut bool, name: &str, value: &str) {
    push_field_prefix(output, first, name);
    push_json_string(output, value);
}

fn push_number_field(output: &mut String, first: &mut bool, name: &str, value: f32) {
    push_field_prefix(output, first, name);
    push_json_number(output, value);
}

pub(crate) fn push_json_number(output: &mut String, value: f32) {
    if value.is_finite() {
        output.push_str(&format!("{value:?}"));
    } else {
        output.push_str("null");
    }
}

fn push_color_field(
    output: &mut String,
    first: &mut bool,
    name: &str,
    color: (u8, u8, u8, u8),
) {
    push_keyword_field(
        output,
        first,
        name,
        &style_value_css(&StyleValue::Color(color.0, color.1, color.2, color.3)),
    );
}

fn push_optional_color_field(
    output: &mut String,
    first: &mut bool,
    name: &str,
    color: Option<(u8, u8, u8, u8)>,
) {
    match color {
        Some(color) => push_color_field(output, first, name, color),
        None => {
            push_field_prefix(output, first, name);
            output.push_str("null");
        }
    }
}

fn push_field_prefix(output: &mut String, first: &mut bool, name: &str) {
    if !*first {
        output.push(',');
    }
    *first = false;
    push_json_string(output, name);
    output.push(':');
}

pub(crate) fn push_json_string(output: &mut String, value: &str) {
    output.push('"');
    for ch in value.chars() {
        match ch {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            ch if ch <= '\u{1f}' => {
                output.push_str(&format!("\\u{:04x}", ch as u32));
            }
            _ => output.push(ch),
        }
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use super::{dump_dom, dump_styles};
    use crate::dom::Node;
    use crate::{css, html};

    #[test]
    fn dump_styles_reports_computed_and_inherited_values() {
        let mut document = html::parse_html(
            "<div style=\"font-size:24px;color:#010203;width:50%;margin-top:1px;margin-right:2px;margin-bottom:3px;margin-left:4px\">a&quot;b\\c\n</div>",
        );
        let stylesheet = document.stylesheet.clone();
        css::compute_styles(&mut document, &stylesheet);
        let dump = dump_styles(&document);

        assert!(dump.starts_with("{\n  \"nodes\": [\n"));
        assert!(dump.ends_with("  ]\n}\n"));
        assert!(dump.contains("\"kind\":\"root\",\"styles\":{}"));
        assert!(dump.contains("\"kind\":\"element\",\"tag\":\"div\""));
        assert!(dump.contains("\"display\":\"block\""));
        assert!(dump.contains("\"font-size\":24.0"));
        assert!(dump.contains("\"color\":\"#010203\""));
        assert!(dump.contains("\"width\":\"50%\""));
        assert!(dump.contains("\"margin-top\":\"1px\""), "{dump}");
        assert!(dump.contains("\"margin-right\":\"2px\""));
        assert!(dump.contains("\"margin-bottom\":\"3px\""));
        assert!(dump.contains("\"margin-left\":\"4px\""));
        assert!(dump.contains("\"text\":\"a\\\"b\\\\c\\n\""));
        assert_eq!(dump.matches("\"font-size\":24.0").count(), 2);
    }

    #[test]
    fn dump_escapes_text_and_attributes() {
        let document = html::parse_html(
            "<div id=\"a&amp;b&quot;c&lt;d&gt;e\" class=\"x&amp;y\">5 &lt; 6 &amp; 7 &gt; 4<br></div>",
        );
        let dump = dump_dom(&document);
        // The implied html/head/body wrappers now surround the fragment; the
        // assertion covers the fragment's own escaping and structure.
        assert_eq!(
            dump,
            "<html>\n  <head>\n  </head>\n  <body>\n    <div id=\"a&amp;b&quot;c&lt;d&gt;e\" class=\"x&amp;y\">\n      5 &lt; 6 &amp; 7 &gt; 4\n      <br>\n    </div>\n  </body>\n</html>\n"
        );
    }

    #[test]
    fn dump_reconstructs_recognized_inline_styles() {
        let document =
            html::parse_html("<p style=\"color: red; width: 25%; unsupported: value\">x</p>");
        assert!(
            dump_dom(&document).contains(
                "<p style=\"color:#ff0000;width:25%\">\n      x\n    </p>\n"
            ),
            "unrecognized inline declarations must be dropped and recognized ones serialized"
        );
    }

    #[test]
    fn dump_avoids_duplicate_class_and_style_attributes() {
        let mut document = html::parse_html("<div>stored</div>");
        let div_id = document
            .first_child_of(document.root_id)
            .expect("div child");
        let Node::Element(element) = &mut document.nodes.get_mut(div_id).expect("div") else {
            panic!("child is not an element");
        };
        // This simulates the state after setAttribute updates both storage
        // paths: the dedicated fields and the stored attribute list.
        element.attributes.push(("class".to_string(), "stored".to_string()));
        element
            .attributes
            .push(("style".to_string(), "color:#010203".to_string()));
        let dump = dump_dom(&document);
        assert_eq!(dump.matches("class=").count(), 1);
        assert_eq!(dump.matches("style=").count(), 1);
    }

    #[test]
    fn dump_caps_indentation_for_deep_trees() {
        // Depth 2,048 stays far past the 64-indent cap while keeping the
        // debug-build parse time bounded: the spec tree builder scans the
        // open-element stack per token, so pathological depth is quadratic
        // in a way the retired linear builder was not (measured 107s vs 6.8s
        // at depth 8192 during task 1.1).
        const DEPTH: usize = 2_048;
        let mut source = "<div>".repeat(DEPTH);
        source.push('x');
        source.push_str(&"</div>".repeat(DEPTH));
        let dump = dump_dom(&html::parse_html(&source));
        assert_eq!(dump.matches("<div>").count(), DEPTH);
        assert_eq!(dump.matches("</div>").count(), DEPTH);
        assert!(dump.len() < 8 * 1024 * 1024);
    }
}
