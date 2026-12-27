//! Host-side native-style menu bar state and hit testing.
//!
//! The menu is part of the generated page so it shares Blitz's layout and
//! painting. Clicks and keyboard shortcuts are routed by the Rust host, which
//! owns the popup visibility, dark-mode class, and zoom actions.

use blitz_dom::{BaseDocument, NodeId, local_name, qual_name};

pub const MENU_BAR_HEIGHT: f64 = 30.0;
pub const MENU_BAR_ID: &str = "newepub-menubar";
pub const HISTORY_BACK_ID: &str = "newepub-history-back";
pub const HISTORY_FORWARD_ID: &str = "newepub-history-forward";
pub const MENU_VIEW_ID: &str = "newepub-menu-view";
pub const MENU_VIEW_POPUP_ID: &str = "newepub-menu-view-popup";
pub const MENU_FILE_ID: &str = "newepub-menu-file";
pub const MENU_FILE_POPUP_ID: &str = "newepub-menu-file-popup";
pub const MENU_OPEN_ID: &str = "newepub-menu-open";
pub const MENU_EDIT_ID: &str = "newepub-menu-edit";
pub const MENU_EDIT_POPUP_ID: &str = "newepub-menu-edit-popup";
pub const MENU_DARK_ID: &str = "newepub-menu-dark";
pub const MENU_DARK_LABEL_ID: &str = "newepub-menu-dark-label";
pub const MENU_ZOOM_IN_ID: &str = "newepub-menu-zoom-in";
pub const MENU_ZOOM_OUT_ID: &str = "newepub-menu-zoom-out";
pub const MENU_ZOOM_RESET_ID: &str = "newepub-menu-zoom-reset";
pub const MENU_FULLSCREEN_ID: &str = "newepub-menu-fullscreen";
pub const MENU_FULLSCREEN_LABEL_ID: &str = "newepub-menu-fullscreen-label";
pub const MENU_FIND_ID: &str = "newepub-menu-find";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuControl {
    Bar,
    HistoryBack,
    HistoryForward,
    File,
    Edit,
    View,
    Popup,
    Open,
    DarkMode,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Fullscreen,
    Find,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenMenu {
    File,
    View,
    Edit,
}

pub struct MenuState {
    view_id: Option<NodeId>,
    view_popup_id: Option<NodeId>,
    file_id: Option<NodeId>,
    file_popup_id: Option<NodeId>,
    edit_id: Option<NodeId>,
    edit_popup_id: Option<NodeId>,
    dark_label_id: Option<NodeId>,
    fullscreen_id: Option<NodeId>,
    fullscreen_label_id: Option<NodeId>,
    open: Option<OpenMenu>,
    dark: bool,
}

impl MenuState {
    pub fn new(doc: &mut BaseDocument, dark: bool) -> Self {
        let mut state = Self {
            view_id: doc.get_element_by_id(MENU_VIEW_ID),
            view_popup_id: doc.get_element_by_id(MENU_VIEW_POPUP_ID),
            file_id: doc.get_element_by_id(MENU_FILE_ID),
            file_popup_id: doc.get_element_by_id(MENU_FILE_POPUP_ID),
            edit_id: doc.get_element_by_id(MENU_EDIT_ID),
            edit_popup_id: doc.get_element_by_id(MENU_EDIT_POPUP_ID),
            dark_label_id: doc.get_element_by_id(MENU_DARK_LABEL_ID),
            fullscreen_id: doc.get_element_by_id(MENU_FULLSCREEN_ID),
            fullscreen_label_id: doc.get_element_by_id(MENU_FULLSCREEN_LABEL_ID),
            open: None,
            dark: false,
        };
        if dark {
            state.toggle_dark(doc);
        }
        state
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn is_dark(&self) -> bool {
        self.dark
    }

    pub fn toggle_file(&mut self, doc: &mut BaseDocument) {
        self.toggle_menu(doc, OpenMenu::File);
    }

    pub fn toggle_view(&mut self, doc: &mut BaseDocument) {
        self.toggle_menu(doc, OpenMenu::View);
    }

    pub fn toggle_edit(&mut self, doc: &mut BaseDocument) {
        self.toggle_menu(doc, OpenMenu::Edit);
    }

    fn toggle_menu(&mut self, doc: &mut BaseDocument, menu: OpenMenu) {
        let open = if self.open == Some(menu) {
            None
        } else {
            Some(menu)
        };
        self.show_menu(doc, open);
    }

    fn show_menu(&mut self, doc: &mut BaseDocument, open: Option<OpenMenu>) {
        if self.open == open {
            return;
        }
        self.open = open;
        let file_visible = open == Some(OpenMenu::File);
        let view_visible = open == Some(OpenMenu::View);
        let edit_visible = open == Some(OpenMenu::Edit);
        if let Some(popup_id) = self.file_popup_id {
            doc.set_style_property(
                popup_id,
                "display",
                if file_visible { "block" } else { "none" },
            );
        }
        if let Some(popup_id) = self.view_popup_id {
            doc.set_style_property(
                popup_id,
                "display",
                if view_visible { "block" } else { "none" },
            );
        }
        if let Some(popup_id) = self.edit_popup_id {
            doc.set_style_property(
                popup_id,
                "display",
                if edit_visible { "block" } else { "none" },
            );
        }
        if let Some(file_id) = self.file_id {
            let mut mutations = doc.mutate();
            mutations.set_attribute(
                file_id,
                qual_name!("aria-expanded"),
                if file_visible { "true" } else { "false" },
            );
            mutations.flush();
        }
        if let Some(view_id) = self.view_id {
            let mut mutations = doc.mutate();
            mutations.set_attribute(
                view_id,
                qual_name!("aria-expanded"),
                if view_visible { "true" } else { "false" },
            );
            mutations.flush();
        }
        if let Some(edit_id) = self.edit_id {
            let mut mutations = doc.mutate();
            mutations.set_attribute(
                edit_id,
                qual_name!("aria-expanded"),
                if edit_visible { "true" } else { "false" },
            );
            mutations.flush();
        }
    }

    pub fn close(&mut self, doc: &mut BaseDocument) {
        self.show_menu(doc, None);
    }

    pub fn set_fullscreen_state(&mut self, doc: &mut BaseDocument, active: bool) {
        let label = if active {
            "✓ Fullscreen"
        } else {
            "Fullscreen"
        };
        let label_id = self.fullscreen_label_id;
        let text_id = label_id.and_then(|id| {
            doc.get_node(id)
                .and_then(|node| node.children.first().copied())
                .filter(|child| doc.get_node(*child).is_some_and(|node| node.is_text_node()))
        });
        let fullscreen_id = self.fullscreen_id;
        let mut mutations = doc.mutate();
        if let Some(fullscreen_id) = fullscreen_id {
            mutations.set_attribute(
                fullscreen_id,
                qual_name!("class"),
                if active { "is-active" } else { "" },
            );
            mutations.set_attribute(
                fullscreen_id,
                qual_name!("aria-checked"),
                if active { "true" } else { "false" },
            );
        }
        if let Some(label_id) = label_id {
            if let Some(text_id) = text_id {
                mutations.set_node_text(text_id, label);
            } else {
                let text_node = mutations.create_text_node(label);
                mutations.replace_children(label_id, &[text_node]);
            }
        }
        mutations.flush();
    }

    pub fn toggle_dark(&mut self, doc: &mut BaseDocument) {
        self.dark = !self.dark;
        let root_id = doc.root_element().id;
        let label = if self.dark {
            "✓ Dark mode"
        } else {
            "Dark mode"
        };
        let label_id = self.dark_label_id;
        let text_id = label_id.and_then(|id| {
            doc.get_node(id)
                .and_then(|node| node.children.first().copied())
                .filter(|child| doc.get_node(*child).is_some_and(|node| node.is_text_node()))
        });
        let dark_id = doc.get_element_by_id(MENU_DARK_ID);

        let mut mutations = doc.mutate();
        mutations.set_attribute(
            root_id,
            qual_name!("class"),
            if self.dark { "newepub-dark" } else { "" },
        );
        if let Some(dark_id) = dark_id {
            mutations.set_attribute(
                dark_id,
                qual_name!("class"),
                if self.dark { "is-active" } else { "" },
            );
            mutations.set_attribute(
                dark_id,
                qual_name!("aria-checked"),
                if self.dark { "true" } else { "false" },
            );
        }
        if let Some(label_id) = label_id {
            if let Some(text_id) = text_id {
                mutations.set_node_text(text_id, label);
            } else {
                let text_node = mutations.create_text_node(label);
                mutations.replace_children(label_id, &[text_node]);
            }
        }
        mutations.flush();
    }
}

pub fn control_at(doc: &BaseDocument, x: f32, y: f32) -> Option<MenuControl> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(local_name!("id")) {
            let control = match id {
                HISTORY_BACK_ID => Some(MenuControl::HistoryBack),
                HISTORY_FORWARD_ID => Some(MenuControl::HistoryForward),
                MENU_FILE_ID => Some(MenuControl::File),
                MENU_EDIT_ID => Some(MenuControl::Edit),
                MENU_VIEW_ID => Some(MenuControl::View),
                MENU_FILE_POPUP_ID | MENU_VIEW_POPUP_ID | MENU_EDIT_POPUP_ID => {
                    Some(MenuControl::Popup)
                }
                MENU_OPEN_ID => Some(MenuControl::Open),
                MENU_DARK_ID => Some(MenuControl::DarkMode),
                MENU_ZOOM_IN_ID => Some(MenuControl::ZoomIn),
                MENU_ZOOM_OUT_ID => Some(MenuControl::ZoomOut),
                MENU_ZOOM_RESET_ID => Some(MenuControl::ZoomReset),
                MENU_FULLSCREEN_ID => Some(MenuControl::Fullscreen),
                MENU_FIND_ID => Some(MenuControl::Find),
                MENU_BAR_ID => Some(MenuControl::Bar),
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

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    fn document() -> HtmlDocument {
        HtmlDocument::from_html(
            r#"<!doctype html><html><body>
                <div id="newepub-menubar">
                    <button id="newepub-menu-file" aria-expanded="false">File</button>
                    <div id="newepub-menu-file-popup" style="display:none">
                        <button id="newepub-menu-open">Open</button>
                    </div>
                    <button id="newepub-menu-view" aria-expanded="false">View</button>
                    <div id="newepub-menu-view-popup" style="display:none">
                        <button id="newepub-menu-fullscreen" aria-checked="false"><span id="newepub-menu-fullscreen-label">Fullscreen</span></button>
                        <button id="newepub-menu-dark" aria-checked="false"><span id="newepub-menu-dark-label">Dark mode</span></button>
                    </div>
                    <button id="newepub-menu-edit" aria-expanded="false">Edit</button>
                    <div id="newepub-menu-edit-popup" style="display:none">
                        <button id="newepub-menu-find">Find</button>
                    </div>
                </div>
            </body></html>"#,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        )
    }

    #[test]
    fn opens_popups_and_toggles_dark_mode() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut menu = MenuState::new(&mut doc, false);
        assert!(!menu.is_open());

        menu.toggle_file(&mut doc);
        assert!(menu.is_open());
        doc.resolve_at_time_origin();
        let file_popup = doc.get_element_by_id(MENU_FILE_POPUP_ID).unwrap();
        assert_eq!(doc.resolved_style_value(file_popup, "display"), "block");

        menu.toggle_view(&mut doc);
        assert!(menu.is_open());
        doc.resolve_at_time_origin();
        assert_eq!(doc.resolved_style_value(file_popup, "display"), "none");
        let popup = doc.get_element_by_id(MENU_VIEW_POPUP_ID).unwrap();
        assert_eq!(doc.resolved_style_value(popup, "display"), "block");

        menu.toggle_edit(&mut doc);
        doc.resolve_at_time_origin();
        assert_eq!(doc.resolved_style_value(popup, "display"), "none");
        let edit_popup = doc.get_element_by_id(MENU_EDIT_POPUP_ID).unwrap();
        assert_eq!(doc.resolved_style_value(edit_popup, "display"), "block");

        menu.toggle_dark(&mut doc);
        let root = doc.root_element().id;
        assert_eq!(
            doc.get_node(root)
                .and_then(|node| node.attr(local_name!("class"))),
            Some("newepub-dark")
        );
        let dark = doc.get_element_by_id(MENU_DARK_ID).unwrap();
        assert_eq!(
            doc.get_node(dark)
                .and_then(|node| node.attr(local_name!("class"))),
            Some("is-active")
        );
        assert_eq!(
            doc.get_node(dark)
                .map(|node| node.text_content())
                .as_deref(),
            Some("✓ Dark mode")
        );

        menu.toggle_dark(&mut doc);
        assert_eq!(
            doc.get_node(root)
                .and_then(|node| node.attr(local_name!("class"))),
            Some("")
        );
        assert_eq!(
            doc.get_node(dark)
                .map(|node| node.text_content())
                .as_deref(),
            Some("Dark mode")
        );

        menu.set_fullscreen_state(&mut doc, true);
        let fullscreen = doc.get_element_by_id(MENU_FULLSCREEN_ID).unwrap();
        assert_eq!(
            doc.get_node(fullscreen)
                .and_then(|node| node.attr(local_name!("aria-checked"))),
            Some("true")
        );
        assert_eq!(
            doc.get_node(fullscreen)
                .map(|node| node.text_content())
                .as_deref(),
            Some("✓ Fullscreen")
        );

        menu.close(&mut doc);
        assert!(!menu.is_open());
    }

    #[test]
    fn starts_with_persisted_dark_mode() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let menu = MenuState::new(&mut doc, true);
        assert!(menu.is_dark());
        let root = doc.root_element().id;
        assert_eq!(
            doc.get_node(root)
                .and_then(|node| node.attr(local_name!("class"))),
            Some("newepub-dark")
        );
        let dark = doc.get_element_by_id(MENU_DARK_ID).unwrap();
        assert_eq!(
            doc.get_node(dark)
                .map(|node| node.text_content())
                .as_deref(),
            Some("✓ Dark mode")
        );
    }
}
