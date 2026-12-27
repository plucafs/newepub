//! Footnote/endnote popovers and back-to-reference navigation.

use blitz_dom::traversal::TreeTraverser;
use blitz_dom::{BaseDocument, DocumentMutator, NodeId, local_name, qual_name};
use percent_encoding::percent_decode_str;
use url::Url;

pub const NOTE_POPOVER_ID: &str = "newepub-note-popover";
pub const NOTE_BODY_ID: &str = "newepub-note-body";
pub const NOTE_BACK_ID: &str = "newepub-note-back";
pub const NOTE_CLOSE_ID: &str = "newepub-note-close";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteControl {
    Popover,
    Back,
    Close,
}

pub struct NotePopoverState {
    popover_id: Option<NodeId>,
    body_id: Option<NodeId>,
    source: Option<NodeId>,
    open: bool,
}

impl NotePopoverState {
    pub fn new(doc: &BaseDocument) -> Self {
        Self {
            popover_id: doc.get_element_by_id(NOTE_POPOVER_ID),
            body_id: doc.get_element_by_id(NOTE_BODY_ID),
            source: None,
            open: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, doc: &mut BaseDocument, source: NodeId, target: NodeId) {
        let (Some(popover_id), Some(body_id)) = (self.popover_id, self.body_id) else {
            return;
        };
        let existing_style = doc
            .get_node(target)
            .and_then(|node| node.element_data())
            .and_then(|el| el.attr(local_name!("style")))
            .map(str::to_string);
        {
            let mut mutations = doc.mutate();
            let clone = mutations.deep_clone_node(target);
            strip_ids(&mut mutations, clone);
            let style = match existing_style {
                Some(style) if !style.trim().is_empty() => {
                    format!("{style}; display:block !important;")
                }
                _ => "display:block !important;".to_string(),
            };
            mutations.set_attribute(clone, qual_name!("style"), &style);
            mutations.remove_and_drop_all_children(body_id);
            mutations.append_children(body_id, &[clone]);
            mutations.flush();
        }
        doc.set_style_property(popover_id, "display", "block");
        self.source = Some(source);
        self.open = true;
    }

    pub fn close(&mut self, doc: &mut BaseDocument) {
        if !self.open {
            return;
        }
        self.open = false;
        self.source = None;
        if let Some(popover_id) = self.popover_id {
            doc.set_style_property(popover_id, "display", "none");
        }
    }

    pub fn close_and_source(&mut self, doc: &mut BaseDocument) -> Option<NodeId> {
        let source = self.source.take();
        self.open = false;
        if let Some(popover_id) = self.popover_id {
            doc.set_style_property(popover_id, "display", "none");
        }
        source
    }
}

fn strip_ids(mutations: &mut DocumentMutator<'_>, node_id: NodeId) {
    mutations.clear_attribute(node_id, qual_name!("id"));
    mutations.clear_attribute(node_id, qual_name!("hidden"));
    for child in mutations.child_ids(node_id) {
        if mutations.element_name(child).is_some() {
            strip_ids(mutations, child);
        }
    }
}

pub fn control_at(doc: &BaseDocument, x: f32, y: f32) -> Option<NoteControl> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(local_name!("id")) {
            match id {
                NOTE_BACK_ID => return Some(NoteControl::Back),
                NOTE_CLOSE_ID => return Some(NoteControl::Close),
                NOTE_POPOVER_ID => return Some(NoteControl::Popover),
                _ => {}
            }
        }
        current = node.parent;
    }
    None
}

pub fn resolve_href_target(
    doc: &BaseDocument,
    chapter_urls: &[Url],
    base_url: &Url,
    href: &str,
) -> Option<NodeId> {
    let trimmed = href.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(fragment) = trimmed.strip_prefix('#') {
        let decoded = percent_decode_str(fragment).decode_utf8_lossy();
        return doc.get_element_by_id(&decoded);
    }

    let url = Url::parse(trimmed)
        .or_else(|_| base_url.join(trimmed))
        .ok()?;
    let fragment = url.fragment().map(str::to_string);
    let mut base = url.clone();
    base.set_fragment(None);

    if let Some(chapter_index) = chapter_urls.iter().position(|candidate| *candidate == base) {
        let section_id = format!("newepub-chapter-{chapter_index}");
        let section = doc.get_element_by_id(&section_id)?;
        if let Some(fragment) = fragment.filter(|fragment| !fragment.is_empty()) {
            let decoded = percent_decode_str(&fragment).decode_utf8_lossy();
            return TreeTraverser::new_with_root(doc, section).find(|&node_id| {
                doc.get_node(node_id)
                    .and_then(|node| node.attr(local_name!("id")))
                    .is_some_and(|id| id == decoded)
            });
        }
        return Some(section);
    }

    if base == *base_url
        && let Some(fragment) = fragment.filter(|fragment| !fragment.is_empty())
    {
        let decoded = percent_decode_str(&fragment).decode_utf8_lossy();
        return doc.get_element_by_id(&decoded);
    }
    None
}

pub fn find_footnote_link(
    doc: &BaseDocument,
    chapter_urls: &[Url],
    base_url: &Url,
    x: f32,
    y: f32,
) -> Option<(NodeId, NodeId)> {
    let mut current = doc.element_from_point(x, y);
    let mut anchor = None;
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(el) = node.element_data()
            && el.name.local == local_name!("a")
            && el.attr(local_name!("href")).is_some()
        {
            anchor = Some(node_id);
            break;
        }
        current = node.parent;
    }
    let anchor_id = anchor?;
    let anchor_node = doc.get_node(anchor_id)?;
    let href = anchor_node.attr(local_name!("href"))?.to_string();
    if !href.contains('#') {
        return None;
    }
    if !has_noteref_context(doc, anchor_id) {
        return None;
    }
    let target_id = resolve_href_target(doc, chapter_urls, base_url, &href)?;
    if !looks_like_note_target(doc, target_id) {
        return None;
    }
    Some((anchor_id, target_id))
}

fn attr_value<'a>(el: &'a blitz_dom::ElementData, name: &str) -> &'a str {
    el.attrs
        .iter()
        .find(|attr| {
            let local: &str = attr.name.local.as_ref();
            local == name
        })
        .map(|attr| attr.value.as_str())
        .unwrap_or("")
}

fn has_noteref_context(doc: &BaseDocument, anchor_id: NodeId) -> bool {
    let mut current = Some(anchor_id);
    let mut depth = 0;
    while let Some(node_id) = current {
        let Some(node) = doc.get_node(node_id) else {
            break;
        };
        if let Some(el) = node.element_data() {
            if el.name.local == local_name!("sup") {
                return true;
            }
            let hints = format!(
                "{} {} {}",
                attr_value(el, "id"),
                attr_value(el, "class"),
                attr_value(el, "epub:type")
            )
            .to_ascii_lowercase();
            if hints.contains("noteref")
                || hints.contains("footnote")
                || hints.contains("endnote")
                || hints.split_whitespace().any(|part| part == "fn")
            {
                return true;
            }
        }
        current = node.parent;
        depth += 1;
        if depth > 5 {
            break;
        }
    }
    false
}

fn looks_like_note_target(doc: &BaseDocument, node_id: NodeId) -> bool {
    let Some(node) = doc.get_node(node_id) else {
        return false;
    };
    let Some(el) = node.element_data() else {
        return false;
    };
    let id = attr_value(el, "id").to_ascii_lowercase();
    let class = attr_value(el, "class").to_ascii_lowercase();
    let epub_type = attr_value(el, "epub:type").to_ascii_lowercase();
    let combined = format!("{id} {class} {epub_type}");
    combined.contains("note")
        || combined.contains("footnote")
        || combined.contains("endnote")
        || combined.contains("fn")
        || class
            .split_whitespace()
            .any(|part| part == "fn" || part == "ref")
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    fn document() -> HtmlDocument {
        HtmlDocument::from_html(
            r##"<!doctype html><html><body>
                <section id="newepub-chapter-0" data-newepub-chapter="0">
                    <p>Text<sup class="fn"><a id="ref-1" href="#note-1">1</a></sup></p>
                    <p class="note" id="note-1">Footnote body <a href="#ref-1">Back</a></p>
                </section>
                <div id="newepub-note-popover" style="display:none">
                    <div id="newepub-note-header">
                        <span>Note</span>
                        <button id="newepub-note-back">Back to reference</button>
                        <button id="newepub-note-close">x</button>
                    </div>
                    <div id="newepub-note-body"></div>
                </div>
            </body></html>"##,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        )
    }

    #[test]
    fn opens_footnote_content_and_closes_back_to_source() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let source = doc.get_element_by_id("ref-1").unwrap();
        let target = doc.get_element_by_id("note-1").unwrap();
        let mut notes = NotePopoverState::new(&doc);
        assert!(!notes.is_open());

        notes.open(&mut doc, source, target);
        assert!(notes.is_open());
        doc.resolve_at_time_origin();
        let body = doc.get_element_by_id(NOTE_BODY_ID).unwrap();
        assert!(
            doc.get_node(body)
                .unwrap()
                .text_content()
                .contains("Footnote body")
        );

        let returned = notes.close_and_source(&mut doc);
        assert_eq!(returned, Some(source));
        assert!(!notes.is_open());
    }

    #[test]
    fn resolves_fragment_targets() {
        let doc = document();
        let base = Url::parse("file:///tmp/newepub/reader.html").unwrap();
        let target = resolve_href_target(&doc, &[], &base, "#note-1");
        assert_eq!(target, doc.get_element_by_id("note-1"));
    }

    #[test]
    fn detects_superscript_footnote_links_under_the_pointer() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let base = Url::parse("file:///tmp/newepub/reader.html").unwrap();
        let source = doc.get_element_by_id("ref-1").unwrap();
        let target = doc.get_element_by_id("note-1").unwrap();
        let rect = doc.get_client_bounding_rect(source).unwrap();
        let found = find_footnote_link(
            &doc,
            &[],
            &base,
            (rect.x + rect.width / 2.0) as f32,
            (rect.y + rect.height / 2.0) as f32,
        );
        assert_eq!(found, Some((source, target)));
    }
}
