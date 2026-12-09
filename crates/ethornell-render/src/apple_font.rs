use ab_glyph::{Font, FontArc};
use core_foundation::{
    base::{CFIndex, CFRange, CFType, CFTypeRef, TCFType},
    string::{CFString, CFStringRef},
    url::CFURL,
};
use std::{collections::HashMap, ffi::c_void, path::PathBuf};

use crate::{FontProvider, font_fallback::ScriptLang};

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontURLAttribute: CFStringRef;

    fn CTFontCreateWithName(name: CFStringRef, size: f64, matrix: *const c_void) -> CFTypeRef;
    fn CTFontCreateForStringWithLanguage(
        font: CFTypeRef,
        text: CFStringRef,
        range: CFRange,
        language: CFStringRef,
    ) -> CFTypeRef;
    fn CTFontCopyPostScriptName(font: CFTypeRef) -> CFStringRef;
    fn CTFontCopyFamilyName(font: CFTypeRef) -> CFStringRef;
    fn CTFontCopyAttribute(font: CFTypeRef, attribute: CFStringRef) -> CFTypeRef;
    fn CTFontGetGlyphsForCharacters(
        font: CFTypeRef,
        chars: *const u16,
        glyphs: *mut u16,
        count: CFIndex,
    ) -> bool;
}

/// Owned, immutable CoreText `CTFontRef` cached across fallback lookups.
struct CachedCtFont(CFType);

// SAFETY: `CTFontRef` is an immutable CoreFoundation/CoreText object documented
// safe for cross-thread read queries and `CFRelease` on any thread; all access
// to `AppleFallbackCache` is additionally serialized by a `Mutex`.
unsafe impl Send for CachedCtFont {}

/// Owned, immutable `CFStringRef` holding a static BCP-47 language tag.
struct CachedCfString(CFString);

// SAFETY: `CFStringRef` created via `CFString::new` is immutable and safe to
// read or `CFRelease` across threads; access is serialized by a `Mutex`.
unsafe impl Send for CachedCfString {}

/// Process-lifetime cache for CoreText base font handles, BCP-47 language tags,
/// and loaded outline `FontArc` faces so typewriter reveal and fast-forward
/// never repeat `CTFontCreateWithName` or disk reads across FFI.
#[derive(Default)]
pub(crate) struct AppleFallbackCache {
    base_fonts: HashMap<&'static str, Option<CachedCtFont>>,
    lang_tags: HashMap<&'static str, CachedCfString>,
    faces: HashMap<(PathBuf, String), Option<FontArc>>,
}

impl AppleFallbackCache {
    fn base_font(&mut self, name: &'static str) -> Option<&CFType> {
        self.base_fonts
            .entry(name)
            .or_insert_with(|| named_font(name).map(CachedCtFont))
            .as_ref()
            .map(|cached| &cached.0)
    }

    fn lang_tag(&mut self, tag: &'static str) -> CFStringRef {
        self.lang_tags
            .entry(tag)
            .or_insert_with(|| CachedCfString(CFString::new(tag)))
            .0
            .as_concrete_TypeRef()
    }
}

#[cfg(target_os = "ios")]
pub(crate) fn preferred_family(prefer_sc: bool) -> &'static str {
    if prefer_sc {
        "PingFangSC-Regular"
    } else {
        "HiraginoSans-W3"
    }
}

fn lang_profile(prefer_sc: bool, lang: ScriptLang) -> (&'static str, &'static str, [&'static str; 4]) {
    let effective = match lang {
        ScriptLang::Default => {
            if prefer_sc {
                ScriptLang::SimplifiedChinese
            } else {
                ScriptLang::Japanese
            }
        }
        other => other,
    };
    match effective {
        ScriptLang::Japanese | ScriptLang::Default => (
            "ja",
            "HiraginoSans-W3",
            [
                "PingFangSC-Regular",
                "PingFangTC-Regular",
                "HelveticaNeue",
                "AppleSymbols",
            ],
        ),
        ScriptLang::SimplifiedChinese => (
            "zh-Hans",
            "PingFangSC-Regular",
            [
                "HiraginoSans-W3",
                "PingFangTC-Regular",
                "HelveticaNeue",
                "AppleSymbols",
            ],
        ),
        ScriptLang::TraditionalChinese => (
            "zh-Hant",
            "PingFangTC-Regular",
            [
                "HiraginoSans-W3",
                "PingFangSC-Regular",
                "HelveticaNeue",
                "AppleSymbols",
            ],
        ),
    }
}

#[cfg(target_os = "ios")]
pub(crate) fn load_primary(preferred: &str) -> Option<FontArc> {
    let font = named_font(preferred)?;
    let (path, name) = file_face(&font)?;
    load_file_face(&path, &name, None)
}

/// Resolve a user-specified macOS/iOS font family or PostScript name via CoreText,
/// refusing CoreText's silent fallback to Helvetica when the requested font is absent.
pub(crate) fn load_named_exact(requested: &str) -> Option<FontArc> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return None;
    }
    let font = named_font(trimmed)?;
    let (path, ps_name) = file_face(&font)?;
    let family = family_name(&font).unwrap_or_default();
    let req_lower = trimmed.to_lowercase();
    let matches = ps_name.to_lowercase() == req_lower
        || ps_name.trim_start_matches('.').to_lowercase() == req_lower
        || family.to_lowercase() == req_lower
        || family.trim_start_matches('.').to_lowercase() == req_lower;
    if !matches {
        return None;
    }
    load_file_face(&path, &ps_name, None)
}

pub(crate) fn fallback_face(
    prefer_sc: bool,
    lang: ScriptLang,
    ch: char,
    cache: &mut AppleFallbackCache,
) -> Option<FontArc> {
    let (bcp47, primary_base, extras) = lang_profile(prefer_sc, lang);
    let lang_ref = cache.lang_tag(bcp47);

    // 1. Query cached base CTFont for the target script language first, falling
    //    back to CoreText's language-aware cascade (`CTFontCreateForStringWithLanguage`)
    //    so Han Unification variants and stroke weights match the active script
    //    regardless of the host macOS UI locale.
    let base_ref = cache.base_font(primary_base)?.as_CFTypeRef();
    let mut chars = [0u16; 2];
    let chars = ch.encode_utf16(&mut chars);
    let mut glyphs = [0u16; 2];
    // SAFETY: `base_ref` is a live `CTFontRef` borrowed from `cache.base_fonts`;
    // `chars` and `glyphs` have length `>= chars.len()`.
    let covers = unsafe {
        CTFontGetGlyphsForCharacters(
            base_ref,
            chars.as_ptr(),
            glyphs.as_mut_ptr(),
            chars.len() as CFIndex,
        )
    };
    let primary_match = if covers {
        cached_outline_ref(base_ref, ch, &mut cache.faces)
    } else {
        let mut utf8 = [0u8; 4];
        let text = CFString::new(ch.encode_utf8(&mut utf8));
        // SAFETY: `base_ref` is a live `CTFontRef`, `text` and `lang_ref` are
        // valid `CFStringRef`s, and `range` uses `text.char_len()` (UTF-16 units).
        // `CTFontCreateForStringWithLanguage` returns a +1 owned `CTFontRef` or null.
        let cascaded = owned_font(unsafe {
            CTFontCreateForStringWithLanguage(
                base_ref,
                text.as_concrete_TypeRef(),
                CFRange {
                    location: 0,
                    length: text.char_len(),
                },
                lang_ref,
            )
        });
        cascaded.and_then(|font| cached_outline_ref(font.as_CFTypeRef(), ch, &mut cache.faces))
    };
    if primary_match.is_some() {
        return primary_match;
    }

    // 2. If CoreText returned a bitmap emoji / LastResort face or lacked an
    //    outline, try cached complementary system outline faces in order.
    for extra in extras {
        if let Some(candidate_ref) = cache.base_font(extra).map(|f| f.as_CFTypeRef())
            && let Some(face) = cached_outline_ref(candidate_ref, ch, &mut cache.faces)
        {
            return Some(face);
        }
    }
    None
}

fn cached_outline_ref(
    font_ref: CFTypeRef,
    ch: char,
    faces: &mut HashMap<(PathBuf, String), Option<FontArc>>,
) -> Option<FontArc> {
    let key = file_face_ref(font_ref)?;
    // LastResort provides placeholders, and Apple Color Emoji supplies bitmap
    // glyphs. Use a complementary outline face instead.
    if key.1.contains("LastResort") || key.1.contains("AppleColorEmoji") {
        return None;
    }
    let face = if let Some(face) = faces.get(&key) {
        face.clone()
    } else {
        let face = load_file_face(&key.0, &key.1, Some(ch));
        faces.insert(key, face.clone());
        face
    }?;
    let id = face.glyph_id(ch);
    (id.0 != 0 && (ch.is_whitespace() || face.outline(id).is_some())).then_some(face)
}

fn named_font(name: &str) -> Option<CFType> {
    let name = CFString::new(name);
    // SAFETY: `name` is a valid `CFStringRef`; null matrix requests the default
    // identity transform; returns a +1 owned `CTFontRef` or null.
    owned_font(unsafe { CTFontCreateWithName(name.as_concrete_TypeRef(), 16.0, std::ptr::null()) })
}

fn owned_font(reference: CFTypeRef) -> Option<CFType> {
    // SAFETY: Caller only passes a +1 owned `CFTypeRef` returned by a CoreText
    // `Create`/`Copy` function, checked non-null before wrapping.
    (!reference.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(reference) })
}

fn family_name(font: &CFType) -> Option<String> {
    // SAFETY: `font` is a valid `CTFontRef`; `CTFontCopyFamilyName` returns a
    // +1 owned `CFStringRef` or null.
    let name = unsafe {
        let name = CTFontCopyFamilyName(font.as_CFTypeRef());
        if name.is_null() {
            return None;
        }
        CFString::wrap_under_create_rule(name)
    };
    Some(name.to_string())
}

fn file_face(font: &CFType) -> Option<(PathBuf, String)> {
    file_face_ref(font.as_CFTypeRef())
}

fn file_face_ref(font_ref: CFTypeRef) -> Option<(PathBuf, String)> {
    // SAFETY: `font_ref` is a live `CTFontRef`; `CTFontCopyPostScriptName`
    // returns a +1 owned `CFStringRef` or null.
    let name = unsafe {
        let name = CTFontCopyPostScriptName(font_ref);
        if name.is_null() {
            return None;
        }
        CFString::wrap_under_create_rule(name)
    };
    // SAFETY: `font_ref` is a live `CTFontRef` and `kCTFontURLAttribute` is a
    // CoreText constant `CFStringRef`; returns a +1 owned `CFTypeRef` or null.
    let url = unsafe {
        let url = CTFontCopyAttribute(font_ref, kCTFontURLAttribute);
        if url.is_null() {
            return None;
        }
        CFType::wrap_under_create_rule(url)
    }
    .downcast_into::<CFURL>()?;
    Some((url.to_path()?, name.to_string()))
}

fn load_file_face(path: &std::path::Path, name: &str, required_char: Option<char>) -> Option<FontArc> {
    let bytes = std::fs::read(path).ok()?;
    let Some(count) = ttf_parser::fonts_in_collection(&bytes) else {
        if FontProvider::is_hijacked_patch_font_bytes(&bytes, 0) {
            tracing::warn!(path = %path.display(), "skipping codepoint-hijacked legacy patch font");
            return None;
        }
        return FontProvider::load_bytes(bytes, 0).ok();
    };
    // Apple platforms can report the public PingFang/SF name for a face stored
    // in the collection under its private UI PostScript name (leading `.`).
    let stripped = name.trim_start_matches('.');
    let ui_name = stripped
        .strip_prefix("PingFang")
        .map(|suffix| format!(".PingFangUIText{suffix}"));
    let index = (0..count)
        .find(|&index| {
            let Ok(face) = ttf_parser::Face::parse(&bytes, index) else {
                return false;
            };
            face.names().into_iter().any(|record| {
                record.name_id == ttf_parser::name_id::POST_SCRIPT_NAME
                    && record.to_string().is_some_and(|candidate| {
                        candidate == name
                            || candidate.trim_start_matches('.') == stripped
                            || ui_name.as_ref() == Some(&candidate)
                    })
            })
        })
        .or_else(|| {
            // Fallback within the same TTC if macOS aliases the PostScript name.
            let ch = required_char?;
            (0..count).find(|&index| {
                ttf_parser::Face::parse(&bytes, index)
                    .ok()
                    .and_then(|face| face.glyph_index(ch))
                    .is_some()
            })
        })?;
    if FontProvider::is_hijacked_patch_font_bytes(&bytes, index) {
        tracing::warn!(path = %path.display(), index, "skipping codepoint-hijacked legacy patch font");
        return None;
    }
    FontProvider::load_bytes(bytes, index).ok()
}
