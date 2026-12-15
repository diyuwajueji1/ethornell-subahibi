//! Structured per-game runtime settings loaded from `<game_dir>/config.toml`.
//!
//! Design principle:
//! - Bug fixes and platform defaults (Subahibi config fix, Subahibi volume
//!   curve, Retina speaker rendering, macOS edge-to-edge) are built into the
//!   game profile / platform defaults rather than gated behind env-var flags.
//! - Genuine user preferences live in `<game_dir>/config.toml` under
//!   `[display]`, `[input]`, `[storage]`, and `[bilingual]`, with zero-config
//!   auto-discovery for bundled resources like `subahibi_bilingual.tsv`.
//! - Optional `ETHORNELL_*` environment variables are retained strictly as
//!   CLI/test overrides, not required deployment configuration.

use crate::bilingual::{self, BilingualMode};
use std::path::{Path, PathBuf};

const CONFIG_FILE: &str = "config.toml";
const BILINGUAL_DICT_FILENAME: &str = "subahibi_bilingual.tsv";

pub(crate) fn is_subahibi_game_id(game_id: &str) -> bool {
    game_id.to_ascii_lowercase().starts_with("subarashikihibi")
}

/// Read optional `[display] font` from `<game_root>/config.toml` before VM
/// bootstrap so font selection honors user preferences without requiring
/// environment variables.
pub(crate) fn configured_display_font(game_root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(game_root.join(CONFIG_FILE)).ok()?;
    let doc = text
        .trim_start_matches('\u{feff}')
        .parse::<toml_edit::DocumentMut>()
        .ok()?;
    let font = doc
        .get("display")?
        .as_table_like()?
        .get("font")?
        .as_str()?
        .trim();
    (!font.is_empty()).then(|| font.to_owned())
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AppSettings {
    pub(crate) is_subahibi: bool,
    pub(crate) subahibi_config_fix: bool,
    pub(crate) subahibi_volume_curve: bool,
    pub(crate) dialogue_scale: f32,
    pub(crate) edge_to_edge: bool,
    pub(crate) retina_window_text: bool,
    pub(crate) font: Option<String>,
    pub(crate) no_space_skip: bool,
    pub(crate) portable: Option<bool>,
    pub(crate) video_hardware_override: bool,
    pub(crate) bilingual_dict_path: Option<PathBuf>,
    pub(crate) bilingual_mode: BilingualMode,
    pub(crate) ruby_color_override: Option<[f32; 3]>,
}

impl AppSettings {
    pub(crate) fn defaults_for_game(is_subahibi: bool) -> Self {
        let is_macos = cfg!(target_os = "macos");
        Self {
            is_subahibi,
            subahibi_config_fix: is_subahibi,
            subahibi_volume_curve: is_subahibi,
            dialogue_scale: if is_subahibi { 0.85 } else { 1.0 },
            edge_to_edge: is_macos,
            retina_window_text: is_macos,
            font: None,
            no_space_skip: is_subahibi,
            portable: if is_subahibi { Some(true) } else { None },
            video_hardware_override: false,
            bilingual_dict_path: None,
            bilingual_mode: BilingualMode::Bilingual,
            ruby_color_override: None,
        }
    }

    /// Load settings from `<game_root>/config.toml`, apply profile defaults,
    /// auto-discover bundled dictionary paths, and apply optional CLI/test
    /// environment overrides.
    pub(crate) fn load(game_root: &Path, game_id: &str) -> Self {
        let is_subahibi = is_subahibi_game_id(game_id);
        let mut settings = Self::defaults_for_game(is_subahibi);
        if let Ok(text) = std::fs::read_to_string(game_root.join(CONFIG_FILE)) {
            settings.apply_toml(&text, game_root);
        }
        settings.apply_env_overrides();
        if settings.bilingual_dict_path.is_none() {
            settings.bilingual_dict_path = auto_discover_bilingual_dict(game_root);
        }
        settings
    }

    pub(crate) fn apply_toml(&mut self, text: &str, game_root: &Path) {
        let Ok(doc) = text
            .trim_start_matches('\u{feff}')
            .parse::<toml_edit::DocumentMut>()
        else {
            tracing::warn!(path = %game_root.join(CONFIG_FILE).display(), "failed to parse config.toml; using defaults");
            return;
        };

        if let Some(display) = doc.get("display").and_then(|v| v.as_table_like()) {
            if let Some(scale) = display
                .get("dialogue_scale")
                .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
            {
                let s = scale as f32;
                if (0.75..=1.0).contains(&s) {
                    self.dialogue_scale = s;
                }
            }
            if let Some(v) = display.get("edge_to_edge").and_then(|v| v.as_bool()) {
                self.edge_to_edge = v;
            }
            if let Some(v) = display.get("retina_window_text").and_then(|v| v.as_bool()) {
                self.retina_window_text = v;
            }
            if let Some(font) = display.get("font").and_then(|v| v.as_str()).map(str::trim) {
                if !font.is_empty() {
                    self.font = Some(font.to_owned());
                }
            }
        }

        if let Some(input) = doc.get("input").and_then(|v| v.as_table_like()) {
            if let Some(v) = input.get("no_space_skip").and_then(|v| v.as_bool()) {
                self.no_space_skip = v;
            }
        }

        if let Some(storage) = doc.get("storage").and_then(|v| v.as_table_like()) {
            if let Some(v) = storage.get("portable").and_then(|v| v.as_bool()) {
                self.portable = Some(v);
            }
        }

        if let Some(video) = doc.get("video").and_then(|v| v.as_table_like()) {
            if let Some(v) = video.get("hardware_override").and_then(|v| v.as_bool()) {
                self.video_hardware_override = v;
            }
        }

        if let Some(bi) = doc.get("bilingual").and_then(|v| v.as_table_like()) {
            if let Some(dict) = bi.get("dict").and_then(|v| v.as_str()).map(str::trim) {
                if !dict.is_empty() {
                    let p = PathBuf::from(dict);
                    self.bilingual_dict_path = Some(if p.is_absolute() {
                        p
                    } else {
                        game_root.join(p)
                    });
                }
            }
            if let Some(mode) = bi.get("mode").and_then(|v| v.as_str()) {
                self.bilingual_mode = BilingualMode::parse_label(mode);
            }
            if let Some(color) = bi.get("ruby_color").and_then(|v| v.as_str()) {
                if color.trim().eq_ignore_ascii_case("auto") {
                    self.ruby_color_override = None;
                } else if let Some(rgb) = bilingual::parse_hex_rgb(color) {
                    self.ruby_color_override = Some(rgb);
                }
            }
        }
    }

    fn apply_env_overrides(&mut self) {
        if let Some(v) = parse_bool_env("ETHORNELL_SUBAHIBI_CONFIG_FIX") {
            self.subahibi_config_fix = v;
        }
        if let Some(v) = parse_bool_env("ETHORNELL_SUBAHIBI_VOLUME_CURVE") {
            self.subahibi_volume_curve = v;
        }
        if let Some(v) = parse_bool_env("ETHORNELL_MAC_EDGE_TO_EDGE") {
            self.edge_to_edge = v;
        }
        if let Some(v) = parse_bool_env("ETHORNELL_RETINA_WINDOW_TEXT") {
            self.retina_window_text = v;
        }
        if let Some(v) = parse_bool_env("ETHORNELL_NO_SPACE_SKIP") {
            self.no_space_skip = v;
        }
        if let Some(v) = parse_bool_env("ETHORNELL_PORTABLE") {
            self.portable = Some(v);
        }
        if let Some(v) = parse_bool_env("ETHORNELL_MAC_AV_MOVIE") {
            self.video_hardware_override = v;
        }
        if let Ok(raw) = std::env::var("ETHORNELL_DIALOGUE_SCALE")
            && let Ok(scale) = raw.trim().parse::<f32>()
            && (0.75..=1.0).contains(&scale)
        {
            self.dialogue_scale = scale;
        }
        if let Some(path) = std::env::var_os("ETHORNELL_BILINGUAL_DICT")
            && !path.is_empty()
        {
            self.bilingual_dict_path = Some(PathBuf::from(path));
        }
        if let Ok(mode) = std::env::var("ETHORNELL_BILINGUAL_MODE") {
            self.bilingual_mode = BilingualMode::parse_label(&mode);
        }
        if let Some(rgb) = bilingual::ruby_color_override_from_env() {
            self.ruby_color_override = Some(rgb);
        }
    }
}

fn parse_bool_env(key: &str) -> Option<bool> {
    let raw = std::env::var(key).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Auto-discover `subahibi_bilingual.tsv` in standard locations without
/// requiring any hardcoded path in `Info.plist`:
/// 1. `<game_root>/subahibi_bilingual.tsv`
/// 2. `<current_exe_dir>/../Resources/subahibi_bilingual.tsv` (macOS `.app` bundle)
/// 3. `<current_exe_dir>/subahibi_bilingual.tsv`
fn auto_discover_bilingual_dict(game_root: &Path) -> Option<PathBuf> {
    let in_game = game_root.join(BILINGUAL_DICT_FILENAME);
    if in_game.is_file() {
        return Some(in_game);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let in_bundle_res = exe_dir.join("../Resources").join(BILINGUAL_DICT_FILENAME);
        if in_bundle_res.is_file() {
            return Some(in_bundle_res);
        }
        let beside_exe = exe_dir.join(BILINGUAL_DICT_FILENAME);
        if beside_exe.is_file() {
            return Some(beside_exe);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subahibi_profile_enables_sane_defaults_without_env_vars() {
        let s = AppSettings::defaults_for_game(is_subahibi_game_id("Subarashikihibi15th"));
        assert!(s.is_subahibi);
        assert!(s.subahibi_config_fix);
        assert!(s.subahibi_volume_curve);
        assert!(s.no_space_skip);
        assert!((s.dialogue_scale - 0.85).abs() < 1e-6);
        assert_eq!(s.portable, Some(true));
        assert!(!s.video_hardware_override);

        let hd = AppSettings::defaults_for_game(is_subahibi_game_id("SubarashikihibiHD"));
        assert!(hd.is_subahibi);
        assert!(hd.subahibi_config_fix);

        let other = AppSettings::defaults_for_game(is_subahibi_game_id("Tayutama2TV"));
        assert!(!other.is_subahibi);
        assert!(!other.subahibi_config_fix);
        assert!(!other.no_space_skip);
        assert!((other.dialogue_scale - 1.0).abs() < 1e-6);
    }

    #[test]
    fn parses_structured_config_toml_sections() {
        let toml = r##"
[game]
nls = "cp932"

[display]
dialogue_scale = 0.90
edge_to_edge = false
retina_window_text = true
font = "Hiragino Mincho ProN"

[input]
no_space_skip = false

[storage]
portable = false

[video]
hardware_override = true

[bilingual]
dict = "dicts/custom.tsv"
mode = "jp"
ruby_color = "#225588"
"##;
        let mut s = AppSettings::defaults_for_game(true);
        s.apply_toml(toml, Path::new("/games/subahibi"));
        assert!((s.dialogue_scale - 0.90).abs() < 1e-6);
        assert!(!s.edge_to_edge);
        assert!(s.retina_window_text);
        assert_eq!(s.font.as_deref(), Some("Hiragino Mincho ProN"));
        assert!(!s.no_space_skip);
        assert_eq!(s.portable, Some(false));
        assert!(s.video_hardware_override);
        assert_eq!(
            s.bilingual_dict_path.as_deref(),
            Some(Path::new("/games/subahibi/dicts/custom.tsv"))
        );
        assert_eq!(s.bilingual_mode, BilingualMode::JapaneseRuby);
        let rgb = s.ruby_color_override.expect("parsed ruby_color");
        assert!((rgb[0] - 0x22 as f32 / 255.0).abs() < 1e-4);
    }
}
