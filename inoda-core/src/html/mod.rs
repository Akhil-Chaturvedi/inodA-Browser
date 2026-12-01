//! HTML parsing module.
//!
//! `parse_html` runs the WHATWG HTML tree-construction algorithm — html5ever
//! 0.40's tree builder — against this crate's arena `Document` through a
//! `TreeSink` implementation in [`sink`]. Tokens stream directly into the
//! arena; there is no intermediate tree. This gives spec tree construction on
//! arbitrary untrusted pages: implied `<html>`/`<head>`/`<body>`/`<tbody>`,
//! foster parenting, the adoption agency algorithm, `<li>`/`<p>` scoping, and
//! raw-text `<script>`/`<style>`/`<noscript>` handling. Adjacent sibling text
//! nodes are concatenated per spec, so node counts and dump node IDs differ
//! from the retired html5gum builder even on well-formed input.
//!
//! Comments and the doctype are stored as `Node::Comment`/`Node::Doctype` and
//! shown by `--dump-dom`; they have no layout or render behavior.
//!
//! **Known limitations** (accepted, not implied to work):
//! - Quirks mode is accepted but ignored — no quirks CSS exists yet, and the
//!   parse-error channel (`parse_error`) is not surfaced to a host API until
//!   implementation-plan task 1.14.
//! - All elements are stored as HTML-namespace elements by local name.
//!   Foreign content (`<svg>`/`<math>`) is shaped correctly by the tree
//!   builder (which sees the real namespaces), but namespace-aware CSS or
//!   attribute semantics (e.g. `xlink:href` prefixes) are out of scope.
//! - `<template>` contents are parsed as the template element's children and
//!   skipped by layout and rendering (inert per spec); they remain visible in
//!   dumps. A separate document fragment is revisit-at-6.16 scope. The same
//!   presentation guard covers `script`, `style`, and `noscript`
//!   (`dom::is_inert_element_name`): their raw text is stored faithfully and
//!   shown by dumps, but never laid out or drawn — the hardcoded equivalent
//!   of UA `display: none` until task 2.18 adds a real UA stylesheet
//!   (`head`/`title` are not yet covered and still lay out, matching the
//!   pre-html5ever goldens).
//! - Stylesheet collection happens once after `finish()` in document order;
//!   final content is identical to the retired builder's mid-parse
//!   accumulation.
//!
//! Attribute caps: first 32 attributes win (`MAX_ATTRIBUTES`), values
//! truncate at 16 KB on a char boundary (`MAX_ATTRIBUTE_VALUE_LEN`), and
//! duplicate attribute names keep the first occurrence (the tokenizer reports
//! the parse error; the sink keeps first).

mod sink;

use crate::dom::Document;
use html5ever::tendril::stream::TendrilSink;
use sink::HtmlSink;

/// Parse an HTML document string into an arena `Document`.
///
/// Input is UTF-8 by contract; charset detection is implementation-plan
/// task 1.12. The `&str -> Document` signature is stable for the fuzz target
/// and benches.
pub fn parse_html(html: &str) -> Document {
    let parser = html5ever::parse_document(HtmlSink::default(), html5ever::ParseOpts::default());
    parser.one(html)
}
