//! Caret-anchored `{token}` / `{?cond:...}` / `{token:spec}` autocomplete popup for multiline
//! `egui::TextEdit` widgets.

use egui::{
    Align2, Area, Color32, CornerRadius, FontId, Frame, Id, Key, Modifiers, Order, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
};

use crate::label_template::TOKEN_DOCS;

const POPUP_BG: Color32 = Color32::from_rgb(20, 27, 35);
const POPUP_BORDER: Color32 = Color32::from_rgb(96, 174, 255);
const ROW_SELECTED: Color32 = Color32::from_rgb(46, 84, 130);
const ROW_HOVER: Color32 = Color32::from_rgb(34, 54, 78);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(238, 243, 248);
const TEXT_DIMMED: Color32 = Color32::from_rgb(122, 134, 148);

const NUMERIC_TOKENS: &[&str] = &[
    "fl", "alt_ft", "alt_m", "alt_k", "mach", "cas", "tas", "hdg", "be_brg", "be_rng", "fuel",
    "health",
];

const FORMAT_SPECS: &[(&str, &str)] = &[
    ("03", "Zero-pad to 3 digits (e.g. 045)"),
    (".0", "Round to integer (e.g. 42)"),
    (".1", "1 decimal place (e.g. 42.4)"),
    (".2", "2 decimal places (e.g. 0.86)"),
    (".1f", "Fixed 1 decimal (e.g. 42.4)"),
    ("04.0", "Zero-pad to 4 digits (e.g. 0240)"),
];

/// Stateful `{...` autocomplete controller attached to one `TextEdit`.
#[derive(Default)]
pub struct BraceCompletion {
    index: usize,
    last_query: String,
    dismissed: Option<(Id, usize)>,
    popup_rect: Option<Rect>,
    last_cursor: Option<usize>,
    anchor: Option<Pos2>,
    scroll_to_selected: bool,
}

impl BraceCompletion {
    /// Clears Escape dismissal after the user edits text.
    pub fn on_text_changed(&mut self) {
        self.dismissed = None;
    }

    /// Handles `Esc`, `Up`, `Down`, `Tab`, and `Enter` *before* `TextEdit::show` runs so those
    /// keys control the popup instead of moving focus or inserting newlines.
    /// Returns `true` if a completion was accepted into `text`.
    pub fn handle_keys(&mut self, ui: &mut Ui, editor_id: Id, text: &mut String) -> bool {
        if !ui.ctx().memory(|m| m.has_focus(editor_id)) {
            return false;
        }
        let Some(cursor) = load_cursor(ui.ctx(), editor_id) else {
            return false;
        };
        let Some(span) = self.open_span(editor_id, text, cursor) else {
            return false;
        };
        self.sync_selection(&span);

        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.dismissed = Some((editor_id, span.open_brace));
            self.popup_rect = None;
            return false;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            self.index = (self.index + 1) % span.items.len();
            self.scroll_to_selected = true;
            return false;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            self.index = (self.index + span.items.len() - 1) % span.items.len();
            self.scroll_to_selected = true;
            return false;
        }
        let accept = ui.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::NONE, Key::Enter)
        });
        if !accept {
            return false;
        }
        self.accept(ui.ctx(), editor_id, text, &span, self.index);
        true
    }

    /// Renders the floating suggestion popup anchored beneath the caret after `TextEdit::show`.
    /// Returns `true` if the user clicked a suggestion.
    pub fn show_popup(
        &mut self,
        ui: &Ui,
        editor_id: Id,
        output: &TextEditOutput,
        text: &mut String,
    ) -> bool {
        let focused = output.response.has_focus();
        let over_popup = self.popup_rect.is_some_and(|r| {
            ui.ctx().pointer_latest_pos().is_some_and(|p| r.contains(p))
        });
        if focused && let Some(range) = output.cursor_range {
            self.last_cursor = Some(range.primary.index.into());
            let rect = output.galley.pos_from_cursor(range.primary);
            self.anchor = Some(output.galley_pos + rect.left_bottom().to_vec2() + Vec2::new(0.0, 2.0));
        }
        let cursor = if focused {
            output.cursor_range.map(|r| r.primary.index.into())
        } else if over_popup {
            self.last_cursor
        } else {
            self.last_cursor = None;
            None
        };

        let Some(cursor) = cursor else {
            self.popup_rect = None;
            self.scroll_to_selected = false;
            return false;
        };
        let Some(span) = self.open_span(editor_id, text, cursor) else {
            self.popup_rect = None;
            self.scroll_to_selected = false;
            return false;
        };
        self.sync_selection(&span);

        let fallback = Pos2::new(output.response.rect.left(), output.response.rect.bottom() + 2.0);
        let pos = clamp_popup_pos(ui.ctx().content_rect(), self.anchor.unwrap_or(fallback), 340.0);
        let (rect, clicked) = self.draw_popup(ui.ctx(), editor_id, pos, &span);
        self.popup_rect = Some(rect);
        self.scroll_to_selected = false;

        let Some(idx) = clicked else {
            return false;
        };
        self.accept(ui.ctx(), editor_id, text, &span, idx);
        true
    }

    fn open_span(&self, editor_id: Id, text: &str, cursor: usize) -> Option<CompletionSpan> {
        let span = active_completion_span(text, cursor)?;
        (self.dismissed != Some((editor_id, span.open_brace))).then_some(span)
    }

    fn sync_selection(&mut self, span: &CompletionSpan) {
        if span.query != self.last_query {
            self.index = 0;
            self.last_query = span.query.clone();
        }
        self.index = self.index.min(span.items.len() - 1);
    }

    fn accept(
        &mut self,
        ctx: &egui::Context,
        editor_id: Id,
        text: &mut String,
        span: &CompletionSpan,
        idx: usize,
    ) {
        let caret = apply_completion(text, span, &span.items[idx]);
        store_cursor(ctx, editor_id, caret);
        ctx.memory_mut(|m| m.request_focus(editor_id));
        self.last_query.clear();
        self.index = 0;
        self.dismissed = None;
        self.popup_rect = None;
    }

    fn draw_popup(
        &mut self,
        ctx: &egui::Context,
        editor_id: Id,
        pos: Pos2,
        span: &CompletionSpan,
    ) -> (Rect, Option<usize>) {
        let mut clicked = None;
        let area = Area::new(editor_id.with("completion_popup"))
            .order(Order::Foreground)
            .fixed_pos(pos)
            .interactable(true)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(POPUP_BG)
                    .stroke(Stroke::new(1.0, POPUP_BORDER))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        ui.set_width(340.0);
                        clicked = self.draw_rows(ui, &span.items);
                        ui.separator();
                        ui.label(
                            RichText::new("Tab / Enter insert  •  ↑↓ select  •  Esc close")
                                .size(10.0)
                                .color(TEXT_DIMMED),
                        );
                    });
            });
        (area.response.rect, clicked)
    }

    fn draw_rows(&mut self, ui: &mut Ui, items: &[CompletionItem]) -> Option<usize> {
        let mut clicked = None;
        ScrollArea::vertical()
            .max_height(210.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (idx, item) in items.iter().enumerate() {
                    let selected = idx == self.index;
                    let resp = paint_row(ui, item, selected, self.scroll_to_selected);
                    if resp.hovered() {
                        self.index = idx;
                    }
                    if resp.clicked() {
                        clicked = Some(idx);
                    }
                }
            });
        clicked
    }
}

fn paint_row(ui: &mut Ui, item: &CompletionItem, selected: bool, scroll_selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click());
    if selected && scroll_selected {
        resp.scroll_to_me(None);
    }
    let bg = if selected {
        ROW_SELECTED
    } else if resp.hovered() {
        ROW_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter_at(rect);
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(3), bg);
    }
    let cy = rect.center().y;
    let fg = if selected { Color32::WHITE } else { TEXT_PRIMARY };
    let detail_fg = if selected { Color32::from_rgb(218, 232, 248) } else { TEXT_DIMMED };
    painter.text(Pos2::new(rect.left() + 6.0, cy), Align2::LEFT_CENTER, &item.display, FontId::monospace(11.5), fg);
    painter.text(Pos2::new(rect.right() - 6.0, cy), Align2::RIGHT_CENTER, item.detail, FontId::proportional(10.5), detail_fg);
    resp
}

fn clamp_popup_pos(screen: Rect, anchor: Pos2, width: f32) -> Pos2 {
    let x = anchor
        .x
        .min((screen.right() - width - 8.0).max(screen.left() + 8.0))
        .max(screen.left() + 8.0);
    let y = anchor.y.min((screen.bottom() - 120.0).max(screen.top() + 8.0));
    Pos2::new(x, y)
}

fn load_cursor(ctx: &egui::Context, id: Id) -> Option<usize> {
    TextEdit::load_state(ctx, id)?
        .cursor
        .char_range()
        .map(|r| r.primary.index.into())
}

fn store_cursor(ctx: &egui::Context, id: Id, char_idx: usize) {
    let Some(mut state) = TextEdit::load_state(ctx, id) else {
        return;
    };
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(char_idx))));
    state.store(ctx, id);
}

struct CompletionItem {
    insert: String,
    display: String,
    detail: &'static str,
    cursor_back_bytes: usize,
}

struct CompletionSpan {
    replace_start: usize,
    replace_end: usize,
    open_brace: usize,
    query: String,
    items: Vec<CompletionItem>,
}

fn active_completion_span(text: &str, cursor_char_idx: usize) -> Option<CompletionSpan> {
    let cursor_byte = text
        .char_indices()
        .nth(cursor_char_idx)
        .map_or(text.len(), |(i, _)| i);
    let open_brace = find_open_brace(&text[..cursor_byte])?;
    let typed = &text[open_brace + 1..cursor_byte];
    let replace_end = cursor_byte + usize::from(text[cursor_byte..].starts_with('}'));

    if let Some(colon) = typed.find(':') {
        return format_spec_span(typed, colon, open_brace, replace_end);
    }
    if typed.chars().any(char::is_whitespace) {
        return None;
    }
    let items = match typed.strip_prefix('?') {
        Some(q) => conditional_items(q),
        None => token_items(typed),
    };
    if items.is_empty() {
        return None;
    }
    Some(CompletionSpan {
        replace_start: open_brace,
        replace_end,
        open_brace,
        query: typed.to_owned(),
        items,
    })
}

fn find_open_brace(before: &str) -> Option<usize> {
    let open = before
        .char_indices()
        .rev()
        .find_map(|(i, ch)| match ch {
            '{' => Some(Some(i)),
            '}' | '\n' | '\r' => Some(None),
            _ => None,
        })??;
    let consecutive = before[..=open].bytes().rev().take_while(|&b| b == b'{').count();
    (consecutive % 2 == 1).then_some(open)
}

fn format_spec_span(typed: &str, colon: usize, open_brace: usize, replace_end: usize) -> Option<CompletionSpan> {
    if typed.starts_with('?') {
        return None;
    }
    let token = typed[..colon].trim().to_ascii_lowercase();
    if !NUMERIC_TOKENS.contains(&token.as_str()) {
        return None;
    }
    let spec_prefix = &typed[colon + 1..];
    if spec_prefix.chars().any(char::is_whitespace) {
        return None;
    }
    let q = spec_prefix.to_ascii_lowercase();
    let items: Vec<_> = FORMAT_SPECS
        .iter()
        .filter(|(spec, _)| spec.to_ascii_lowercase().starts_with(&q))
        .map(|(spec, detail)| CompletionItem {
            insert: format!("{spec}}}"),
            display: format!(":{spec}"),
            detail,
            cursor_back_bytes: 0,
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(CompletionSpan {
        replace_start: open_brace + 1 + colon + 1,
        replace_end,
        open_brace,
        query: typed.to_owned(),
        items,
    })
}

fn conditional_items(query: &str) -> Vec<CompletionItem> {
    let q = query.to_ascii_lowercase();
    let presets = TOKEN_DOCS
        .iter()
        .filter(|d| d.snippet.starts_with("{?"))
        .filter(|d| q.is_empty() || d.snippet.to_ascii_lowercase().contains(&q))
        .map(|d| CompletionItem {
            insert: d.snippet.to_owned(),
            display: d.snippet.to_owned(),
            detail: d.example,
            cursor_back_bytes: 0,
        });
    let tokens = TOKEN_DOCS
        .iter()
        .filter(|d| !d.snippet.starts_with("{?"))
        .filter(|d| q.is_empty() || d.label.to_ascii_lowercase().contains(&q))
        .map(|d| CompletionItem {
            insert: format!("{{?{}:}}", d.label),
            display: format!("{{?{}:...}}", d.label),
            detail: d.example,
            cursor_back_bytes: 1,
        });
    presets.chain(tokens).collect()
}

fn token_items(query: &str) -> Vec<CompletionItem> {
    let q = query.to_ascii_lowercase();
    let mut ranked: Vec<(u8, CompletionItem)> = TOKEN_DOCS
        .iter()
        .filter_map(|doc| {
            let rank = if q.is_empty() || doc.label.to_ascii_lowercase().starts_with(&q) {
                0
            } else if doc.snippet.to_ascii_lowercase().contains(&q) {
                1
            } else if doc.example.to_ascii_lowercase().contains(&q) {
                2
            } else {
                return None;
            };
            Some((
                rank,
                CompletionItem {
                    insert: doc.snippet.to_owned(),
                    display: doc.snippet.to_owned(),
                    detail: doc.example,
                    cursor_back_bytes: 0,
                },
            ))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, item)| item).collect()
}

fn apply_completion(text: &mut String, span: &CompletionSpan, item: &CompletionItem) -> usize {
    text.replace_range(span.replace_start..span.replace_end, &item.insert);
    let caret_byte = span.replace_start + item.insert.len() - item.cursor_back_bytes;
    text[..caret_byte].chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_filters_token_completions_on_brace() {
        let all = active_completion_span("{", 1).expect("bare { triggers all tokens");
        assert_eq!(all.items.len(), TOKEN_DOCS.len());

        let hdg = active_completion_span("{name}\n{hd", 10).expect("prefix {hd matches hdg");
        assert_eq!(hdg.items[0].insert, "{hdg}");

        assert!(active_completion_span("{{", 2).is_none());
        assert!(active_completion_span("{name} ", 7).is_none());
    }

    #[test]
    fn replaces_existing_closing_brace_and_supports_nested_and_format_specs() {
        let mut s = "{na}".to_owned();
        let span = active_completion_span(&s, 3).unwrap();
        let caret = apply_completion(&mut s, &span, &span.items[0]);
        assert_eq!(s, "{name}");
        assert_eq!(caret, "{name}".chars().count());

        let mut nested = "{?be:BE {b".to_owned();
        let n_span = active_completion_span(&nested, nested.chars().count()).unwrap();
        assert_eq!(n_span.items[0].insert, "{be}");
        let _ = apply_completion(&mut nested, &n_span, &n_span.items[0]);
        assert_eq!(nested, "{?be:BE {be}");

        let mut fmt = "{hdg:0".to_owned();
        let f_span = active_completion_span(&fmt, fmt.chars().count()).unwrap();
        assert_eq!(f_span.items[0].display, ":03");
        let _ = apply_completion(&mut fmt, &f_span, &f_span.items[0]);
        assert_eq!(fmt, "{hdg:03}");

        let mut cond = "{?hd".to_owned();
        let c_span = active_completion_span(&cond, cond.chars().count()).unwrap();
        assert_eq!(c_span.items[0].insert, "{?hdg:}");
        let caret = apply_completion(&mut cond, &c_span, &c_span.items[0]);
        assert_eq!(cond, "{?hdg:}");
        assert_eq!(caret, "{?hdg:".chars().count());
    }
}
