//! The machinery under the frames and the glue screens, which it names nowhere: the script host,
//! text, the draw passes, model panes, the loading screen, the cursor and text input.

pub(crate) mod banned_addons;
pub(crate) mod cursor;
pub(crate) mod game_tip;
pub(crate) mod gamma;
pub(crate) mod layout;
pub(crate) mod loading_screen;
pub(crate) mod model_frame;
pub(crate) mod models;
/// The playing movie, as the quad conversion draws it.
pub(crate) mod movie_pane;
pub(crate) mod npc_text;
pub(crate) mod opaque2d;
pub(crate) mod pass;
pub(crate) mod pass_render;
pub(crate) mod portrait;
pub(crate) mod saved;
pub(crate) mod screen_fade;
pub(crate) mod screen_layer;
pub(crate) mod script;
pub(crate) mod script_calls;
pub(crate) mod shaders;
pub(crate) mod smart_rect;
pub(crate) mod text;
pub(crate) mod text_filter;
pub(crate) mod textinput;
pub(crate) mod warden;
pub(crate) mod world_backdrop;

#[cfg(test)]
mod tests {
    use crate::game_test_support::{production, rel_path, rust_files, src_dir};

    /// Every production line under `folder` that matches `above`; a test may name what it tests
    /// with.
    fn lines_naming(folder: &str, above: &str) -> Vec<String> {
        let above = regex::Regex::new(above).expect("a valid pattern");
        // A module declared `#[cfg(test)]`, by its name or by the file its `#[path]` gives.
        let test_module = regex::Regex::new(
            r#"#\[cfg\(test\)\]\s*(?:#\[path = "(\w+)\.rs"\]\s*)?(?:#\[[^\n]*\]\s*)*(?:pub(?:\([a-z]+\))? )?mod (\w+);"#,
        )
        .expect("a valid pattern");
        let files: Vec<_> = rust_files(&src_dir().join(folder))
            .into_iter()
            .map(|f| (rel_path(&f), std::fs::read_to_string(&f).expect("a source")))
            .collect();
        assert!(files.len() > 5, "{folder} holds {} files", files.len());
        let mut tests = Vec::new();
        for (path, text) in &files {
            // A `#[path]` counts from the file's own folder, a module's name from its module's.
            let beside = path.rfind('/').map_or("", |i| &path[..=i]);
            let under = path
                .strip_suffix("mod.rs")
                .map_or_else(|| path.replace(".rs", "/"), str::to_string);
            for m in test_module.captures_iter(text) {
                let home = m.get(1).map_or_else(
                    || format!("{under}{}", &m[2]),
                    |p| format!("{beside}{}", p.as_str()),
                );
                tests.extend([format!("{home}.rs"), format!("{home}/")]);
            }
        }
        let mut out = Vec::new();
        for (path, text) in &files {
            if tests.iter().any(|t| path.starts_with(t.as_str())) {
                continue;
            }
            for line in production(text).lines().map(str::trim) {
                if !line.starts_with("//") && above.is_match(line) {
                    out.push(format!("{path}: {line}"));
                }
            }
        }
        out
    }

    /// The client's UI is layered: the frames use the glue screens' code and the host, the glue
    /// screens use the host, and nothing below names what stands on it. What the host needs from
    /// above reaches it as a hook, a queued step, a resource it owns or a set the owner joins.
    #[test]
    fn nothing_below_names_the_frames_or_the_glue_screens() {
        assert_eq!(
            lines_naming("ui_host", r"\bcrate::(?:frames|glue)\b"),
            Vec::<String>::new(),
            "`ui_host` names a layer above it"
        );
        assert_eq!(
            lines_naming("glue", r"\bcrate::frames\b"),
            Vec::<String>::new(),
            "`glue` names a layer above it"
        );
    }

    /// The search itself: the frames name the host.
    #[test]
    fn the_layer_search_finds_what_it_looks_for() {
        assert!(!lines_naming("frames", r"\bcrate::ui_host\b").is_empty());
    }
}
