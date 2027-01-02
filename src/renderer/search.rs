//! Whole-book find for the merged Blitz document.
//!
//! There is no JavaScript in the reading page, so search is host-side: this
//! module builds a text index over the chapter sections, wraps matches in
//! layout-neutral `<newepub-find>` elements, and owns the find-bar state.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use blitz_dom::traversal::TreeTraverser;
use blitz_dom::{Attribute, BaseDocument, LocalName, NodeId, QualName, ns, qual_name};
use regex::RegexBuilder;

use super::menu::MENU_BAR_HEIGHT;

pub const FIND_BAR_ID: &str = "newepub-find-bar";
pub const FIND_INPUT_ID: &str = "newepub-find-input";
pub const FIND_COUNT_ID: &str = "newepub-find-count";
pub const FIND_PREV_ID: &str = "newepub-find-prev";
pub const FIND_NEXT_ID: &str = "newepub-find-next";
pub const FIND_CASE_ID: &str = "newepub-find-case";
pub const FIND_WORD_ID: &str = "newepub-find-word";
pub const FIND_CLOSE_ID: &str = "newepub-find-close";
pub const FIND_CANCEL_ID: &str = "newepub-find-cancel";
pub const FIND_HISTORY_ID: &str = "newepub-find-history";
pub const FIND_HISTORY_POPUP_ID: &str = "newepub-find-history-popup";
pub const FIND_HISTORY_ITEM_PREFIX: &str = "newepub-find-history-item-";
pub const FIND_HISTORY_DELETE_PREFIX: &str = "newepub-find-history-delete-";
const HISTORY_DELETE_LABEL: &str = "Delete";
const HISTORY_CONFIRM_DELETE_LABEL: &str = "Confirm deletion";
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);
const SEARCH_SLICE: Duration = Duration::from_millis(8);

const SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "textarea", "title", "head", "meta", "link", "base",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindControl {
    Input,
    Prev,
    Next,
    Case,
    Word,
    Close,
    Cancel,
    History,
    HistoryPopup,
    HistoryItem,
    HistoryDelete,
    Bar,
}

pub struct SearchState {
    bar_id: Option<NodeId>,
    input_id: Option<NodeId>,
    count_id: Option<NodeId>,
    case_id: Option<NodeId>,
    word_id: Option<NodeId>,
    cancel_id: Option<NodeId>,
    history_popup_id: Option<NodeId>,
    open: bool,
    history_open: bool,
    confirm_history_delete: Option<usize>,
    cancel_visible: bool,
    job: Option<SearchJob>,
    last_input: String,
    query: String,
    pending_query: Option<String>,
    style_cache: SearchStyleCache,
    case_sensitive: bool,
    whole_word: bool,
    matches: Vec<MatchMarks>,
    active: i32,
    last_count_text: String,
    pub pending_scroll: bool,
    pub dirty: bool,
}

struct MatchMarks {
    fragments: Vec<NodeId>,
}

#[derive(Clone)]
struct IndexUnit {
    index_byte: usize,
    node_id: NodeId,
    node_byte: usize,
    char_len: usize,
}

struct TextIndex {
    text: String,
    units: Vec<IndexUnit>,
}

struct SearchJob {
    query: String,
    case_sensitive: bool,
    whole_word: bool,
    sections: Vec<NodeId>,
    next_section: usize,
    index: TextIndex,
    previous_block: Option<NodeId>,
    last_was_space: bool,
}

#[derive(Default)]
struct SearchStyleCache {
    viewport_key: Option<((u32, u32), f32)>,
    visible: HashMap<NodeId, bool>,
    display: HashMap<NodeId, String>,
    visibility: HashMap<NodeId, String>,
    block: HashMap<NodeId, NodeId>,
}

impl SearchStyleCache {
    fn prepare(&mut self, doc: &BaseDocument) {
        let viewport = doc.viewport();
        let key = (viewport.window_size, viewport.scale());
        if self.viewport_key != Some(key) {
            self.viewport_key = Some(key);
            self.visible.clear();
            self.display.clear();
            self.visibility.clear();
            self.block.clear();
        }
    }
}

#[derive(Clone)]
struct NodeSegment {
    node_id: NodeId,
    start: usize,
    end: usize,
}

impl SearchState {
    pub fn new(doc: &BaseDocument) -> Self {
        Self {
            bar_id: doc.get_element_by_id(FIND_BAR_ID),
            input_id: doc.get_element_by_id(FIND_INPUT_ID),
            count_id: doc.get_element_by_id(FIND_COUNT_ID),
            case_id: doc.get_element_by_id(FIND_CASE_ID),
            word_id: doc.get_element_by_id(FIND_WORD_ID),
            cancel_id: doc.get_element_by_id(FIND_CANCEL_ID),
            history_popup_id: doc.get_element_by_id(FIND_HISTORY_POPUP_ID),
            open: false,
            history_open: false,
            confirm_history_delete: None,
            cancel_visible: false,
            job: None,
            last_input: String::new(),
            query: String::new(),
            pending_query: None,
            style_cache: SearchStyleCache::default(),
            case_sensitive: false,
            whole_word: false,
            matches: Vec::new(),
            active: -1,
            last_count_text: String::new(),
            pending_scroll: false,
            dirty: false,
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

    pub fn open(&mut self, doc: &mut BaseDocument) {
        if self.open {
            self.hide_history(doc);
            self.focus_input(doc);
            self.flush_pending_query(doc);
            return;
        }
        self.open = true;
        if let Some(bar_id) = self.bar_id {
            doc.set_style_property(bar_id, "display", "flex");
        }
        self.focus_input(doc);
        let raw = self.read_input(doc);
        self.last_input = raw;
        self.query = normalize_query(&self.last_input);
        self.pending_query = None;
        self.rebuild(doc);
    }

    pub fn close(&mut self, doc: &mut BaseDocument) {
        if !self.open {
            return;
        }
        self.open = false;
        self.pending_query = None;
        self.job = None;
        self.hide_cancel(doc);
        self.hide_history(doc);
        self.clear_highlights(doc);
        self.active = -1;
        self.pending_scroll = false;
        self.dirty = false;
        if let Some(bar_id) = self.bar_id {
            doc.set_style_property(bar_id, "display", "none");
        }
        set_element_text(doc, self.count_id, "");
        self.last_count_text.clear();
        doc.clear_focus();
    }

    pub fn current_query(&self) -> &str {
        &self.query
    }

    pub fn is_history_open(&self) -> bool {
        self.history_open
    }

    pub fn cancel_active_search(&mut self, doc: &mut BaseDocument) {
        let had_pending = self.pending_query.take().is_some();
        let had_job = self.job.take().is_some();
        self.hide_cancel(doc);
        if had_job || had_pending {
            self.active = -1;
            self.matches.clear();
            self.pending_scroll = false;
            let text = if self.query.is_empty() {
                ""
            } else {
                "Cancelled"
            };
            self.last_count_text = text.to_string();
            set_element_text(doc, self.count_id, text);
        }
    }

    pub fn focus_input(&mut self, doc: &mut BaseDocument) {
        let Some(input_id) = self.input_id else {
            return;
        };
        let _ = doc.set_focus_to(input_id);
        doc.with_text_input(input_id, |mut driver| driver.select_all());
    }

    /// Read input and mark a debounced query change. Does not mutate the book
    /// until the debounce timer fires.
    pub fn sync_input(&mut self, doc: &mut BaseDocument) -> bool {
        if !self.open {
            return false;
        }
        let raw = self.read_input(doc);
        if raw == self.last_input {
            return false;
        }
        self.last_input = raw;
        self.hide_history(doc);
        if self.job.take().is_some() {
            self.hide_cancel(doc);
            self.matches.clear();
            self.active = -1;
            self.pending_scroll = false;
            self.last_count_text.clear();
            set_element_text(doc, self.count_id, "");
        }
        let normalized = normalize_query(&self.last_input);
        self.pending_query = if normalized == self.query {
            None
        } else {
            Some(normalized)
        };
        true
    }

    pub fn has_pending(&self) -> bool {
        self.pending_query.is_some()
    }

    /// Apply a pending debounced query immediately (used by Enter/buttons).
    pub fn flush_pending_query(&mut self, doc: &mut BaseDocument) -> bool {
        let Some(query) = self.pending_query.take() else {
            return false;
        };
        self.query = query;
        self.rebuild(doc);
        true
    }

    /// Begin a debounced query as a progressive search that yields between frames.
    pub fn start_pending_progressive(&mut self, doc: &mut BaseDocument) -> bool {
        let Some(query) = self.pending_query.take() else {
            return false;
        };
        self.query = query;
        self.hide_history(doc);
        self.job = None;
        self.hide_cancel(doc);
        self.clear_highlights(doc);
        self.dirty = false;
        self.pending_scroll = false;
        self.active = -1;

        if self.query.is_empty() {
            self.update_count(doc);
            return true;
        }

        let sections = chapter_sections(doc);
        if sections.is_empty() {
            self.update_count(doc);
            return true;
        }
        let total = sections.len();
        self.job = Some(SearchJob {
            query: self.query.clone(),
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            sections,
            next_section: 0,
            index: TextIndex {
                text: String::new(),
                units: Vec::new(),
            },
            previous_block: None,
            last_was_space: true,
        });
        self.show_searching(doc, 0, total);
        true
    }

    /// Process part of the active progressive search. Returns true while more
    /// frames are needed.
    pub fn step_progressive_search(&mut self, doc: &mut BaseDocument) -> bool {
        if self.job.is_none() {
            return false;
        }
        self.style_cache.prepare(doc);
        let started = Instant::now();
        let (done, processed, total) = {
            let job = self.job.as_mut().expect("checked above");
            loop {
                if job.next_section >= job.sections.len() {
                    break;
                }
                let section_id = job.sections[job.next_section];
                append_section_to_index(
                    doc,
                    &mut self.style_cache,
                    section_id,
                    &mut job.index,
                    &mut job.previous_block,
                    &mut job.last_was_space,
                );
                job.next_section += 1;
                if started.elapsed() >= SEARCH_SLICE {
                    break;
                }
            }
            (
                job.next_section >= job.sections.len(),
                job.next_section,
                job.sections.len(),
            )
        };

        if !done {
            self.show_searching(doc, processed, total);
            return true;
        }

        let job = self.job.take().expect("job still present");
        self.hide_cancel(doc);
        self.query = job.query;
        self.case_sensitive = job.case_sensitive;
        self.whole_word = job.whole_word;
        self.apply_index_results(doc, job.index);
        false
    }

    pub fn toggle_case(&mut self, doc: &mut BaseDocument) {
        if let Some(query) = self.pending_query.take() {
            self.query = query;
        }
        self.case_sensitive = !self.case_sensitive;
        self.update_toggle_buttons(doc);
        if self.open {
            self.rebuild(doc);
        }
    }

    pub fn toggle_word(&mut self, doc: &mut BaseDocument) {
        if let Some(query) = self.pending_query.take() {
            self.query = query;
        }
        self.whole_word = !self.whole_word;
        self.update_toggle_buttons(doc);
        if self.open {
            self.rebuild(doc);
        }
    }

    pub fn step(&mut self, doc: &mut BaseDocument, direction: isize) {
        if let Some(query) = self.pending_query.take() {
            self.query = query;
            self.rebuild(doc);
        } else if self.job.is_some() || self.dirty {
            self.rebuild(doc);
        }
        if self.matches.is_empty() {
            return;
        }
        let count = self.matches.len() as isize;
        let old = self.active;
        let next = if old < 0 {
            if direction >= 0 { 0 } else { count - 1 }
        } else {
            (old as isize + direction).rem_euclid(count)
        };
        if old >= 0 {
            self.style_match(doc, old as usize, false);
        }
        self.active = next as i32;
        self.style_match(doc, next as usize, true);
        self.pending_scroll = true;
        self.update_count(doc);
    }

    pub fn rebuild(&mut self, doc: &mut BaseDocument) {
        self.job = None;
        self.hide_cancel(doc);
        self.hide_history(doc);
        self.clear_highlights(doc);
        self.dirty = false;
        self.pending_scroll = false;

        if self.query.is_empty() {
            self.active = -1;
            self.update_count(doc);
            return;
        }

        self.style_cache.prepare(doc);
        let index = build_text_index(doc, &mut self.style_cache);
        self.apply_index_results(doc, index);
    }

    fn apply_index_results(&mut self, doc: &mut BaseDocument, index: TextIndex) {
        let raw_matches = match_query(&index, &self.query, self.case_sensitive, self.whole_word);
        let mut plans = Vec::new();
        for (start, end) in raw_matches {
            if let Some(segments) = map_match(&index, start, end) {
                plans.push(segments);
            }
        }

        if plans.is_empty() {
            self.active = -1;
            self.update_count(doc);
            return;
        }

        let active_idx = 0usize;
        let marks = wrap_matches(doc, &plans, active_idx);
        self.matches = marks
            .into_iter()
            .map(|fragments| MatchMarks { fragments })
            .collect();
        self.active = active_idx as i32;
        self.pending_scroll = true;
        self.update_count(doc);
    }

    fn show_searching(&mut self, doc: &mut BaseDocument, processed: usize, total: usize) {
        let text = format!("Searching… {processed}/{total}");
        if text != self.last_count_text {
            self.last_count_text = text.clone();
            set_element_text(doc, self.count_id, &text);
        }
        if !self.cancel_visible {
            self.cancel_visible = true;
            if let Some(cancel_id) = self.cancel_id {
                doc.set_style_property(cancel_id, "display", "inline-flex");
            }
        }
    }

    fn hide_cancel(&mut self, doc: &mut BaseDocument) {
        if !self.cancel_visible {
            return;
        }
        self.cancel_visible = false;
        if let Some(cancel_id) = self.cancel_id {
            doc.set_style_property(cancel_id, "display", "none");
        }
    }

    pub fn toggle_history(&mut self, doc: &mut BaseDocument, recent: &[String]) {
        if self.history_open {
            self.hide_history(doc);
        } else {
            self.show_history(doc, recent);
        }
    }

    pub fn hide_history(&mut self, doc: &mut BaseDocument) {
        if !self.history_open {
            return;
        }
        self.reset_history_delete_confirmation(doc);
        self.history_open = false;
        if let Some(popup_id) = self.history_popup_id {
            doc.set_style_property(popup_id, "display", "none");
        }
    }

    pub fn refresh_history(&mut self, doc: &mut BaseDocument, recent: &[String]) {
        if self.history_open {
            self.show_history(doc, recent);
        }
    }

    pub fn confirm_history_delete(&mut self, doc: &mut BaseDocument, index: usize) -> bool {
        if self.confirm_history_delete == Some(index) {
            self.reset_history_delete_confirmation(doc);
            return true;
        }
        self.reset_history_delete_confirmation(doc);
        let delete_id = doc.get_element_by_id(&format!("{FIND_HISTORY_DELETE_PREFIX}{index}"));
        if let Some(delete_id) = delete_id {
            self.confirm_history_delete = Some(index);
            set_element_text(doc, Some(delete_id), HISTORY_CONFIRM_DELETE_LABEL);
            set_class(doc, delete_id, "newepub-find-history-delete is-confirming");
        }
        false
    }

    pub fn reset_history_delete_confirmation(&mut self, doc: &mut BaseDocument) {
        let Some(index) = self.confirm_history_delete.take() else {
            return;
        };
        if let Some(delete_id) =
            doc.get_element_by_id(&format!("{FIND_HISTORY_DELETE_PREFIX}{index}"))
        {
            set_element_text(doc, Some(delete_id), HISTORY_DELETE_LABEL);
            set_class(doc, delete_id, "newepub-find-history-delete");
        }
    }

    fn show_history(&mut self, doc: &mut BaseDocument, recent: &[String]) {
        let Some(popup_id) = self.history_popup_id else {
            return;
        };
        self.confirm_history_delete = None;
        {
            let mut mutations = doc.mutate();
            mutations.remove_and_drop_all_children(popup_id);
            if recent.is_empty() {
                let empty = mutations.create_element(
                    QualName::new(None, ns!(html), LocalName::from("div")),
                    vec![Attribute {
                        name: qual_name!("id"),
                        value: "newepub-find-history-empty".to_string(),
                    }],
                );
                let text = mutations.create_text_node("No recent searches");
                mutations.append_children(empty, &[text]);
                mutations.append_children(popup_id, &[empty]);
            } else {
                for (index, query) in recent.iter().enumerate() {
                    let row = mutations.create_element(
                        QualName::new(None, ns!(html), LocalName::from("div")),
                        vec![Attribute {
                            name: qual_name!("class"),
                            value: "newepub-find-history-row".to_string(),
                        }],
                    );
                    let item = mutations.create_element(
                        QualName::new(None, ns!(html), LocalName::from("button")),
                        vec![
                            Attribute {
                                name: qual_name!("id"),
                                value: format!("{FIND_HISTORY_ITEM_PREFIX}{index}"),
                            },
                            Attribute {
                                name: qual_name!("type"),
                                value: "button".to_string(),
                            },
                            Attribute {
                                name: qual_name!("class"),
                                value: "newepub-find-history-item".to_string(),
                            },
                        ],
                    );
                    let text = mutations.create_text_node(query);
                    mutations.append_children(item, &[text]);
                    let delete = mutations.create_element(
                        QualName::new(None, ns!(html), LocalName::from("button")),
                        vec![
                            Attribute {
                                name: qual_name!("id"),
                                value: format!("{FIND_HISTORY_DELETE_PREFIX}{index}"),
                            },
                            Attribute {
                                name: qual_name!("type"),
                                value: "button".to_string(),
                            },
                            Attribute {
                                name: qual_name!("class"),
                                value: "newepub-find-history-delete".to_string(),
                            },
                            Attribute {
                                name: qual_name!("title"),
                                value: "Remove search".to_string(),
                            },
                        ],
                    );
                    let delete_text = mutations.create_text_node(HISTORY_DELETE_LABEL);
                    mutations.append_children(delete, &[delete_text]);
                    mutations.append_children(row, &[item, delete]);
                    mutations.append_children(popup_id, &[row]);
                }
            }
            mutations.flush();
        }
        doc.set_style_property(popup_id, "display", "block");
        self.history_open = true;
    }

    pub fn apply_history_query(&mut self, doc: &mut BaseDocument, query: &str) {
        let Some(input_id) = self.input_id else {
            return;
        };
        let _ = doc.set_focus_to(input_id);
        doc.with_text_input(input_id, |mut driver| {
            driver.select_all();
            driver.insert_or_replace_selection(query);
        });
        self.last_input = query.to_string();
        self.query = normalize_query(query);
        self.pending_query = None;
        self.hide_history(doc);
        self.rebuild(doc);
    }

    /// Scroll the active match into view. Must be called after layout has been
    /// resolved for the current frame.
    pub fn scroll_to_active(&mut self, doc: &mut BaseDocument) -> bool {
        if !self.pending_scroll {
            return false;
        }
        self.pending_scroll = false;
        let Some(marks) = self
            .active
            .try_into()
            .ok()
            .and_then(|index: usize| self.matches.get(index))
        else {
            return false;
        };

        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for fragment in &marks.fragments {
            if let Some(rect) = super::dom::client_bounding_rect(doc, *fragment) {
                min_y = min_y.min(rect.y);
                max_y = max_y.max(rect.y + rect.height);
            }
        }
        if !min_y.is_finite() || !max_y.is_finite() {
            return false;
        }

        let viewport_height = f64::from(doc.viewport().logical_size().1);
        let current = doc.viewport_scroll();
        let top_inset = MENU_BAR_HEIGHT + 24.0;
        let height = (max_y - min_y).max(16.0);
        let target = if height > viewport_height * 0.5 {
            current.y + min_y - top_inset
        } else {
            current.y + min_y - ((viewport_height - height) / 2.0).max(top_inset)
        };
        let target = target.max(0.0);
        let moved = (target - current.y).abs() > 0.5;
        if moved {
            let root_id = doc.root_element().id;
            doc.scroll_to(
                root_id,
                current.x,
                target,
                blitz_dom::ScrollBehavior::Instant,
            );
        }
        moved
    }

    pub fn update_count(&mut self, doc: &mut BaseDocument) {
        let text = if !self.open || self.query.is_empty() {
            String::new()
        } else if self.matches.is_empty() {
            "0 of 0".to_string()
        } else {
            format!("{} of {}", self.active + 1, self.matches.len())
        };
        if text != self.last_count_text {
            self.last_count_text = text.clone();
            set_element_text(doc, self.count_id, &text);
        }
    }

    fn read_input(&self, doc: &BaseDocument) -> String {
        let Some(input_id) = self.input_id else {
            return String::new();
        };
        doc.get_node(input_id)
            .and_then(|node| node.element_data())
            .and_then(|el| el.text_input_data())
            .map(|input| input.editor.raw_text().to_string())
            .unwrap_or_default()
    }

    fn update_toggle_buttons(&mut self, doc: &mut BaseDocument) {
        if let Some(case_id) = self.case_id {
            set_class(doc, case_id, toggle_class(self.case_sensitive));
        }
        if let Some(word_id) = self.word_id {
            set_class(doc, word_id, toggle_class(self.whole_word));
        }
    }

    fn style_match(&mut self, doc: &mut BaseDocument, index: usize, active: bool) {
        let Some(marks) = self.matches.get(index) else {
            return;
        };
        if marks.fragments.is_empty() {
            return;
        }
        let style = marker_style(active);
        let mut mutations = doc.mutate();
        for fragment in &marks.fragments {
            mutations.set_attribute(*fragment, qual_name!("style"), style);
        }
        mutations.flush();
    }

    fn clear_highlights(&mut self, doc: &mut BaseDocument) {
        let markers: Vec<NodeId> = self
            .matches
            .iter()
            .flat_map(|marks| marks.fragments.iter().copied())
            .collect();
        self.matches.clear();
        if markers.is_empty() {
            return;
        }
        clear_marks(doc, &markers);
    }
}

pub fn control_at(doc: &BaseDocument, x: f32, y: f32) -> Option<FindControl> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(blitz_dom::local_name!("id")) {
            let control = if id.starts_with(FIND_HISTORY_DELETE_PREFIX) {
                Some(FindControl::HistoryDelete)
            } else if id.starts_with(FIND_HISTORY_ITEM_PREFIX) {
                Some(FindControl::HistoryItem)
            } else {
                match id {
                    FIND_INPUT_ID => Some(FindControl::Input),
                    FIND_PREV_ID => Some(FindControl::Prev),
                    FIND_NEXT_ID => Some(FindControl::Next),
                    FIND_CASE_ID => Some(FindControl::Case),
                    FIND_WORD_ID => Some(FindControl::Word),
                    FIND_CLOSE_ID => Some(FindControl::Close),
                    FIND_CANCEL_ID => Some(FindControl::Cancel),
                    FIND_HISTORY_ID => Some(FindControl::History),
                    FIND_HISTORY_POPUP_ID => Some(FindControl::HistoryPopup),
                    FIND_BAR_ID => Some(FindControl::Bar),
                    _ => None,
                }
            };
            if control.is_some() {
                return control;
            }
        }
        current = node.parent;
    }
    None
}

pub fn history_item_index_at(doc: &BaseDocument, x: f32, y: f32) -> Option<usize> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(blitz_dom::local_name!("id"))
            && let Some(index) = id.strip_prefix(FIND_HISTORY_ITEM_PREFIX)
        {
            return index.parse().ok();
        }
        current = node.parent;
    }
    None
}

pub fn history_delete_index_at(doc: &BaseDocument, x: f32, y: f32) -> Option<usize> {
    let mut current = doc.element_from_point(x, y);
    while let Some(node_id) = current {
        let node = doc.get_node(node_id)?;
        if let Some(id) = node.attr(blitz_dom::local_name!("id"))
            && let Some(index) = id.strip_prefix(FIND_HISTORY_DELETE_PREFIX)
        {
            return index.parse().ok();
        }
        current = node.parent;
    }
    None
}

fn normalize_query(raw: &str) -> String {
    let mut result = String::new();
    let mut last_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\t' | '\n' | '\r' | '\x0c' | ' ') {
            if !last_space {
                result.push(' ');
                last_space = true;
            }
        } else if ch != '\0' {
            result.push(ch);
            last_space = false;
        }
    }
    while result.ends_with(' ') {
        result.pop();
    }
    result
}

fn chapter_sections(doc: &BaseDocument) -> Vec<NodeId> {
    doc.query_selector_all("section[data-newepub-chapter]")
        .map(|sections| sections.into_iter().collect())
        .unwrap_or_default()
}

fn build_text_index(doc: &BaseDocument, cache: &mut SearchStyleCache) -> TextIndex {
    let mut index = TextIndex {
        text: String::new(),
        units: Vec::new(),
    };
    let mut previous_block = None;
    let mut last_was_space = true;
    for section_id in chapter_sections(doc) {
        append_section_to_index(
            doc,
            cache,
            section_id,
            &mut index,
            &mut previous_block,
            &mut last_was_space,
        );
    }
    index
}

fn append_section_to_index(
    doc: &BaseDocument,
    cache: &mut SearchStyleCache,
    section_id: NodeId,
    index: &mut TextIndex,
    previous_block: &mut Option<NodeId>,
    last_was_space: &mut bool,
) {
    let traverser = TreeTraverser::new_with_root(doc, section_id);
    for node_id in traverser {
        let Some(node) = doc.get_node(node_id) else {
            continue;
        };
        let Some(text) = node.text_data() else {
            continue;
        };
        if text.content.is_empty() {
            continue;
        }
        let Some(parent_id) = node.parent else {
            continue;
        };
        if !element_is_visible(doc, cache, parent_id, section_id) {
            continue;
        }
        let block = block_for(doc, cache, parent_id, section_id);
        if *previous_block != Some(block) {
            if previous_block.is_some() {
                index.text.push('\0');
            }
            *previous_block = Some(block);
            *last_was_space = true;
        }

        for (offset, ch) in text.content.char_indices() {
            let is_whitespace = matches!(ch, '\t' | '\n' | '\r' | '\x0c' | ' ');
            if is_whitespace {
                if !*last_was_space && !index.text.ends_with('\0') && !index.text.is_empty() {
                    index.units.push(IndexUnit {
                        index_byte: index.text.len(),
                        node_id,
                        node_byte: offset,
                        char_len: ch.len_utf8(),
                    });
                    index.text.push(' ');
                    *last_was_space = true;
                }
            } else {
                index.units.push(IndexUnit {
                    index_byte: index.text.len(),
                    node_id,
                    node_byte: offset,
                    char_len: ch.len_utf8(),
                });
                index.text.push(ch);
                *last_was_space = false;
            }
        }
    }
}

fn style_value(
    doc: &BaseDocument,
    cache: &mut HashMap<NodeId, String>,
    node_id: NodeId,
    property: &str,
) -> String {
    if let Some(value) = cache.get(&node_id) {
        return value.clone();
    }
    let value = doc.resolved_style_value(node_id, property);
    cache.insert(node_id, value.clone());
    value
}

fn element_is_visible(
    doc: &BaseDocument,
    cache: &mut SearchStyleCache,
    mut node_id: NodeId,
    section_id: NodeId,
) -> bool {
    if let Some(visible) = cache.visible.get(&node_id) {
        return *visible;
    }
    let mut path = Vec::new();
    let visible = loop {
        path.push(node_id);
        let Some(node) = doc.get_node(node_id) else {
            break false;
        };
        if let Some(el) = node.element_data() {
            let tag = el.name.local.as_ref();
            if SKIP_TAGS.contains(&tag) {
                break false;
            }
            let display = style_value(doc, &mut cache.display, node_id, "display");
            if display == "none" {
                break false;
            }
            let visibility = style_value(doc, &mut cache.visibility, node_id, "visibility");
            if visibility == "hidden" || visibility == "collapse" {
                break false;
            }
        }
        if node_id == section_id {
            break true;
        }
        let Some(parent_id) = node.parent else {
            break true;
        };
        node_id = parent_id;
    };
    for id in path {
        cache.visible.insert(id, visible);
    }
    visible
}

fn block_for(
    doc: &BaseDocument,
    cache: &mut SearchStyleCache,
    mut node_id: NodeId,
    section_id: NodeId,
) -> NodeId {
    if let Some(block) = cache.block.get(&node_id) {
        return *block;
    }
    let mut path = Vec::new();
    let block = loop {
        path.push(node_id);
        let Some(node) = doc.get_node(node_id) else {
            break section_id;
        };
        if node_id == section_id {
            break section_id;
        }
        if node.element_data().is_some() {
            let display = style_value(doc, &mut cache.display, node_id, "display");
            if display != "contents"
                && !display.starts_with("inline")
                && display != "ruby"
                && display != "ruby-text"
            {
                break node_id;
            }
        }
        let Some(parent_id) = node.parent else {
            break section_id;
        };
        node_id = parent_id;
    };
    for id in path {
        cache.block.insert(id, block);
    }
    block
}

fn match_query(
    index: &TextIndex,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<(usize, usize)> {
    let mut builder = RegexBuilder::new(&regex::escape(query));
    builder.case_insensitive(!case_sensitive);
    let Ok(regex) = builder.build() else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    for found in regex.find_iter(&index.text) {
        if found.start() == found.end() {
            continue;
        }
        if whole_word {
            let before = index.text[..found.start()].chars().next_back();
            let after = index.text[found.end()..].chars().next();
            if before.is_some_and(is_word_char) || after.is_some_and(is_word_char) {
                continue;
            }
        }
        matches.push((found.start(), found.end()));
    }
    matches
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn map_match(index: &TextIndex, start: usize, end: usize) -> Option<Vec<NodeSegment>> {
    let first = index.units.partition_point(|unit| unit.index_byte < start);
    let last_exclusive = index.units.partition_point(|unit| unit.index_byte < end);
    if first >= index.units.len() || last_exclusive <= first {
        return None;
    }
    if index.units[first].index_byte != start {
        return None;
    }

    let mut segments: Vec<NodeSegment> = Vec::new();
    for unit in &index.units[first..last_exclusive] {
        if let Some(last) = segments.last_mut()
            && last.node_id == unit.node_id
        {
            last.end = unit.node_byte + unit.char_len;
            continue;
        }
        segments.push(NodeSegment {
            node_id: unit.node_id,
            start: unit.node_byte,
            end: unit.node_byte + unit.char_len,
        });
    }
    Some(segments)
}

fn wrap_matches(
    doc: &mut BaseDocument,
    plans: &[Vec<NodeSegment>],
    active_idx: usize,
) -> Vec<Vec<NodeId>> {
    let mut per_node: HashMap<NodeId, Vec<(usize, usize, usize)>> = HashMap::new();
    for (match_idx, segments) in plans.iter().enumerate() {
        for segment in segments {
            per_node.entry(segment.node_id).or_default().push((
                segment.start,
                segment.end,
                match_idx,
            ));
        }
    }

    let mut node_data: Vec<(NodeId, String, Vec<(usize, usize, usize)>)> = Vec::new();
    for (node_id, mut segments) in per_node {
        let Some(content) = doc
            .get_node(node_id)
            .and_then(|node| node.text_data())
            .map(|text| text.content.clone())
        else {
            continue;
        };
        segments.sort_by_key(|(start, _, _)| *start);
        node_data.push((node_id, content, segments));
    }

    let mut match_fragments: Vec<Vec<NodeId>> = vec![Vec::new(); plans.len()];
    let mut mutations = doc.mutate();
    for (original_id, content, segments) in node_data {
        let mut cursor = 0usize;
        let mut replacement = Vec::new();
        for (start, end, match_idx) in segments {
            if start < cursor || end > content.len() || start > end {
                continue;
            }
            if start > cursor {
                let before = mutations.create_text_node(&content[cursor..start]);
                replacement.push(before);
            }
            let style = marker_style(match_idx == active_idx);
            let marker = mutations.create_element(
                QualName::new(None, ns!(html), LocalName::from("newepub-find")),
                vec![Attribute {
                    name: qual_name!("style"),
                    value: style.to_string(),
                }],
            );
            let marked_text = mutations.create_text_node(&content[start..end]);
            mutations.append_children(marker, &[marked_text]);
            replacement.push(marker);
            match_fragments[match_idx].push(marker);
            cursor = end;
        }
        if cursor < content.len() {
            let after = mutations.create_text_node(&content[cursor..]);
            replacement.push(after);
        }
        if replacement.is_empty() {
            continue;
        }
        mutations.insert_nodes_before(original_id, &replacement);
        mutations.remove_and_drop_node(original_id);
    }
    mutations.flush();
    drop(mutations);
    match_fragments
}

fn clear_marks(doc: &mut BaseDocument, markers: &[NodeId]) {
    let mut parents = Vec::new();
    {
        let mut mutations = doc.mutate();
        for &marker in markers {
            if mutations.parent_id(marker).is_none() {
                continue;
            }
            let Some(parent) = mutations.parent_id(marker) else {
                continue;
            };
            let children = mutations.child_ids(marker);
            if let Some(next) = mutations.next_sibling_id(marker) {
                mutations.insert_nodes_before(next, &children);
            } else {
                mutations.append_children(parent, &children);
            }
            mutations.remove_and_drop_node(marker);
            parents.push(parent);
        }
        mutations.flush();
    }
    parents.sort_unstable_by_key(|id| id.as_u64());
    parents.dedup();
    normalize_adjacent_text(doc, &parents);
}

fn normalize_adjacent_text(doc: &mut BaseDocument, parents: &[NodeId]) {
    let mut plans: Vec<(NodeId, String, Vec<NodeId>)> = Vec::new();
    for &parent in parents {
        let Some(parent_node) = doc.get_node(parent) else {
            continue;
        };
        let children = parent_node.children.clone();
        let mut index = 0;
        while index < children.len() {
            let first = children[index];
            let Some(first_text) = doc
                .get_node(first)
                .and_then(|node| node.text_data())
                .map(|text| text.content.clone())
            else {
                index += 1;
                continue;
            };
            let mut combined = first_text;
            let mut removals = Vec::new();
            let mut next = index + 1;
            while next < children.len() {
                let candidate = children[next];
                let Some(text) = doc
                    .get_node(candidate)
                    .and_then(|node| node.text_data())
                    .map(|text| text.content.clone())
                else {
                    break;
                };
                combined.push_str(&text);
                removals.push(candidate);
                next += 1;
            }
            if !removals.is_empty() {
                plans.push((first, combined, removals));
            }
            index = next;
        }
    }
    if plans.is_empty() {
        return;
    }
    let mut mutations = doc.mutate();
    for (keep, combined, removals) in plans {
        mutations.set_node_text(keep, &combined);
        for removal in removals {
            mutations.remove_and_drop_node(removal);
        }
    }
    mutations.flush();
}

fn marker_style(active: bool) -> &'static str {
    if active {
        "display:inline !important; background:rgba(255,165,0,0.66) !important; margin:0 !important; padding:0 !important; border:0 !important; outline:1px solid rgba(170,85,0,0.9) !important; box-shadow:none !important; text-shadow:none !important;"
    } else {
        "display:inline !important; background:rgba(255,225,90,0.55) !important; margin:0 !important; padding:0 !important; border:0 !important; outline:none !important; box-shadow:none !important; text-shadow:none !important;"
    }
}

fn set_element_text(doc: &mut BaseDocument, node_id: Option<NodeId>, text: &str) {
    let Some(node_id) = node_id else {
        return;
    };
    let existing_text = doc
        .get_node(node_id)
        .and_then(|node| node.children.first().copied())
        .filter(|child| doc.get_node(*child).is_some_and(|node| node.is_text_node()));
    if let Some(text_node) = existing_text {
        let mut mutations = doc.mutate();
        mutations.set_node_text(text_node, text);
        mutations.flush();
    } else if !text.is_empty() {
        let mut mutations = doc.mutate();
        mutations.remove_and_drop_all_children(node_id);
        let text_node = mutations.create_text_node(text);
        mutations.append_children(node_id, &[text_node]);
        mutations.flush();
    }
}

fn set_class(doc: &mut BaseDocument, node_id: NodeId, class: &str) {
    let mut mutations = doc.mutate();
    mutations.set_attribute(node_id, qual_name!("class"), class);
    mutations.flush();
}

fn toggle_class(active: bool) -> &'static str {
    if active {
        "newepub-find-toggle is-active"
    } else {
        "newepub-find-toggle"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::{DocumentConfig, local_name};
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    fn document() -> HtmlDocument {
        HtmlDocument::from_html(
            r#"<!doctype html><html><body>
                <section id="newepub-chapter-0" data-newepub-chapter="0">
                    <p>Lantern <strong>lantern</strong> lanterns.</p>
                </section>
                <section id="newepub-chapter-1" data-newepub-chapter="1">
                    <p>No match here.</p>
                    <h1>LANTERN</h1>
                </section>
                <div id="newepub-find-bar">
                    <input id="newepub-find-input" type="text">
                    <span id="newepub-find-count"></span>
                    <button id="newepub-find-cancel"></button>
                    <button id="newepub-find-history"></button>
                    <button id="newepub-find-prev"></button>
                    <button id="newepub-find-next"></button>
                    <button id="newepub-find-case" class="newepub-find-toggle"></button>
                    <button id="newepub-find-word" class="newepub-find-toggle"></button>
                    <button id="newepub-find-close"></button>
                </div>
                <div id="newepub-find-history-popup"></div>
            </body></html>"#,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        )
    }

    fn set_query(doc: &mut HtmlDocument, search: &mut SearchState, query: &str) {
        let input_id = doc.get_element_by_id(FIND_INPUT_ID).unwrap();
        doc.with_text_input(input_id, |mut driver| {
            driver.insert_or_replace_selection(query);
        });
        assert!(search.sync_input(doc));
        assert!(search.has_pending());
        // Before flushing, the old highlights/query stay untouched.
        assert!(search.flush_pending_query(doc));
    }

    fn count_text(doc: &HtmlDocument) -> String {
        let id = doc.get_element_by_id(FIND_COUNT_ID).unwrap();
        doc.get_node(id).unwrap().text_content()
    }

    #[test]
    fn wraps_matches_and_navigates_across_sections() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let original_text = doc.root_element().text_content();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);
        assert!(search.input_is_focused(&doc));
        set_query(&mut doc, &mut search, "lantern");

        assert_eq!(search.matches.len(), 4);
        assert_eq!(count_text(&doc), "1 of 4");
        assert_eq!(doc.query_selector_all("newepub-find").unwrap().len(), 4);

        search.step(&mut doc, 1);
        assert_eq!(count_text(&doc), "2 of 4");
        search.step(&mut doc, -1);
        search.step(&mut doc, -1);
        assert_eq!(count_text(&doc), "4 of 4");

        search.close(&mut doc);
        assert!(doc.query_selector_all("newepub-find").unwrap().is_empty());
        assert!(!search.is_open());
        assert_eq!(count_text(&doc), "");
        assert_eq!(doc.root_element().text_content(), original_text);
    }

    #[test]
    fn honors_case_and_whole_word_toggles() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);
        set_query(&mut doc, &mut search, "lantern");
        assert_eq!(count_text(&doc), "1 of 4");

        search.toggle_case(&mut doc);
        assert_eq!(search.matches.len(), 2);
        assert_eq!(count_text(&doc), "1 of 2");

        search.toggle_case(&mut doc);
        search.toggle_word(&mut doc);
        assert_eq!(search.matches.len(), 3);
        assert_eq!(count_text(&doc), "1 of 3");

        search.close(&mut doc);
    }

    #[test]
    fn debounces_typing_until_flush() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);

        let input_id = doc.get_element_by_id(FIND_INPUT_ID).unwrap();
        doc.with_text_input(input_id, |mut driver| {
            driver.insert_or_replace_selection("lan");
        });
        assert!(search.sync_input(&mut doc));
        assert!(search.has_pending());
        assert!(search.matches.is_empty());
        assert_eq!(count_text(&doc), "");

        assert!(search.flush_pending_query(&mut doc));
        assert_eq!(search.matches.len(), 4);
        assert_eq!(count_text(&doc), "1 of 4");
        search.close(&mut doc);
    }

    #[test]
    fn progressive_search_shows_progress_and_can_be_cancelled() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);
        let input_id = doc.get_element_by_id(FIND_INPUT_ID).unwrap();
        doc.with_text_input(input_id, |mut driver| {
            driver.insert_or_replace_selection("lantern");
        });
        assert!(search.sync_input(&mut doc));
        assert!(search.start_pending_progressive(&mut doc));
        assert_eq!(count_text(&doc), "Searching… 0/2");
        while search.step_progressive_search(&mut doc) {}
        assert_eq!(search.matches.len(), 4);
        assert_eq!(count_text(&doc), "1 of 4");

        doc.with_text_input(input_id, |mut driver| {
            driver.select_all();
            driver.insert_or_replace_selection("lanterns");
        });
        assert!(search.sync_input(&mut doc));
        assert!(search.start_pending_progressive(&mut doc));
        search.cancel_active_search(&mut doc);
        assert!(search.matches.is_empty());
        assert_eq!(count_text(&doc), "Cancelled");
        search.close(&mut doc);
    }

    #[test]
    fn populates_and_applies_recent_search_history() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);
        let recent = vec!["keeper".to_string(), "lantern".to_string()];
        search.toggle_history(&mut doc, &recent);
        assert!(search.is_history_open());
        assert_eq!(history_item_index_at(&doc, -1.0, -1.0), None);

        search.apply_history_query(&mut doc, "lantern");
        assert!(!search.is_history_open());
        assert_eq!(search.matches.len(), 4);
        assert_eq!(count_text(&doc), "1 of 4");
        search.close(&mut doc);
    }

    #[test]
    fn confirms_recent_search_deletion_in_two_steps() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);
        let recent = vec!["keeper".to_string(), "lantern".to_string()];
        search.toggle_history(&mut doc, &recent);
        let delete0 = doc
            .get_element_by_id("newepub-find-history-delete-0")
            .unwrap();
        let delete1 = doc
            .get_element_by_id("newepub-find-history-delete-1")
            .unwrap();
        let label = |doc: &HtmlDocument, id: NodeId| doc.get_node(id).unwrap().text_content();
        assert_eq!(label(&doc, delete0), "Delete");

        assert!(!search.confirm_history_delete(&mut doc, 0));
        assert_eq!(label(&doc, delete0), "Confirm deletion");
        assert!(!search.confirm_history_delete(&mut doc, 1));
        assert_eq!(label(&doc, delete0), "Delete");
        assert_eq!(label(&doc, delete1), "Confirm deletion");
        assert!(search.confirm_history_delete(&mut doc, 1));

        let remaining = vec!["keeper".to_string()];
        search.refresh_history(&mut doc, &remaining);
        let new_delete = doc
            .get_element_by_id("newepub-find-history-delete-0")
            .unwrap();
        assert_eq!(label(&doc, new_delete), "Delete");
        assert!(
            doc.get_element_by_id("newepub-find-history-item-1")
                .is_none()
        );
    }

    #[test]
    fn only_the_active_match_uses_the_active_highlight_color() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);
        set_query(&mut doc, &mut search, "lantern");

        let style_of = |doc: &HtmlDocument, marker: NodeId| {
            doc.get_node(marker)
                .and_then(|node| node.attr(local_name!("style")))
                .unwrap_or("")
                .to_string()
        };
        let first = search.matches[0].fragments[0];
        let second = search.matches[1].fragments[0];
        assert!(style_of(&doc, first).contains("255,165,0"));
        assert!(style_of(&doc, second).contains("255,225,90"));
        assert!(!style_of(&doc, first).contains("color:"));

        search.step(&mut doc, 1);
        assert!(style_of(&doc, first).contains("255,225,90"));
        assert!(style_of(&doc, second).contains("255,165,0"));
        search.close(&mut doc);
    }

    #[test]
    fn reports_zero_matches_and_clears_highlights() {
        let mut doc = document();
        doc.resolve_at_time_origin();
        let mut search = SearchState::new(&doc);
        search.open(&mut doc);
        set_query(&mut doc, &mut search, "not in this book");
        assert!(search.matches.is_empty());
        assert_eq!(count_text(&doc), "0 of 0");

        search.toggle_case(&mut doc);
        assert_eq!(count_text(&doc), "0 of 0");
        search.close(&mut doc);
    }
}
