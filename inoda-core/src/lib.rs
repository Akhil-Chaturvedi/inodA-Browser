//! inoda-core: a minimal browser engine library.
//!
//! Parses HTML into a generational arena DOM with intrusive linked-list
//! pointers for O(1) traversal. Applies CSS with specificity-based matching
//! and combinator support, computes Flexbox/Grid layout via Taffy, renders
//! through an abstract backend trait, and exposes a DOM API through an
//! embedded QuickJS runtime.
//!
//! Subresource loading is asynchronous and host-owned (implementation-plan
//! task 1.26): after parsing, the host calls [`dom::Document::discover_resources`]
//! with a [`ResourceLoader`]; the engine issues [`ResourceId`]s per discovered
//! element and the host completes each request through
//! [`dom::Document::resource_ready`] after discovery returns.
//!
//! Attribute keys and values are stored as `String` to ensure OOM safety and
//! deterministic memory reclamation. For security, a limit of 32 attributes
//! per element and 16 KB per attribute value is enforced. CSS property
//! resolution uses a fixed-size array mapping for O(1) performance, with
//! computed styles stored inline to prioritize L1 cache locality.
//!
//! This crate is a library. The host application must provide a window,
//! event loop, and graphics backend.
//!
//! QuickJS initialization is fallible: use [`js::JsEngine::try_new`] and handle [`JsEngineError`].

pub mod css;
pub mod dom;
pub mod events;
pub mod html;
pub mod hal;
pub mod js;

pub mod layout;
pub mod render;
pub mod session;


pub use js::JsEngineError;

/// Engine-issued identifier for one discovered subresource request.
///
/// The counter lives on `Document` and starts at 1; 0 is never issued.
/// The host echoes the id back through `Document::resource_ready`; ids the
/// engine never issued (or already completed) are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceId(u64);

impl ResourceId {
    pub(crate) fn new(raw: u64) -> Self {
        ResourceId(raw)
    }

    /// Raw counter value, mainly for diagnostics and test assertions.
    pub fn value(self) -> u64 {
        self.0
    }
}

/// What the engine intends to do with a discovered subresource.
///
/// Exactly these three kinds exist; there is deliberately no catch-all
/// variant. New kinds require a plan task that consumes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    /// `<link rel=stylesheet href>` — gates rendering until the set settles.
    Stylesheet,
    /// `<script src>` — fetched here; execution is plan task 1.9.
    Script,
    /// `<img src>` — fetched here; decoding is plan task 4.x.
    Image,
}

/// Why a host could not complete a resource request.
///
/// Minimal and message-carrying so hosts can surface a reason without the
/// engine parsing transport-specific errors. Extensible; new variants
/// require a plan task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceError {
    /// The host could not resolve or fetch the URL; carries a short reason.
    Failed(String),
}

impl ResourceError {
    /// The human-readable reason carried by any variant.
    pub fn message(&self) -> &str {
        match self {
            ResourceError::Failed(message) => message,
        }
    }
}

impl std::fmt::Display for ResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResourceError::Failed(message) => write!(f, "{message}"),
        }
    }
}

/// Host-owned, non-blocking resource transport (implementation-plan task 1.26).
///
/// The engine never performs I/O and knows nothing about any transport:
/// HTTP/TLS, file access, and caching belong to the host shell. The engine
/// drives this trait during a single discovery call
/// (`Document::discover_resources(&mut doc, loader)`), passing each
/// discovered subresource's URL, kind, and engine-issued [`ResourceId`].
///
/// **Contract:**
///
/// - `request` must not block and must not touch the `Document` it was
///   discovered from. In particular, completing a request re-entrantly from
///   inside `request` (e.g. `document.borrow_mut()` through the shell's
///   `Rc<RefCell<Document>>`) would double-borrow the document and panic;
///   hosts must queue the (id, url) pairs and deliver completions through
///   `Document::resource_ready` only after discovery has returned.
/// - Exactly one completion per request, success or failure, delivered
///   through `Document::resource_ready`. The engine guarantees that once the
///   stylesheet set has settled (all discovered stylesheets completed), no
///   further stylesheet completion can arrive.
/// - One request per discovered element; there is no URL deduplication or
///   client cache at the engine level (the OS shell cache is plan task 6.3).
pub trait ResourceLoader {
    /// Queue one discovered subresource. See the trait-level contract.
    fn request(&self, url: &str, kind: ResourceKind, id: ResourceId);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_html() {
        let text = "<html><head><style>.container { display: flex; flex-direction: row; width: 100px; height: 50px; } .box { width: 50%; height: 100%; }</style></head><body><p class=\"container\"><span class=\"box\"></span><span class=\"box\"></span></p></body></html>";
        let mut doc = html::parse_html(text);

        let stylesheet = css::parse_stylesheet(
            ".container { display: flex; flex-direction: row; width: 100px; height: 50px; background-color: #222222; } .box { width: 50%; height: 100%; border-color: red; }",
        );
        css::compute_styles(&mut doc, &stylesheet);

        let mut font_system = cosmic_text::FontSystem::new();
        let mut buffer_cache = std::collections::HashMap::new();
        let root_node =
            layout::compute_layout(&mut doc, 320.0, 240.0, &mut font_system, &mut buffer_cache);
        taffy::print_tree(&doc.taffy_tree, root_node);

        // Test Renderer Bridge Compile
        // For testing the bridge algorithm itself without a concrete backend, we just verify
        // that the layout computation succeeded. Actual pixel rendering will be
        // done in the application binary holding the Window.

        println!("Render tree layout computation completed successfully.");
    }

    #[test]
    fn test_javascript_bridge() {
        let text = "<html><body><p id=\"test-id\">Hello inodA</p></body></html>";
        let doc = html::parse_html(text);

        // Initialize engine and transfer document ownership
        let engine = js::JsEngine::try_new(doc).expect("JsEngine::try_new");

        // Test standard JS
        let result = engine.execute_script("1 + 1").unwrap();
        assert_eq!(result, "2");

        // Test exposed Rust DOM API -- getElementById returns a NodeHandle with tagName
        let result2 = engine
            .execute_script("document.getElementById('test-id').tagName")
            .unwrap();
        assert_eq!(result2, "p");

        // Test querySelector -- also returns a NodeHandle with tagName
        let result3 = engine
            .execute_script("document.querySelector('#test-id').tagName")
            .unwrap();
        assert_eq!(result3, "p");

        // Test NodeHandle getAttribute / setAttribute
        let _ = engine
            .execute_script(
                "var p = document.getElementById('test-id'); p.setAttribute('class', 'greeting');",
            )
            .unwrap();
        let result4 = engine
            .execute_script("document.getElementById('test-id').getAttribute('class')")
            .unwrap();
        assert_eq!(result4, "greeting");

        // Test NodeHandle removeChild -- verify detachment from parent
        {
            let doc = engine.document.borrow();
            let body_children_before = doc
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    if let crate::dom::Node::Element(d) = n {
                        Some(d)
                    } else {
                        None
                    }
                })
                .find(|d| &*d.tag_name == "body")
                .map(|d| {
                    let mut count = 0;
                    let mut child = d.first_child;
                    while let Some(c) = child {
                        count += 1;
                        child = doc.next_sibling_of(c);
                    }
                    count
                })
                .unwrap_or(0);
            drop(doc);

            let _ = engine
                .execute_script("var body2 = document.querySelector('body'); var p2 = document.getElementById('test-id'); body2.removeChild(p2);")
                .unwrap();

            let doc = engine.document.borrow();
            let body_children_after = doc
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    if let crate::dom::Node::Element(d) = n {
                        Some(d)
                    } else {
                        None
                    }
                })
                .find(|d| &*d.tag_name == "body")
                .map(|d| {
                    let mut count = 0;
                    let mut child = d.first_child;
                    while let Some(c) = child {
                        count += 1;
                        child = doc.next_sibling_of(c);
                    }
                    count
                })
                .unwrap_or(0);
            assert_eq!(
                body_children_before - 1,
                body_children_after,
                "removeChild should detach child from parent"
            );
        }

        let result6 = engine
            .execute_script("console.log('Logging works!')")
            .unwrap();
        assert_eq!(result6, "undefined"); // console.log returns undefined

        println!("Javascript execution completed successfully.");
    }

    #[test]
    fn test_wrap_node_identity_and_js_handles_after_gc() {
        let doc = html::parse_html("<html><body><p id=\"t\">x</p></body></html>");
        let nid = *doc.id_map.get("t").expect("id t");
        let engine = js::JsEngine::try_new(doc).expect("try_new");
        let same = engine
            .execute_script("document.getElementById('t') === document.getElementById('t')")
            .unwrap();
        assert_eq!(same, "true");
        // Hold one canonical wrapper; extra raw-get hits use __ephemeralRegistry (not manual GC).
        let _ = engine
            .execute_script(
                "var __inoda_hold = document.getElementById('t'); document.getElementById('t'); document.getElementById('t');",
            )
            .unwrap();
        for _ in 0..120 {
            let _ = engine.pump();
        }
        let handles = match engine.document.borrow().nodes.get(nid).unwrap() {
            dom::Node::Element(e) => e.js_handles,
            _ => panic!("expected element"),
        };
        assert_eq!(
            handles, 1,
            "one live JS reference (__inoda_hold); ephemeral raw-get bumps must be paired via FinalizationRegistry"
        );
    }

    #[test]
    fn test_local_name_phf_tags() {
        assert!(matches!(
            dom::LocalName::new("div"),
            dom::LocalName::Standard(_)
        ));
        assert!(matches!(
            dom::LocalName::new("my-widget"),
            dom::LocalName::Custom(_)
        ));
    }

    fn find_node(doc: &crate::dom::Document, name: &str) -> Option<crate::dom::NodeId> {
        doc.nodes.iter().find_map(|(id, node)| {
            if let crate::dom::Node::Element(data) = node {
                if &*data.tag_name == name {
                    return Some(id);
                }
            }
            None
        })
    }

    #[test]
    fn test_remove_node_removes_descendants() {
        let mut doc = dom::Document::new();

        let parent = doc.add_node(dom::Node::Element(dom::ElementData::new(
            dom::LocalName::Standard(string_cache::DefaultAtom::from("div")),
        )));

        let child = doc.add_node(dom::Node::Element(dom::ElementData::new(
            dom::LocalName::Standard(string_cache::DefaultAtom::from("span")),
        )));

        let grandchild = doc.add_node(dom::Node::Text(dom::TextData::new("hello".to_string())));

        doc.append_child(doc.root_id, parent);
        doc.append_child(parent, child);
        doc.append_child(child, grandchild);

        doc.remove_node(parent);

        assert!(doc.nodes.get(parent).is_none());
        assert!(doc.nodes.get(child).is_none());
        assert!(doc.nodes.get(grandchild).is_none());
    }

    #[test]
    fn test_html_keeps_inline_whitespace_text_nodes() {
        let doc = html::parse_html("<div><span>A</span> <span>B</span></div>");

        let div_id = doc
            .nodes
            .iter()
            .find_map(|(id, n)| {
                if let dom::Node::Element(d) = n {
                    if &*d.tag_name == "div" {
                        return Some(id);
                    }
                }
                None
            })
            .expect("div should exist");

        let mut has_whitespace_text = false;
        let mut child = doc.first_child_of(div_id);
        while let Some(c) = child {
            if matches!(doc.nodes.get(c), Some(dom::Node::Text(t)) if t.text.trim().is_empty()) {
                has_whitespace_text = true;
                break;
            }
            child = doc.next_sibling_of(c);
        }

        assert!(
            has_whitespace_text,
            "Whitespace text node between inline elements should be preserved"
        );
    }

    #[test]
    fn test_css_combinators() {
        let text = "<html><body><div class=\"parent\"><p><span>Text</span></p></div></body></html>";
        let mut doc = html::parse_html(text);

        let stylesheet = css::parse_stylesheet(
            ".parent span { color: red; } .parent > span { color: blue; } p > span { font-weight: bold; }",
        );
        css::compute_styles(&mut doc, &stylesheet);

        let span_id = find_node(&doc, "span").expect("Span node should exist");
        let span_computed = match doc.nodes.get(span_id).unwrap() {
            crate::dom::Node::Element(d) => &d.computed,
            crate::dom::Node::Text(_) | crate::dom::Node::Comment(_)
            | crate::dom::Node::Doctype(_) => panic!("Expected element"),
            crate::dom::Node::Root(_) => panic!("Expected element"),
        };

        // .parent span matches (Descendant) => color: red
        // .parent > span does NOT match (Child) => hasn't overwritten red with blue
        // p > span matches (Child) => font-weight: bold

        assert_eq!(
            span_computed.color,
            (255, 0, 0, 255),
            "Descendant combinator failed"
        );

        // Since ComputedStyle currently tracks color manually, let's just make sure
        // the color from the child combinator didn't cascade since it shouldn't match.
        assert_ne!(
            span_computed.color,
            (0, 0, 255, 255),
            "Child combinator incorrectly matched descendant"
        );
    }

    #[test]
    fn test_attribute_value_length_cap() {
        use crate::dom::MAX_ATTRIBUTE_VALUE_LEN;
        
        // 1. Test HTML parser truncation
        let mut large_val = String::with_capacity(MAX_ATTRIBUTE_VALUE_LEN + 100);
        for _ in 0..(MAX_ATTRIBUTE_VALUE_LEN + 100) { large_val.push('a'); }
        
        let html = format!("<div class='{}'></div>", large_val);
        let doc = html::parse_html(&html);
        let div_id = find_node(&doc, "div").unwrap();
        if let Some(crate::dom::Node::Element(data)) = doc.nodes.get(div_id) {
            assert_eq!(data.classes.len(), MAX_ATTRIBUTE_VALUE_LEN);
            assert!(data.classes.chars().all(|c| c == 'a'));
        }

        // 2. Test JS bridge truncation
        let engine = js::JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(&format!(
                "
            let div = document.querySelector('div');
            let large = 'b'.repeat({}); 
            div.setAttribute('data-test', large);
        ",
                20000
            ))
            .unwrap();

        let doc_final = engine.document.borrow();
        if let Some(crate::dom::Node::Element(data)) = doc_final.nodes.get(div_id) {
            for (k, v) in &data.attributes {
                if k == "data-test" {
                    assert_eq!(v.len(), MAX_ATTRIBUTE_VALUE_LEN);
                    assert!(v.chars().all(|c| c == 'b'));
                }
            }
        }
    }

    #[test]
    fn test_js_infinite_loop_interruption() {
        let doc = html::parse_html("<div></div>");
        let engine = js::JsEngine::try_new(doc).expect("try_new");

        // Interrupt path surfaces as script evaluation failure (QuickJS exception).
        let res = engine.execute_script("while(true) {}");
        assert!(
            res.is_err(),
            "Infinite loop should fail script eval, got: {:?}",
            res
        );
    }

    #[test]
    fn test_unrecognized_property_discard() {
        let mut doc = html::parse_html("<div style='width: 100px; position: absolute; margin: 10px;'></div>");
        // Apply styles (including inline)
        let stylesheet = css::StyleSheet::default();
        css::compute_styles(&mut doc, &stylesheet);

        let node_id = find_node(&doc, "div").unwrap();
        
        if let Some(crate::dom::Node::Element(data)) = doc.nodes.get(node_id) {
            // width should be 100px
            assert_eq!(data.computed.width, crate::dom::StyleValue::LengthPx(100.0));
            // margin should be 10px
            assert_eq!(data.computed.margin[0], crate::dom::StyleValue::LengthPx(10.0));
            
            // Unrecognized 'position' should not be in cached_inline_styles
            if let Some(inline) = &data.cached_inline_styles {
                for (name, _) in inline {
                    assert_ne!(format!("{:?}", name), "LineHeight", "Should not have collided with LineHeight fallback");
                }
            }
        } else {
            panic!("Node not found");
        }
    }

    #[test]
    fn test_inline_display_normalization() {
        let mut doc = html::parse_html("<span style='display: inline'></span>");
        let stylesheet = css::StyleSheet::default();
        css::compute_styles(&mut doc, &stylesheet);
        
        let mut font_system = cosmic_text::FontSystem::new();
        let mut buffer_cache = std::collections::HashMap::new();
        
        let root_taffy_node = layout::compute_layout(&mut doc, 800.0, 600.0, &mut font_system, &mut buffer_cache);
        
        println!("Taffy Tree for doc.root_id:");
        taffy::print_tree(&doc.taffy_tree, root_taffy_node);
        
        let span_taffy = match doc.nodes.get(find_node(&doc, "span").unwrap()) {
            Some(crate::dom::Node::Element(d)) => d.taffy_node.expect("span has no taffy node"),
            _ => panic!("span is not an element"),
        };
        let style = doc.taffy_tree.style(span_taffy).unwrap();
        
        // Should be normalized to Block
        assert_eq!(style.display, taffy::style::Display::Block);
    }

    #[test]
    fn test_class_cascade_hot_path() {
        let mut doc = html::parse_html("<div class='btn primary active'></div>");
        let mut stylesheet = css::StyleSheet::default();
        css::append_stylesheet("
            .btn { display: flex; flex-direction: column; }
            .primary { justify-content: center; }
            .active { align-items: flex-end; }
        ", &mut stylesheet);
        
        css::compute_styles(&mut doc, &stylesheet);
        
        let div_id = find_node(&doc, "div").unwrap();
        if let crate::dom::Node::Element(data) = doc.nodes.get(div_id).unwrap() {
            assert_eq!(data.classes.split_whitespace().count(), 3);
            assert_eq!(data.computed.display, crate::dom::DisplayKeyword::Flex);
            assert_eq!(data.computed.flex_direction, crate::dom::FlexDirectionKeyword::Column);
            assert_eq!(data.computed.justify_content, crate::dom::JustifyContentKeyword::Center);
            assert_eq!(data.computed.align_items, crate::dom::AlignItemsKeyword::FlexEnd);
        } else {
            panic!("Expected Element");
        }
    }
    
    #[test]
    fn test_rem_resolution() {
        // Verify rem resolves against root_font_size (not parent font_size)
        let mut doc = html::parse_html("<div style='font-size: 2rem;'></div>");
        doc.root_font_size = 20.0; // Set root font size to 20px
        let stylesheet = css::StyleSheet::default();
        css::compute_styles(&mut doc, &stylesheet);
        let div_id = find_node(&doc, "div").unwrap();
        if let crate::dom::Node::Element(data) = doc.nodes.get(div_id).unwrap() {
            // 2rem = 2 * 20px = 40px
            assert_eq!(data.computed.font_size, 40.0, "rem should resolve against root_font_size");
        } else {
            panic!("Expected Element");
        }
    }

    #[test]
    fn test_pseudo_class_fails_closed() {
        // A selector with an unsupported pseudo-class must not match: on a static
        // snapshot :hover/:focus/:checked are false, so `a:hover` must not paint
        // every link red.
        let mut doc = html::parse_html("<a href='#'>x</a>");
        let mut stylesheet = css::StyleSheet::default();
        css::append_stylesheet("a:hover { color: red; }", &mut stylesheet);
        css::compute_styles(&mut doc, &stylesheet);
        let a_id = find_node(&doc, "a").unwrap();
        if let crate::dom::Node::Element(data) = doc.nodes.get(a_id).unwrap() {
            assert_ne!(
                data.computed.color,
                (255, 0, 0, 255),
                "a:hover must not match statically"
            );
        } else {
            panic!("Expected Element");
        }
    }

    #[test]
    fn test_stylesheet_percentage_token() {
        // Stylesheet rule values must accept percentage tokens; previously the rule
        // path dropped Token::Percentage while the inline path handled it, so
        // `width: 50%` in a stylesheet was silently discarded.
        let mut doc = html::parse_html("<div></div>");
        let mut stylesheet = css::StyleSheet::default();
        css::append_stylesheet("div { width: 50%; }", &mut stylesheet);
        css::compute_styles(&mut doc, &stylesheet);
        let div_id = find_node(&doc, "div").unwrap();
        if let crate::dom::Node::Element(data) = doc.nodes.get(div_id).unwrap() {
            assert_eq!(data.computed.width, crate::dom::StyleValue::Percent(50.0));
        } else {
            panic!("Expected Element");
        }
    }

    #[test]
    fn test_raw_close_restores_parent_head_style_link() {
        // </style> must restore the insertion point: <link> after <style> in <head>
        // is a sibling of the style element, not its child, and <body> follows <head>.
        let doc = html::parse_html(
            "<html><head><style>a{}</style><link rel=x></head><body><p>t</p></body></html>",
        );
        let html_id = doc.first_child_of(doc.root_id).unwrap();
        let head_id = doc.first_child_of(html_id).unwrap();
        let style_id = doc.first_child_of(head_id).unwrap();
        let link_id = doc.next_sibling_of(style_id).unwrap();
        assert_eq!(
            doc.parent_of(link_id),
            Some(head_id),
            "link must be a sibling of style, not its child"
        );
        let body_id = doc.next_sibling_of(head_id).unwrap();
        let p_id = doc.first_child_of(body_id).unwrap();
        assert_eq!(
            doc.parent_of(p_id),
            Some(body_id),
            "p must be inside body, not nested under style"
        );
    }

    #[test]
    fn test_raw_close_restores_parent_style_in_body() {
        // A <style> inside <body> must not swallow the rest of the body: previously
        // every element after it nested inside the style element until an unrelated
        // end tag walked back up.
        let doc = html::parse_html("<body><style>x{}</style><p>hi</p><div>d</div></body>");
        let body_id = find_node(&doc, "body").unwrap();
        let style_id = doc.first_child_of(body_id).unwrap();
        let p_id = doc.next_sibling_of(style_id).unwrap();
        assert_eq!(
            doc.parent_of(p_id),
            Some(body_id),
            "p must be a sibling of style in body"
        );
        let div_id = doc.next_sibling_of(p_id).unwrap();
        assert_eq!(
            doc.parent_of(div_id),
            Some(body_id),
            "div must be a sibling of p in body"
        );
    }

    #[test]
    fn test_raw_close_restores_parent_script() {
        // Same insertion-point rule for <script>: content after </script> must not
        // nest inside the script element.
        let doc = html::parse_html("<body><script>var a=1;</script><p>y</p></body>");
        let body_id = doc.first_child_of(doc.root_id).unwrap();
        let script_id = doc.first_child_of(body_id).unwrap();
        let p_id = doc.next_sibling_of(script_id).unwrap();
        assert_eq!(
            doc.parent_of(p_id),
            Some(body_id),
            "p must be a sibling of script in body"
        );
    }
    
    #[test]
    fn test_get_attribute_class_style() {
        // Test getAttribute for "class" and "style" attributes
        let doc = html::parse_html("<div id='test' class='foo bar' style='color: red;'></div>");
        let engine = js::JsEngine::try_new(doc).expect("JsEngine::try_new");
    
        // getAttribute("class") should return data.classes
        let class_result = engine
            .execute_script("document.getElementById('test').getAttribute('class')")
            .unwrap();
        assert_eq!(class_result, "foo bar", "getAttribute('class') should return classes");
    
        // getAttribute("style") should return cached_inline_styles as CSS string
        let style_result = engine
            .execute_script("document.getElementById('test').getAttribute('style')")
            .unwrap();
        assert!(
            style_result.contains("color"),
            "getAttribute('style') should contain 'color', got: {}",
            style_result
        );
    }
    
    #[test]
    fn test_utf8_truncation_safety() {
        use crate::dom::MAX_ATTRIBUTE_VALUE_LEN;
        // Verify multi-byte UTF-8 characters don't cause panic during truncation
        // Chinese characters are 3 bytes each in UTF-8
        let chinese = "中文测试文本"; // 6 characters, 18 bytes
        let mut large_val = String::new();
        // Repeat to exceed MAX_ATTRIBUTE_VALUE_LEN
        while large_val.len() < MAX_ATTRIBUTE_VALUE_LEN + 100 {
            large_val.push_str(chinese);
        }
    
        let html = format!("<div class='{}'></div>", large_val);
        // This should not panic even though we're truncating mid-character
        let doc = html::parse_html(&html);
        let div_id = find_node(&doc, "div").unwrap();
        if let Some(crate::dom::Node::Element(data)) = doc.nodes.get(div_id) {
            // Should be truncated to at most MAX_ATTRIBUTE_VALUE_LEN
            assert!(data.classes.len() <= MAX_ATTRIBUTE_VALUE_LEN,
                "Truncated length {} should be <= MAX {}", data.classes.len(), MAX_ATTRIBUTE_VALUE_LEN);
            // Should be within 1 byte of limit (truncation finds valid char boundary)
            assert!(data.classes.len() >= MAX_ATTRIBUTE_VALUE_LEN - 1,
                "Truncated length {} should be >= MAX - 1", data.classes.len());
            // Verify it's valid UTF-8 (no partial characters)
            assert!(std::str::from_utf8(data.classes.as_bytes()).is_ok(),
                "Truncated string should be valid UTF-8, got bytes: {:?}", &data.classes.as_bytes()[data.classes.len().saturating_sub(10)..]);
        }
    }

    #[test]
    fn test_js_pump_job_limit() {
        // Without MAX_JOBS_PER_PUMP, this infinite Promise loop would hang the test runner.
        let doc = html::parse_html("<html><body></body></html>");
        let engine = js::JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script("function loop() { Promise.resolve().then(loop); } loop();")
            .unwrap();
        let (_fired, has_more) = engine.pump();
        assert!(has_more, "pump() should report pending jobs after hitting MAX_JOBS_PER_PUMP");
        // Engine is dropped here, cleaning up the pending job queue.
    }

    #[test]
    fn test_absolute_positioning() {
        use cosmic_text::{Buffer, FontSystem};
        use std::collections::HashMap;

        let html = r#"<div style="position: relative; width: 100px; height: 100px;">
            <div id="child" style="position: absolute; top: 10px; left: 10px; width: 10px; height: 10px;"></div>
        </div>"#;
        let mut doc = crate::html::parse_html(html);
        let stylesheet = crate::css::StyleSheet::default();
        crate::css::compute_styles(&mut doc, &stylesheet);

        let mut font_system = FontSystem::new();
        let mut buffer_cache: HashMap<crate::dom::NodeId, Buffer> = HashMap::new();
        crate::layout::compute_layout(&mut doc, 800.0, 600.0, &mut font_system, &mut buffer_cache);

        // Resolve child: id_map -> DOM NodeId -> element.taffy_node -> Taffy NodeId
        let child_dom_id = *doc.id_map.get("child").expect("child not found");
        let child_taffy_id = match doc.nodes.get(child_dom_id) {
            Some(crate::dom::Node::Element(d)) => d.taffy_node.expect("child has no taffy node"),
            _ => panic!("child is not an element"),
        };
        let child_layout = doc.taffy_tree.layout(child_taffy_id).unwrap();
        assert!(
            (child_layout.location.x - 10.0).abs() < 0.01,
            "child x should be ~10.0, got {}",
            child_layout.location.x
        );
        assert!(
            (child_layout.location.y - 10.0).abs() < 0.01,
            "child y should be ~10.0, got {}",
            child_layout.location.y
        );
        assert!(
            (child_layout.size.width - 10.0).abs() < 0.01,
            "child width should be ~10.0, got {}",
            child_layout.size.width
        );
        assert!(
            (child_layout.size.height - 10.0).abs() < 0.01,
            "child height should be ~10.0, got {}",
            child_layout.size.height
        );

        // Absolute children must NOT affect parent sizing.
        // Resolve parent: the outer div (first div in the tree).
        let parent_dom_id = find_node(&doc, "div").expect("parent div");
        let parent_taffy_id = match doc.nodes.get(parent_dom_id) {
            Some(crate::dom::Node::Element(d)) => d.taffy_node.expect("parent has no taffy node"),
            _ => panic!("parent is not an element"),
        };
        let parent_layout = doc.taffy_tree.layout(parent_taffy_id).unwrap();
        assert!(
            (parent_layout.size.width - 100.0).abs() < 0.01,
            "parent width should be ~100.0 (absolute child does not affect parent sizing), got {}",
            parent_layout.size.width
        );
    }

    #[test]
    fn test_memory_estimates_track_owned_text_and_layout() {
        let small = html::parse_html("<p>x</p>");
        let large = html::parse_html(&format!("<p>{}</p>", "x".repeat(8_192)));
        assert!(large.estimate_memory_bytes() >= small.estimate_memory_bytes() + 4_096);

        let mut document = html::parse_html("<div><p>memory</p></div>");
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        layout::compute_layout(&mut document, 240.0, 320.0, &mut fonts, &mut buffers);
        assert!(
            layout::estimate_taffy_bytes(&document)
                > std::mem::size_of::<taffy::TaffyTree<dom::TextMeasureContext>>()
        );
    }

    #[test]
    fn test_taffy_capability_float_layout() {

        // Plan 3.5 integration point: Taffy 0.10+ implements float/clear inside its
        // block layout algorithm. The engine's CSS layer does not parse `float` yet;
        // this pins the solver capability that task will wire in.
        //
        // Semantics note for task 3.5: Taffy places an in-flow block sibling's border
        // box at x=0 even beside a left float — this matches CSS 2.1 §9.5, where only
        // the box's inline content (line boxes) must avoid the float. Avoidance of the
        // float by *inline* content is therefore the custom inline pass's job, while
        // `clear` clearance is handled by Taffy itself (asserted here).
        use taffy::prelude::*;
        use taffy::style::{Clear, Float};

        let mut tree: TaffyTree = TaffyTree::new();
        let float_box = tree
            .new_leaf(Style {
                display: Display::Block,
                float: Float::Left,
                size: Size { width: length(40.0), height: length(10.0) },
                ..Default::default()
            })
            .unwrap();
        let in_flow = tree
            .new_leaf(Style {
                display: Display::Block,
                size: Size { width: length(50.0), height: length(10.0) },
                ..Default::default()
            })
            .unwrap();
        let cleared = tree
            .new_leaf(Style {
                display: Display::Block,
                clear: Clear::Left,
                size: Size { width: length(50.0), height: length(10.0) },
                ..Default::default()
            })
            .unwrap();
        let container = tree
            .new_with_children(
                Style {
                    display: Display::Block,
                    size: Size { width: length(100.0), height: auto() },
                    ..Default::default()
                },
                &[float_box, in_flow, cleared],
            )
            .unwrap();

        tree.compute_layout(
            container,
            Size {
                width: AvailableSpace::Definite(100.0),
                height: AvailableSpace::Definite(100.0),
            },
        )
        .unwrap();

        let float_layout = tree.layout(float_box).unwrap();
        let in_flow_layout = tree.layout(in_flow).unwrap();
        let cleared_layout = tree.layout(cleared).unwrap();

        assert!(
            (float_layout.location.x - 0.0).abs() < 0.01 && (float_layout.location.y - 0.0).abs() < 0.01,
            "floated box must sit at the top-left of the container, got {:?}",
            float_layout.location
        );
        assert!(
            in_flow_layout.location.x < 0.01,
            "in-flow block border box overlaps the float per CSS 2.1 §9.5 (inline content avoids it, not the box), got x={}",
            in_flow_layout.location.x
        );
        assert!(
            cleared_layout.location.y >= 10.0 - 0.01,
            "cleared box must be pushed below the 10px-tall left float, got y={}",
            cleared_layout.location.y
        );
    }

    #[test]
    fn test_absolute_containing_block_is_nearest_positioned_ancestor() {
        // Taffy 0.15 resolves out-of-flow children against the nearest positioned
        // ancestor (candidates bubble up until `is_containing_block` claims them),
        // not the direct parent. The README previously documented direct-parent
        // resolution as a Taffy constraint; this test pins the corrected behavior
        // through the engine's own mapping.
        use cosmic_text::{Buffer, FontSystem};
        use std::collections::HashMap;

        // Grandparent (positioned, 200x200) > parent (unpositioned, offset 50,50) >
        // abs child (absolute, inset 10px). Resolving against the grandparent puts
        // the child at (10,10); resolving against the direct parent would put it at
        // (60,60).
        let html = r#"<div style="position: relative; width: 200px; height: 200px;">
            <div style="margin: 50px; width: 50px; height: 50px;">
                <div id="abs" style="position: absolute; top: 10px; left: 10px; width: 10px; height: 10px;"></div>
            </div>
        </div>"#;
        let mut doc = crate::html::parse_html(html);
        let stylesheet = crate::css::StyleSheet::default();
        crate::css::compute_styles(&mut doc, &stylesheet);

        let mut font_system = FontSystem::new();
        let mut buffer_cache: HashMap<crate::dom::NodeId, Buffer> = HashMap::new();
        crate::layout::compute_layout(&mut doc, 800.0, 600.0, &mut font_system, &mut buffer_cache);

        let abs_dom_id = *doc.id_map.get("abs").expect("abs child not found");
        let abs_taffy_id = match doc.nodes.get(abs_dom_id) {
            Some(crate::dom::Node::Element(d)) => d.taffy_node.expect("abs has no taffy node"),
            _ => panic!("abs is not an element"),
        };
        let layout = doc.taffy_tree.layout(abs_taffy_id).unwrap();
        assert!(
            (layout.location.x - 10.0).abs() < 0.01 && (layout.location.y - 10.0).abs() < 0.01,
            "absolute child must resolve against the nearest positioned ancestor (expected ~10,10), got {:?}",
            layout.location
        );
    }

    #[test]
    fn test_absolute_global_origin_ignores_unpositioned_intermediate() {
        // Taffy reports an absolute child's location relative to its containing
        // block. The renderer must then place it at that ancestor's global
        // origin, not at the origin of an unpositioned DOM parent in between.
        use crate::render::{Color, RendererBackend};
        use cosmic_text::FontSystem;
        use std::collections::HashMap;

        struct FillRecorder {
            fills: Vec<(f32, f32, f32, f32)>,
        }

        impl RendererBackend for FillRecorder {
            fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, _color: Color) {
                self.fills.push((x, y, w, h));
            }

            fn stroke_rect(&mut self, _x: f32, _y: f32, _w: f32, _h: f32, _line_width: f32, _color: Color) {}
            fn draw_glyphs(
                &mut self,
                _x: f32,
                _y: f32,
                _glyphs: &[cosmic_text::LayoutGlyph],
                _size: f32,
                _color: Color,
            ) {
            }
        }

        let html = r#"<div style="position: relative; margin-left: 20px; margin-top: 30px; width: 200px; height: 200px; background-color: #010203;">
            <div style="margin-left: 5px; margin-top: 7px; width: 50px; height: 50px;">
                <div id="abs" style="position: absolute; top: 10px; left: 10px; width: 10px; height: 10px; background-color: #040506;"></div>
            </div>
        </div>"#;
        let mut doc = crate::html::parse_html(html);
        let stylesheet = crate::css::StyleSheet::default();
        crate::css::compute_styles(&mut doc, &stylesheet);
        let mut fonts = FontSystem::new();
        let mut buffers = HashMap::new();
        let root = crate::layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);
        let mut recorder = FillRecorder { fills: Vec::new() };
        crate::render::draw_layout_tree(&mut recorder, &doc, &doc.taffy_tree, doc.root_id, root, 0.0, 0.0, &buffers);

        let absolute_fill = recorder
            .fills
            .iter()
            .find(|(_, _, w, h)| *w == 10.0 && *h == 10.0)
            .expect("absolute box fill");
        assert_eq!((absolute_fill.0, absolute_fill.1), (30.0, 40.0));
    }

    // ---- ResourceLoader v2 scheduler tests (implementation-plan task 1.26) ----

    use crate::dom::Document;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// Fake loader following the shell's queue-then-deliver shape: `request`
    /// only queues (id, url, kind); `deliver_all` completes every queued
    /// request through `Document::resource_ready` after discovery returns.
    struct QueueLoader {
        requests: RefCell<Vec<(String, ResourceKind, ResourceId)>>,
        outcomes: HashMap<String, Result<Vec<u8>, ResourceError>>,
    }

    impl QueueLoader {
        fn new() -> Self {
            QueueLoader {
                requests: RefCell::new(Vec::new()),
                outcomes: HashMap::new(),
            }
        }

        fn failing(url: &str, message: &str) -> Self {
            let mut loader = Self::new();
            loader
                .outcomes
                .insert(url.to_string(), Err(ResourceError::Failed(message.to_string())));
            loader
        }

        fn with_payload(url: &str, bytes: Vec<u8>) -> Self {
            let mut loader = Self::new();
            loader.outcomes.insert(url.to_string(), Ok(bytes));
            loader
        }

        /// Complete every queued request, honoring per-URL outcomes.
        fn deliver_all(&self, document: &mut Document) {
            let queued = std::mem::take(&mut *self.requests.borrow_mut());
            for (url, _kind, id) in queued {
                let result = self
                    .outcomes
                    .get(&url)
                    .cloned()
                    .unwrap_or_else(|| Ok(b"payload".to_vec()));
                document.resource_ready(id, result);
            }
        }

        fn urls(&self) -> Vec<String> {
            self.requests
                .borrow()
                .iter()
                .map(|(url, _, _)| url.clone())
                .collect()
        }
    }

    impl ResourceLoader for QueueLoader {
        fn request(&self, url: &str, kind: ResourceKind, id: ResourceId) {
            self.requests.borrow_mut().push((url.to_string(), kind, id));
        }
    }

    fn stored_resource<'a>(
        document: &'a Document,
        tag: &str,
    ) -> Option<&'a Result<Vec<u8>, ResourceError>> {
        document.nodes.iter().find_map(|(_, node)| match node {
            dom::Node::Element(data) if &*data.tag_name == tag => data.resource.as_ref(),
            _ => None,
        })
    }

    #[test]
    fn test_discovery_requests_stylesheet_script_and_image_per_element() {
        let mut doc = html::parse_html(
            "<html><head><link rel=\"stylesheet\" href=\"a.css\">\
             <link rel=\"icon\" href=\"f.ico\"></head>\
             <body><script src=\"app.js\"></script>\
             <img src=\"p.png\" srcset=\"p2.png 2x\">\
             <img srcset=\"only2x.png 2x\">\
             <img src=\"data:image/png;base64,AAAA\">\
             <img src=\"\"></body></html>",
        );
        let loader = QueueLoader::new();
        let issued = doc.discover_resources(&loader);
        // Exactly: a.css (stylesheet), app.js (script), p.png (image).
        // Skipped: icon rel, srcset-only image, data: URL, empty src.
        assert_eq!(issued, 3);
        assert_eq!(loader.urls(), vec!["a.css", "app.js", "p.png"]);
        let requests = loader.requests.borrow();
        assert_eq!(requests[0].1, ResourceKind::Stylesheet);
        assert_eq!(requests[1].1, ResourceKind::Script);
        assert_eq!(requests[2].1, ResourceKind::Image);
        // Ids are engine-issued, start at 1, and are unique.
        let ids: Vec<u64> = requests.iter().map(|(_, _, id)| id.value()).collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn test_discovery_rel_token_matching_is_case_insensitive() {
        let mut doc = html::parse_html(
            "<html><head>\
             <link rel=\"STYLESHEET print\" href=\"multi.css\">\
             <link rel=\"stylesheetx\" href=\"no.css\">\
             </head><body></body></html>",
        );
        let loader = QueueLoader::new();
        assert_eq!(doc.discover_resources(&loader), 1);
        assert_eq!(loader.urls(), vec!["multi.css"]);
    }

    #[test]
    fn test_discovery_skips_template_subtrees_and_empty_attributes() {
        let mut doc = html::parse_html(
            "<html><head>\
             <template><link rel=\"stylesheet\" href=\"t.css\"><script src=\"t.js\"></script>\
             <img src=\"t.png\"></template>\
             <link rel=\"stylesheet\">\
             <link rel=\"stylesheet\" href=\"\">\
             <script></script>\
             </head><body></body></html>",
        );
        let loader = QueueLoader::new();
        assert_eq!(doc.discover_resources(&loader), 0);
    }

    #[test]
    fn test_duplicate_urls_issue_independent_requests() {
        let mut doc = html::parse_html(
            "<html><body><img src=\"same.png\"><img src=\"same.png\"></body></html>",
        );
        let loader = QueueLoader::new();
        assert_eq!(doc.discover_resources(&loader), 2);
        let (first, second) = {
            let requests = loader.requests.borrow();
            (requests[0].2, requests[1].2)
        };
        assert_ne!(first, second, "no deduplication: one request per element");

        loader.deliver_all(&mut doc);
        let mut stored = 0;
        for (_, node) in doc.nodes.iter() {
            if let dom::Node::Element(data) = node {
                if let Some(Ok(bytes)) = &data.resource {
                    assert_eq!(bytes, b"payload");
                    stored += 1;
                }
            }
        }
        assert_eq!(stored, 2, "each element stores its own completion");
    }

    #[test]
    fn test_stylesheets_gate_settlement_and_fail_open() {
        // CSS gates render: settle waits for the stylesheet; images and
        // scripts in flight do not block it. A failed stylesheet settles
        // fail-open (rendered unstyled).
        let mut doc = html::parse_html(
            "<html><head><link rel=\"stylesheet\" href=\"gate.css\"></head>\
             <body><img src=\"i.png\"><script src=\"s.js\"></script></body></html>",
        );
        let loader = QueueLoader::failing("gate.css", "not found");
        assert_eq!(doc.discover_resources(&loader), 3);
        assert_eq!(doc.pending_stylesheets(), 1);
        assert!(!doc.stylesheets_settled(), "stylesheet still in flight");

        // Complete only the stylesheet, and only with failure.
        let (css_id, _img_id, _js_id) = {
            let requests = loader.requests.borrow();
            (requests[0].2, requests[1].2, requests[2].2)
        };
        doc.resource_ready(css_id, Err(ResourceError::Failed("not found".to_string())));
        assert!(
            doc.stylesheets_settled(),
            "a failed stylesheet counts as settled (fail-open)"
        );
        assert_eq!(doc.pending_stylesheets(), 0);

        // Late image/script completions store silently and never un-settle.
        loader.deliver_all(&mut doc);
        assert!(doc.stylesheets_settled());
        assert!(matches!(stored_resource(&doc, "img"), Some(Ok(bytes)) if !bytes.is_empty()));
        assert!(matches!(stored_resource(&doc, "script"), Some(Ok(bytes)) if !bytes.is_empty()));
        assert!(matches!(
            stored_resource(&doc, "link"),
            Some(Err(ResourceError::Failed(message))) if message == "not found"
        ));
    }

    #[test]
    fn test_fail_open_pipeline_renders_unstyled_without_restyle() {
        // Full parse -> discover -> settle -> style -> layout -> draw pass
        // with a failed stylesheet: rendering proceeds unstyled, and late
        // completions after settle do not restyle anything.
        use render::{Color, RendererBackend};

        struct CountingBackend {
            glyph_runs: usize,
        }

        impl RendererBackend for CountingBackend {
            fn fill_rect(&mut self, _x: f32, _y: f32, _w: f32, _h: f32, _color: Color) {}
            fn stroke_rect(
                &mut self,
                _x: f32,
                _y: f32,
                _w: f32,
                _h: f32,
                _line_width: f32,
                _color: Color,
            ) {
            }
            fn draw_glyphs(
                &mut self,
                _x: f32,
                _y: f32,
                _glyphs: &[cosmic_text::LayoutGlyph],
                _size: f32,
                _color: Color,
            ) {
                self.glyph_runs += 1;
            }
        }

        let mut doc = html::parse_html(
            "<html><head><link rel=\"stylesheet\" href=\"missing.css\"></head>\
             <body><p>hello</p></body></html>",
        );
        let loader = QueueLoader::failing("missing.css", "no such file");
        doc.discover_resources(&loader);
        let css_id = {
            let requests = loader.requests.borrow();
            requests[0].2
        };
        assert!(!doc.stylesheets_settled());
        loader.deliver_all(&mut doc);
        assert!(doc.stylesheets_settled());

        let stylesheet = doc.stylesheet.clone();
        css::compute_styles(&mut doc, &stylesheet);
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        let root = layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);
        let mut backend = CountingBackend { glyph_runs: 0 };
        render::draw_layout_tree(
            &mut backend,
            &doc,
            &doc.taffy_tree,
            doc.root_id,
            root,
            0.0,
            0.0,
            &buffers,
        );
        assert!(backend.glyph_runs >= 1, "failed stylesheet must not block render");

        // After settle, a re-completion of an already-completed id is ignored
        // (no second stylesheet completion can arrive per the contract, and
        // the in-flight entry is gone).
        doc.resource_ready(css_id, Ok(b"late".to_vec()));
        assert!(doc.stylesheets_settled());
        assert!(
            matches!(
                stored_resource(&doc, "link"),
                Some(Err(ResourceError::Failed(_)))
            ),
            "a settled stylesheet keeps its original completion"
        );
    }

    #[test]
    fn test_unknown_and_duplicate_completions_are_ignored() {
        let mut doc =
            html::parse_html("<html><body><img src=\"x.png\"><img src=\"y.png\"></body></html>");
        let loader = QueueLoader::new();
        doc.discover_resources(&loader);
        let (x_id, y_id) = {
            let requests = loader.requests.borrow();
            (requests[0].2, requests[1].2)
        };

        // Unknown id: ignored without state change.
        doc.resource_ready(ResourceId::new(9999), Ok(b"ghost".to_vec()));
        assert!(stored_resource(&doc, "img").is_none());

        // First completion stores; a duplicate for the same id is ignored.
        doc.resource_ready(x_id, Ok(b"first".to_vec()));
        doc.resource_ready(x_id, Ok(b"second".to_vec()));
        assert!(
            matches!(stored_resource(&doc, "img"), Some(Ok(bytes)) if bytes == b"first"),
            "exactly one completion per request; duplicates dropped"
        );

        // The other request still completes normally afterwards.
        doc.resource_ready(y_id, Ok(b"y".to_vec()));
        assert!(matches!(stored_resource(&doc, "img"), Some(Ok(_))));
    }

    #[test]
    fn test_completion_for_freed_element_drops_bytes_but_settles() {
        // Page mutation (1.9-era JS) can free an element mid-flight: the
        // completion must drop its bytes without panicking, and the
        // stylesheet counter must still settle.
        let mut doc = html::parse_html(
            "<html><head><link rel=\"stylesheet\" href=\"gone.css\"></head>\
             <body><img src=\"also-gone.png\"></body></html>",
        );
        let loader = QueueLoader::new();
        doc.discover_resources(&loader);

        // Free both elements (zero JS handles: wiped immediately).
        let freed: Vec<_> = doc
            .nodes
            .iter()
            .filter_map(|(id, node)| match node {
                dom::Node::Element(data)
                    if &*data.tag_name == "link" || &*data.tag_name == "img" =>
                {
                    Some(id)
                }
                _ => None,
            })
            .collect();
        assert_eq!(freed.len(), 2);
        for id in freed {
            doc.remove_node(id);
        }

        loader.deliver_all(&mut doc);
        assert!(doc.stylesheets_settled(), "counter settles despite the freed element");
        assert_eq!(doc.stored_resource_bytes(), 0, "bytes dropped with the element");
    }

    #[test]
    fn test_stored_resource_bytes_counts_success_and_failure() {
        let mut doc = html::parse_html(
            "<html><head><link rel=\"stylesheet\" href=\"ok.css\"></head>\
             <body><img src=\"bad.png\"></body></html>",
        );
        let loader = QueueLoader::failing("bad.png", "denied");
        doc.discover_resources(&loader);
        assert_eq!(doc.stored_resource_bytes(), 0, "nothing stored before completion");
        loader.deliver_all(&mut doc);
        // Ok payload is 7 bytes; the failure message is 6 bytes.
        assert_eq!(doc.stored_resource_bytes(), 7 + 6);
    }

    #[test]
    fn test_full_fixture_through_async_path_no_panic() {
        // A real corpus page (A-2) through the complete async pipeline:
        // parse -> discover -> deliver -> settled -> style -> layout -> draw.
        let path = std::path::Path::new("../fixtures/a/A-2-hacker-news-item-thread/index.html");
        let source = std::fs::read_to_string(path).expect("read A-2 fixture");
        let mut doc = html::parse_html(&source);

        let loader = QueueLoader::new();
        let issued = doc.discover_resources(&loader);
        // 1 stylesheet link + 1 script + 5 imgs (the icon/canonical links
        // are not stylesheets and are not discovered).
        assert_eq!(issued, 7);
        assert!(!doc.stylesheets_settled());

        loader.deliver_all(&mut doc);
        assert!(doc.stylesheets_settled());
        assert!(doc.stored_resource_bytes() > 0);

        let stylesheet = doc.stylesheet.clone();
        css::compute_styles(&mut doc, &stylesheet);
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        let root = layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);
        assert!(doc.taffy_tree.layout(root).is_ok());
    }

    #[test]
    fn test_a2_external_script_runs_and_throws_at_boot() {
        // The real A-2 corpus page carries a classic external script. Under
        // task 1.9b the stored bytes execute during boot; the script throws
        // at `document.getElementsByClassName` (absent until task 5.15), the
        // boot boundary records the error, and boot continues.
        let source = std::fs::read_to_string(
            "../fixtures/a/A-2-hacker-news-item-thread/index.html",
        )
        .expect("read A-2 fixture");
        let script = std::fs::read(
            "../fixtures/a/A-2-hacker-news-item-thread/assets/hn.js.85c3c0ea6957",
        )
        .expect("read A-2 external script");

        let mut doc = html::parse_html(&source);
        let loader = QueueLoader::with_payload("assets/hn.js.85c3c0ea6957", script);
        doc.discover_resources(&loader);
        loader.deliver_all(&mut doc);

        let engine = js::JsEngine::attach(doc, None, None).expect("attach");
        assert_eq!(
            engine.boot_script_errors.len(),
            1,
            "the external script's throw is recorded at the boot boundary"
        );
        assert!(
            engine.boot_script_errors[0].contains("Script evaluation failed"),
            "unexpected boot error: {}",
            engine.boot_script_errors[0]
        );
        assert_eq!(
            engine
                .execute_script("document.readyState")
                .expect("readyState"),
            "complete",
            "boot continues past the external script's throw"
        );
    }

    #[test]
    fn test_taffy_capability_percent_max_size() {

        // Plan 2.x integration point: Taffy 0.15 models min/max sizing as
        // LengthPercentageAuto, so percentage min/max constraints are expressible
        // where 0.9's Dimension could not carry an automatic minimum. This is the
        // sizing path that calc() resolution (tasks 2.7/2.8) will feed resolved
        // values into — Taffy-side calc is a Stylo-oriented host-handle API
        // (LengthPercentage::calc takes an opaque pointer) that this engine does
        // not plan to use.
        use taffy::prelude::*;

        let mut tree: TaffyTree = TaffyTree::new();
        let child = tree
            .new_leaf(Style {
                display: Display::Block,
                max_size: Size { width: percent(0.5), height: auto() },
                ..Default::default()
            })
            .unwrap();
        let container = tree
            .new_with_children(
                Style {
                    display: Display::Block,
                    size: Size { width: length(200.0), height: auto() },
                    ..Default::default()
                },
                &[child],
            )
            .unwrap();

        tree.compute_layout(
            container,
            Size {
                width: AvailableSpace::Definite(200.0),
                height: AvailableSpace::Definite(100.0),
            },
        )
        .unwrap();

        let child_layout = tree.layout(child).unwrap();
        assert!(
            (child_layout.size.width - 100.0).abs() < 0.01,
            "block child must clamp to max-width: 50% of the 200px container, got {}",
            child_layout.size.width
        );
    }

    #[test]
    fn test_draw_layout_tree_descends_from_root() {
        // Regression: the traversal starts at the Root node, whose match arm
        // previously fell into `_ => continue` without pushing children, so
        // the walk ended immediately and nothing was ever drawn. Discovered
        // by the first real-page screenshot (plan 0.10), which came out
        // entirely blank.
        use crate::render::{Color, RendererBackend};
        use std::collections::HashMap;

        struct CountingBackend {
            fills: usize,
            glyph_runs: usize,
        }

        impl RendererBackend for CountingBackend {
            fn fill_rect(&mut self, _x: f32, _y: f32, _w: f32, _h: f32, _color: Color) {
                self.fills += 1;
            }
            fn stroke_rect(
                &mut self,
                _x: f32,
                _y: f32,
                _w: f32,
                _h: f32,
                _line_width: f32,
                _color: Color,
            ) {
            }
            fn draw_glyphs(
                &mut self,
                _x: f32,
                _y: f32,
                _glyphs: &[cosmic_text::LayoutGlyph],
                _size: f32,
                _color: Color,
            ) {
                self.glyph_runs += 1;
            }
        }

        let mut doc = html::parse_html("<div>hello</div>");
        let stylesheet = css::StyleSheet::default();
        css::compute_styles(&mut doc, &stylesheet);
        let mut fs = cosmic_text::FontSystem::new();
        let mut cache = HashMap::new();
        let root = layout::compute_layout(&mut doc, 240.0, 320.0, &mut fs, &mut cache);

        let mut backend = CountingBackend {
            fills: 0,
            glyph_runs: 0,
        };
        render::draw_layout_tree(
            &mut backend,
            &doc,
            &doc.taffy_tree,
            doc.root_id,
            root,
            0.0,
            0.0,
            &cache,
        );
        assert!(
            backend.glyph_runs >= 1,
            "draw_layout_tree must descend from Root and draw text runs, drew {} glyph runs",
            backend.glyph_runs
        );
    }
}
