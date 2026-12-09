use ab_glyph::{Font, FontArc, GlyphId, PxScale, ScaleFont};
use ethornell_core::{EthornellError, Result};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
};

use crate::FontProvider;

/// Script language hint passed to platform font fallback (e.g. macOS CoreText
/// `CTFontCreateForStringWithLanguage`) to avoid CJK Han Unification glyph
/// variant mismatches across Japanese, Simplified Chinese, and Traditional
/// Chinese lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ScriptLang {
    #[default]
    Default,
    Japanese,
    SimplifiedChinese,
    TraditionalChinese,
}

impl ScriptLang {
    /// Infer the dominant CJK script of a rendered text run without breaking
    /// pure-kanji Japanese names/titles (which fall back to `Default`).
    pub fn infer_from_text(text: &str) -> Self {
        let mut has_han = false;
        let mut sc_hits = 0usize;
        let mut tc_strong_hits = 0usize;
        let mut tc_kyujitai_hits = 0usize;

        for ch in text.chars() {
            // Hiragana / Katakana / halfwidth Katakana -> unambiguously Japanese.
            if matches!(ch, '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9f}')
            {
                return Self::Japanese;
            }
            if matches!(ch, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}' | '\u{f900}'..='\u{faff}')
            {
                has_han = true;
                if is_sc_exclusive_char(ch) {
                    sc_hits += 1;
                } else if is_tc_exclusive_char(ch) {
                    tc_strong_hits += 1;
                } else if is_tc_colloquial_or_kyujitai(ch) {
                    tc_kyujitai_hits += 1;
                }
            }
        }
        if !has_han {
            return Self::Default;
        }
        if sc_hits > 0 && sc_hits >= tc_strong_hits + tc_kyujitai_hits {
            return Self::SimplifiedChinese;
        }
        if tc_strong_hits > 0 || tc_kyujitai_hits >= 2 {
            return Self::TraditionalChinese;
        }
        Self::Default
    }
}

/// High-frequency Simplified Chinese characters absent from CP932/JIS X 0208
/// and Traditional Chinese.
fn is_sc_exclusive_char(ch: char) -> bool {
    const SC_ONLY: &str = "这们为说对进还动种头长见开间问现过让么义书买产亲仅众优传伤兴养军净减击划创剑剧办务势卖历吗启响哪围块坚报执扩扫护拥择挥损换摆显术杂权极构标树样检乐欢岁归汇汉泽洁济浓润涨灭灵热爱环盘经结给统继续维绿编联脑脸药获蓝虽观觉认议讲证译该读谁赞转轻较辆输边达运连迟适选钟钱铁错键关阴际险隐难页项顺须顾预领题颜飞饭饮馆验骑骗鲜鸡齐齿龄龙";
    SC_ONLY.contains(ch)
}

/// High-frequency Traditional Chinese characters absent from CP932/JIS X 0208
/// and Simplified Chinese.
fn is_tc_exclusive_char(ch: char) -> bool {
    const TC_ONLY: &str = "嗎雞說產眾擊辦歷啟歲貓你妳裡喔囉";
    TC_ONLY.contains(ch)
}

/// High-frequency Traditional Chinese characters that differ from Japanese
/// Joyo Shinjitai (requiring `>= 2` hits in a kana-free string so isolated
/// archaic kanji in Japanese titles stay `Default`).
fn is_tc_colloquial_or_kyujitai(ch: char) -> bool {
    const TC_KYUJITAI: &str = "這們為麼體國學發變會來點當實從經結給統繼續維綠編網聯聰腦臉藥獲華營藍處號雖觀覺觸認議講證譯該讀誰讓讚贏轉輕較輛輸邊達運連選還鐘錢鐵錯鍵鎮開關陰際險隨隱難頁項順須顧預領題額顏願飛飯飲館驗騎騙鮮齊齒齡龍沒對進動種頭";
    TC_KYUJITAI.contains(ch)
}

#[derive(Clone, Default)]
pub struct FontFallback(Option<Arc<FallbackState>>);

struct FallbackState {
    strict: bool,
    find_face: Box<dyn Fn(char, ScriptLang) -> Option<FontArc> + Send + Sync>,
    resolved: Mutex<HashMap<(ScriptLang, char), Option<FontArc>>>,
}

pub struct ResolvedGlyph<'a> {
    pub font: Cow<'a, FontArc>,
    pub id: GlyphId,
    pub missing: bool,
}

impl ResolvedGlyph<'_> {
    pub fn scale(&self, size: f32) -> PxScale {
        FontProvider::pixel_em_scale(&self.font, size)
    }

    pub fn advance(&self, size: f32) -> f32 {
        self.font.as_scaled(self.scale(size)).h_advance(self.id)
    }
}

impl FontFallback {
    pub(crate) fn new(
        strict: bool,
        find_face: impl Fn(char) -> Option<FontArc> + Send + Sync + 'static,
    ) -> Self {
        Self::with_lang(strict, move |ch, _| find_face(ch))
    }

    pub(crate) fn with_lang(
        strict: bool,
        find_face: impl Fn(char, ScriptLang) -> Option<FontArc> + Send + Sync + 'static,
    ) -> Self {
        Self(Some(Arc::new(FallbackState {
            strict,
            find_face: Box::new(find_face),
            resolved: Mutex::new(HashMap::new()),
        })))
    }

    /// Multi-script system font fallback:
    /// - On macOS & iOS: uses Apple CoreText (`CTFontCreateForStringWithLanguage`)
    ///   with cached base `CTFont` handles and BCP-47 language hints (`ja`,
    ///   `zh-Hans`, `zh-Hant`) to avoid Han Unification mismatches across CJK
    ///   scripts while covering Latin, Korean, Cyrillic, Greek, and symbols.
    /// - On other desktop OSes: lazily probes system font candidates for a face
    ///   covering the missing codepoint.
    pub fn system(prefer_sc: bool, strict: bool) -> Self {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let cache = Mutex::new(crate::apple_font::AppleFallbackCache::default());
            Self::with_lang(strict, move |ch, lang| {
                let mut cache = cache.lock().ok()?;
                crate::apple_font::fallback_face(prefer_sc, lang, ch, &mut cache)
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            let _ = prefer_sc;
            let loaded: Mutex<Vec<FontArc>> = Mutex::new(Vec::new());
            Self::with_lang(strict, move |ch, _| {
                let mut cache = loaded.lock().ok()?;
                if let Some(face) = cache.iter().find(|f| f.glyph_id(ch).0 != 0) {
                    return Some(face.clone());
                }
                let sample = ch.to_string();
                let face = FontProvider::load_system_for_text(&sample).ok()?;
                cache.push(face.clone());
                Some(face)
            })
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub fn load_named_system_font(name: &str) -> Option<FontArc> {
        crate::apple_font::load_named_exact(name)
    }

    #[cfg(target_os = "ios")]
    pub fn ios(gbk: bool, strict: bool) -> Self {
        Self::system(gbk, strict)
    }

    #[cfg(target_os = "ios")]
    pub fn ios_primary(gbk: bool) -> Result<FontArc> {
        crate::apple_font::load_primary(crate::apple_font::preferred_family(gbk))
            .or_else(|| FontProvider::load_system_cjk_font().ok())
            .ok_or_else(|| EthornellError::Other("could not load an iOS system font".into()))
    }

    pub fn resolve<'a>(&self, primary: &'a FontArc, ch: char) -> ResolvedGlyph<'a> {
        self.resolve_for_lang(primary, ch, ScriptLang::Default)
    }

    pub fn resolve_for_lang<'a>(
        &self,
        primary: &'a FontArc,
        ch: char,
        lang: ScriptLang,
    ) -> ResolvedGlyph<'a> {
        let id = primary.glyph_id(ch);
        if id.0 != 0 || ch.is_control() {
            return ResolvedGlyph {
                font: Cow::Borrowed(primary),
                id,
                missing: false,
            };
        }
        let Some(state) = &self.0 else {
            return ResolvedGlyph {
                font: Cow::Borrowed(primary),
                id,
                missing: true,
            };
        };
        let face = state.resolved.lock().ok().and_then(|mut resolved| {
            resolved
                .entry((lang, ch))
                .or_insert_with(|| {
                    let face = (state.find_face)(ch, lang).filter(|font| {
                        let id = font.glyph_id(ch);
                        id.0 != 0 && (ch.is_whitespace() || font.outline(id).is_some())
                    });
                    if face.is_none() && !state.strict {
                        tracing::warn!(
                            codepoint = u32::from(ch),
                            ?lang,
                            "displaying a placeholder for a missing glyph"
                        );
                    }
                    face
                })
                .clone()
        });
        if let Some(face) = face {
            return ResolvedGlyph {
                id: face.glyph_id(ch),
                font: Cow::Owned(face),
                missing: false,
            };
        }

        let replacement = primary.glyph_id('\u{fffd}');
        let id = if replacement.0 == 0 {
            primary.glyph_id('?')
        } else {
            replacement
        };
        ResolvedGlyph {
            font: Cow::Borrowed(primary),
            id,
            missing: true,
        }
    }

    pub(crate) fn require_coverage(&self, primary: &FontArc, text: &str) -> Result<()> {
        let Some(state) = &self.0 else {
            return FontProvider::require_coverage(primary, text);
        };
        if !state.strict {
            return Ok(());
        }
        let lang = ScriptLang::infer_from_text(text);
        let missing: BTreeSet<_> = text
            .chars()
            .filter(|&ch| self.resolve_for_lang(primary, ch, lang).missing)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(EthornellError::Other(format!(
            "font missing {} required glyphs: {missing:?}",
            missing.len()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn without_cmap(font: &FontArc) -> FontArc {
        let mut bytes = font.font_data().to_vec();
        let face = if bytes.starts_with(b"ttcf") {
            u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize
        } else {
            0
        };
        let count = u16::from_be_bytes(bytes[face + 4..face + 6].try_into().unwrap()) as usize;
        let table = bytes[face + 12..face + 12 + count * 16]
            .chunks_exact(16)
            .find(|table| &table[..4] == b"cmap")
            .unwrap();
        let offset = u32::from_be_bytes(table[8..12].try_into().unwrap()) as usize;
        bytes[offset + 2..offset + 4].fill(0);
        FontProvider::load_bytes(bytes, 0).unwrap()
    }

    #[test]
    fn rasterization_and_measurement_use_the_same_fallback_face() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        let primary = without_cmap(&font);
        let calls = Arc::new(AtomicUsize::new(0));
        let fallback = FontFallback::new(true, {
            let font = font.clone();
            let calls = calls.clone();
            move |ch| {
                calls.fetch_add(1, Ordering::Relaxed);
                (ch == 'A').then(|| font.clone())
            }
        });
        assert_eq!(primary.glyph_id('A').0, 0);
        fallback.require_coverage(&primary, "A").unwrap();
        let actual =
            crate::shared::rasterize_text(&primary, &fallback, "A", 20.0, None, [1.0; 4], &[]);
        let expected = crate::shared::rasterize_text(
            &font,
            &FontFallback::default(),
            "A",
            20.0,
            None,
            [1.0; 4],
            &[],
        );
        assert_eq!(
            (actual.width, actual.height),
            (expected.width, expected.height)
        );
        assert_eq!(actual.rgba, expected.rgba);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn normal_playback_uses_a_placeholder_and_strict_playback_reports_missing_coverage() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        let character = '\u{10ffff}';
        let normal = FontFallback::new(false, |_| None);
        let resolved = normal.resolve(&font, character);
        assert!(resolved.missing);
        assert_ne!(resolved.id.0, 0);
        normal
            .require_coverage(&font, &character.to_string())
            .unwrap();
        let strict = FontFallback::new(true, |_| None);
        assert!(
            strict
                .require_coverage(&font, &character.to_string())
                .is_err()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_coretext_fallback_covers_english_jp_sc_tc_korean_and_cyrillic() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        let empty_primary = without_cmap(&font);
        let fallback = FontFallback::system(false, true);
        let sample = "Hello, world! café — 日本語の漢字と仮名 简体中文种癡 繁體中文這也是理所當然 한국어 Привет Ω";
        fallback
            .require_coverage(&empty_primary, sample)
            .expect("macOS CoreText fallback must cover all multilingual scripts");
    }

    #[test]
    fn script_lang_infers_ja_sc_tc_without_misclassifying_jp_names() {
        assert_eq!(ScriptLang::infer_from_text("素晴らしき日々"), ScriptLang::Japanese);
        assert_eq!(ScriptLang::infer_from_text("これは日本語です"), ScriptLang::Japanese);
        assert_eq!(ScriptLang::infer_from_text("这也是理所当然的吗？"), ScriptLang::SimplifiedChinese);
        assert_eq!(ScriptLang::infer_from_text("這也是理所當然的嗎？"), ScriptLang::TraditionalChinese);
        assert_eq!(ScriptLang::infer_from_text("間宮卓司"), ScriptLang::Default);
        assert_eq!(ScriptLang::infer_from_text("Hello, world!"), ScriptLang::Default);
    }
}
