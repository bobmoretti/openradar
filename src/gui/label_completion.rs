//! Brace-triggered `{token}` / `{?cond:...}` / `{token:spec}` autocomplete for the Label Editor,
//! powered by `egui::CompletionPopup`.

use egui::{
    CompletionOutput, CompletionPopup, CompletionQuery, Id, RectAlign, RichText, Suggestion,
    TextEdit, Ui,
    text::{CCursor, CCursorRange},
};

use crate::label_template::TOKEN_DOCS;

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

/// Renders `text_edit` wrapped in a brace-triggered [`CompletionPopup`].
/// If an accepted conditional template ends with `":}"`, places the caret right before `}` so the
/// user can immediately type the conditional body.
pub fn show_with_completion(
    ui: &mut Ui,
    id: Id,
    text: &mut String,
    hint: &str,
) -> CompletionOutput {
    let output = CompletionPopup::new(id)
        .align(RectAlign::BOTTOM_START)
        .max_height(210.0)
        .show(
            ui,
            TextEdit::multiline(text)
                .code_editor()
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
            suggest_for_query,
        );

    if let Some(accepted) = &output.accepted
        && accepted.insert.ends_with(":}")
        && let Some(range) = output.text_edit.cursor_range
    {
        let idx: usize = range.primary.index.into();
        if idx > 0
            && let Some(mut state) = TextEdit::load_state(ui.ctx(), id)
        {
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(CCursor::new(idx - 1))));
            state.store(ui.ctx(), id);
        }
    }

    output
}

fn suggest_for_query(query: &CompletionQuery<'_>) -> Vec<Suggestion> {
    suggest_for_word(query.word)
}

fn suggest_for_word(word: &str) -> Vec<Suggestion> {
    let Some(open_brace) = find_open_brace(word) else {
        return Vec::new();
    };
    let prefix = &word[..open_brace];
    let typed = &word[open_brace + 1..];

    if let Some(colon) = typed.find(':') {
        return format_spec_suggestions(&word[..open_brace + 1 + colon + 1], typed, colon);
    }
    if let Some(cond_query) = typed.strip_prefix('?') {
        return conditional_suggestions(prefix, cond_query);
    }
    token_suggestions(prefix, typed)
}

fn find_open_brace(word: &str) -> Option<usize> {
    let open = word
        .char_indices()
        .rev()
        .find_map(|(i, ch)| match ch {
            '{' => Some(Some(i)),
            '}' => Some(None),
            _ => None,
        })??;
    // Even number of consecutive `{` means an escaped literal `{{`, not a token start.
    let consecutive = word[..=open].bytes().rev().take_while(|&b| b == b'{').count();
    (consecutive % 2 == 1).then_some(open)
}

fn format_spec_suggestions(prefix_with_colon: &str, typed: &str, colon: usize) -> Vec<Suggestion> {
    if typed.starts_with('?') {
        return Vec::new();
    }
    let token = typed[..colon].trim().to_ascii_lowercase();
    if !NUMERIC_TOKENS.contains(&token.as_str()) {
        return Vec::new();
    }
    let q = typed[colon + 1..].to_ascii_lowercase();
    FORMAT_SPECS
        .iter()
        .filter(|(spec, _)| spec.to_ascii_lowercase().starts_with(&q))
        .map(|(spec, detail)| {
            Suggestion::new(format!("{prefix_with_colon}{spec}}}"))
                .content(RichText::new(format!(":{spec}")).monospace())
                .description(*detail)
        })
        .collect()
}

fn conditional_suggestions(prefix: &str, query: &str) -> Vec<Suggestion> {
    let q = query.to_ascii_lowercase();
    let presets = TOKEN_DOCS
        .iter()
        .filter(|d| d.snippet.starts_with("{?"))
        .filter(|d| q.is_empty() || d.snippet.to_ascii_lowercase().contains(&q))
        .map(|d| {
            Suggestion::new(format!("{prefix}{}", d.snippet))
                .content(RichText::new(d.snippet).monospace())
                .description(d.example)
        });
    let tokens = TOKEN_DOCS
        .iter()
        .filter(|d| !d.snippet.starts_with("{?"))
        .filter(|d| q.is_empty() || d.label.to_ascii_lowercase().contains(&q))
        .map(|d| {
            Suggestion::new(format!("{prefix}{{?{}:}}", d.label))
                .content(RichText::new(format!("{{?{}:...}}", d.label)).monospace())
                .description(d.example)
        });
    presets.chain(tokens).collect()
}

fn token_suggestions(prefix: &str, query: &str) -> Vec<Suggestion> {
    let q = query.to_ascii_lowercase();
    let mut ranked: Vec<(u8, Suggestion)> = TOKEN_DOCS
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
            let s = Suggestion::new(format!("{prefix}{}", doc.snippet))
                .content(RichText::new(doc.snippet).monospace())
                .description(doc.example);
            Some((rank, s))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, s)| s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_filters_token_completions_on_brace() {
        assert_eq!(suggest_for_word("{").len(), TOKEN_DOCS.len());
        assert_eq!(suggest_for_word("{hd")[0].insert, "{hdg}");
        // Preserves leading literal prefix attached to the same word (e.g. `F{fu`).
        assert_eq!(suggest_for_word("F{fu")[0].insert, "F{fuel}");
        // Escaped `{{` and closed tokens do not trigger completions.
        assert!(suggest_for_word("{{").is_empty());
        assert!(suggest_for_word("{name}").is_empty());
    }

    #[test]
    fn supports_nested_conditionals_and_format_specifiers() {
        // Nested `{` inside a conditional word preserves the outer prefix.
        assert_eq!(suggest_for_word("{?be:{b")[0].insert, "{?be:{be}");
        // Numeric format specifiers after `{token:`.
        assert_eq!(suggest_for_word("{hdg:0")[0].insert, "{hdg:03}");
        assert!(suggest_for_word("{name:0").is_empty());
        // Conditional prefix `{?hd` emits `{?hdg:}`.
        assert_eq!(suggest_for_word("{?hd")[0].insert, "{?hdg:}");
    }
}
