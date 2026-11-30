//! Diagnostic JSON serialization of resolved Taffy layout and text runs.
//!
//! Absolute node offsets use the same containing-block rule as
//! `render::draw_layout_tree`: ordinary children accumulate their DOM parent
//! origin, while absolute children resolve against the nearest positioned
//! ancestor. Nodes without a layout result remain in the output with a null
//! box instead of being silently omitted.

use crate::dom::{node_key, push_json_number, push_json_string, Document, Node, NodeId};
use cosmic_text::Buffer;
use std::collections::HashMap;

/// Serialize every DOM node's absolute layout box and shaped text runs.
pub fn dump_layout(document: &Document, buffers: &HashMap<NodeId, Buffer>) -> String {
    let mut output = String::from("{\n  \"nodes\": [\n");
    let mut first_node = true;
    let mut origins = super::LayoutOriginTracker::new(0.0, 0.0);
    let mut stack = vec![(document.root_id, 0.0_f32, 0.0_f32, 0_usize)];

    while let Some((node_id, offset_x, offset_y, containing_len)) = stack.pop() {
        origins.truncate(containing_len);
        let Some(node) = document.nodes.get(node_id) else {
            continue;
        };
        let position = match node {
            Node::Element(element) => element.computed.position,
            _ => crate::dom::PositionKeyword::Static,
        };
        let (base_x, base_y) = origins.base_for_child(offset_x, offset_y, position);
        let taffy_node = match node {
            Node::Element(element) => element.taffy_node,
            Node::Text(text) => text.taffy_node,
            Node::Comment(_) | Node::Doctype(_) => None,
            Node::Root(root) => root.taffy_node,
        };
        let layout = taffy_node.and_then(|id| document.taffy_tree.layout(id).ok());
        let (abs_x, abs_y) = match layout {
            Some(layout) => (base_x + layout.location.x, base_y + layout.location.y),
            None => (base_x, base_y),
        };
        origins.push(abs_x, abs_y, super::is_positioned(position));
        let child_containing_len = origins.len();

        if !first_node {
            output.push_str(",\n");
        }
        first_node = false;
        output.push_str("    {\"id\":");
        push_json_string(&mut output, &node_key(node_id));
        output.push_str(",\"parent\":");
        match document.parent_of(node_id) {
            Some(parent) => push_json_string(&mut output, &node_key(parent)),
            None => output.push_str("null"),
        }
        match node {
            Node::Root(_) => output.push_str(",\"kind\":\"root\""),
            Node::Element(element) => {
                output.push_str(",\"kind\":\"element\",\"tag\":");
                push_json_string(&mut output, &element.tag_name);
            }
            Node::Text(text) => {
                output.push_str(",\"kind\":\"text\",\"text\":");
                push_json_string(&mut output, &text.text);
            }
            Node::Comment(_) => output.push_str(",\"kind\":\"comment\""),
            Node::Doctype(_) => output.push_str(",\"kind\":\"doctype\""),
        }

        output.push_str(",\"box\":");
        match layout {
            Some(layout) => push_box(
                &mut output,
                abs_x,
                abs_y,
                layout.size.width,
                layout.size.height,
            ),
            None => output.push_str("null"),
        }
        output.push_str(",\"text_runs\":");
        if let Node::Text(_) = node {
            push_text_runs(&mut output, buffers.get(&node_id), abs_x, abs_y);
        } else {
            output.push_str("[]");
        }
        output.push('}');

        let mut children = Vec::new();
        let mut child = document.first_child_of(node_id);
        while let Some(child_id) = child {
            children.push(child_id);
            child = document.next_sibling_of(child_id);
        }
        for child_id in children.into_iter().rev() {
            stack.push((child_id, abs_x, abs_y, child_containing_len));
        }
    }

    output.push_str("\n  ]\n}\n");
    output
}

fn push_box(output: &mut String, x: f32, y: f32, width: f32, height: f32) {
    output.push_str("{\"x\":");
    push_json_number(output, x);
    output.push_str(",\"y\":");
    push_json_number(output, y);
    output.push_str(",\"width\":");
    push_json_number(output, width);
    output.push_str(",\"height\":");
    push_json_number(output, height);
    output.push('}');
}

fn push_text_runs(output: &mut String, buffer: Option<&Buffer>, abs_x: f32, abs_y: f32) {
    output.push('[');
    let Some(buffer) = buffer else {
        output.push(']');
        return;
    };
    for (index, run) in buffer.layout_runs().enumerate() {
        if index != 0 {
            output.push(',');
        }
        output.push_str("{\"x\":");
        push_json_number(output, abs_x);
        output.push_str(",\"y\":");
        push_json_number(output, abs_y + run.line_top);
        output.push_str(",\"width\":");
        push_json_number(output, run.line_w);
        output.push_str(",\"height\":");
        push_json_number(output, run.line_height);
        output.push_str(",\"baseline\":");
        push_json_number(output, abs_y + run.line_y);
        output.push_str(",\"text\":");
        push_json_string(output, run.text);
        output.push('}');
    }
    output.push(']');
}

#[cfg(test)]
mod tests {
    use super::dump_layout;
    use crate::{css, html, layout};
    use cosmic_text::FontSystem;
    use std::collections::HashMap;

    #[test]
    fn dump_layout_reports_node_boxes_and_text_runs() {
        let mut document = html::parse_html(
            "<div style=\"width:100px;height:40px\">hello world</div>",
        );
        let stylesheet = document.stylesheet.clone();
        css::compute_styles(&mut document, &stylesheet);
        let mut fonts = FontSystem::new();
        let mut buffers = HashMap::new();
        layout::compute_layout(&mut document, 240.0, 320.0, &mut fonts, &mut buffers);
        let dump = dump_layout(&document, &buffers);

        assert!(dump.contains("\"id\":\"0:0\""));
        assert!(dump.contains("\"width\":240.0"));
        assert!(dump.contains("\"width\":100.0"));
        assert!(dump.contains("\"height\":40.0"));
        assert!(dump.contains("\"text_runs\":[{\"x\":"));
        assert!(dump.contains("\"baseline\":"));
        assert!(dump.contains("\"text\":\"hello world\""));
    }

    #[test]
    fn dump_layout_preserves_hidden_nodes_and_escapes_text() {
        let mut document = html::parse_html(
            "<div style=\"display:none\">a&quot;b\\c\n</div>",
        );
        let stylesheet = document.stylesheet.clone();
        css::compute_styles(&mut document, &stylesheet);
        let mut fonts = FontSystem::new();
        let mut buffers = HashMap::new();
        layout::compute_layout(&mut document, 240.0, 320.0, &mut fonts, &mut buffers);
        let dump = dump_layout(&document, &buffers);

        assert!(dump.contains("\"kind\":\"element\",\"tag\":\"div\""));
        assert!(dump.contains("\"text\":\"a\\\"b\\\\c\\n\""));
    }
}
