use crate::{snapshot::TextNodeShadow, text_anim::RuntimeRubySpan};
use ethornell_render::TextGlow;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BilingualMode {
    /// Japanese primary text with full-kanji furigana + Chinese secondary subtitle.
    Bilingual,
    /// Japanese primary text with full-kanji furigana only (Chinese hidden).
    JapaneseRuby,
    /// Original script text as-is.
    Original,
}

impl BilingualMode {
    pub(crate) fn from_env() -> Self {
        match std::env::var("ETHORNELL_BILINGUAL_MODE")
            .ok()
            .as_deref()
            .map(str::trim)
        {
            Some("jp" | "japanese" | "ruby") => Self::JapaneseRuby,
            Some("original" | "cn" | "off") => Self::Original,
            _ => Self::Bilingual,
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Bilingual => Self::JapaneseRuby,
            Self::JapaneseRuby => Self::Original,
            Self::Original => Self::Bilingual,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Bilingual => "中日对照+全振假名",
            Self::JapaneseRuby => "纯日文+全振假名",
            Self::Original => "原中文",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BilingualEntry {
    pub(crate) jp: String,
    pub(crate) ruby_spans: Vec<RuntimeRubySpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChoiceBannerOverlay {
    pub(crate) jp: String,
    pub(crate) ruby_spans: Vec<RuntimeRubySpan>,
    pub(crate) cn: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct BilingualDictionary {
    lines: HashMap<String, BilingualEntry>,
    scoped: HashMap<(String, String), BilingualEntry>,
    speakers: HashMap<String, Vec<RuntimeRubySpan>>,
    choices: HashMap<String, ChoiceBannerOverlay>,
}

impl BilingualDictionary {
    pub(crate) fn load_from_env() -> Option<Self> {
        let path = std::env::var_os("ETHORNELL_BILINGUAL_DICT")?;
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                let dict = Self::parse_tsv(&content);
                tracing::info!(
                    path = %std::path::Path::new(&path).display(),
                    lines = dict.lines.len(),
                    scoped = dict.scoped.len(),
                    speakers = dict.speakers.len(),
                    choices = dict.choices.len(),
                    "loaded bilingual furigana dictionary"
                );
                Some(dict)
            }
            Err(error) => {
                tracing::warn!(?path, %error, "failed to load ETHORNELL_BILINGUAL_DICT");
                None
            }
        }
    }

    pub(crate) fn parse_tsv(content: &str) -> Self {
        let mut dict = Self::default();
        for line in content.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            match parts.as_slice() {
                ["L", cn, jp, spans] => {
                    let cn = unescape_tsv(cn);
                    let jp = unescape_tsv(jp);
                    let ruby_spans = parse_ruby_spans(spans);
                    dict.lines.insert(cn, BilingualEntry { jp, ruby_spans });
                }
                ["P", script, cn, jp, spans] => {
                    let script = script.to_ascii_lowercase();
                    let cn = unescape_tsv(cn);
                    let jp = unescape_tsv(jp);
                    let ruby_spans = parse_ruby_spans(spans);
                    dict.scoped
                        .insert((script, cn), BilingualEntry { jp, ruby_spans });
                }
                ["S", name, spans] => {
                    let name = unescape_tsv(name);
                    let ruby_spans = parse_ruby_spans(spans);
                    if !ruby_spans.is_empty() {
                        dict.speakers.insert(name, ruby_spans);
                    }
                }
                ["C", resource, jp, spans, cn] => {
                    let key = resource.to_ascii_lowercase();
                    dict.choices.insert(
                        key,
                        ChoiceBannerOverlay {
                            jp: unescape_tsv(jp),
                            ruby_spans: parse_ruby_spans(spans),
                            cn: unescape_tsv(cn),
                        },
                    );
                }
                _ => {}
            }
        }
        dict
    }

    /// Look up the Japanese + full-furigana counterpart for a CN script string.
    /// Preserves leading form-feed (`\x0c`) and leading/trailing newlines so
    /// BGI page-break / line-break control flow stays 100% intact.
    pub(crate) fn lookup_line(
        &self,
        scenario: Option<&str>,
        raw_cn: &str,
    ) -> Option<(String, Vec<RuntimeRubySpan>, Option<String>)> {
        let (has_ff, after_ff) = match raw_cn.strip_prefix('\x0c') {
            Some(rest) => (true, rest),
            None => (false, raw_cn),
        };
        let lead_nl = after_ff.chars().take_while(|&c| c == '\n').count();
        let after_lead = &after_ff[lead_nl..];
        let trail_nl = after_lead.chars().rev().take_while(|&c| c == '\n').count();
        let core_len = after_lead.len().saturating_sub(trail_nl);
        let core = &after_lead[..core_len];
        if core.is_empty() {
            return None;
        }
        let entry = scenario
            .and_then(|s| self.scoped.get(&(s.to_ascii_lowercase(), core.to_owned())))
            .or_else(|| self.lines.get(core))?;

        let mut jp = String::with_capacity(raw_cn.len() + entry.jp.len());
        if has_ff {
            jp.push('\x0c');
        }
        for _ in 0..lead_nl {
            jp.push('\n');
        }
        jp.push_str(&entry.jp);
        for _ in 0..trail_nl {
            jp.push('\n');
        }
        // Ruby span offsets are relative to the parsed text (which strips `\x0c`
        // before parsing, keeping `lead_nl` leading `\n` chars).
        let spans = entry
            .ruby_spans
            .iter()
            .map(|span| RuntimeRubySpan {
                start_char: span.start_char + lead_nl,
                end_char: span.end_char + lead_nl,
                reading: span.reading.clone(),
            })
            .collect();
        let subtitle = (core != entry.jp).then(|| core.to_owned());
        Some((jp, spans, subtitle))
    }

    pub(crate) fn lookup_speaker(&self, name: &str) -> Option<&[RuntimeRubySpan]> {
        let trimmed = name.trim();
        self.speakers.get(trimmed).map(Vec::as_slice)
    }

    pub(crate) fn lookup_choice(&self, resource_name: &str) -> Option<&ChoiceBannerOverlay> {
        let stem = resource_name
            .rsplit(':')
            .next()
            .unwrap_or(resource_name)
            .to_ascii_lowercase();
        self.choices.get(&stem)
    }
}

fn unescape_tsv(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_ruby_spans(encoded: &str) -> Vec<RuntimeRubySpan> {
    if encoded.is_empty() {
        return Vec::new();
    }
    encoded
        .split(';')
        .filter_map(|item| {
            let (range, reading) = item.split_once('=')?;
            let (start, end) = range.split_once(':')?;
            let start_char = start.parse::<usize>().ok()?;
            let end_char = end.parse::<usize>().ok()?;
            (!reading.is_empty() && start_char < end_char).then(|| RuntimeRubySpan {
                start_char,
                end_char,
                reading: reading.to_owned(),
            })
        })
        .collect()
}

pub(crate) fn parse_hex_rgb(value: &str) -> Option<[f32; 3]> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    Some([
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
    ])
}

pub(crate) fn ruby_color_override_from_env() -> Option<[f32; 3]> {
    std::env::var("ETHORNELL_RUBY_COLOR")
        .ok()
        .and_then(|v| parse_hex_rgb(&v))
}

fn relative_luminance(color: [f32; 4]) -> f32 {
    0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2]
}

/// UX-designed contrast-adaptive furigana color:
/// - Light frosted ADV box (dark body text): Deep Sky Cerulean `#1E4D7B`
///   (8.8:1 contrast on white, echoing Subahibi's blue sky motif while staying
///   clearly subordinate to `#000000` body kanji).
/// - Dark NVL narration screen (light body text): Soft Sky Ice `#9CD2FF`
///   (>11:1 contrast on dark backgrounds, gentle on the eyes).
pub(crate) fn resolve_ruby_color(body_color: [f32; 4], override_rgb: Option<[f32; 3]>) -> [f32; 4] {
    if let Some([r, g, b]) = override_rgb {
        return [r, g, b, body_color[3]];
    }
    if relative_luminance(body_color) < 0.5 {
        [30.0 / 255.0, 77.0 / 255.0, 123.0 / 255.0, body_color[3]]
    } else {
        [156.0 / 255.0, 210.0 / 255.0, 255.0 / 255.0, body_color[3]]
    }
}

/// Crisp halo for furigana so small readings remain effortlessly legible even
/// over dark anime hair or bright highlights behind translucent message boxes.
pub(crate) fn resolve_ruby_glow(body_color: [f32; 4], shadow: TextNodeShadow) -> Option<TextGlow> {
    match shadow {
        TextNodeShadow::Message(Some(effect)) if effect.mode == 2 => Some(TextGlow {
            radius_x: 1,
            radius_y: 1,
            rgb: [
                (effect.rgb >> 16) as u8,
                (effect.rgb >> 8) as u8,
                effect.rgb as u8,
            ],
            concentration: effect.concentration.max(208) as u32,
        }),
        TextNodeShadow::Message(Some(effect)) => Some(TextGlow {
            radius_x: 1,
            radius_y: 1,
            rgb: [
                (effect.rgb >> 16) as u8,
                (effect.rgb >> 8) as u8,
                effect.rgb as u8,
            ],
            concentration: effect.concentration.max(192) as u32,
        }),
        _ => {
            let rgb = if relative_luminance(body_color) < 0.5 {
                [255, 255, 255]
            } else {
                [0, 0, 0]
            };
            Some(TextGlow {
                radius_x: 1,
                radius_y: 1,
                rgb,
                concentration: 208,
            })
        }
    }
}

/// Secondary Chinese subtitle color + halo paired with the active scene polarity.
pub(crate) fn resolve_cn_subtitle_style(body_color: [f32; 4]) -> ([f32; 4], TextGlow) {
    if relative_luminance(body_color) < 0.5 {
        // Light ADV box: Warm Slate Charcoal #3B4252 + crisp white halo
        (
            [
                59.0 / 255.0,
                66.0 / 255.0,
                82.0 / 255.0,
                (body_color[3] * 0.92).clamp(0.0, 1.0),
            ],
            TextGlow {
                radius_x: 1,
                radius_y: 1,
                rgb: [255, 255, 255],
                concentration: 224,
            },
        )
    } else {
        // Dark NVL screen: Cool Mist #C8D3E0 + dark halo
        (
            [
                200.0 / 255.0,
                211.0 / 255.0,
                224.0 / 255.0,
                (body_color[3] * 0.92).clamp(0.0, 1.0),
            ],
            TextGlow {
                radius_x: 1,
                radius_y: 1,
                rgb: [0, 0, 0],
                concentration: 224,
            },
        )
    }
}

/// Prevent consecutive ruby runs on the same line from colliding horizontally.
pub(crate) fn deoverlap_ruby_runs(runs: &mut [(String, f32, f32, f32)]) {
    if runs.len() < 2 {
        return;
    }
    runs.sort_by(|a, b| {
        let line_cmp = (a.2 / 4.0).round().total_cmp(&(b.2 / 4.0).round());
        line_cmp.then_with(|| a.1.total_cmp(&b.1))
    });
    let mut prev_y = f32::NAN;
    let mut prev_right = f32::NEG_INFINITY;
    for (reading, x, y, size) in runs.iter_mut() {
        let same_line = (prev_y - *y).abs() <= 4.0;
        if same_line && *x < prev_right + 1.5 {
            *x = prev_right + 1.5;
        }
        let width = reading
            .chars()
            .map(|ch| if ch.is_ascii() { 0.55 } else { 1.0 })
            .sum::<f32>()
            * *size;
        prev_y = *y;
        prev_right = *x + width;
    }
}

/// Wrap secondary Chinese subtitle text cleanly within `max_width` pixels,
/// honoring basic CJK kinsoku line-start punctuation.
pub(crate) fn wrap_subtitle_text(text: &str, max_width: f32, font_size: f32) -> (String, usize) {
    let max_width = max_width.max(font_size * 4.0);
    let mut out = String::with_capacity(text.len() + 8);
    let mut line_width = 0.0f32;
    let mut lines = 1usize;
    let chars: Vec<char> = text.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '\n' {
            out.push('\n');
            line_width = 0.0;
            lines += 1;
            continue;
        }
        let w = if ch.is_ascii() {
            if ch.is_ascii_whitespace() {
                font_size * 0.35
            } else {
                font_size * 0.55
            }
        } else {
            font_size
        };
        let is_kinsoku_start = matches!(
            ch,
            '，' | '。' | '、' | '！' | '？' | '…' | '」' | '』' | '）' | '：' | '；' | '—' | '～' | '.' | ',' | '!' | '?'
        );
        if line_width > 0.0 && line_width + w > max_width && !is_kinsoku_start {
            // Avoid stranding an opening bracket at end of line
            out.push('\n');
            line_width = 0.0;
            lines += 1;
        } else if line_width > 0.0
            && line_width + w > max_width + font_size * 1.1
            && i + 1 < chars.len()
        {
            out.push('\n');
            line_width = 0.0;
            lines += 1;
        }
        out.push(ch);
        line_width += w;
    }
    (out, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tsv_and_resolves_scoped_and_global_lines() {
        let tsv = "\
L\t「啊……」\t「あ……」\t
L\t　我回過神來的時候\t　気が付くと\t1:2=き;3:4=つ
P\t1-1_0710_dream\t「啊……」\t「ああ……」\t
S\t由岐\t0:2=ゆき
C\t1-1_0715_01-2\tそんなこと出来ない\t5:7=でき\t我做不到那种事
";
        let dict = BilingualDictionary::parse_tsv(tsv);
        let (jp, spans, cn) = dict
            .lookup_line(Some("1-1_0712_dream"), "\x0c\n　我回過神來的時候\n")
            .expect("global line match");
        assert_eq!(jp, "\x0c\n　気が付くと\n");
        assert_eq!(cn.as_deref(), Some("　我回過神來的時候"));
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[0].start_char, spans[0].end_char, spans[0].reading.as_str()), (2, 3, "き"));
        assert_eq!((spans[1].start_char, spans[1].end_char, spans[1].reading.as_str()), (4, 5, "つ"));

        let (scoped_jp, _, _) = dict
            .lookup_line(Some("1-1_0710_Dream"), "「啊……」")
            .expect("scoped match");
        assert_eq!(scoped_jp, "「ああ……」");

        assert_eq!(dict.lookup_speaker("由岐").unwrap()[0].reading, "ゆき");
        let choice = dict.lookup_choice("data02xxx.arc:1-1_0715_01-2").unwrap();
        assert_eq!(choice.cn, "我做不到那种事");
        assert_eq!(choice.ruby_spans[0].reading, "でき");
    }

    #[test]
    fn ruby_color_adapts_to_light_and_dark_text_polarity() {
        let on_light_box = resolve_ruby_color([0.0, 0.0, 0.0, 1.0], None);
        // Deep sky cerulean: blue channel dominates, dark enough for high contrast on white
        assert!(on_light_box[2] > on_light_box[1] && on_light_box[1] > on_light_box[0]);
        assert!(relative_luminance(on_light_box) < 0.35);

        let on_dark_nvl = resolve_ruby_color([1.0, 1.0, 1.0, 1.0], None);
        // Soft sky ice: bright pastel blue for high contrast on dark background
        assert!(on_dark_nvl[2] > on_dark_nvl[0]);
        assert!(relative_luminance(on_dark_nvl) > 0.65);

        let overridden = resolve_ruby_color([0.0, 0.0, 0.0, 0.5], parse_hex_rgb("#AA3322"));
        assert!((overridden[0] - 0xAA as f32 / 255.0).abs() < 1e-4);
        assert!((overridden[3] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn deoverlap_pushes_colliding_ruby_runs_apart() {
        let mut runs = vec![
            ("みなかみ".to_owned(), 100.0, 50.0, 13.0),
            ("ゆき".to_owned(), 140.0, 50.0, 13.0),
        ];
        deoverlap_ruby_runs(&mut runs);
        assert!(runs[1].1 >= 100.0 + 4.0 * 13.0 + 1.5 - 1e-3);
    }

    #[test]
    fn no_space_skip_blocks_space_hold_while_preserving_tap_and_ctrl() {
        use ethornell_vm::SysApi;
        let manager =
            ethornell_archive::ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = crate::RuntimeTraceApi::new(manager);
        api.no_space_skip = true;
        api.window_focused = true;
        api.window_restored = true;
        api.input_configuration_enabled = 1;
        // Register Space (0x20) and Ctrl (0x11) as skip keys.
        api.configured_input_classes
            .insert(i32::MIN, vec![0x20, 0x11]);

        // Holding Space must not trigger the skip gate when no_space_skip is active.
        api.input_physically_held.insert(0x20);
        assert_eq!(api.query_configured_input_gate(), 0);
        // Holding Ctrl still triggers skip.
        api.input_physically_held.insert(0x11);
        assert_eq!(api.query_configured_input_gate(), 1);

        // With no_space_skip disabled, Space triggers the gate again.
        api.input_physically_held.remove(&0x11);
        api.input_latched_state = 0;
        api.no_space_skip = false;
        assert_eq!(api.query_configured_input_gate(), 1);
    }

    #[test]
    fn cycle_bilingual_mode_reformats_active_message_page() {
        let manager =
            ethornell_archive::ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = crate::RuntimeTraceApi::new(manager);
        let tsv = "L\t你好世界\tこんにちは世界\t5:7=せかい\n";
        api.bilingual_dict = Some(std::sync::Arc::new(BilingualDictionary::parse_tsv(tsv)));
        api.bilingual_mode = BilingualMode::Bilingual;

        let surface_id = 42;
        api.draw_window_text_at_once(surface_id, "你好世界", None);
        let node_id = *api
            .text_nodes
            .iter()
            .find_map(|(id, n)| (n.target_surface == Some(surface_id)).then_some(id))
            .expect("text node created");
        assert_eq!(api.text_nodes[&node_id].text, "こんにちは世界");
        assert_eq!(api.text_nodes[&node_id].ruby_spans.len(), 1);
        assert_eq!(api.text_nodes[&node_id].ruby_spans[0].reading, "せかい");
        assert_eq!(
            api.message_pages
                .get(&surface_id)
                .and_then(|p| p.active_cn_subtitle.as_deref()),
            Some("你好世界")
        );

        // Cycle to JapaneseRuby: JP + ruby stay, CN subtitle turns off.
        assert_eq!(api.cycle_bilingual_mode(), BilingualMode::JapaneseRuby);
        assert_eq!(api.text_nodes[&node_id].text, "こんにちは世界");
        assert_eq!(api.text_nodes[&node_id].ruby_spans.len(), 1);
        assert!(api.message_pages[&surface_id].active_cn_subtitle.is_none());

        // Cycle to Original: restores original Chinese with no auto-ruby.
        assert_eq!(api.cycle_bilingual_mode(), BilingualMode::Original);
        assert_eq!(api.text_nodes[&node_id].text, "你好世界");
        assert!(api.text_nodes[&node_id].ruby_spans.is_empty());

        // Cycle back to Bilingual.
        assert_eq!(api.cycle_bilingual_mode(), BilingualMode::Bilingual);
        assert_eq!(api.text_nodes[&node_id].text, "こんにちは世界");
        assert_eq!(
            api.message_pages[&surface_id]
                .active_cn_subtitle
                .as_deref(),
            Some("你好世界")
        );
    }
}
