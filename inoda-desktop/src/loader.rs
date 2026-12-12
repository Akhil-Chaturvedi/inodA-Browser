//! File-backed `ResourceLoader` v2 for the desktop shell (implementation-plan
//! task 1.26).
//!
//! The engine sees only the async contract: `request()` queues the discovered
//! (id, url) pairs without touching the document, and `deliver_all` completes
//! each one through `Document::resource_ready` after discovery has returned —
//! re-entrant completions inside `request()` are forbidden (they would
//! double-borrow the shell's `Rc<RefCell<Document>>`).
//!
//! Since task 1.9b the shell shares one `Rc<FileResourceLoader>` between the
//! page and the script runtime: the runtime issues targeted requests for
//! dynamically inserted scripts through the same queue, and the window loop
//! calls `deliver_all` once per frame (pinned order: input -> `pump()` ->
//! deliver -> drain navigation -> draw). A frame delivery reads local files
//! synchronously — a shell simplification bounded by fixture sizes; the OS
//! shell owns async transport (task 6.3).
//!
//! Transport is shell-owned: this loader reads local files only. It joins
//! fixture-relative paths against the loaded document's directory; absolute
//! `http(s)://`, protocol-relative `//`, root-relative `/...`, and any other
//! schemed URL complete as `ResourceError::Failed` — the file shell never
//! requests the network and never hangs. Query/fragment components are not
//! stripped and percent-encoding is not decoded (URL resolution is engine
//! plan task 1.13). There is no deduplication or cache: one request per
//! discovered element, one file read per completion (the OS shell cache is
//! plan task 6.3).

use inoda_core::dom::Document;
use inoda_core::{ResourceError, ResourceId, ResourceKind, ResourceLoader};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

pub struct FileResourceLoader {
    document_dir: PathBuf,
    queued: RefCell<Vec<(ResourceId, String, ResourceKind)>>,
}

impl FileResourceLoader {
    /// Loader anchored at the directory of the document being loaded.
    pub fn for_document(path: &str) -> Self {
        let document_dir = Path::new(path)
            .parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_default();
        FileResourceLoader {
            document_dir,
            queued: RefCell::new(Vec::new()),
        }
    }

    /// Deliver one completion per queued request, in discovery order.
    ///
    /// Must be called only after `Document::discover_resources` returned:
    /// completions re-enter the document, which is still mutably borrowed
    /// during discovery.
    pub fn deliver_all(&self, document: &mut Document) {
        let queued = std::mem::take(&mut *self.queued.borrow_mut());
        for (id, url, _kind) in queued {
            let result = self.fetch(&url);
            document.resource_ready(id, result);
        }
    }

    fn fetch(&self, url: &str) -> Result<Vec<u8>, ResourceError> {
        match self.resolve_path(url) {
            Ok(path) => std::fs::read(&path).map_err(|error| {
                ResourceError::Failed(format!("{}: {error}", path.display()))
            }),
            Err(reason) => Err(ResourceError::Failed(format!("{url}: {reason}"))),
        }
    }

    /// Shell-side relative-URL joining against the document directory.
    fn resolve_path(&self, url: &str) -> Result<PathBuf, String> {
        if url.starts_with("//") {
            return Err("protocol-relative URL (the file shell has no network)".to_string());
        }
        if let Some((scheme, _)) = url.split_once(':') {
            // A schemeful prefix (http:, https:, file:, mailto:, an absolute
            // Windows drive path, ...) is not a fixture-relative path.
            let looks_like_scheme = !scheme.is_empty()
                && scheme.len() <= 16
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            if looks_like_scheme {
                return Err(format!("non-relative URL scheme {scheme:?}"));
            }
        }
        if url.starts_with('/') {
            return Err("root-relative URL cannot be joined to the fixture directory".to_string());
        }
        Ok(self.document_dir.join(url))
    }
}

impl ResourceLoader for FileResourceLoader {
    fn request(&self, url: &str, kind: ResourceKind, id: ResourceId) {
        self.queued.borrow_mut().push((id, url.to_string(), kind));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loader_for(document: &str) -> FileResourceLoader {
        FileResourceLoader::for_document(document)
    }

    #[test]
    fn fixture_relative_urls_join_the_document_directory() {
        let loader = loader_for("fixtures/a/some-fixture/index.html");
        let path = loader
            .resolve_path("assets/load.php.5c7e3a56f289")
            .expect("relative URL resolves");
        assert_eq!(
            path,
            Path::new("fixtures/a/some-fixture")
                .join("assets")
                .join("load.php.5c7e3a56f289")
        );
        let back = loader_for("index.html");
        assert_eq!(
            back.resolve_path("style.css").expect("sibling URL resolves"),
            Path::new("").join("style.css")
        );
    }

    #[test]
    fn unresolvable_urls_fail_without_network() {
        let loader = loader_for("fixtures/a/some-fixture/index.html");
        for url in [
            "https://en.m.wikipedia.org/w/load.php?lang=en",
            "http://example.com/x.css",
            "//thumb.wikimedia.org/x.png",
            "/static/favicon/wikipedia.ico",
            "file:///etc/passwd",
            "mailto:a@b.c",
        ] {
            let error = loader.resolve_path(url).expect_err(url);
            assert!(!error.is_empty(), "{url} must carry a reason");
        }
    }

    #[test]
    fn colon_in_query_is_not_a_scheme() {
        let loader = loader_for("index.html");
        let path = loader
            .resolve_path("load.php?lang=en&time=12:30")
            .expect("query colon is not a scheme separator");
        assert_eq!(path, Path::new("").join("load.php?lang=en&time=12:30"));
    }

    #[test]
    fn missing_files_complete_as_failures_with_reasons() {
        let loader = loader_for("fixtures/a/nope/index.html");
        let error = loader
            .fetch("assets/absent.css")
            .expect_err("absent file must fail");
        let message = error.message();
        assert!(
            message.contains("absent.css"),
            "failure must name the resource, got: {message}"
        );
    }

    #[test]
    fn queue_then_deliver_completes_each_discovered_request_once() {
        // Real fixture page: discovery queues, delivery completes each
        // request exactly once, and the stylesheet set settles.
        let document_path = "../fixtures/a/A-2-hacker-news-item-thread/index.html";
        let source = std::fs::read_to_string(document_path).expect("read A-2 fixture");
        let mut document = inoda_core::html::parse_html(&source);
        let loader = FileResourceLoader::for_document(document_path);
        assert_eq!(document.discover_resources(&loader), 7);
        assert!(!document.stylesheets_settled());
        loader.deliver_all(&mut document);
        assert!(document.stylesheets_settled());
        let stored: Vec<_> = document
            .nodes
            .iter()
            .filter_map(|(_, node)| match node {
                inoda_core::dom::Node::Element(data) => data.resource.as_ref(),
                _ => None,
            })
            .collect();
        assert_eq!(stored.len(), 7, "one completion per discovered element");
        assert!(
            stored.iter().all(|result| result.is_ok()),
            "A-2 assets are all present as local fixture files"
        );
        assert!(document.stored_resource_bytes() > 0);
    }
}
