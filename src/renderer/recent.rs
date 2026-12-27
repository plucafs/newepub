//! Shared state and DOM helpers for recent-book lists.

use std::path::Path;

use blitz_dom::{BaseDocument, LocalName, NodeId, QualName, ns};

use crate::settings::MAX_RECENT_BOOKS;

pub const RECENT_LABEL_MAX_CHARS: usize = 66;
const RECENT_DELETE_LABEL: &str = "Delete";
const RECENT_CONFIRM_DELETE_LABEL: &str = "Confirm deletion";

pub struct RecentList {
    rows: Vec<Option<NodeId>>,
    items: Vec<Option<NodeId>>,
    deletes: Vec<Option<NodeId>>,
    empty_id: Option<NodeId>,
    delete_class: String,
    confirm_delete: Option<usize>,
}

impl RecentList {
    pub fn new(
        doc: &BaseDocument,
        row_prefix: &str,
        item_prefix: &str,
        delete_prefix: &str,
        empty_id: &str,
        delete_class: &str,
    ) -> Self {
        Self {
            rows: (0..MAX_RECENT_BOOKS)
                .map(|index| doc.get_element_by_id(&format!("{row_prefix}{index}")))
                .collect(),
            items: (0..MAX_RECENT_BOOKS)
                .map(|index| doc.get_element_by_id(&format!("{item_prefix}{index}")))
                .collect(),
            deletes: (0..MAX_RECENT_BOOKS)
                .map(|index| doc.get_element_by_id(&format!("{delete_prefix}{index}")))
                .collect(),
            empty_id: doc.get_element_by_id(empty_id),
            delete_class: delete_class.to_string(),
            confirm_delete: None,
        }
    }

    pub fn set_books(&mut self, doc: &mut BaseDocument, books: &[String]) {
        self.reset_delete_confirmation(doc);
        for index in 0..MAX_RECENT_BOOKS {
            let row_id = self.rows.get(index).copied().flatten();
            let item_id = self.items.get(index).copied().flatten();
            if let Some(path) = books.get(index) {
                if let Some(row_id) = row_id {
                    doc.set_style_property(row_id, "display", "flex");
                }
                if let Some(item_id) = item_id {
                    doc.set_style_property(item_id, "display", "block");
                    set_attribute(doc, item_id, "title", path);
                    set_element_text(doc, item_id, &recent_book_label(path));
                }
            } else {
                if let Some(row_id) = row_id {
                    doc.set_style_property(row_id, "display", "none");
                }
                if let Some(item_id) = item_id {
                    doc.set_style_property(item_id, "display", "none");
                }
            }
        }
        if let Some(empty_id) = self.empty_id {
            doc.set_style_property(
                empty_id,
                "display",
                if books.is_empty() { "block" } else { "none" },
            );
        }
    }

    pub fn confirm_delete(&mut self, doc: &mut BaseDocument, index: usize) -> bool {
        if self.confirm_delete == Some(index) {
            self.reset_delete_confirmation(doc);
            return true;
        }
        self.reset_delete_confirmation(doc);
        if let Some(delete_id) = self.deletes.get(index).copied().flatten() {
            self.confirm_delete = Some(index);
            set_element_text(doc, delete_id, RECENT_CONFIRM_DELETE_LABEL);
            let class = format!("{} is-confirming", self.delete_class);
            set_attribute(doc, delete_id, "class", &class);
        }
        false
    }

    pub fn reset_delete_confirmation(&mut self, doc: &mut BaseDocument) {
        let Some(index) = self.confirm_delete.take() else {
            return;
        };
        if let Some(delete_id) = self.deletes.get(index).copied().flatten() {
            set_element_text(doc, delete_id, RECENT_DELETE_LABEL);
            set_attribute(doc, delete_id, "class", &self.delete_class);
        }
    }
}

pub fn recent_book_label(path: &str) -> String {
    let name = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string());
    if name.chars().count() <= RECENT_LABEL_MAX_CHARS {
        return name;
    }
    let mut truncated: String = name.chars().take(RECENT_LABEL_MAX_CHARS - 1).collect();
    truncated.push('…');
    truncated
}

pub fn set_attribute(doc: &mut BaseDocument, id: NodeId, name: &str, value: &str) {
    let mut mutations = doc.mutate();
    mutations.set_attribute(id, QualName::new(None, ns!(), LocalName::from(name)), value);
    mutations.flush();
}

pub fn set_element_text(doc: &mut BaseDocument, id: NodeId, text: &str) {
    let existing = doc
        .get_node(id)
        .and_then(|node| node.children.first().copied())
        .filter(|child| doc.get_node(*child).is_some_and(|node| node.is_text_node()));
    let mut mutations = doc.mutate();
    if let Some(text_id) = existing {
        mutations.set_node_text(text_id, text);
    } else {
        let text_id = mutations.create_text_node(text);
        mutations.replace_children(id, &[text_id]);
    }
    mutations.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_recent_titles_at_66_characters() {
        let short = "/books/abcdefghijklmnopqrstuvwxyz0123456789abcdef.epub";
        assert_eq!(
            recent_book_label(short),
            "abcdefghijklmnopqrstuvwxyz0123456789abcdef.epub"
        );
        let long = format!("/books/{}.epub", "a".repeat(70));
        let label = recent_book_label(&long);
        assert_eq!(label.chars().count(), 66);
        assert!(label.ends_with('…'));
    }
}
