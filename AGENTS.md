---
description: Workspace rules for orng (jj VCS, egui menu/HUD conventions, config invariants, Windows builds).
---

# orng Workspace Rules

## Version Control
- This repository uses **Jujutsu (`jj`)**. Always inspect and commit with `jj` (`jj status`, `jj diff`, `jj commit -m "..."`); never run mutating `git` commands.

## UI & egui Conventions
- **Traditional menus**: Build all menus with `etch_egui::menu` (re-exported as `gui::menu`: `menu::bar`, `menu::bar_menu`, `menu::submenu`, `menu::submenu_indented`, `menu::item*`, `menu::checkbox*`, `menu::radio*`) rather than default egui pill buttons.
- **Menu padding**: Keep `visuals.button_frame = true` (with transparent inactive fills/strokes) so egui reserves `button_padding`, and apply top-bar styling *inside* `egui::MenuBar::new().ui(...)`.
- **HUD layout**: Position scope HUD overlays relative to `ui.available_rect_before_wrap()` rather than `ctx.content_rect()` with hardcoded bottom offsets so overlays never collide with stacked top/bottom panels (e.g. status bar + replay timeline scrubber).

## Architecture & Config Invariants
- **Live GCI compatibility**: Design tactical, overlay, and inspection features against `&World` / `&Camera` so they work identically for both live Tacview TRTT streams and file replays.
- **Config template sync**: Whenever adding or changing defaults in `src/config/schema.rs`, update `src/config/default.toml` to match (`config::load::tests::template_is_the_defaults` verifies exact equality).
- **Modular structure**: Keep `src/main.rs` as a thin shell; place new subsystems in dedicated modules (`dialogs`, `session`, `interaction`, `scope_view`, `gui/*`, `render/*`) or workspace crates.

## Windows Build & Test Notes
- Run `cargo check --workspace --tests` and `cargo clippy --workspace --all-targets` inside the sandbox.
- `cargo test --workspace` invokes MSVC `link.exe`, which requires running outside the sandbox (`BypassSandbox: true`) on Windows.
