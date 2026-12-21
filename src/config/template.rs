//! Generates the commented default `config.toml` directly from [`Config::default`] and
//! [`Config::json_schema`] using `toml-scaffold`.

use std::sync::LazyLock;

use toml_scaffold::TomlScaffold;

use super::Config;

impl TomlScaffold for Config {}

const SCHEMA_HEADER: &str = "#:schema ./config.schema.json\n\n";

static DEFAULT_TEMPLATE: LazyLock<String> = LazyLock::new(render_default_template);

/// Commented default `config.toml` generated from [`Config::default`] and [`Config::json_schema`].
pub(super) fn default_template() -> &'static str {
    &DEFAULT_TEMPLATE
}

fn render_default_template() -> String {
    let body = Config::default()
        .to_scaffold()
        .expect("default config always renders as a TOML scaffold");
    format!("{SCHEMA_HEADER}{body}")
}

#[cfg(test)]
mod tests {
    use toml_edit::DocumentMut;

    use super::*;

    #[test]
    fn generated_template_has_schema_header_and_comments() {
        let tpl = default_template();
        assert!(tpl.starts_with("#:schema ./config.schema.json\n\n# OpenRadar NG settings."));
        assert!(tpl.contains("hover_follow = \"cursor\""));
        assert!(tpl.contains("# [maps.\"maps/Nevada.png\"]"));
    }

    #[test]
    fn generated_template_round_trips_through_toml_edit_losslessly() {
        let tpl = default_template();
        let doc: DocumentMut = tpl.parse().expect("generated template must parse");
        assert_eq!(doc.to_string(), tpl);
    }
}
