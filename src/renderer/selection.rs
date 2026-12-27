//! Context menu for the current text selection.

use blitz_dom::{BaseDocument, NodeId, local_name};

pub const SELECTION_MENU_ID: &str = "newepub-selection-menu";
pub const SELECTION_COPY_ID: &str = "newepub-selection-copy";
pub const SELECTION_FIND_ID: &str = "newepub-selection-find";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionControl {
    Menu,
    Copy,
    FindText,
}

pub struct SelectionMenuState {
    menu_id: Option<NodeId>,
    open: bool,
}

impl SelectionMenuState {
    pub fn new(doc: &BaseDocument) -> Self {
        Self {
            menu_id: doc.get_element_by_id(SELECTION_MENU_ID),
            open: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn show(&mut self, doc: &mut BaseDocument, x: f64, y: f64) {
        let Some(menu_id) = self.menu_id else {
            return;
        };
        let viewport = doc.viewport().logical_size();
        let menu_width = 156.0;
        let menu_height = 66.0;
        let left = x.min(f64::from(viewport.0) - menu_width - 12.0).max(8.0);
        let top = y.min(f64::from(viewport.1) - menu_height - 12.0).max(8.0);
        let left_value = format!("{left:.1}px");
        let top_value = format!("{top:.1}px");
        doc.set_style_property(menu_id, "left", &left_value);
        doc.set_style_property(menu_id, "top", &top_value);
        doc.set_style_property(menu_id, "display", "block");
        self.open = true;
    }

    pub fn close(&mut self, doc: &mut BaseDocument) {
        if !self.open {
            return;
        }
        self.open = false;
        if let Some(menu_id) = self.menu_id {
            doc.set_style_property(menu_id, "display", "none");
        }
    }
}

pub fn control_at(doc: &BaseDocument, x: f32, y: f32) -> Option<SelectionControl> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(local_name!("id")) {
            match id {
                SELECTION_COPY_ID => return Some(SelectionControl::Copy),
                SELECTION_FIND_ID => return Some(SelectionControl::FindText),
                SELECTION_MENU_ID => return Some(SelectionControl::Menu),
                _ => {}
            }
        }
        current = node.parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    #[test]
    fn shows_and_hides_at_pointer_position() {
        let mut doc = HtmlDocument::from_html(
            r#"<!doctype html><html><body>
                <div id="newepub-selection-menu" style="display:none">
                    <button id="newepub-selection-copy">Copy</button>
                    <button id="newepub-selection-find">Find this text</button>
                </div>
            </body></html>"#,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        );
        doc.resolve_at_time_origin();
        let mut menu = SelectionMenuState::new(&doc);
        assert!(!menu.is_open());

        menu.show(&mut doc, 120.0, 130.0);
        assert!(menu.is_open());
        doc.resolve_at_time_origin();
        let menu_id = doc.get_element_by_id(SELECTION_MENU_ID).unwrap();
        let rect = doc.get_client_bounding_rect(menu_id).unwrap();
        assert!(
            control_at(
                &doc,
                (rect.x + rect.width / 2.0) as f32,
                (rect.y + rect.height / 2.0) as f32
            )
            .is_some()
        );

        menu.close(&mut doc);
        assert!(!menu.is_open());
    }
}
