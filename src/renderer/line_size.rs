//! Modal dialog for editing the maximum reading line length.

use blitz_dom::{BaseDocument, NodeId, local_name, qual_name};

pub const LINE_SIZE_BACKDROP_ID: &str = "newepub-line-size-backdrop";
pub const LINE_SIZE_DIALOG_ID: &str = "newepub-line-size-dialog";
pub const LINE_SIZE_INPUT_ID: &str = "newepub-line-size-input";
pub const LINE_SIZE_APPLY_ID: &str = "newepub-line-size-apply";
pub const LINE_SIZE_CANCEL_ID: &str = "newepub-line-size-cancel";
pub const LINE_SIZE_ERROR_ID: &str = "newepub-line-size-error";
pub const MIN_LINE_LENGTH: u32 = 20;
pub const MAX_LINE_LENGTH: u32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineSizeControl {
    Input,
    Apply,
    Cancel,
    Dialog,
    Backdrop,
}

pub struct LineSizeDialogState {
    backdrop_id: Option<NodeId>,
    dialog_id: Option<NodeId>,
    input_id: Option<NodeId>,
    error_id: Option<NodeId>,
    open: bool,
}

impl LineSizeDialogState {
    pub fn new(doc: &BaseDocument) -> Self {
        Self {
            backdrop_id: doc.get_element_by_id(LINE_SIZE_BACKDROP_ID),
            dialog_id: doc.get_element_by_id(LINE_SIZE_DIALOG_ID),
            input_id: doc.get_element_by_id(LINE_SIZE_INPUT_ID),
            error_id: doc.get_element_by_id(LINE_SIZE_ERROR_ID),
            open: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn input_is_focused(&self, doc: &BaseDocument) -> bool {
        let Some(input_id) = self.input_id else {
            return false;
        };
        doc.get_focussed_node_id() == Some(input_id)
    }

    pub fn open(&mut self, doc: &mut BaseDocument, current: u32) {
        if let Some(backdrop_id) = self.backdrop_id {
            doc.set_style_property(backdrop_id, "display", "block");
        }
        if let Some(dialog_id) = self.dialog_id {
            doc.set_style_property(dialog_id, "display", "block");
        }
        set_error(doc, self.error_id, "");
        if let Some(input_id) = self.input_id {
            let text = current.to_string();
            let has_editor = doc
                .get_node(input_id)
                .and_then(|node| node.element_data())
                .and_then(|element| element.text_input_data())
                .is_some();
            {
                let mut mutations = doc.mutate();
                mutations.set_attribute(input_id, qual_name!("value"), &text);
                mutations.flush();
            }
            let _ = doc.set_focus_to(input_id);
            if has_editor {
                doc.with_text_input(input_id, |mut driver| {
                    driver.select_all();
                });
            }
        }
        self.open = true;
    }

    pub fn close(&mut self, doc: &mut BaseDocument) {
        if !self.open {
            return;
        }
        self.open = false;
        set_error(doc, self.error_id, "");
        if self.input_is_focused(doc) {
            doc.clear_focus();
        }
        if let Some(backdrop_id) = self.backdrop_id {
            doc.set_style_property(backdrop_id, "display", "none");
        }
        if let Some(dialog_id) = self.dialog_id {
            doc.set_style_property(dialog_id, "display", "none");
        }
    }

    pub fn read_value(&self, doc: &BaseDocument) -> String {
        let Some(input_id) = self.input_id else {
            return String::new();
        };
        doc.get_node(input_id)
            .and_then(|node| node.element_data())
            .and_then(|el| el.text_input_data())
            .map(|input| input.editor.raw_text().to_string())
            .unwrap_or_default()
    }

    pub fn show_error(&mut self, doc: &mut BaseDocument, message: &str) {
        set_error(doc, self.error_id, message);
    }
}

pub fn control_at(doc: &BaseDocument, x: f32, y: f32) -> Option<LineSizeControl> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(local_name!("id")) {
            let control = match id {
                LINE_SIZE_INPUT_ID => Some(LineSizeControl::Input),
                LINE_SIZE_APPLY_ID => Some(LineSizeControl::Apply),
                LINE_SIZE_CANCEL_ID => Some(LineSizeControl::Cancel),
                LINE_SIZE_DIALOG_ID => Some(LineSizeControl::Dialog),
                LINE_SIZE_BACKDROP_ID => Some(LineSizeControl::Backdrop),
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

pub fn parse_line_length(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "Enter a number from {MIN_LINE_LENGTH} to {MAX_LINE_LENGTH}."
        ));
    }
    let value: u32 = trimmed
        .parse()
        .map_err(|_| format!("Enter a number from {MIN_LINE_LENGTH} to {MAX_LINE_LENGTH}."))?;
    if !(MIN_LINE_LENGTH..=MAX_LINE_LENGTH).contains(&value) {
        return Err(format!(
            "Enter a number from {MIN_LINE_LENGTH} to {MAX_LINE_LENGTH}."
        ));
    }
    Ok(value)
}

pub fn apply_line_length(doc: &mut BaseDocument, chars: u32) {
    let Some(body_id) = doc.find_body_node().map(|node| node.id) else {
        return;
    };
    let mut mutations = doc.mutate();
    mutations.set_attribute(
        body_id,
        qual_name!("style"),
        &format!("max-width: {chars}ch !important;"),
    );
    mutations.flush();
}

fn set_error(doc: &mut BaseDocument, error_id: Option<NodeId>, message: &str) {
    let Some(error_id) = error_id else {
        return;
    };
    let existing = doc
        .get_node(error_id)
        .and_then(|node| node.children.first().copied())
        .filter(|child| doc.get_node(*child).is_some_and(|node| node.is_text_node()));
    if let Some(text_node) = existing {
        let mut mutations = doc.mutate();
        mutations.set_node_text(text_node, message);
        mutations.flush();
    } else if !message.is_empty() {
        let mut mutations = doc.mutate();
        let text_node = mutations.create_text_node(message);
        mutations.append_children(error_id, &[text_node]);
        mutations.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    fn document() -> HtmlDocument {
        HtmlDocument::from_html(
            r#"<!doctype html><html><body data-newepub-book="true">
                <div id="newepub-line-size-backdrop" style="display:none"></div>
                <div id="newepub-line-size-dialog" style="display:none">
                    <input id="newepub-line-size-input" type="text">
                    <div id="newepub-line-size-error"></div>
                    <button id="newepub-line-size-cancel">Cancel</button>
                    <button id="newepub-line-size-apply">Apply</button>
                </div>
            </body></html>"#,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        )
    }

    #[test]
    fn validates_line_lengths() {
        assert_eq!(parse_line_length("66"), Ok(66));
        assert_eq!(parse_line_length(" 48 "), Ok(48));
        assert!(parse_line_length("abc").is_err());
        assert!(parse_line_length("5").is_err());
        assert!(parse_line_length("500").is_err());
    }

    #[test]
    fn opens_with_current_value_and_applies_to_body() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut dialog = LineSizeDialogState::new(&doc);
        dialog.open(&mut doc, 66);
        doc.resolve_at_time_origin();
        assert!(dialog.is_open());
        assert!(dialog.input_is_focused(&doc));
        assert_eq!(dialog.read_value(&doc), "66");

        let value = parse_line_length(&dialog.read_value(&doc)).unwrap();
        apply_line_length(&mut doc, value);
        let body = doc.find_body_node().unwrap().id;
        assert_eq!(
            doc.get_node(body)
                .and_then(|node| node.attr(local_name!("style"))),
            Some("max-width: 66ch !important;")
        );

        dialog.show_error(&mut doc, "error");
        assert_eq!(
            doc.get_node(doc.get_element_by_id(LINE_SIZE_ERROR_ID).unwrap())
                .unwrap()
                .text_content(),
            "error"
        );
        dialog.close(&mut doc);
        assert!(!dialog.is_open());
    }
}
