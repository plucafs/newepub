//! Host-side mouse text selection for the book text.
//!
//! Blitz's default selection starts on any mouse button and only implements
//! plain drags for non-input text. The reader owns selection gestures so that
//! right/middle buttons never alter selection and repeated clicks select
//! progressively larger units (word, paragraph, chapter).

use std::cmp::Ordering;
use std::time::Duration;

use blitz_dom::traversal::TreeTraverser;
use blitz_dom::{BaseDocument, NodeId};
use blitz_traits::events::{BlitzPointerEvent, BlitzPointerId};
use blitz_traits::time::Timestamp;
use keyboard_types::Modifiers;
use unicode_segmentation::UnicodeSegmentation;

use super::menu::MENU_BAR_HEIGHT;

const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(500);
const MULTI_CLICK_DISTANCE: f32 = 4.0;
const DRAG_THRESHOLD: f64 = 2.5;
const EDGE_SCROLL_ZONE: f64 = 48.0;
const MAX_EDGE_SCROLL_SPEED: f64 = 900.0;

const BLOCK_TAGS: &[&str] = &[
    "p",
    "li",
    "blockquote",
    "dd",
    "dt",
    "pre",
    "figcaption",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "td",
    "th",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextPoint {
    pub node: NodeId,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRange {
    pub anchor: TextPoint,
    pub focus: TextPoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectionUnit {
    Character,
    Word,
    Paragraph,
    Chapter,
}

struct ClickRecord {
    pointer_id: BlitzPointerId,
    timestamp: Timestamp,
    x: f32,
    y: f32,
    count: u8,
}

struct ActiveGesture {
    pointer_id: BlitzPointerId,
    anchor: TextPoint,
    base_unit: Option<TextRange>,
    unit: SelectionUnit,
    press_x: f64,
    press_y: f64,
    last_x: f64,
    last_y: f64,
    focus: TextPoint,
    dragging: bool,
}

#[derive(Default)]
pub struct TextSelectionState {
    gesture: Option<ActiveGesture>,
    last_click: Option<ClickRecord>,
    last_anchor: Option<TextPoint>,
    right_pointer: Option<BlitzPointerId>,
}

impl TextSelectionState {
    pub fn begin_left(
        &mut self,
        doc: &mut BaseDocument,
        pointer: &BlitzPointerEvent,
        timestamp: Timestamp,
        allow: bool,
    ) -> bool {
        if !allow || !pointer.is_mouse() {
            self.last_click = None;
            self.last_anchor = None;
            return false;
        }
        let x = pointer.client_x();
        let y = pointer.client_y();
        let Some((node, offset)) = doc.find_text_position(x, y) else {
            doc.clear_text_selection();
            self.gesture = None;
            self.last_click = None;
            self.last_anchor = None;
            return false;
        };
        let point = TextPoint {
            node,
            offset: clamp_offset(doc, node, offset),
        };
        if pointer.mods.contains(Modifiers::SHIFT)
            && let Some(anchor) = self.last_anchor
        {
            let range = TextRange {
                anchor,
                focus: point,
            };
            set_selection(doc, range);
            self.gesture = Some(ActiveGesture {
                pointer_id: pointer.id,
                anchor,
                base_unit: None,
                unit: SelectionUnit::Character,
                press_x: f64::from(x),
                press_y: f64::from(y),
                last_x: f64::from(x),
                last_y: f64::from(y),
                focus: point,
                dragging: false,
            });
            self.last_click = None;
            return true;
        }

        let count = self.next_click_count(pointer, timestamp);
        let unit = match count {
            1 => SelectionUnit::Character,
            2 => SelectionUnit::Word,
            3 => SelectionUnit::Paragraph,
            _ => SelectionUnit::Chapter,
        };
        let base_range = if unit == SelectionUnit::Character {
            None
        } else {
            Some(unit_range(doc, point, unit).unwrap_or(TextRange {
                anchor: point,
                focus: point,
            }))
        };
        let range = base_range.unwrap_or(TextRange {
            anchor: point,
            focus: point,
        });
        set_selection(doc, range);
        self.last_anchor = Some(if unit == SelectionUnit::Character {
            point
        } else {
            range.anchor
        });
        self.gesture = Some(ActiveGesture {
            pointer_id: pointer.id,
            anchor: point,
            base_unit: base_range,
            unit,
            press_x: f64::from(x),
            press_y: f64::from(y),
            last_x: f64::from(x),
            last_y: f64::from(y),
            focus: range.focus,
            dragging: false,
        });
        true
    }

    fn next_click_count(&mut self, pointer: &BlitzPointerEvent, timestamp: Timestamp) -> u8 {
        let x = pointer.client_x();
        let y = pointer.client_y();
        let count = match &self.last_click {
            Some(previous)
                if previous.pointer_id == pointer.id
                    && timestamp.saturating_duration_since(previous.timestamp)
                        <= MULTI_CLICK_INTERVAL
                    && (previous.x - x).abs() <= MULTI_CLICK_DISTANCE
                    && (previous.y - y).abs() <= MULTI_CLICK_DISTANCE =>
            {
                previous.count.saturating_add(1).min(4)
            }
            _ => 1,
        };
        self.last_click = Some(ClickRecord {
            pointer_id: pointer.id,
            timestamp,
            x,
            y,
            count,
        });
        count
    }

    pub fn pointer_move(&mut self, doc: &mut BaseDocument, pointer: &BlitzPointerEvent) -> bool {
        let Some(gesture) = self.gesture.as_mut() else {
            return false;
        };
        if gesture.pointer_id != pointer.id {
            return false;
        }
        let x = f64::from(pointer.client_x());
        let y = f64::from(pointer.client_y());
        gesture.last_x = x;
        gesture.last_y = y;
        if !gesture.dragging {
            if (x - gesture.press_x).abs() <= DRAG_THRESHOLD
                && (y - gesture.press_y).abs() <= DRAG_THRESHOLD
            {
                return true;
            }
            gesture.dragging = true;
        }
        let point = text_point_near(doc, x as f32, y as f32, gesture.focus);
        let unit = gesture.unit;
        let anchor = gesture.anchor;
        let base_unit = gesture.base_unit;
        let focus = apply_drag_selection(doc, unit, anchor, base_unit, point);
        if let Some(gesture) = self.gesture.as_mut() {
            gesture.focus = focus;
        }
        true
    }

    pub fn end_left(&mut self, pointer_id: BlitzPointerId) -> bool {
        let Some(gesture) = self.gesture.as_ref() else {
            return false;
        };
        if gesture.pointer_id != pointer_id {
            return false;
        }
        self.gesture = None;
        true
    }

    pub fn cancel_left(&mut self, doc: &mut BaseDocument, pointer_id: BlitzPointerId) -> bool {
        let Some(gesture) = self.gesture.as_ref() else {
            return false;
        };
        if gesture.pointer_id != pointer_id {
            return false;
        }
        self.gesture = None;
        doc.clear_text_selection();
        self.last_anchor = None;
        true
    }

    pub fn begin_right(&mut self, pointer_id: BlitzPointerId) {
        self.gesture = None;
        self.right_pointer = Some(pointer_id);
        self.last_click = None;
    }

    pub fn right_is_active(&self, pointer_id: BlitzPointerId) -> bool {
        self.right_pointer == Some(pointer_id)
    }

    pub fn end_right(&mut self, pointer_id: BlitzPointerId) -> bool {
        if self.right_pointer == Some(pointer_id) {
            self.right_pointer = None;
            true
        } else {
            false
        }
    }

    pub fn cancel_right(&mut self, pointer_id: BlitzPointerId) -> bool {
        self.end_right(pointer_id)
    }

    pub fn reset_click_chain(&mut self) {
        self.last_click = None;
        self.last_anchor = None;
    }

    pub fn active_pointer(&self) -> Option<BlitzPointerId> {
        self.gesture.as_ref().map(|gesture| gesture.pointer_id)
    }

    pub fn scroll_velocity(&self, viewport_height: f64) -> f64 {
        let Some(gesture) = self.gesture.as_ref() else {
            return 0.0;
        };
        if !gesture.dragging {
            return 0.0;
        }
        let top = MENU_BAR_HEIGHT + EDGE_SCROLL_ZONE;
        let bottom = viewport_height - EDGE_SCROLL_ZONE;
        if gesture.last_y < top {
            let depth = (top - gesture.last_y).clamp(0.0, EDGE_SCROLL_ZONE);
            -MAX_EDGE_SCROLL_SPEED * depth / EDGE_SCROLL_ZONE
        } else if gesture.last_y > bottom {
            let depth = (gesture.last_y - bottom).clamp(0.0, EDGE_SCROLL_ZONE);
            MAX_EDGE_SCROLL_SPEED * depth / EDGE_SCROLL_ZONE
        } else {
            0.0
        }
    }

    pub fn extend_after_scroll(&mut self, doc: &mut BaseDocument) {
        let Some(gesture) = self.gesture.as_mut() else {
            return;
        };
        if !gesture.dragging {
            return;
        }
        let x = gesture.last_x as f32;
        let y = gesture.last_y as f32;
        let point = text_point_near(doc, x, y, gesture.focus);
        let unit = gesture.unit;
        let anchor = gesture.anchor;
        let base_unit = gesture.base_unit;
        let focus = apply_drag_selection(doc, unit, anchor, base_unit, point);
        if let Some(gesture) = self.gesture.as_mut() {
            gesture.focus = focus;
        }
    }

    pub fn clear(&mut self, doc: &mut BaseDocument) {
        self.gesture = None;
        self.last_click = None;
        self.last_anchor = None;
        doc.clear_text_selection();
    }

    pub fn select_chapter_at(&mut self, doc: &mut BaseDocument, x: f32, y: f32) -> bool {
        let Some((node, offset)) = doc.find_text_position(x, y) else {
            return false;
        };
        let point = TextPoint {
            node,
            offset: clamp_offset(doc, node, offset),
        };
        let Some(range) = chapter_range(doc, point) else {
            return false;
        };
        self.set_external_range(doc, range);
        true
    }

    pub fn select_all_chapters(&mut self, doc: &mut BaseDocument) -> bool {
        let sections: Vec<NodeId> = doc
            .query_selector_all("section[data-newepub-chapter]")
            .map(|sections| sections.into_iter().collect())
            .unwrap_or_default();
        let mut roots = Vec::new();
        for section in sections {
            for node_id in TreeTraverser::new_with_root(doc, section) {
                if inline_text(doc, node_id).is_some() {
                    roots.push(node_id);
                }
            }
        }
        let Some(&first) = roots.first() else {
            return false;
        };
        let Some(&last) = roots.last() else {
            return false;
        };
        let Some(last_text) = inline_text(doc, last) else {
            return false;
        };
        let range = TextRange {
            anchor: TextPoint {
                node: first,
                offset: 0,
            },
            focus: TextPoint {
                node: last,
                offset: last_text.len(),
            },
        };
        self.set_external_range(doc, range);
        true
    }

    fn set_external_range(&mut self, doc: &mut BaseDocument, range: TextRange) {
        set_selection(doc, range);
        self.gesture = None;
        self.last_click = None;
        self.last_anchor = Some(range.anchor);
    }
}

fn apply_drag_selection(
    doc: &mut BaseDocument,
    unit: SelectionUnit,
    anchor: TextPoint,
    base_unit: Option<TextRange>,
    point: TextPoint,
) -> TextPoint {
    let range = match unit {
        SelectionUnit::Character => TextRange {
            anchor,
            focus: point,
        },
        _ => {
            let current = unit_range(doc, point, unit).unwrap_or(TextRange {
                anchor: point,
                focus: point,
            });
            let base = base_unit.unwrap_or(TextRange {
                anchor: point,
                focus: point,
            });
            if compare_text_points(doc, current.anchor, base.anchor) == Ordering::Less {
                TextRange {
                    anchor: base.focus,
                    focus: current.anchor,
                }
            } else {
                TextRange {
                    anchor: base.anchor,
                    focus: current.focus,
                }
            }
        }
    };
    set_selection(doc, range);
    range.focus
}

fn set_selection(doc: &mut BaseDocument, range: TextRange) {
    doc.set_text_selection(
        range.anchor.node,
        range.anchor.offset,
        range.focus.node,
        range.focus.offset,
    );
}

fn inline_text(doc: &BaseDocument, node_id: NodeId) -> Option<&str> {
    doc.get_node(node_id)?
        .element_data()?
        .inline_layout_data
        .as_ref()
        .map(|layout| layout.text.as_str())
}

fn clamp_offset(doc: &BaseDocument, node_id: NodeId, offset: usize) -> usize {
    let Some(text) = inline_text(doc, node_id) else {
        return 0;
    };
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn unit_range(doc: &BaseDocument, point: TextPoint, unit: SelectionUnit) -> Option<TextRange> {
    match unit {
        SelectionUnit::Character => Some(TextRange {
            anchor: point,
            focus: point,
        }),
        SelectionUnit::Word => word_range(doc, point),
        SelectionUnit::Paragraph => paragraph_range(doc, point),
        SelectionUnit::Chapter => chapter_range(doc, point),
    }
}

fn word_range(doc: &BaseDocument, point: TextPoint) -> Option<TextRange> {
    let text = inline_text(doc, point.node)?;
    let offset = point.offset.min(text.len());
    let boundaries: Vec<(usize, &str)> = text.split_word_bound_indices().collect();
    let segments: Vec<(usize, usize, bool)> = boundaries
        .iter()
        .enumerate()
        .map(|(index, &(start, segment))| {
            let end = boundaries
                .get(index + 1)
                .map(|(next, _)| *next)
                .unwrap_or(text.len());
            (start, end, segment.chars().any(char::is_alphanumeric))
        })
        .collect();
    let selected = segments.iter().position(|&(start, end, _)| {
        (offset >= start && offset < end) || (offset == text.len() && end == text.len())
    })?;
    let chosen = if segments[selected].2 {
        Some(selected)
    } else {
        segments[selected + 1..]
            .iter()
            .position(|segment| segment.2)
            .map(|relative| selected + 1 + relative)
            .or_else(|| segments[..selected].iter().rposition(|segment| segment.2))
    }?;
    let (start, end, _) = segments[chosen];
    Some(TextRange {
        anchor: TextPoint {
            node: point.node,
            offset: start,
        },
        focus: TextPoint {
            node: point.node,
            offset: end,
        },
    })
}

fn paragraph_range(doc: &BaseDocument, point: TextPoint) -> Option<TextRange> {
    if let Some(block) = nearest_block_ancestor(doc, point.node)
        && let Some(range) = subtree_text_range(doc, block)
    {
        return Some(range);
    }
    let text = inline_text(doc, point.node)?;
    Some(TextRange {
        anchor: TextPoint {
            node: point.node,
            offset: 0,
        },
        focus: TextPoint {
            node: point.node,
            offset: text.len(),
        },
    })
}

fn chapter_range(doc: &BaseDocument, point: TextPoint) -> Option<TextRange> {
    let section = chapter_section(doc, point.node)?;
    subtree_text_range(doc, section).or_else(|| paragraph_range(doc, point))
}

fn nearest_block_ancestor(doc: &BaseDocument, node_id: NodeId) -> Option<NodeId> {
    let mut current = Some(node_id);
    while let Some(id) = current {
        let node = doc.get_node(id)?;
        if let Some(element) = node.element_data() {
            let name: &str = element.name.local.as_ref();
            if BLOCK_TAGS.contains(&name) {
                return Some(id);
            }
        }
        current = node.parent;
    }
    None
}

fn chapter_section(doc: &BaseDocument, node_id: NodeId) -> Option<NodeId> {
    let mut current = Some(node_id);
    while let Some(id) = current {
        let node = doc.get_node(id)?;
        if let Some(element) = node.element_data() {
            let name: &str = element.name.local.as_ref();
            if name == "section"
                && element.attrs.iter().any(|attr| {
                    let attr_name: &str = attr.name.local.as_ref();
                    attr_name == "data-newepub-chapter"
                })
            {
                return Some(id);
            }
        }
        current = node.parent;
    }
    None
}

fn subtree_text_range(doc: &BaseDocument, root: NodeId) -> Option<TextRange> {
    let mut roots = Vec::new();
    for node_id in TreeTraverser::new_with_root(doc, root) {
        if inline_text(doc, node_id).is_some() {
            roots.push(node_id);
        }
    }
    let first = *roots.first()?;
    let last = *roots.last()?;
    let last_text = inline_text(doc, last)?;
    Some(TextRange {
        anchor: TextPoint {
            node: first,
            offset: 0,
        },
        focus: TextPoint {
            node: last,
            offset: last_text.len(),
        },
    })
}

fn text_point_near(doc: &BaseDocument, x: f32, y: f32, fallback: TextPoint) -> TextPoint {
    if let Some((node, offset)) = doc.find_text_position(x, y) {
        return TextPoint {
            node,
            offset: clamp_offset(doc, node, offset),
        };
    }
    let viewport = doc.viewport().logical_size();
    let mut cx = x.clamp(1.0, f32::from(viewport.0) - 1.0);
    let cy = y.clamp(MENU_BAR_HEIGHT as f32 + 1.0, f32::from(viewport.1) - 1.0);
    if let Some(body_id) = doc.find_body_node().map(|node| node.id)
        && let Some(rect) = super::dom::client_bounding_rect(doc, body_id)
        && rect.width > 2.0
    {
        let left = rect.x as f32 + 1.0;
        let right = (rect.x + rect.width) as f32 - 1.0;
        if right > left {
            cx = cx.clamp(left, right);
        }
    }
    if let Some((node, offset)) = doc.find_text_position(cx, cy) {
        return TextPoint {
            node,
            offset: clamp_offset(doc, node, offset),
        };
    }
    fallback
}

fn compare_text_points(doc: &BaseDocument, a: TextPoint, b: TextPoint) -> Ordering {
    if a.node == b.node {
        return a.offset.cmp(&b.offset);
    }
    let Some(ra) = super::dom::client_bounding_rect(doc, a.node) else {
        return Ordering::Equal;
    };
    let Some(rb) = super::dom::client_bounding_rect(doc, b.node) else {
        return Ordering::Equal;
    };
    if (ra.y - rb.y).abs() > 0.5 {
        ra.y.partial_cmp(&rb.y).unwrap_or(Ordering::Equal)
    } else {
        ra.x.partial_cmp(&rb.x).unwrap_or(Ordering::Equal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;
    use blitz_traits::events::{MouseEventButton, MouseEventButtons, PointerCoords};
    use blitz_traits::shell::{ColorScheme, Viewport};

    fn document() -> HtmlDocument {
        HtmlDocument::from_html(
            r#"<!doctype html><html><body>
                <section data-newepub-chapter="0">
                    <p id="p1">It's a small world.</p>
                    <p id="p2">Second paragraph.</p>
                </section>
                <section data-newepub-chapter="1">
                    <p id="p3">Another chapter.</p>
                </section>
            </body></html>"#,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        )
    }

    #[test]
    fn word_and_paragraph_ranges_are_unicode_aware() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let p1 = doc.get_element_by_id("p1").unwrap();
        let p2 = doc.get_element_by_id("p2").unwrap();
        let p3 = doc.get_element_by_id("p3").unwrap();
        let text = inline_text(&doc, p1).unwrap().to_string();
        let offset = text.find("small").unwrap() + 2;
        let word = word_range(&doc, TextPoint { node: p1, offset }).unwrap();
        assert_eq!(word.anchor.offset, text.find("small").unwrap());
        assert_eq!(
            word.focus.offset,
            text.find("small").unwrap() + "small".len()
        );

        let paragraph = paragraph_range(
            &doc,
            TextPoint {
                node: p1,
                offset: 0,
            },
        )
        .unwrap();
        assert_eq!(paragraph.anchor.node, p1);
        assert_eq!(paragraph.focus.node, p1);
        assert_eq!(paragraph.anchor.offset, 0);
        assert_eq!(paragraph.focus.offset, inline_text(&doc, p1).unwrap().len());

        let chapter = chapter_range(
            &doc,
            TextPoint {
                node: p2,
                offset: 0,
            },
        )
        .unwrap();
        assert_eq!(chapter.anchor.node, p1);
        assert_eq!(chapter.focus.node, p2);

        let other_chapter = chapter_range(
            &doc,
            TextPoint {
                node: p3,
                offset: 0,
            },
        )
        .unwrap();
        assert_eq!(other_chapter.anchor.node, p3);
    }

    #[test]
    fn multi_click_progression_and_click_timeout() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let p1 = doc.get_element_by_id("p1").unwrap();
        let rect = doc.get_client_bounding_rect(p1).unwrap();
        let pointer = BlitzPointerEvent {
            id: BlitzPointerId::MOUSE,
            is_primary: true,
            coords: PointerCoords {
                page_x: 0.0,
                page_y: 0.0,
                screen_x: 0.0,
                screen_y: 0.0,
                client_x: rect.x as f32 + 10.0,
                client_y: rect.y as f32 + 4.0,
            },
            button: MouseEventButton::Main,
            buttons: MouseEventButtons::Primary,
            mods: Modifiers::empty(),
            details: Default::default(),
            element: Default::default(),
            active_pointers: Default::default(),
        };
        let mut state = TextSelectionState::default();
        let t0 = Timestamp::from_duration(Duration::from_millis(100));
        assert!(state.begin_left(&mut doc, &pointer, t0, true));
        assert_eq!(
            state.gesture.as_ref().unwrap().unit,
            SelectionUnit::Character
        );
        state.end_left(pointer.id);
        let t1 = Timestamp::from_duration(Duration::from_millis(350));
        assert!(state.begin_left(&mut doc, &pointer, t1, true));
        assert_eq!(state.gesture.as_ref().unwrap().unit, SelectionUnit::Word);
        assert!(doc.has_text_selection());
        state.end_left(pointer.id);
        let t2 = Timestamp::from_duration(Duration::from_millis(600));
        assert!(state.begin_left(&mut doc, &pointer, t2, true));
        assert_eq!(
            state.gesture.as_ref().unwrap().unit,
            SelectionUnit::Paragraph
        );
        state.end_left(pointer.id);
        let t3 = Timestamp::from_duration(Duration::from_millis(850));
        assert!(state.begin_left(&mut doc, &pointer, t3, true));
        assert_eq!(state.gesture.as_ref().unwrap().unit, SelectionUnit::Chapter);
        state.end_left(pointer.id);
        let t4 = Timestamp::from_duration(Duration::from_millis(2000));
        assert!(state.begin_left(&mut doc, &pointer, t4, true));
        assert_eq!(
            state.gesture.as_ref().unwrap().unit,
            SelectionUnit::Character
        );
    }

    #[test]
    fn right_and_extra_buttons_do_not_mutate_selection() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let p1 = doc.get_element_by_id("p1").unwrap();
        doc.set_text_selection(p1, 0, p1, 4);
        let before = doc.get_text_selection_ranges();
        let mut state = TextSelectionState::default();
        state.begin_right(BlitzPointerId::MOUSE);
        assert!(state.right_is_active(BlitzPointerId::MOUSE));
        assert_eq!(doc.get_text_selection_ranges(), before);
        assert!(state.end_right(BlitzPointerId::MOUSE));
        assert_eq!(doc.get_text_selection_ranges(), before);
        assert!(!state.begin_left(&mut doc, &pointer_at(10.0, 10.0), Timestamp::ZERO, false));
        assert_eq!(doc.get_text_selection_ranges(), before);
    }

    fn pointer_at(x: f32, y: f32) -> BlitzPointerEvent {
        BlitzPointerEvent {
            id: BlitzPointerId::MOUSE,
            is_primary: true,
            coords: PointerCoords {
                page_x: x,
                page_y: y,
                screen_x: x,
                screen_y: y,
                client_x: x,
                client_y: y,
            },
            button: MouseEventButton::Main,
            buttons: MouseEventButtons::Primary,
            mods: Modifiers::empty(),
            details: Default::default(),
            element: Default::default(),
            active_pointers: Default::default(),
        }
    }
}
