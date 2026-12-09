use crate::{snapshot::TextNodeShadow, text_anim::RuntimeRubySpan};
use ethornell_render::TextGlow;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BilingualMode {
    /// Japanese primary text with full-kanji furigana + secondary translated subtitle (EN/SC/TC/etc.).
    Bilingual,
    /// Japanese primary text with full-kanji furigana only (secondary subtitle hidden).
    JapaneseRuby,
    /// Original script text as-is.
    #[default]
    Original,
}

impl BilingualMode {
    pub(crate) fn parse_label(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "jp" | "japanese" | "ruby" => Self::JapaneseRuby,
            "original" | "cn" | "en" | "off" => Self::Original,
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
            Self::Bilingual => "bilingual+furigana",
            Self::JapaneseRuby => "jp+furigana",
            Self::Original => "original",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BilingualEntry {
    pub(crate) jp: String,
    pub(crate) ruby_spans: Vec<RuntimeRubySpan>,
    /// Optional explicit secondary subtitle (e.g. English/Chinese translation
    /// when running against a pure Japanese script). When `None`, the raw
    /// script line itself is shown as the subtitle if it differs from `jp`.
    pub(crate) subtitle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChoiceBannerOverlay {
    pub(crate) jp: String,
    pub(crate) ruby_spans: Vec<RuntimeRubySpan>,
    pub(crate) subtitle: String,
}

/// Self-contained state and policy boundary for the optional bilingual subtitle
/// and kanji furigana overlay. When no dictionary is loaded or `mode` is
/// `BilingualMode::Original`, all overlay queries become no-ops and core BGI
/// text rendering runs unmodified.
#[derive(Clone, Default)]
pub(crate) struct TextOverlay {
    dict: Option<Arc<BilingualDictionary>>,
    mode: BilingualMode,
    ruby_color_override: Option<[f32; 3]>,
}

impl TextOverlay {
    pub(crate) fn configure(
        &mut self,
        dict: Option<Arc<BilingualDictionary>>,
        mode: BilingualMode,
        ruby_color_override: Option<[f32; 3]>,
    ) {
        self.ruby_color_override = ruby_color_override;
        if let Some(dict) = dict {
            self.dict = Some(dict);
            self.mode = mode;
        } else {
            self.dict = None;
            self.mode = BilingualMode::Original;
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.dict.is_some() && self.mode != BilingualMode::Original
    }

    pub(crate) fn shows_subtitles(&self) -> bool {
        self.dict.is_some() && self.mode == BilingualMode::Bilingual
    }

    pub(crate) fn mode(&self) -> BilingualMode {
        self.mode
    }

    /// Advance `Bilingual -> JapaneseRuby -> Original`. Returns `None` if no
    /// dictionary is loaded.
    pub(crate) fn cycle_mode(&mut self) -> Option<BilingualMode> {
        self.dict.as_ref()?;
        self.mode = self.mode.next();
        Some(self.mode)
    }

    /// Look up a dialogue/narration line under the current overlay mode.
    /// Returns `(primary_text, extra_ruby, optional_subtitle)` when active and
    /// matched.
    pub(crate) fn lookup_line(
        &self,
        scenario: Option<&str>,
        raw_text: &str,
    ) -> Option<(String, Vec<RuntimeRubySpan>, Option<String>)> {
        if !self.is_active() {
            return None;
        }
        let (jp, spans, sub) = self.dict.as_ref()?.lookup_line(scenario, raw_text)?;
        let subtitle = (self.mode == BilingualMode::Bilingual)
            .then_some(sub)
            .flatten();
        Some((jp, spans, subtitle))
    }

    pub(crate) fn lookup_speaker(&self, name: &str) -> Option<&[RuntimeRubySpan]> {
        if !self.is_active() {
            return None;
        }
        self.dict.as_ref()?.lookup_speaker(name)
    }

    pub(crate) fn lookup_choice(&self, resource_name: &str) -> Option<&ChoiceBannerOverlay> {
        if !self.is_active() {
            return None;
        }
        self.dict.as_ref()?.lookup_choice(resource_name)
    }

    /// Compute furigana fill color and optional halo glow for a text node.
    pub(crate) fn ruby_style(
        &self,
        body_color: [f32; 4],
        shadow: TextNodeShadow,
    ) -> ([f32; 4], Option<TextGlow>) {
        let color = resolve_ruby_color(body_color, self.ruby_color_override);
        let glow = match shadow {
            TextNodeShadow::Message(_) => resolve_ruby_glow(body_color, shadow),
            TextNodeShadow::Default(_) => {
                if self.is_active() {
                    resolve_ruby_glow(body_color, shadow)
                } else {
                    None
                }
            }
        };
        (color, glow)
    }

    /// Raise auto-generated ruby height slightly when overlay furigana is
    /// active so small readings stay readable on Retina displays.
    pub(crate) fn adjust_ruby_height(
        &self,
        node_size: f32,
        has_ruby_spans: bool,
        current_height: f32,
    ) -> f32 {
        if self.is_active() && has_ruby_spans {
            current_height.max((node_size * 0.44).clamp(11.5, 14.0))
        } else {
            current_height
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct BilingualDictionary {
    lines: HashMap<String, BilingualEntry>,
    scoped: HashMap<(String, String), BilingualEntry>,
    speakers: HashMap<String, Vec<RuntimeRubySpan>>,
    choices: HashMap<String, ChoiceBannerOverlay>,
}

impl BilingualDictionary {
    pub(crate) fn load_from_path(path: &std::path::Path) -> Option<Self> {
        match std::fs::read_to_string(path) {
            Ok(content) => {
                let dict = Self::parse_tsv(&content);
                tracing::info!(
                    path = %path.display(),
                    lines = dict.lines.len(),
                    scoped = dict.scoped.len(),
                    speakers = dict.speakers.len(),
                    choices = dict.choices.len(),
                    "loaded bilingual furigana dictionary"
                );
                Some(dict)
            }
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "failed to load bilingual dictionary");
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
                ["L", key, jp, spans] => {
                    let key = unescape_tsv(key);
                    let jp = unescape_tsv(jp);
                    let ruby_spans = parse_ruby_spans(spans);
                    dict.lines.insert(
                        key,
                        BilingualEntry {
                            jp,
                            ruby_spans,
                            subtitle: None,
                        },
                    );
                }
                ["L", key, jp, spans, subtitle] => {
                    let key = unescape_tsv(key);
                    let jp = unescape_tsv(jp);
                    let ruby_spans = parse_ruby_spans(spans);
                    let sub = unescape_tsv(subtitle);
                    dict.lines.insert(
                        key,
                        BilingualEntry {
                            jp,
                            ruby_spans,
                            subtitle: (!sub.is_empty()).then_some(sub),
                        },
                    );
                }
                ["P", script, key, jp, spans] => {
                    let script = script.to_ascii_lowercase();
                    let key = unescape_tsv(key);
                    let jp = unescape_tsv(jp);
                    let ruby_spans = parse_ruby_spans(spans);
                    dict.scoped.insert(
                        (script, key),
                        BilingualEntry {
                            jp,
                            ruby_spans,
                            subtitle: None,
                        },
                    );
                }
                ["P", script, key, jp, spans, subtitle] => {
                    let script = script.to_ascii_lowercase();
                    let key = unescape_tsv(key);
                    let jp = unescape_tsv(jp);
                    let ruby_spans = parse_ruby_spans(spans);
                    let sub = unescape_tsv(subtitle);
                    dict.scoped.insert(
                        (script, key),
                        BilingualEntry {
                            jp,
                            ruby_spans,
                            subtitle: (!sub.is_empty()).then_some(sub),
                        },
                    );
                }
                ["S", name, spans] => {
                    let name = unescape_tsv(name);
                    let ruby_spans = parse_ruby_spans(spans);
                    if !ruby_spans.is_empty() {
                        dict.speakers.insert(name, ruby_spans);
                    }
                }
                ["C", resource, jp, spans, subtitle] => {
                    let key = resource.to_ascii_lowercase();
                    dict.choices.insert(
                        key,
                        ChoiceBannerOverlay {
                            jp: unescape_tsv(jp),
                            ruby_spans: parse_ruby_spans(spans),
                            subtitle: unescape_tsv(subtitle),
                        },
                    );
                }
                _ => {}
            }
        }
        dict
    }

    /// Look up the Japanese + full-furigana + secondary subtitle entry for a
    /// script line (supports both translated-script keys and original-JP keys).
    /// Preserves leading form-feed (`\x0c`) and leading/trailing newlines so
    /// BGI page-break / line-break control flow stays 100% intact.
    pub(crate) fn lookup_line(
        &self,
        scenario: Option<&str>,
        raw_line: &str,
    ) -> Option<(String, Vec<RuntimeRubySpan>, Option<String>)> {
        let (has_ff, after_ff) = match raw_line.strip_prefix('\x0c') {
            Some(rest) => (true, rest),
            None => (false, raw_line),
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

        let mut jp = String::with_capacity(raw_line.len() + entry.jp.len());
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
        let subtitle = entry
            .subtitle
            .clone()
            .or_else(|| (core != entry.jp).then(|| core.to_owned()));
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

/// Contrast-adaptive furigana color:
/// - Light ADV box (dark body text): `#1E4D7B` (~8.8:1 contrast on white).
/// - Dark NVL screen (light body text): `#9CD2FF` (>11:1 contrast on dark).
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

/// Secondary translated subtitle color + halo paired with the active scene polarity.
pub(crate) fn resolve_subtitle_style(body_color: [f32; 4]) -> ([f32; 4], TextGlow) {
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

fn measure_subtitle_char(ch: char, font_size: f32) -> f32 {
    if crate::snapshot::has_session_font() {
        let advance = crate::snapshot::glyph_advance(ch, font_size, 100.0);
        if advance.is_finite() && advance > 0.0 {
            return advance;
        }
    }
    if ch == ' ' || ch == '\t' {
        font_size * 0.28
    } else if matches!(
        ch,
        'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' | '|' | '`'
    ) {
        font_size * 0.30
    } else if matches!(ch, 'W' | 'M' | 'm' | 'w' | '@' | '%' | '&') {
        font_size * 0.78
    } else if ch.is_ascii() || ('\u{00A0}'..='\u{04FF}').contains(&ch) {
        font_size * 0.54
    } else {
        font_size
    }
}

fn is_cjk_breakable_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3000..=0x303F // CJK symbols and punctuation
            | 0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0xFF01..=0xFF60 // Fullwidth forms
            | 0x2014 | 0x2026 // Em-dash & ellipsis
    )
}

fn is_kinsoku_line_start(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '！'
            | '？'
            | '…'
            | '」'
            | '』'
            | '）'
            | '》'
            | '】'
            | '：'
            | '；'
            | '—'
            | '～'
            | '.'
            | ','
            | '!'
            | '?'
            | ';'
            | ':'
            | ')'
            | ']'
    )
}

/// Wrap secondary subtitle text (English/Latin, CJK, or mixed scripts) cleanly
/// within `max_width` pixels:
/// - Keeps Latin/Cyrillic/Greek words intact (never splits English words mid-word
///   unless a single unspaced word exceeds `max_width`).
/// - Drops leading whitespace on newly wrapped lines.
/// - Allows character-level breaks for CJK while honoring kinsoku line-start
///   punctuation.
/// - Measures actual proportional glyph advances when a font session is active.
pub(crate) fn wrap_subtitle_text(text: &str, max_width: f32, font_size: f32) -> (String, usize) {
    let max_width = max_width.max(font_size * 4.0);
    let mut out = String::with_capacity(text.len() + 16);
    let mut total_lines = 0usize;

    for (para_idx, paragraph) in text.split('\n').enumerate() {
        if para_idx > 0 {
            out.push('\n');
        }
        let mut line_width = 0.0f32;
        total_lines += 1;

        let chars: Vec<char> = paragraph.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let ch = chars[i];
            // Whitespace run: collapse into space on current line, skip at start of wrapped line.
            if ch == ' ' || ch == '\t' {
                let w = measure_subtitle_char(' ', font_size);
                if line_width > 0.0 {
                    // Look ahead to see if the next token fits; if not, omit trailing space before break.
                    let mut next = i + 1;
                    while next < chars.len() && (chars[next] == ' ' || chars[next] == '\t') {
                        next += 1;
                    }
                    if next < chars.len() {
                        let next_end = next_token_end(&chars, next);
                        let next_w: f32 = chars[next..next_end]
                            .iter()
                            .map(|&c| measure_subtitle_char(c, font_size))
                            .sum();
                        if line_width + w + next_w > max_width {
                            out.push('\n');
                            line_width = 0.0;
                            total_lines += 1;
                            i = next;
                            continue;
                        }
                        out.push(' ');
                        line_width += w;
                    }
                }
                i += 1;
                continue;
            }

            let tok_end = next_token_end(&chars, i);
            let token = &chars[i..tok_end];
            let tok_w: f32 = token
                .iter()
                .map(|&c| measure_subtitle_char(c, font_size))
                .sum();
            let single_kinsoku = token.len() == 1 && is_kinsoku_line_start(token[0]);

            if line_width > 0.0 && line_width + tok_w > max_width {
                if !single_kinsoku || line_width + tok_w > max_width + font_size * 1.1 {
                    // Trim any trailing ASCII space before inserting wrap newline.
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    out.push('\n');
                    line_width = 0.0;
                    total_lines += 1;
                }
            }

            if line_width == 0.0 && tok_w > max_width && token.len() > 1 {
                // Overlong single unspaced word: fall back to character wrapping.
                for &c in token {
                    let cw = measure_subtitle_char(c, font_size);
                    if line_width > 0.0 && line_width + cw > max_width {
                        out.push('\n');
                        line_width = 0.0;
                        total_lines += 1;
                    }
                    out.push(c);
                    line_width += cw;
                }
            } else {
                for &c in token {
                    out.push(c);
                }
                line_width += tok_w;
            }
            i = tok_end;
        }
    }

    (out, total_lines.max(1))
}

fn next_token_end(chars: &[char], start: usize) -> usize {
    if is_cjk_breakable_char(chars[start]) {
        return start + 1;
    }
    let mut end = start + 1;
    while end < chars.len() {
        let c = chars[end];
        if c == ' ' || c == '\t' || is_cjk_breakable_char(c) {
            break;
        }
        // Allow optional break right after a hyphen inside a compound word (e.g. "well-known")
        if chars[end - 1] == '-' && end > start + 1 {
            break;
        }
        end += 1;
    }
    end
}

/// Unified text overlay run consumed identically by the Metal GPU presenter
/// (`frame_presenter.rs`) and the CPU snapshot compositor (`snapshot.rs`).
/// Keeping all coordinate/wrapping/halo math in this single place guarantees
/// GPU and CPU rendering can never diverge.
#[derive(Debug, Clone)]
pub(crate) struct OverlayTextRun {
    pub(crate) text: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) size: f32,
    pub(crate) line_height: Option<f32>,
    pub(crate) color: [f32; 4],
    pub(crate) glow: Option<TextGlow>,
    pub(crate) clip: Option<crate::graph::RuntimeClipRect>,
    pub(crate) surface_z: i32,
}

/// Slice a pre-wrapped subtitle string to its first `visible_chars` non-newline
/// characters, preserving existing `\n` wraps so lines never reflow mid-reveal.
pub(crate) fn slice_revealed_subtitle(wrapped: &str, progress: f32) -> Option<String> {
    if progress >= 1.0 {
        return Some(wrapped.to_owned());
    }
    if progress <= 0.0 {
        return None;
    }
    let total_chars = wrapped.chars().filter(|&c| c != '\n').count();
    if total_chars == 0 {
        return None;
    }
    let target = ((total_chars as f32 * progress).ceil() as usize).clamp(1, total_chars);
    if target >= total_chars {
        return Some(wrapped.to_owned());
    }
    let mut out = String::with_capacity(wrapped.len());
    let mut seen = 0usize;
    for ch in wrapped.chars() {
        if ch == '\n' {
            if seen < target {
                out.push('\n');
            }
            continue;
        }
        if seen >= target {
            break;
        }
        out.push(ch);
        seen += 1;
    }
    (!out.is_empty()).then_some(out)
}

/// Compute the secondary translated subtitle run for an active message surface
/// in `BilingualMode::Bilingual` (in logical game coordinates).
pub(crate) fn build_bilingual_subtitle_run(
    api: &crate::RuntimeTraceApi,
    node: &crate::text::RuntimeTextNode,
    parent: (f32, f32, f32),
    layout: crate::text::RuntimeFormattedTextLayout,
    text_color: [f32; 4],
) -> Option<OverlayTextRun> {
    if !api.text_overlay.shows_subtitles() {
        return None;
    }
    let surface_id = node.target_surface?;
    let page = api.message_pages.get(&surface_id)?;
    let subtitle = page.active_subtitle.as_deref().filter(|s| !s.is_empty())?;
    let surface = api.graph_surfaces.get(&surface_id)?;

    // Synchronize secondary subtitle typewriter reveal with the primary Japanese text.
    let reveal_progress = if api.text_runtime.is_animating()
        && api
            .text_runtime
            .target_node
            .and_then(|id| api.text_nodes.get(&id))
            .and_then(|n| n.target_surface)
            == Some(surface_id)
    {
        api.text_runtime.reveal_fraction()
    } else {
        1.0
    };

    let box_width = (surface.valid_right - surface.valid_left + 1).max(320) as f32;
    let box_height = (surface.valid_bottom - surface.valid_top + 1).max(80) as f32;
    let (sub_color, sub_glow) = resolve_subtitle_style(text_color);
    let size = node.size.max(12.0);
    let y = parent.1 + node.y + layout.body_y_offset;

    if box_height <= 350.0 {
        // ADV message box: place secondary subtitle (EN/SC/TC/etc.) cleanly
        // beneath the Japanese lines. Use the full wrapped page line count so
        // the subtitle stays steady during typewriter reveal, and step down
        // font size smoothly when longer translations (e.g. English) wrap to
        // multiple lines.
        let jp_lines = page
            .wrapped_line_count
            .max(node.text.split('\n').count())
            .max(1) as f32;
        let jp_bottom = y + (jp_lines - 1.0) * layout.line_height + size;
        let box_bottom = parent.1 + surface.valid_bottom as f32 + 1.0;
        let base_size = (size * 0.76).clamp(18.0, 22.0);
        let initial_gap = if jp_lines <= 1.0 { 12.0 } else { 8.0 };
        let candidates = [
            (base_size, (base_size * 1.24).round(), initial_gap),
            (19.0, 23.0, 5.0),
            (17.5, 21.0, 4.0),
            (16.0, 19.5, 3.0),
            (14.5, 18.0, 2.0),
        ];
        let mut chosen = (String::new(), 1usize, base_size, (base_size * 1.24).round(), initial_gap);
        for &(cand_size, cand_lh, cand_gap) in &candidates {
            let (wrapped, lines) = wrap_subtitle_text(subtitle, box_width, cand_size);
            chosen = (wrapped, lines, cand_size, cand_lh, cand_gap);
            if jp_bottom + cand_gap + lines as f32 * cand_lh <= box_bottom + 6.0 {
                break;
            }
        }
        let (wrapped_sub, sub_lines, sub_size, sub_line_height, gap) = chosen;
        let sub_y = (jp_bottom + gap)
            .min((box_bottom + 6.0 - sub_lines as f32 * sub_line_height).max(jp_bottom + 2.0));
        let revealed_sub = slice_revealed_subtitle(&wrapped_sub, reveal_progress)?;
        Some(OverlayTextRun {
            text: revealed_sub,
            x: parent.0 + surface.valid_left as f32,
            y: sub_y,
            size: sub_size,
            line_height: Some(sub_line_height),
            color: sub_color,
            glow: Some(sub_glow),
            clip: None,
            surface_z: node.z,
        })
    } else {
        // Full-screen NVL narration: keep the poetic JP page clean and
        // pin the active line's translation in a calm footer band, stepping
        // down font size smoothly for multi-line English translations.
        let candidates = [(21.5, 27.0), (19.0, 24.0), (17.0, 21.5), (15.5, 19.5)];
        let mut chosen = (String::new(), 1usize, 21.5, 27.0);
        for &(cand_size, cand_lh) in &candidates {
            let (wrapped, lines) = wrap_subtitle_text(subtitle, 920.0, cand_size);
            chosen = (wrapped, lines, cand_size, cand_lh);
            if lines as f32 * cand_lh <= 108.0 {
                break;
            }
        }
        let (wrapped_sub, sub_lines, sub_size, sub_line_height) = chosen;
        let sub_y = (896.0 - sub_lines as f32 * sub_line_height).max(784.0);
        let revealed_sub = slice_revealed_subtitle(&wrapped_sub, reveal_progress)?;
        Some(OverlayTextRun {
            text: revealed_sub,
            x: 180.0,
            y: sub_y,
            size: sub_size,
            line_height: Some(sub_line_height),
            color: sub_color,
            glow: Some(sub_glow),
            clip: None,
            surface_z: node.z,
        })
    }
}

/// Collect all Retina window-text overlays (`Graph92:9C` -> `Graph92:89`, e.g.
/// speaker names plus optional speaker furigana) in logical game coordinates.
pub(crate) fn collect_window_text_overlay_runs(
    api: &crate::RuntimeTraceApi,
    maximum_priority: Option<i32>,
) -> Vec<OverlayTextRun> {
    let mut out = Vec::new();
    for (&window_id, overlays) in &api.window_text_overlays {
        if !api.graph_object_is_drawable(window_id) {
            continue;
        }
        let Some(surface) = api.graph_surfaces.get(&window_id) else {
            continue;
        };
        if maximum_priority.is_some_and(|maximum| surface.z > maximum) {
            continue;
        }
        let (wx, wy) = api.surface_world_position(window_id);
        let opacity = api.surface_display_opacity(window_id);
        if opacity <= 0.001 {
            continue;
        }
        let clip = api.surface_chain_clip(window_id);
        for ov in overlays {
            let color = [ov.color[0], ov.color[1], ov.color[2], ov.color[3] * opacity];
            let glow = ov.shadow.filter(|s| s.mode == 2).map(|effect| TextGlow {
                radius_x: effect.dx.max(0) as u32,
                radius_y: effect.dy.max(0) as u32,
                rgb: [
                    (effect.rgb >> 16) as u8,
                    (effect.rgb >> 8) as u8,
                    effect.rgb as u8,
                ],
                concentration: effect.concentration.max(0) as u32,
            });
            let draw_x = wx + ov.x;
            let draw_y = wy + ov.y + ((38.0 - ov.size) * 0.35).max(0.0);
            out.push(OverlayTextRun {
                text: ov.text.clone(),
                x: draw_x,
                y: draw_y,
                size: ov.size,
                line_height: None,
                color,
                glow,
                clip,
                surface_z: surface.z,
            });
            if let Some(spans) = api.text_overlay.lookup_speaker(&ov.text) {
                let ruby_size = (ov.size * 0.40).clamp(11.5, 13.5);
                let (ruby_color, ruby_glow) =
                    api.text_overlay.ruby_style(color, TextNodeShadow::Message(ov.shadow));
                let mut runs: Vec<(String, f32, f32, f32)> = spans
                    .iter()
                    .map(|span| {
                        let start_w = span.start_char as f32 * ov.size;
                        let body_w = (span.end_char - span.start_char) as f32 * ov.size;
                        let reading_w = span.reading.chars().count() as f32 * ruby_size;
                        let rx = draw_x + start_w + (body_w - reading_w) * 0.5;
                        let ry = draw_y - ruby_size - 1.0;
                        (span.reading.clone(), rx, ry, ruby_size)
                    })
                    .collect();
                deoverlap_ruby_runs(&mut runs);
                for (ruby, rx, ry, rsize) in runs {
                    out.push(OverlayTextRun {
                        text: ruby,
                        x: rx,
                        y: ry,
                        size: rsize,
                        line_height: None,
                        color: ruby_color,
                        glow: ruby_glow,
                        clip,
                        surface_z: surface.z,
                    });
                }
            }
        }
    }
    out
}

/// Collect bilingual furigana + translation overlays for active untranslated
/// choice banner images in logical game coordinates.
pub(crate) fn collect_choice_banner_overlay_runs(
    api: &crate::RuntimeTraceApi,
    maximum_priority: Option<i32>,
) -> Vec<OverlayTextRun> {
    if !api.text_overlay.is_active() {
        return Vec::new();
    }
    let dark_halo = TextGlow {
        radius_x: 1,
        radius_y: 1,
        rgb: [10, 14, 24],
        concentration: 245,
    };
    let mut out = Vec::new();
    for (&object, input) in &api.graph_input_objects {
        if !input.is_running() || !api.graph_object_is_drawable(input.layer) {
            continue;
        }
        let Some(surface) = api.graph_surfaces.get(&input.layer) else {
            continue;
        };
        if maximum_priority.is_some_and(|maximum| surface.z > maximum) {
            continue;
        }
        let opacity = api.surface_display_opacity(input.layer);
        if opacity <= 0.05 {
            continue;
        }
        let (wx, wy) = api.surface_world_position(input.layer);
        for region in &input.descriptor.regions {
            let Some(src_name) = api.bitmap_source_names.get(&region.normal_resource) else {
                continue;
            };
            let Some(choice) = api.text_overlay.lookup_choice(src_name) else {
                continue;
            };
            let (ix, iy) = api
                .graph_layers
                .iter()
                .find_map(|(&id, layer)| {
                    (layer.hit_id == region.ordinal
                        && api.surface_controls.contains_layer_for_owner(
                            crate::SurfaceControlOwner::InputObject(object),
                            id,
                        ))
                    .then(|| {
                        let (lx, ly, _) = api.layer_world_transform(id, layer);
                        (lx, ly)
                    })
                })
                .unwrap_or((wx + region.x as f32, wy + region.y as f32));
            let text_x = ix + 112.0;
            let ruby_size = 12.5;
            let ruby_color = [156.0 / 255.0, 210.0 / 255.0, 255.0 / 255.0, opacity];
            let mut runs: Vec<(String, f32, f32, f32)> = choice
                .ruby_spans
                .iter()
                .map(|span| {
                    let start_w = span.start_char as f32 * 32.0;
                    let body_w = (span.end_char - span.start_char) as f32 * 32.0;
                    let reading_w = span.reading.chars().count() as f32 * ruby_size;
                    let rx = text_x + start_w + (body_w - reading_w) * 0.5;
                    let ry = iy - 7.0;
                    (span.reading.clone(), rx, ry, ruby_size)
                })
                .collect();
            deoverlap_ruby_runs(&mut runs);
            for (ruby, rx, ry, rsize) in runs {
                out.push(OverlayTextRun {
                    text: ruby,
                    x: rx,
                    y: ry,
                    size: rsize,
                    line_height: None,
                    color: ruby_color,
                    glow: Some(dark_halo),
                    clip: None,
                    surface_z: surface.z,
                });
            }
            if api.text_overlay.shows_subtitles() && !choice.subtitle.is_empty() {
                let (wrapped_choice, choice_lines) =
                    wrap_subtitle_text(&choice.subtitle, 600.0, 21.0);
                let (final_choice, choice_size, choice_lh) = if choice_lines > 1 {
                    let (w, _) = wrap_subtitle_text(&choice.subtitle, 600.0, 18.0);
                    (w, 18.0, Some(22.0))
                } else {
                    (wrapped_choice, 21.0, None)
                };
                out.push(OverlayTextRun {
                    text: final_choice,
                    x: text_x,
                    y: iy + 63.0,
                    size: choice_size,
                    line_height: choice_lh,
                    color: [248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, opacity * 0.96],
                    glow: Some(dark_halo),
                    clip: None,
                    surface_z: surface.z,
                });
            }
        }
    }
    out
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
        assert_eq!(choice.subtitle, "我做不到那种事");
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
        api.text_overlay.configure(
            Some(std::sync::Arc::new(BilingualDictionary::parse_tsv(tsv))),
            BilingualMode::Bilingual,
            None,
        );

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
                .and_then(|p| p.active_subtitle.as_deref()),
            Some("你好世界")
        );

        // Cycle to JapaneseRuby: JP + ruby stay, secondary subtitle turns off.
        assert_eq!(api.cycle_bilingual_mode(), BilingualMode::JapaneseRuby);
        assert_eq!(api.text_nodes[&node_id].text, "こんにちは世界");
        assert_eq!(api.text_nodes[&node_id].ruby_spans.len(), 1);
        assert!(api.message_pages[&surface_id].active_subtitle.is_none());

        // Cycle to Original: restores original script with no auto-ruby.
        assert_eq!(api.cycle_bilingual_mode(), BilingualMode::Original);
        assert_eq!(api.text_nodes[&node_id].text, "你好世界");
        assert!(api.text_nodes[&node_id].ruby_spans.is_empty());

        // Cycle back to Bilingual.
        assert_eq!(api.cycle_bilingual_mode(), BilingualMode::Bilingual);
        assert_eq!(api.text_nodes[&node_id].text, "こんにちは世界");
        assert_eq!(
            api.message_pages[&surface_id]
                .active_subtitle
                .as_deref(),
            Some("你好世界")
        );
    }

    #[test]
    fn subtitle_and_compound_furigana_animate_progressively_without_jitter() {
        // 1. Subtitle reveal preserves line breaks and progresses smoothly 0 -> 1.
        assert_eq!(slice_revealed_subtitle("第一行\n第二行", 0.0), None);
        assert_eq!(
            slice_revealed_subtitle("第一行\n第二行", 0.5).as_deref(),
            Some("第一行")
        );
        assert_eq!(
            slice_revealed_subtitle("第一行\n第二行", 0.7).as_deref(),
            Some("第一行\n第二")
        );
        assert_eq!(
            slice_revealed_subtitle("第一行\n第二行", 1.0).as_deref(),
            Some("第一行\n第二行")
        );

        // 2. Compound kanji furigana reveals progressively at constant final X.
        let manager =
            ethornell_archive::ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let api = crate::RuntimeTraceApi::new(manager);
        let mut partial = crate::text::RuntimeTextNode {
            text: "参".to_owned(),
            enabled: true,
            owner_object: None,
            screen_attached: false,
            target_surface: None,
            x: 100.0,
            y: 200.0,
            size: 28.0,
            line_height: 46.0,
            formatted_layout: true,
            color: [0.0, 0.0, 0.0, 1.0],
            z: 0,
            ruby_spans: vec![RuntimeRubySpan {
                start_char: 0,
                end_char: 2,
                reading: "さんこう".to_owned(),
            }],
            style_spans: Vec::new(),
        };
        let layout = api.formatted_text_layout(&partial);
        let runs_half = crate::text::ruby_draw_runs(&partial, layout);
        assert_eq!(runs_half.len(), 1);
        assert_eq!(runs_half[0].0, "さん");

        partial.text = "参考".to_owned();
        let runs_full = crate::text::ruby_draw_runs(&partial, layout);
        assert_eq!(runs_full.len(), 1);
        assert_eq!(runs_full[0].0, "さんこう");
        // Final X must be identical between partial and full reveal (zero horizontal jitter).
        assert!((runs_half[0].1 - runs_full[0].1).abs() < 1e-4);
    }

    #[test]
    fn english_subtitle_wraps_at_word_boundaries_without_splitting_words() {
        let en = "I couldn't believe what I was seeing under the bright blue sky this afternoon.";
        let (wrapped, lines) = wrap_subtitle_text(en, 360.0, 20.0);
        assert!(lines >= 2, "expected multi-line wrap, got: {wrapped:?}");
        for line in wrapped.split('\n') {
            assert!(!line.starts_with(' '), "wrapped line must not start with space: {line:?}");
            assert!(!line.ends_with(' '), "wrapped line must not end with space: {line:?}");
        }
        // Every English word must remain completely intact across wraps.
        let orig_words: Vec<&str> = en.split_whitespace().collect();
        let wrapped_words: Vec<&str> = wrapped.split_whitespace().collect();
        assert_eq!(orig_words, wrapped_words);
    }

    #[test]
    fn parses_bidirectional_five_and_six_column_tsv_entries() {
        let tsv = "\
L\t気が付くと\t気が付くと\t0:1=き;2:3=つ\tWhen I came to my senses
P\t1-1_0710_dream\t気が付くと\t気が付くと\t0:1=き;2:3=つ\tWhen I woke up in the dream
";
        let dict = BilingualDictionary::parse_tsv(tsv);
        let (jp, spans, sub) = dict
            .lookup_line(Some("1-1_0712_other"), "気が付くと")
            .expect("global 5-column JP->EN entry");
        assert_eq!(jp, "気が付くと");
        assert_eq!(spans.len(), 2);
        assert_eq!(sub.as_deref(), Some("When I came to my senses"));

        let (scoped_jp, _, scoped_sub) = dict
            .lookup_line(Some("1-1_0710_dream"), "気が付くと")
            .expect("scoped 6-column JP->EN entry");
        assert_eq!(scoped_jp, "気が付くと");
        assert_eq!(scoped_sub.as_deref(), Some("When I woke up in the dream"));
    }
}
