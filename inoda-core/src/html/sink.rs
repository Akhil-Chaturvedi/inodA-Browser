//! `html5ever::TreeSink` implementation over the arena `Document`.
//!
//! Tokens from the html5ever tree builder stream directly into the arena:
//! `create_element`/`create_comment` insert nodes, `append`-family methods
//! wire the intrusive linked-list pointers, and `finish` hands the completed
//! `Document` back. `Handle` is `NodeId`; `Output` is `Document`.
//!
//! Spec-derived behaviors implemented here:
//! - Adjacent sibling text nodes are concatenated in `append` and
//!   `append_before_sibling` (spec: inserting characters appends to the last
//!   text child when present).
//! - Duplicate attribute names keep the first occurrence (the tokenizer
//!   reports the parse error; the sink keeps first).
//! - Attribute caps mirror the retired builder: `MAX_ATTRIBUTES` total,
//!   `MAX_ATTRIBUTE_VALUE_LEN` per value truncated on a char boundary,
//!   `class`/`style` stored in their dedicated fields.
//! - `append_doctype_to_document` stores `Node::Doctype` as a child of the
//!   arena root; empty ids are stored as `None`.
//! - `create_pi` stores a comment node (the HTML tokenizer emits bogus
//!   comments for `<?`; the PI path is a contract formality).
//! - `get_template_contents` returns the template element's own handle, so
//!   template contents are its children. Layout and rendering skip that
//!   subtree (inert per spec).
//!
//! Accepted and ignored: `parse_error` (host error channel is plan task
//! 1.14) and `set_quirks_mode` (no quirks CSS exists yet).
//!
//! Element names for `elem_name` are kept in a parse-lifetime side table
//! keyed by `NodeId`, holding the real `Namespace` and interned local name
//! the tree builder handed to `create_element` (foreign content keeps its
//! namespace for correct tree construction even though the arena stores
//! HTML-namespace local names). The table is dropped by `finish`.

use std::cell::{Ref, RefCell};
use std::collections::HashMap;

use html5ever::tree_builder::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::StrTendril;
use html5ever::{Attribute, LocalName as ForeignLocalName, Namespace, QualName};

use crate::dom::{
    CommentData, Document, DoctypeData, ElementData, Node, NodeId, TextData,
};

pub(crate) struct HtmlSink {
    doc: RefCell<Document>,
    element_names: RefCell<HashMap<NodeId, (Namespace, ForeignLocalName)>>,
}

impl Default for HtmlSink {
    fn default() -> Self {
        HtmlSink {
            doc: RefCell::new(Document::default()),
            element_names: RefCell::new(HashMap::default()),
        }
    }
}

/// `TreeSink::ElemName` GAT: borrows the parse-lifetime name table so the
/// tree builder can inspect an element's namespace and local name.
pub(crate) struct SinkElemName<'a> {
    names: Ref<'a, HashMap<NodeId, (Namespace, ForeignLocalName)>>,
    node: &'a NodeId,
}

impl std::fmt::Debug for SinkElemName<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (ns, local) = &self.names[self.node];
        write!(f, "{{{}}}:{}", ns, local)
    }
}

impl ElemName for SinkElemName<'_> {
    fn ns(&self) -> &Namespace {
        &self.names[self.node].0
    }

    fn local_name(&self) -> &ForeignLocalName {
        &self.names[self.node].1
    }
}

/// Adds one attribute unless an equivalent one is already present.
/// `class` and `style` go to their dedicated `ElementData` fields; an empty
/// `classes` field or absent inline-style cache counts as "missing" for
/// first-wins semantics, matching the retired builder's parse behavior.
fn add_attr_if_missing(element: &mut ElementData, key: &str, mut value: String) {
    if key.is_empty() {
        return;
    }
    if value.len() > crate::dom::MAX_ATTRIBUTE_VALUE_LEN {
        let mut cap = crate::dom::MAX_ATTRIBUTE_VALUE_LEN;
        while !value.is_char_boundary(cap) {
            cap -= 1;
        }
        value.truncate(cap);
    }
    if key == "class" {
        if element.classes.is_empty() {
            element.classes = value;
        }
        return;
    }
    if key == "style" {
        if element.cached_inline_styles.is_none() {
            let decls = crate::css::parse_inline_declarations(&value);
            element.cached_inline_styles =
                Some(decls.into_iter().map(|d| (d.name, d.value)).collect());
        }
        return;
    }
    if element.attributes.iter().any(|(k, _)| k == key) {
        return;
    }
    if element.attributes.len() >= crate::dom::MAX_ATTRIBUTES {
        return;
    }
    element.attributes.push((key.to_string(), value));
}

fn tendril_opt(t: &StrTendril) -> Option<String> {
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn append_text(doc: &mut Document, parent: NodeId, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = doc.last_child_of(parent) {
        if let Some(Node::Text(t)) = doc.nodes.get_mut(last) {
            t.text.push_str(text);
            doc.dirty = true;
            return;
        }
    }
    let id = doc.add_node(Node::Text(TextData::new(text.to_string())));
    doc.append_child(parent, id);
}

impl TreeSink for HtmlSink {
    type Handle = NodeId;
    type Output = Document;
    type ElemName<'a>
        = SinkElemName<'a>
    where
        Self: 'a;

    fn finish(self) -> Document {
        let mut doc = self.doc.into_inner();
        doc.dirty = true;

        // Collect style-element text in document order; the retired builder
        // accumulated mid-parse, the final stylesheet content is identical.
        let mut css_text = String::new();
        let mut stack = vec![doc.root_id];
        while let Some(id) = stack.pop() {
            let Some(node) = doc.nodes.get(id) else {
                continue;
            };
            match node {
                Node::Element(data) => {
                    if &*data.tag_name == "style" {
                        let mut child_id = data.first_child;
                        while let Some(c) = child_id {
                            if let Some(Node::Text(text_data)) = doc.nodes.get(c) {
                                css_text.push_str(&text_data.text);
                            }
                            child_id = doc.next_sibling_of(c);
                        }
                    }
                    let mut children = Vec::new();
                    let mut child_id = data.first_child;
                    while let Some(c) = child_id {
                        children.push(c);
                        child_id = doc.next_sibling_of(c);
                    }
                    for c in children.into_iter().rev() {
                        stack.push(c);
                    }
                }
                Node::Root(data) => {
                    let mut children = Vec::new();
                    let mut child_id = data.first_child;
                    while let Some(c) = child_id {
                        children.push(c);
                        child_id = doc.next_sibling_of(c);
                    }
                    for c in children.into_iter().rev() {
                        stack.push(c);
                    }
                }
                Node::Text(_) | Node::Comment(_) | Node::Doctype(_) => {}
            }
        }
        if !css_text.is_empty() {
            crate::css::append_stylesheet(&css_text, &mut doc.stylesheet);
        }
        doc
    }

    fn parse_error(&self, _msg: std::borrow::Cow<'static, str>) {
        // Accepted and ignored; the host parse-error channel is plan task 1.14.
    }

    fn get_document(&self) -> NodeId {
        self.doc.borrow().root_id
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> SinkElemName<'a> {
        SinkElemName {
            names: self.element_names.borrow(),
            node: target,
        }
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _flags: ElementFlags) -> NodeId {
        let mut data = ElementData::new(crate::dom::LocalName::new(&name.local));
        for attr in attrs {
            add_attr_if_missing(&mut data, &attr.name.local, attr.value.to_string());
        }
        let node_id = {
            let mut doc = self.doc.borrow_mut();
            doc.add_node(Node::Element(data))
        };
        self.element_names
            .borrow_mut()
            .insert(node_id, (name.ns, name.local));
        node_id
    }

    fn create_comment(&self, text: StrTendril) -> NodeId {
        let mut doc = self.doc.borrow_mut();
        doc.add_node(Node::Comment(CommentData {
            text: text.to_string(),
            ..CommentData::default()
        }))
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> NodeId {
        let mut doc = self.doc.borrow_mut();
        let text = if data.is_empty() {
            target.to_string()
        } else {
            format!("{} {}", target, data)
        };
        doc.add_node(Node::Comment(CommentData {
            text,
            ..CommentData::default()
        }))
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        let mut doc = self.doc.borrow_mut();
        match child {
            NodeOrText::AppendText(text) => append_text(&mut doc, *parent, &text),
            NodeOrText::AppendNode(node) => {
                let text = match doc.nodes.get(node) {
                    Some(Node::Text(t)) => Some(t.text.clone()),
                    _ => None,
                };
                if let Some(text) = text {
                    if let Some(last) = doc.last_child_of(*parent) {
                        if let Some(Node::Text(t)) = doc.nodes.get_mut(last) {
                            t.text.push_str(&text);
                            doc.dirty = true;
                            doc.nodes.remove(node);
                            return;
                        }
                    }
                }
                doc.append_child(*parent, node);
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        // Foster parenting: if the table element has a parent, insert
        // immediately before it; otherwise into the previous stack element.
        if self.doc.borrow().parent_of(*element).is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        let mut doc = self.doc.borrow_mut();
        let id = doc.add_node(Node::Doctype(DoctypeData {
            name: tendril_opt(&name),
            public_id: tendril_opt(&public_id),
            system_id: tendril_opt(&system_id),
            ..DoctypeData::default()
        }));
        let root_id = doc.root_id;
        doc.append_child(root_id, id);
    }

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        // Contents are the template element's own children; layout and
        // rendering skip the subtree (inert per spec).
        *target
    }

    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {
        // Accepted and ignored; no quirks CSS exists yet.
    }

    fn append_before_sibling(&self, sibling: &NodeId, new_node: NodeOrText<NodeId>) {
        let mut doc = self.doc.borrow_mut();
        let Some(parent) = doc.parent_of(*sibling) else {
            return;
        };
        let text = match &new_node {
            NodeOrText::AppendText(text) if text.is_empty() => return,
            NodeOrText::AppendText(text) => Some(text.to_string()),
            NodeOrText::AppendNode(node) => match doc.nodes.get(*node) {
                Some(Node::Text(t)) => Some(t.text.clone()),
                _ => None,
            },
        };
        // The tree builder promises `sibling` is not a text node, so only the
        // previous sibling can be a merge target.
        if let Some(text) = text {
            if let Some(prev) = doc.prev_sibling_of(*sibling) {
                if let Some(Node::Text(t)) = doc.nodes.get_mut(prev) {
                    t.text.push_str(&text);
                    doc.dirty = true;
                    if let NodeOrText::AppendNode(node) = new_node {
                        doc.nodes.remove(node);
                    }
                    return;
                }
            }
        }
        match new_node {
            NodeOrText::AppendText(text) => {
                let id = doc.add_node(Node::Text(TextData::new(text.to_string())));
                doc.insert_before_child(parent, *sibling, id);
            }
            NodeOrText::AppendNode(node) => {
                doc.insert_before_child(parent, *sibling, node);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        let mut doc = self.doc.borrow_mut();
        if let Some(Node::Element(data)) = doc.nodes.get_mut(*target) {
            for attr in attrs {
                add_attr_if_missing(data, &attr.name.local, attr.value.to_string());
            }
        }
    }

    fn remove_from_parent(&self, target: &NodeId) {
        self.doc.borrow_mut().unlink_from_parent(*target);
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        let mut doc = self.doc.borrow_mut();
        let mut children = Vec::new();
        let mut child = doc.first_child_of(*node);
        while let Some(c) = child {
            children.push(c);
            child = doc.next_sibling_of(c);
        }
        for c in children {
            doc.append_child(*new_parent, c);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::css;
    use crate::dom::{dump_dom, Document, Node};
    use crate::html::parse_html;

    fn element_by_tag(doc: &Document, tag: &str) -> Option<crate::dom::NodeId> {
        doc.nodes.iter().find_map(|(id, node)| {
            if let Node::Element(data) = node {
                if &*data.tag_name == tag {
                    return Some(id);
                }
            }
            None
        })
    }

    fn children_of_kind(doc: &Document, id: crate::dom::NodeId) -> Vec<crate::dom::NodeId> {
        let mut out = Vec::new();
        let mut child = doc.first_child_of(id);
        while let Some(c) = child {
            out.push(c);
            child = doc.next_sibling_of(c);
        }
        out
    }

    fn text_of(doc: &Document, id: crate::dom::NodeId) -> String {
        let mut out = String::new();
        let mut child = doc.first_child_of(id);
        while let Some(c) = child {
            if let Some(Node::Text(t)) = doc.nodes.get(c) {
                out.push_str(&t.text);
            }
            child = doc.next_sibling_of(c);
        }
        out
    }

    fn body_of(doc: &Document) -> crate::dom::NodeId {
        element_by_tag(doc, "body").expect("implied body")
    }

    #[test]
    fn implied_html_head_body() {
        let doc = parse_html("<p>hi</p>");
        let html_id = doc.first_child_of(doc.root_id).expect("implied html");
        let html_tag = match doc.nodes.get(html_id) {
            Some(Node::Element(d)) => d.tag_name.to_string(),
            _ => panic!("expected element"),
        };
        assert_eq!(html_tag, "html");
        let children = children_of_kind(&doc, html_id);
        let tags: Vec<String> = children
            .iter()
            .map(|c| match doc.nodes.get(*c) {
                Some(Node::Element(d)) => d.tag_name.to_string(),
                _ => panic!("head/body must be elements"),
            })
            .collect();
        assert_eq!(tags, vec!["head".to_string(), "body".to_string()]);
        let p = element_by_tag(&doc, "p").expect("p");
        assert_eq!(doc.parent_of(p), Some(body_of(&doc)));
        assert_eq!(text_of(&doc, p), "hi");
    }

    #[test]
    fn implied_tbody_in_tables() {
        let doc = parse_html("<table><tr><td>x</td></tr></table>");
        let table = element_by_tag(&doc, "table").expect("table");
        let tbody = doc.first_child_of(table).expect("implied tbody");
        assert!(
            matches!(doc.nodes.get(tbody), Some(Node::Element(d)) if &*d.tag_name == "tbody"),
            "tbody must be implied between table and tr"
        );
    }

    #[test]
    fn foster_parented_text_and_elements_lands_before_table() {
        // Spec tree construction: stray content inside <table> is foster
        // parented to before the table, not nested inside it.
        let doc = parse_html("<div><table><b>hi</b><tr><td>cell</td></tr></table></div>");
        let dump = dump_dom(&doc);
        let b_pos = dump.find("<b>").expect("foster-parented b");
        let table_pos = dump.find("<table>").expect("table");
        assert!(b_pos < table_pos, "b must precede table in dump:\n{dump}");
        let cell = text_of(&doc, element_by_tag(&doc, "td").expect("td"));
        assert_eq!(cell, "cell");
    }

    #[test]
    fn adoption_agency_misnested_formatting() {
        // The WHATWG spec's adoption agency example:
        // <b>1<p>2</b>3</p> -> <b>1</b><p><b>2</b>3</p>
        let doc = parse_html("<b>1<p>2</b>3</p>");
        let dump = dump_dom(&doc);
        let expected = "  <body>\n    <b>\n      1\n    </b>\n    <p>\n      <b>\n        2\n      </b>\n      3\n    </p>\n  </body>\n";
        assert!(
            dump.contains(expected),
            "adoption agency tree mismatch.\nExpected body fragment:\n{expected}\nActual dump:\n{dump}"
        );
    }

    #[test]
    fn implied_li_and_p_end_tags() {
        let doc = parse_html("<ul><li>a<li>b</ul><p>one<p>two");
        let ul = element_by_tag(&doc, "ul").expect("ul");
        let lis = children_of_kind(&doc, ul);
        assert_eq!(lis.len(), 2, "li must be implied-closed into siblings");
        assert_eq!(text_of(&doc, lis[0]), "a");
        assert_eq!(text_of(&doc, lis[1]), "b");
        let body = body_of(&doc);
        let ps: Vec<_> = children_of_kind(&doc, body)
            .into_iter()
            .filter(|c| matches!(doc.nodes.get(*c), Some(Node::Element(d)) if &*d.tag_name == "p"))
            .collect();
        assert_eq!(ps.len(), 2, "p must be implied-closed into siblings");
    }

    #[test]
    fn script_and_style_are_raw_text() {
        let doc = parse_html(
            "<head><style>a > b { color: red }</style></head><body><script>var a = 1 < 2 && 3 > 2;</script><p>ok</p></body>",
        );
        let script = element_by_tag(&doc, "script").expect("script");
        assert_eq!(
            text_of(&doc, script),
            "var a = 1 < 2 && 3 > 2;",
            "script content is raw text, kept verbatim"
        );
        let stylesheet = &doc.stylesheet;
        assert!(
            stylesheet.by_tag.contains_key(&string_cache::DefaultAtom::from("b")),
            "style content must reach the stylesheet (selector a > b indexes under the last compound)"
        );
        let p = element_by_tag(&doc, "p").expect("p after script");
        assert_eq!(doc.parent_of(p), Some(body_of(&doc)));
    }

    #[test]
    fn noscript_content_is_raw_text_with_scripting_enabled() {
        let doc = parse_html("<body><noscript><p>js off</p></noscript><p>on</p></body>");
        let noscript = element_by_tag(&doc, "noscript").expect("noscript");
        let p_count = doc
            .nodes
            .iter()
            .filter(|(_, n)| matches!(n, Node::Element(d) if &*d.tag_name == "p"))
            .count();
        assert_eq!(p_count, 1, "noscript content must not create elements");
        assert_eq!(
            text_of(&doc, noscript),
            "<p>js off</p>",
            "noscript content is raw text under scripting"
        );
    }

    #[test]
    fn noscript_content_parses_as_elements_with_scripting_disabled() {
        // Plan task 1.9a: threading html5ever's TreeBuilderOpts
        // .scripting_enabled parses noscript children as real elements when
        // scripting is off (the --no-script fallback page), and the flag is
        // recorded on the Document.
        let doc = crate::html::parse_html_with_scripting(
            "<body><noscript><p>js off</p></noscript><p>on</p></body>",
            false,
        );
        assert!(!doc.scripting_enabled(), "the flag must reach the Document");
        let noscript = element_by_tag(&doc, "noscript").expect("noscript");
        let noscript_ps: Vec<_> = children_of_kind(&doc, noscript)
            .into_iter()
            .filter(|c| matches!(doc.nodes.get(*c), Some(Node::Element(d)) if &*d.tag_name == "p"))
            .collect();
        assert_eq!(
            noscript_ps.len(),
            1,
            "noscript content must parse as elements under scripting-off"
        );
        assert_eq!(text_of(&doc, noscript_ps[0]), "js off");
        // The scripting-on default keeps raw-text treatment (sibling test
        // above pins it; re-assert the pair stays consistent).
        assert!(parse_html("<body><noscript>x</noscript></body>").scripting_enabled());
    }

    #[test]
    fn text_nodes_are_concatenated() {
        let doc = parse_html("<p>foo &amp;&amp; bar</p>");
        let p = element_by_tag(&doc, "p").expect("p");
        let text_children = children_of_kind(&doc, p)
            .into_iter()
            .filter(|c| matches!(doc.nodes.get(*c), Some(Node::Text(_))))
            .count();
        assert_eq!(text_children, 1, "entity-split text must concatenate");
        assert_eq!(text_of(&doc, p), "foo && bar");
    }

    #[test]
    fn attribute_and_entity_edge_cases() {
        let doc = parse_html("<div id=\"a&amp;b\" data-x=\"5 &lt; 6\">5 &lt; 6</div>");
        let div = doc.first_child_of(body_of(&doc)).expect("div");
        match doc.nodes.get(div) {
            Some(Node::Element(d)) => {
                assert_eq!(
                    d.attributes.iter().find(|(k, _)| k == "id").map(|(_, v)| v.as_str()),
                    Some("a&b")
                );
                assert_eq!(
                    d.attributes.iter().find(|(k, _)| k == "data-x").map(|(_, v)| v.as_str()),
                    Some("5 < 6")
                );
            }
            _ => panic!("expected element"),
        }
        assert_eq!(text_of(&doc, div), "5 < 6");
        assert_eq!(doc.id_map.get("a&b"), Some(&div), "decoded id must index");
    }

    #[test]
    fn duplicate_attributes_keep_first() {
        let doc = parse_html("<div id=\"one\" id=\"two\">x</div>");
        let div = doc.first_child_of(body_of(&doc)).expect("div");
        match doc.nodes.get(div) {
            Some(Node::Element(d)) => {
                let ids: Vec<&str> = d
                    .attributes
                    .iter()
                    .filter(|(k, _)| k == "id")
                    .map(|(_, v)| v.as_str())
                    .collect();
                assert_eq!(ids, vec!["one"], "first duplicate attribute wins");
            }
            _ => panic!("expected element"),
        }
        assert_eq!(doc.id_map.get("one"), Some(&div));
        assert_eq!(doc.id_map.get("two"), None);
    }

    #[test]
    fn dump_dom_shows_comment_and_doctype() {
        let doc = parse_html("<!DOCTYPE html><!-- hi --><p>x</p>");
        let dump = dump_dom(&doc);
        assert!(dump.contains("<!DOCTYPE html>"), "{dump}");
        assert!(dump.contains("<!-- hi -->"), "{dump}");
        // Doctype is a child of the root, before html.
        let first = doc.first_child_of(doc.root_id).expect("doctype child");
        assert!(
            matches!(doc.nodes.get(first), Some(Node::Doctype(d)) if d.name.as_deref() == Some("html")),
            "doctype must be the first root child"
        );
    }

    #[test]
    fn bogus_doctype_and_comment_pi_forms() {
        let doc = parse_html("<!DOCTYPE><p>x</p>");
        let dump = dump_dom(&doc);
        assert!(dump.contains("<!DOCTYPE"), "{dump}");
        let doc2 = parse_html("<!--x--y-->z");
        assert!(dump_dom(&doc2).contains("<!--x--y-->"), "comment data verbatim");
    }

    #[test]
    fn template_contents_are_inert_but_dumped() {
        let mut doc = parse_html("<body><template><p>inert</p></template><p>live</p></body>");
        let stylesheet = css::StyleSheet::default();
        css::compute_styles(&mut doc, &stylesheet);
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        crate::layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);

        let dump = dump_dom(&doc);
        assert!(dump.contains("<template>"), "{dump}");
        assert!(dump.contains("inert"), "dump still shows template contents");

        let template = element_by_tag(&doc, "template").expect("template");
        match doc.nodes.get(template) {
            Some(Node::Element(d)) => {
                assert!(d.taffy_node.is_none(), "template must get no layout box");
            }
            _ => panic!("expected element"),
        }
        let inert_p = element_by_tag(&doc, "p").expect("p inside template");
        match doc.nodes.get(inert_p) {
            Some(Node::Element(d)) => {
                assert!(d.taffy_node.is_none(), "template contents get no box");
            }
            _ => panic!("expected element"),
        }
        // The live paragraph outside the template must still be laid out.
        let body = body_of(&doc);
        let live_ps: Vec<_> = children_of_kind(&doc, body)
            .into_iter()
            .filter(|c| matches!(doc.nodes.get(*c), Some(Node::Element(d)) if &*d.tag_name == "p"))
            .collect();
        assert_eq!(live_ps.len(), 1, "only one body-level p");
        match doc.nodes.get(live_ps[0]) {
            Some(Node::Element(d)) => assert!(d.taffy_node.is_some(), "live p must be laid out"),
            _ => panic!("expected element"),
        }
    }

    #[test]
    fn raw_text_elements_are_inert_but_dumped() {
        // Regression guard for the html5ever swap: script/style/noscript raw
        // text is stored per spec but must never be laid out or rendered as
        // page text (it leaked as visible codelines before the guard).
        let mut doc = parse_html(
            "<head><title>T</title><style>p{color:red}</style><script>var a=1;</script></head><body><noscript>no js</noscript><p>live</p></body>",
        );
        let stylesheet = &doc.stylesheet;
        assert!(
            stylesheet.by_tag.contains_key(&string_cache::DefaultAtom::from("p")),
            "style text still feeds the stylesheet"
        );

        // DOM keeps the raw text faithfully; dumps show it.
        let dump = dump_dom(&doc);
        assert!(dump.contains("var a=1;"), "{dump}");
        assert!(dump.contains("p{color:red}"), "{dump}");
        assert!(dump.contains("no js"), "{dump}");

        let stylesheet2 = css::StyleSheet::default();
        css::compute_styles(&mut doc, &stylesheet2);
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        crate::layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);

        for tag in ["script", "style", "noscript"] {
            let el = element_by_tag(&doc, tag).expect(tag);
            match doc.nodes.get(el) {
                Some(Node::Element(d)) => {
                    assert!(
                        d.taffy_node.is_none(),
                        "{tag} must get no layout box"
                    );
                }
                _ => panic!("expected element"),
            }
            let mut child = doc.first_child_of(el);
            while let Some(c) = child {
                match doc.nodes.get(c) {
                    Some(Node::Text(t)) => {
                        assert!(t.taffy_node.is_none(), "{tag} text must get no box");
                    }
                    _ => panic!("expected text child of {tag}"),
                }
                child = doc.next_sibling_of(c);
            }
        }
        // The live paragraph and (pre-existing behavior, task 2.18 scope) the
        // title text still lay out.
        let live = element_by_tag(&doc, "p").expect("p");
        match doc.nodes.get(live) {
            Some(Node::Element(d)) => assert!(d.taffy_node.is_some(), "live p must be laid out"),
            _ => panic!("expected element"),
        }
    }
}

/// Task-1.3 malformed-HTML corpus: each fixture in fixtures/malformed/ gets a
/// unit test asserting its spec-plausible tree outcome, and the whole corpus
/// must dump panic-free. The same files seed the fuzz_parse_html corpus.
#[cfg(test)]
mod malformed_corpus {
    use crate::dom::{dump_dom, Node};
    use crate::html::parse_html;
    use std::path::Path;

    fn fixture_source(slug: &str) -> String {
        let path = Path::new("../fixtures/malformed")
            .join(slug)
            .join("index.html");
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("fixture {slug}: {e}"))
    }

    fn children_of_kind(
        doc: &crate::dom::Document,
        id: crate::dom::NodeId,
    ) -> Vec<crate::dom::NodeId> {
        let mut out = Vec::new();
        let mut child = doc.first_child_of(id);
        while let Some(c) = child {
            out.push(c);
            child = doc.next_sibling_of(c);
        }
        out
    }

    fn element_by_tag(doc: &crate::dom::Document, tag: &str) -> Option<crate::dom::NodeId> {
        doc.nodes.iter().find_map(|(id, node)| {
            if let Node::Element(data) = node {
                if &*data.tag_name == tag {
                    return Some(id);
                }
            }
            None
        })
    }

    fn text_of(doc: &crate::dom::Document, id: crate::dom::NodeId) -> String {
        let mut out = String::new();
        let mut child = doc.first_child_of(id);
        while let Some(c) = child {
            if let Some(Node::Text(t)) = doc.nodes.get(c) {
                out.push_str(&t.text);
            }
            child = doc.next_sibling_of(c);
        }
        out
    }

    fn body_of(doc: &crate::dom::Document) -> crate::dom::NodeId {
        element_by_tag(doc, "body").expect("implied body")
    }

    fn children_with_tag<'a>(
        doc: &'a crate::dom::Document,
        id: crate::dom::NodeId,
        tag: &str,
    ) -> Vec<crate::dom::NodeId> {
        children_of_kind(doc, id)
            .into_iter()
            .filter(|c| matches!(doc.nodes.get(*c), Some(Node::Element(d)) if &*d.tag_name == tag))
            .collect()
    }

    #[test]
    fn m01_implied_p_li() {
        let doc = parse_html(&fixture_source("M-01-implied-p-li"));
        let ul = element_by_tag(&doc, "ul").expect("ul");
        let lis = children_with_tag(&doc, ul, "li");
        assert_eq!(lis.len(), 2, "implied </li> closes the previous li");
        assert_eq!(text_of(&doc, lis[0]), "a");
        assert_eq!(text_of(&doc, lis[1]), "b");
        let ps = children_with_tag(&doc, body_of(&doc), "p");
        assert_eq!(ps.len(), 2, "implied </p> closes the previous p");
        // The fixture file's trailing newline becomes the last text run.
        assert_eq!(text_of(&doc, ps[0]), "one");
        assert_eq!(text_of(&doc, ps[1]).trim_end(), "two");
    }

    #[test]
    fn m02_foster_parenting() {
        let doc = parse_html(&fixture_source("M-02-foster-parenting"));
        let dump = dump_dom(&doc);
        let b_pos = dump.find("<b>").expect("foster-parented b");
        let table_pos = dump.find("<table>").expect("table");
        assert!(b_pos < table_pos, "foster-parented content must precede the table:\n{dump}");
        let div = element_by_tag(&doc, "div").expect("div");
        let direct: Vec<String> = children_of_kind(&doc, div)
            .into_iter()
            .map(|c| match doc.nodes.get(c) {
                Some(Node::Element(d)) => d.tag_name.to_string(),
                Some(Node::Text(t)) => format!("#text({})", t.text),
                _ => panic!("unexpected node"),
            })
            .collect();
        assert!(
            direct.iter().any(|t| t == "b"),
            "b must be a direct child of div (before table): {direct:?}"
        );
        let td = element_by_tag(&doc, "td").expect("td");
        assert_eq!(text_of(&doc, td), "cell");
    }

    #[test]
    fn m03_adoption_agency() {
        let doc = parse_html(&fixture_source("M-03-adoption-agency"));
        let dump = dump_dom(&doc);
        let expected = "    <b>\n      1\n    </b>\n    <p>\n      <b>\n        2\n      </b>\n      3\n    </p>";
        assert!(
            dump.contains(expected),
            "adoption agency must reparent misnested formatting.\nExpected:\n{expected}\nActual:\n{dump}"
        );
    }

    #[test]
    fn m04_stray_table_ends() {
        let doc = parse_html(&fixture_source("M-04-stray-table-ends"));
        let tds = doc
            .nodes
            .iter()
            .filter(|(_, n)| matches!(n, Node::Element(d) if &*d.tag_name == "td"))
            .count();
        assert_eq!(tds, 1, "stray </td></tr> must not create cells");
        let body = body_of(&doc);
        let tags: Vec<String> = children_of_kind(&doc, body)
            .into_iter()
            .map(|c| match doc.nodes.get(c) {
                Some(Node::Element(d)) => d.tag_name.to_string(),
                Some(Node::Text(t)) => format!("#text({})", t.text),
                _ => panic!("unexpected node"),
            })
            .collect();
        assert_eq!(
            tags,
            vec!["table".to_string(), "p".to_string()],
            "stray end tags are ignored; p stays a body sibling: {tags:?}"
        );
        let p = children_with_tag(&doc, body, "p")[0];
        assert_eq!(text_of(&doc, p).trim_end(), "after");
    }

    #[test]
    fn m05_nested_forms() {
        let doc = parse_html(&fixture_source("M-05-nested-forms"));
        let forms = doc
            .nodes
            .iter()
            .filter(|(_, n)| matches!(n, Node::Element(d) if &*d.tag_name == "form"))
            .count();
        assert_eq!(forms, 1, "a nested <form> start tag is ignored");
        assert!(
            doc.id_map.contains_key("outer"),
            "outer form exists"
        );
        assert!(
            !doc.id_map.contains_key("inner"),
            "ignored nested form must not enter the id map"
        );
        let inputs = doc
            .nodes
            .iter()
            .filter(|(_, n)| matches!(n, Node::Element(d) if &*d.tag_name == "input"))
            .count();
        assert_eq!(inputs, 2, "both inputs parse inside the outer form");
    }

    #[test]
    fn m06_script_rawtext_trap() {
        let doc = parse_html(&fixture_source("M-06-script-rawtext-trap"));
        let script = element_by_tag(&doc, "script").expect("script");
        let expected = "var s = \"</scripty>\"; var t = 1 < 2;";
        assert_eq!(
            text_of(&doc, script),
            expected,
            "</scripty> must not end the script data state"
        );
        let body = body_of(&doc);
        let ps = children_with_tag(&doc, body, "p");
        assert_eq!(ps.len(), 1, "p after </script> is a body sibling");
        assert_eq!(text_of(&doc, ps[0]), "ok");
    }

    #[test]
    fn m07_comment_end_bang() {
        let doc = parse_html(&fixture_source("M-07-comment-end-bang"));
        let dump = dump_dom(&doc);
        assert!(dump.contains("<!--a -- b-->"), "--!> ends the comment:\n{dump}");
        assert!(
            dump.contains("<!--unterminated\n-->"),
            "EOF in comment emits the comment data:\n{dump}"
        );
        let body = body_of(&doc);
        let ps = children_with_tag(&doc, body, "p");
        assert_eq!(ps.len(), 1);
        assert_eq!(text_of(&doc, ps[0]), "c");
    }

    #[test]
    fn m08_legacy_bogus_doctypes() {
        let doc = parse_html(&fixture_source("M-08-legacy-bogus-doctypes"));
        let doctypes: Vec<&crate::dom::DoctypeData> = doc
            .nodes
            .iter()
            .filter_map(|(_, n)| match n {
                Node::Doctype(d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(doctypes.len(), 1, "only the initial-mode DOCTYPE is stored");
        assert_eq!(doctypes[0].name.as_deref(), Some("html"));
        assert_eq!(doctypes[0].public_id.as_deref(), Some("-//W3C//DTD HTML 4.01//EN"));
        assert_eq!(
            doctypes[0].system_id.as_deref(),
            Some("http://www.w3.org/TR/html4/strict.dtd")
        );
        let p = element_by_tag(&doc, "p").expect("p");
        assert_eq!(text_of(&doc, p), "x");
    }

    #[test]
    fn m09_attribute_forms() {
        let doc = parse_html(&fixture_source("M-09-attribute-forms"));
        let div = doc.first_child_of(body_of(&doc)).expect("div");
        let attrs = match doc.nodes.get(div) {
            Some(Node::Element(d)) => d.attributes.clone(),
            _ => panic!("expected element"),
        };
        let get = |k: &str| {
            attrs
                .iter()
                .find(|(name, _)| name == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("id"), Some("One"), "attribute names lowercase; first duplicate wins");
        assert_eq!(get("dup1"), None, "duplicate id attribute ignored");
        assert_eq!(get("dup2"), None, "duplicate id attribute ignored");
        assert_eq!(get("data-n"), Some("5"), "unquoted value parses");
        assert_eq!(get("data-x"), Some("unq"), "unquoted value parses");
        assert_eq!(get("hidden"), Some(""), "boolean attribute has empty value");
        assert_eq!(
            doc.id_map.get("One"),
            Some(&div),
            "decoded first id indexes the element"
        );
        match doc.nodes.get(div) {
            Some(Node::Element(d)) => assert_eq!(d.classes, "a b", "CLASS maps to the class field"),
            _ => unreachable!(),
        }
        let a = element_by_tag(&doc, "a").expect("a");
        match doc.nodes.get(a) {
            Some(Node::Element(d)) => assert_eq!(
                d.attributes.iter().find(|(k, _)| k == "href").map(|(_, v)| v.as_str()),
                Some("?a=1&b=2"),
                "named entity decodes in attribute values"
            ),
            _ => panic!("expected element"),
        }
    }

    #[test]
    fn m10_nul_controls() {
        let doc = parse_html(&fixture_source("M-10-nul-controls"));
        let ps = children_with_tag(&doc, body_of(&doc), "p");
        assert_eq!(ps.len(), 3);
        assert_eq!(
            text_of(&doc, ps[0]),
            "a\u{FFFD}b",
            "NUL character reference becomes U+FFFD in text"
        );
        match doc.nodes.get(ps[1]) {
            Some(Node::Element(d)) => assert_eq!(
                d.attributes.iter().find(|(k, _)| k == "title").map(|(_, v)| v.as_str()),
                Some("x\u{FFFD}y"),
                "NUL in attribute values becomes U+FFFD"
            ),
            _ => panic!("expected element"),
        }
        assert_eq!(
            text_of(&doc, ps[2]),
            "c\u{1}d",
            "C0 control reference emits the control character"
        );
    }

    #[test]
    fn malformed_corpus_dumps_panic_free() {
        for entry in std::fs::read_dir("../fixtures/malformed").expect("malformed dir") {
            let entry = entry.expect("dir entry");
            let index = entry.path().join("index.html");
            if !index.is_file() {
                continue;
            }
            let source = std::fs::read_to_string(&index).expect("read index.html");
            let doc = parse_html(&source);
            let dump = dump_dom(&doc);
            assert!(!dump.is_empty(), "{}: dump must not be empty", entry.file_name().to_string_lossy());
        }
    }
}
