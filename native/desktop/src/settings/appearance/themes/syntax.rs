//! Use the same resolved foregrounds in Markdown and the Files editor. Only
//! typed color/style data reaches GPUI, never a raw TextMate grammar.
use super::*;
use gpui::{FontStyle, HighlightStyle, Hsla, rgba};
use gpui_component::highlighter::{HighlightTheme, ThemeStyle};

#[derive(Default, Clone, Copy, Deserialize)]
#[serde(default)]
pub(super) struct Rule {
    pub color: Option<u32>,
    pub bold: bool,
    pub italic: bool,
}

impl Rule {
    fn color(self) -> Option<Hsla> {
        self.color.map(|color| rgba(color).into())
    }
    fn markdown(self) -> HighlightStyle {
        HighlightStyle {
            color: self.color(),
            font_style: self.italic.then_some(FontStyle::Italic),
            font_weight: self.bold.then_some(FontWeight::BOLD),
            ..Default::default()
        }
    }
    fn editor(self) -> ThemeStyle {
        // ThemeStyle exposes only its serde constructor. All values here are
        // already native color and enum constants, independent of user text.
        serde_json::from_value(json!({
            "color":self.color(),
            "font_style":self.italic.then_some("italic"),
            "font_weight":self.bold.then_some(700),
        }))
        .expect("invalid GPUI highlight style")
    }
}

pub(crate) fn syntax_color(t: Theme, key: &str, fallback: &str) -> Hsla {
    paint::syntax(t.dark, key)
        .and_then(Rule::color)
        .unwrap_or_else(|| t.c(fallback))
}

pub(crate) fn syntax_style(t: Theme, key: &str) -> Option<HighlightStyle> {
    paint::syntax(t.dark, key).map(Rule::markdown)
}

pub(crate) fn apply_syntax(t: Theme, highlight: &mut Arc<HighlightTheme>) {
    let role = |key| paint::syntax(t.dark, key);
    let Some(_) = [
        "keyword", "string", "number", "function", "type", "comment", "editor", "gutter",
    ]
    .iter()
    .find_map(|key| role(key)) else {
        return;
    };
    let target = &mut Arc::make_mut(highlight).style;
    target.editor_background = Some(t.c("bg-code-block"));
    target.editor_foreground = Some(syntax_color(t, "editor", "text-primary"));
    target.editor_line_number = Some(syntax_color(t, "gutter", "syntax-comment"));
    let set = |field: &mut Option<ThemeStyle>, name| {
        if let Some(rule) = role(name) {
            *field = Some(rule.editor())
        }
    };
    set(&mut target.syntax.keyword, "keyword");
    set(&mut target.syntax.string, "string");
    set(&mut target.syntax.number, "number");
    set(&mut target.syntax.boolean, "number");
    set(&mut target.syntax.function, "function");
    set(&mut target.syntax.type_, "type");
    set(&mut target.syntax.comment, "comment");
    set(&mut target.syntax.comment_doc, "comment");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_and_markdown_use_the_same_typed_styles_and_restore_the_defaults() {
        let mut package = Package::default();
        package.manifest.chosen = "retro".into();
        let keyword = Rule {
            color: Some(0x52ff80ff),
            bold: true,
            italic: true,
        };
        package
            .manifest
            .dark
            .syntax
            .insert("keyword".into(), keyword);
        package
            .manifest
            .dark
            .colors
            .insert("text-primary".into(), 0xfeed01ff);
        paint::install(&package);
        let t = Theme {
            dark: true,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let mut editor = HighlightTheme::default_dark();
        let original = editor.clone();
        apply_syntax(t, &mut editor);
        let actual = editor.style.syntax.style("keyword").expect("keyword");
        let md = syntax_style(t, "keyword").unwrap();
        assert_eq!(actual.font_style, md.font_style);
        assert_eq!(actual.font_weight, md.font_weight);
        assert_eq!(actual.color, md.color);
        assert_eq!(actual.color, Some(rgba(0x52ff80ff).into()));
        assert!(syntax_style(Theme { dark: false, ..t }, "keyword").is_none());
        assert!(paint::always_protected(|| syntax_style(t, "keyword")).is_none());
        assert!(paint::always_protected(|| paint::color("text-primary", true)).is_none());
        assert_eq!(paint::color("text-primary", true), Some(0xfeed01ff));
        paint::install(&Package::default());
        assert!(syntax_style(t, "keyword").is_none());
        let mut restored = HighlightTheme::default_dark();
        apply_syntax(t, &mut restored);
        assert_eq!(restored, original);
    }
}
