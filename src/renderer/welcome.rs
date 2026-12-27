//! Welcome-screen state and hit testing for the recent-books list.

use blitz_dom::{BaseDocument, local_name};

use super::recent::RecentList;
use crate::settings::MAX_RECENT_BOOKS;

pub const WELCOME_ID: &str = "newepub-welcome";
pub const WELCOME_OPEN_ID: &str = "newepub-welcome-open";
pub const WELCOME_RECENT_ROW_PREFIX: &str = "newepub-welcome-recent-row-";
pub const WELCOME_RECENT_BOOK_PREFIX: &str = "newepub-welcome-recent-book-";
pub const WELCOME_RECENT_DELETE_PREFIX: &str = "newepub-welcome-recent-delete-";
pub const WELCOME_RECENT_EMPTY_ID: &str = "newepub-welcome-recent-empty";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WelcomeControl {
    Open,
    RecentBook(usize),
    RecentDelete(usize),
}

pub struct WelcomeState {
    recent: RecentList,
}

impl WelcomeState {
    pub fn new(doc: &BaseDocument) -> Option<Self> {
        doc.get_element_by_id(WELCOME_ID)?;
        Some(Self {
            recent: RecentList::new(
                doc,
                WELCOME_RECENT_ROW_PREFIX,
                WELCOME_RECENT_BOOK_PREFIX,
                WELCOME_RECENT_DELETE_PREFIX,
                WELCOME_RECENT_EMPTY_ID,
                "newepub-welcome-recent-delete",
            ),
        })
    }

    pub fn set_recent_books(&mut self, doc: &mut BaseDocument, books: &[String]) {
        self.recent.set_books(doc, books);
    }

    pub fn confirm_delete(&mut self, doc: &mut BaseDocument, index: usize) -> bool {
        self.recent.confirm_delete(doc, index)
    }

    pub fn reset_delete_confirmation(&mut self, doc: &mut BaseDocument) {
        self.recent.reset_delete_confirmation(doc);
    }
}

pub fn control_at(doc: &BaseDocument, x: f32, y: f32) -> Option<WelcomeControl> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(local_name!("id")) {
            let control = match id {
                WELCOME_OPEN_ID => Some(WelcomeControl::Open),
                id if id.starts_with(WELCOME_RECENT_BOOK_PREFIX) => {
                    parse_index(id, WELCOME_RECENT_BOOK_PREFIX).map(WelcomeControl::RecentBook)
                }
                id if id.starts_with(WELCOME_RECENT_DELETE_PREFIX) => {
                    parse_index(id, WELCOME_RECENT_DELETE_PREFIX).map(WelcomeControl::RecentDelete)
                }
                _ => None,
            };
            if control.is_some() {
                return control;
            }
        }
        current = node.parent;
    }
    None
}

fn parse_index(id: &str, prefix: &str) -> Option<usize> {
    let index = id.strip_prefix(prefix)?.parse::<usize>().ok()?;
    (index < MAX_RECENT_BOOKS).then_some(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    fn document() -> HtmlDocument {
        HtmlDocument::from_html(
            r#"<!doctype html><html><body>
                <div id="newepub-welcome">
                    <button id="newepub-welcome-open">Open</button>
                    <div id="newepub-welcome-recent-list">
                        <div id="newepub-welcome-recent-row-0" style="display:none"><button id="newepub-welcome-recent-book-0" style="display:none"></button><button id="newepub-welcome-recent-delete-0">Delete</button></div>
                        <div id="newepub-welcome-recent-row-1" style="display:none"><button id="newepub-welcome-recent-book-1" style="display:none"></button><button id="newepub-welcome-recent-delete-1">Delete</button></div>
                    </div>
                    <div id="newepub-welcome-recent-empty">No recent books yet</div>
                </div>
            </body></html>"#,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        )
    }

    #[test]
    fn lists_recent_books_and_confirms_deletion() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut welcome = WelcomeState::new(&doc).unwrap();
        let books = vec!["/tmp/a.epub".to_string(), "/tmp/b.epub".to_string()];
        welcome.set_recent_books(&mut doc, &books);
        doc.resolve_at_time_origin();

        let row = doc
            .get_element_by_id("newepub-welcome-recent-row-0")
            .unwrap();
        assert_eq!(doc.resolved_style_value(row, "display"), "flex");
        let book = doc
            .get_element_by_id("newepub-welcome-recent-book-0")
            .unwrap();
        assert_eq!(
            doc.get_node(book)
                .map(|node| node.text_content())
                .as_deref(),
            Some("a.epub")
        );
        let delete = doc
            .get_element_by_id("newepub-welcome-recent-delete-0")
            .unwrap();
        assert!(!welcome.confirm_delete(&mut doc, 0));
        assert_eq!(
            doc.get_node(delete)
                .map(|node| node.text_content())
                .as_deref(),
            Some("Confirm deletion")
        );
        assert!(welcome.confirm_delete(&mut doc, 0));

        assert_eq!(
            parse_index("newepub-welcome-recent-book-29", WELCOME_RECENT_BOOK_PREFIX),
            Some(29)
        );
        assert_eq!(
            parse_index("newepub-welcome-recent-book-30", WELCOME_RECENT_BOOK_PREFIX),
            None
        );
    }
}
