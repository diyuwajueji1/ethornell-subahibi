//! First-principles statistical encoding detection for BGI / Ethornell scripts.
//!
//! Detects UTF-8 (with or without BOM), Shift-JIS (CP932), GBK / GB18030 (CP936),
//! Big5 (CP950), and Windows-1252 (CP1252) directly from raw script string pools
//! so players never have to convert `.arc` scripts to UTF-8 or guess codepages.

use encoding_rs::{BIG5, Encoding, GBK, SHIFT_JIS, UTF_8, WINDOWS_1252};

const SAMPLE_BYTE_LIMIT: usize = 64 * 1024;
/// Minimum total non-ASCII bytes required before legacy CJK/CP1252 statistical
/// scoring is allowed to override the caller-supplied game-level prior encoding
/// (unless unambiguous Shift-JIS kana or strict UTF-8 is present).
const MIN_LEGACY_OVERRIDE_BYTES: usize = 16;
/// Minimum score lead a competing legacy encoding must achieve over the prior
/// encoding to override it on medium-length scripts.
const MIN_LEGACY_OVERRIDE_MARGIN: i64 = 6;

/// Top ~65 highest-frequency Simplified Chinese characters in natural prose.
/// When GBK bytes are mistakenly decoded as Big5 (or vice versa), these
/// high-frequency characters drop near zero, giving a >10:1 signal margin.
const COMMON_SC_CHARS: &str = "的一是不了在人有我他这个们中来上大为和国地到以说时要就出会可也你对生能而子那得于着下自之年过发后作里用道行所然家种事成方多经么去法学如都同现当没动面起看定天分还进好小部其些主样理心她本前开但因只从想实日军者意无力它与长把机十民第公此已工使情明性知全三又关点正业外将两高间由问很最重并物手应战向头文体政美相见被利什二等产或新己制身果加西斯月话合回特代内信表化老给世位次度门任常先海通教儿原东声提立及比员解水名真论处走义各入几口认条平系气题活尔更别打女变四神总何电数安少报才结反受目太量再感建务做接必场件计管期市直德资命山金指克许统区保至队形社便空决治展马科司五基眼书非则听白却界达光放强即像难且权思王象完设式色路记南品住告类求据程北边死张该交规万取拉格望觉术领共确传师观清今切院让识候带导争运笑飞风步改收根干造言联持组每济车亲极林服快办议往元英士证近失转夫令准布始怎呢存未远叫台单影具罗字爱击流备兵连调深商算质团红集百需价花党华城石级整府离况亚请技际约示复病息究线似官火断精满支视消越器容照须九增研写称企八功吗包片史委乎查轻易早曾除农找装广显吧阿李标谈吃图念六引历首医局突专费号另周较注语仅考落青随选列武红";

/// Top ~65 highest-frequency Traditional Chinese characters in natural prose
/// (including forms that differ from Simplified Chinese).
const COMMON_TC_CHARS: &str = "的一是不了在人有我他這個們中來上大為和國地到以說時要就出會可也你對生能而子那得於著下自之年過發後作裡用道行所然家種事成方多經麼去法學如都同現當沒動面起看定天分還進好小部其些主樣理心她本前開但因只從想實日軍者意無力它與長把機十民第公此已工使情明性知全三又關點正業外將兩高間由問很最重並物手應戰向頭文體政美相見被利什二等產或新己制身果加西斯月話合回特代內信表化老給世位次度門任常先海通教兒原東聲提立及比員解水名真論處走義各入幾口認條平系氣題活爾更別打女變四神總何電數安少報才結反受目太量再感建務做接必場件計管期市直德資命山金指克許統區保至隊形社便空決治展馬科司五基眼書非則聽白卻界達光放強即像難且權思王象完設式色路記南品住告類求據程北邊死張該交規萬取拉格望覺術領共確傳師觀清今切院讓識候帶導爭運笑飛風步改收根幹造言聯持組每濟車親極林服快辦議往元英士證近失轉夫令準布始怎呢存未遠叫台單影具羅字愛擊流備兵連調深商算質團紅集百需價花黨華城石級整府離況亞請技際約示復病息究線似官火斷精滿支視消越器容照須九增研寫稱企八功嗎包片史委乎查輕易早曾除農找裝廣顯吧阿李標談吃圖念六引歷首醫局突專費號另周較注語僅考落青隨選列武";

/// Detect the most likely text encoding from a collection of raw NUL-terminated
/// script strings (e.g. extracted from one BCS file or sampled across `data01*.arc`).
///
/// Notes:
/// - Strings prefixed with a UTF-8 BOM (`\xEF\xBB\xBF`) are ALWAYS decoded as
///   UTF-8 at runtime regardless of the returned fallback encoding. We classify
///   non-BOM non-ASCII strings so mixed UTF-8-BOM + CP932 games (such as
///   Subahibi 15th TC patches) return `SHIFT_JIS` for the non-BOM fallback
///   while still decoding every BOM string as UTF-8.
/// - Pure BOM-only scripts (no non-BOM non-ASCII strings) return `UTF_8`.
/// - Pure ASCII scripts return `SHIFT_JIS` (ASCII-identical and safe for BGI).
pub fn detect_encoding_from_strings<'a, I>(strings: I) -> &'static Encoding
where
    I: IntoIterator<Item = &'a [u8]>,
{
    detect_encoding_from_strings_with_fallback(strings, SHIFT_JIS)
}

/// Detect the most likely text encoding from raw script strings, falling back
/// to `fallback` (typically the game-level prior detected across `data01*.arc`)
/// when the script is pure ASCII, or when it contains too few non-ASCII bytes
/// for legacy CJK/CP1252 heuristics to override the prior safely.
pub fn detect_encoding_from_strings_with_fallback<'a, I>(
    strings: I,
    fallback: &'static Encoding,
) -> &'static Encoding
where
    I: IntoIterator<Item = &'a [u8]>,
{
    let mut bom_utf8_count = 0usize;
    let mut total_ascii_letters = 0usize;
    let mut total_bytes_seen = 0usize;
    let mut non_ascii_bytes = 0usize;
    let mut non_ascii_samples: Vec<&'a [u8]> = Vec::new();
    let mut sampled_bytes = 0usize;

    for raw in strings {
        if raw.is_empty() {
            continue;
        }
        if raw.starts_with(b"\xef\xbb\xbf") {
            bom_utf8_count += 1;
            continue;
        }
        let sample_non_ascii = raw.iter().filter(|&&b| b >= 0x80).count();
        if total_bytes_seen < SAMPLE_BYTE_LIMIT * 2 {
            total_bytes_seen += raw.len();
            total_ascii_letters += raw.iter().filter(|b| b.is_ascii_alphabetic()).count();
        }
        if sample_non_ascii > 0 && sampled_bytes < SAMPLE_BYTE_LIMIT {
            non_ascii_samples.push(raw);
            non_ascii_bytes += sample_non_ascii;
            sampled_bytes += raw.len();
        }
    }

    if non_ascii_samples.is_empty() {
        return if bom_utf8_count > 0 { UTF_8 } else { fallback };
    }

    // 1. Check strict UTF-8 validity across all non-BOM non-ASCII strings.
    let mut valid_utf8_strings = 0usize;
    let mut valid_utf8_multibyte_chars = 0usize;
    let mut has_3_or_4_byte_utf8 = false;
    for &sample in &non_ascii_samples {
        if let Ok(text) = std::str::from_utf8(sample) {
            let has_bad_ctrl = text
                .chars()
                .any(|c| (c < ' ' && !matches!(c, '\n' | '\r' | '\t' | '\x0c')) || ('\u{007F}'..='\u{009F}').contains(&c));
            if !has_bad_ctrl {
                valid_utf8_strings += 1;
                for ch in text.chars() {
                    if !ch.is_ascii() {
                        valid_utf8_multibyte_chars += 1;
                        if ch.len_utf8() >= 3 {
                            has_3_or_4_byte_utf8 = true;
                        }
                    }
                }
            }
        }
    }
    let total_non_ascii = non_ascii_samples.len();
    if valid_utf8_strings > 0
        && valid_utf8_strings * 100 >= total_non_ascii * 98
        && (valid_utf8_multibyte_chars >= 2 || has_3_or_4_byte_utf8)
    {
        return UTF_8;
    }

    // 2. Short-script confidence guard: helper/system scripts often contain
    //    only 2-4 kanji (e.g. a window title or menu label), where CP932 / GBK
    //    / Big5 byte ranges overlap heavily. Keep the game-level prior unless
    //    we see unambiguous Shift-JIS kana, clear Western CP1252 prose (mostly
    //    ASCII letters with isolated smart quotes/accents), or enough non-ASCII
    //    bytes for CJK statistical scoring.
    if non_ascii_bytes < MIN_LEGACY_OVERRIDE_BYTES {
        if has_clean_shift_jis_kana(&non_ascii_samples) {
            return SHIFT_JIS;
        }
        let cp1252_score =
            score_windows_1252(&non_ascii_samples, total_ascii_letters, total_bytes_seen);
        let sjis_score = score_shift_jis(&non_ascii_samples);
        let gbk_score = score_gbk(&non_ascii_samples);
        let big5_score = score_big5(&non_ascii_samples);
        if cp1252_score > 0
            && cp1252_score > sjis_score.max(gbk_score).max(big5_score)
                .saturating_add(MIN_LEGACY_OVERRIDE_MARGIN)
        {
            return WINDOWS_1252;
        }
        return fallback;
    }

    // 3. Score the four legacy single/double-byte encodings used by BGI games & patches.
    let sjis_score = score_shift_jis(&non_ascii_samples);
    let gbk_score = score_gbk(&non_ascii_samples);
    let big5_score = score_big5(&non_ascii_samples);
    let cp1252_score = score_windows_1252(&non_ascii_samples, total_ascii_letters, total_bytes_seen);

    let candidates = [
        (SHIFT_JIS, sjis_score),
        (GBK, gbk_score),
        (BIG5, big5_score),
        (WINDOWS_1252, cp1252_score),
    ];
    let mut best = candidates[0];
    for candidate in &candidates[1..] {
        if candidate.1 > best.1 {
            best = *candidate;
        }
    }
    if best.0 != fallback
        && let Some(&(_, prior_score)) = candidates.iter().find(|&&(enc, _)| enc == fallback)
        && best.1 <= prior_score.saturating_add(MIN_LEGACY_OVERRIDE_MARGIN)
    {
        return fallback;
    }
    best.0
}

fn has_clean_shift_jis_kana(samples: &[&[u8]]) -> bool {
    let mut kana = 0usize;
    for &sample in samples {
        let (decoded, _) = SHIFT_JIS.decode_without_bom_handling(sample);
        for ch in decoded.chars() {
            match ch {
                '\u{FFFD}' | '\u{007F}'..='\u{009F}' | '\u{FF61}'..='\u{FF9F}' => return false,
                c if c < ' ' && !matches!(c, '\n' | '\r' | '\t' | '\x0c') => return false,
                '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30F6}' | '\u{30FC}' => kana += 1,
                _ => {}
            }
        }
    }
    kana >= 2
}

fn score_shift_jis(samples: &[&[u8]]) -> i64 {
    let mut score = 0i64;
    for &sample in samples {
        let (decoded, _) = SHIFT_JIS.decode_without_bom_handling(sample);
        for ch in decoded.chars() {
            match ch {
                '\u{FFFD}' => score -= 50,
                c if c < ' ' && !matches!(c, '\n' | '\r' | '\t' | '\x0c') => score -= 30,
                '\u{007F}'..='\u{009F}' => score -= 30,
                '\u{3041}'..='\u{3096}' => score += 7, // Hiragana
                '\u{30A1}'..='\u{30F6}' | '\u{30FC}' => score += 6, // Katakana
                '「' | '」' | '『' | '』' | '、' | '。' | '…' | '！' | '？' | '　' | '・' => score += 4,
                '\u{4E00}'..='\u{9FFF}' => score += 2, // Kanji
                '\u{FF61}'..='\u{FF9F}' => score -= 5, // Halfwidth katakana (major GBK/Big5 false artifact)
                '\u{2500}'..='\u{257F}' => score -= 3, // Box drawing
                _ => {}
            }
        }
    }
    score
}

fn score_gbk(samples: &[&[u8]]) -> i64 {
    let mut score = 0i64;
    for &sample in samples {
        // Raw byte-pair structure: GB2312 Level-1/punctuation vs GBK rare extension planes.
        let mut i = 0usize;
        while i < sample.len() {
            let b0 = sample[i];
            if b0 < 0x80 {
                i += 1;
                continue;
            }
            if i + 1 >= sample.len() {
                score -= 40;
                break;
            }
            let b1 = sample[i + 1];
            if (0xB0..=0xD7).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
                score += 4; // GB2312 Level-1 common Simplified Hanzi
            } else if (0xA1..=0xA3).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
                score += 3; // GB2312 punctuation
            } else if (0xD8..=0xF7).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
                score += 1; // GB2312 Level-2
            } else if (0x81..=0xFE).contains(&b0) && ((0x40..=0x7E).contains(&b1) || (0x80..=0xFE).contains(&b1)) {
                score -= 3; // GBK extension plane (heavily hit by Shift-JIS/Big5 mis-decoding)
            } else {
                score -= 40;
            }
            i += 2;
        }

        let (decoded, _) = GBK.decode_without_bom_handling(sample);
        for ch in decoded.chars() {
            match ch {
                '\u{FFFD}' => score -= 50,
                c if c < ' ' && !matches!(c, '\n' | '\r' | '\t' | '\x0c') => score -= 30,
                '\u{007F}'..='\u{009F}' => score -= 30,
                '，' | '。' | '！' | '？' | '「' | '」' | '“' | '”' | '…' | '—' | '、' | '：' | '；' => score += 4,
                c if COMMON_SC_CHARS.contains(c) => score += 10,
                '\u{4E00}'..='\u{9FFF}' => score += 1,
                _ => {}
            }
        }
    }
    score
}

fn score_big5(samples: &[&[u8]]) -> i64 {
    let mut score = 0i64;
    for &sample in samples {
        let mut i = 0usize;
        while i < sample.len() {
            let b0 = sample[i];
            if b0 < 0x80 {
                i += 1;
                continue;
            }
            if i + 1 >= sample.len() {
                score -= 40;
                break;
            }
            let b1 = sample[i + 1];
            let valid_trail = (0x40..=0x7E).contains(&b1) || (0xA1..=0xFE).contains(&b1);
            if (0xA4..=0xC6).contains(&b0) && valid_trail {
                score += 4; // Big5 Level-1 common Traditional Hanzi
            } else if (0xA1..=0xA3).contains(&b0) && valid_trail {
                score += 3; // Big5 punctuation
            } else if (0xC9..=0xF9).contains(&b0) && valid_trail {
                score += 1; // Big5 Level-2
            } else {
                score -= 35;
            }
            i += 2;
        }

        let (decoded, _) = BIG5.decode_without_bom_handling(sample);
        for ch in decoded.chars() {
            match ch {
                '\u{FFFD}' => score -= 50,
                c if c < ' ' && !matches!(c, '\n' | '\r' | '\t' | '\x0c') => score -= 30,
                '\u{007F}'..='\u{009F}' => score -= 30,
                '，' | '。' | '！' | '？' | '「' | '」' | '『' | '』' | '…' | '—' | '、' | '：' | '；' => score += 4,
                c if COMMON_TC_CHARS.contains(c) => score += 10,
                '\u{4E00}'..='\u{9FFF}' => score += 1,
                _ => {}
            }
        }
    }
    score
}

fn score_windows_1252(samples: &[&[u8]], total_ascii_letters: usize, total_bytes_seen: usize) -> i64 {
    // Western / English scripts are overwhelmingly ASCII prose with occasional
    // CP1252 smart quotes, em-dashes, ellipses, or accented Latin letters.
    if total_bytes_seen == 0 || total_ascii_letters * 100 < total_bytes_seen * 40 {
        return i64::MIN / 4;
    }

    let mut score = 0i64;
    let mut non_ascii_bytes = 0usize;
    for &sample in samples {
        let mut consecutive_high = 0usize;
        for (idx, &b) in sample.iter().enumerate() {
            if b < 0x80 {
                consecutive_high = 0;
                continue;
            }
            non_ascii_bytes += 1;
            consecutive_high += 1;
            // Undefined C1 slots in CP1252
            if matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D) {
                score -= 50;
                continue;
            }
            // Long consecutive high-byte runs indicate CJK double-byte prose, not Western text.
            if consecutive_high >= 4 {
                score -= 15;
                continue;
            }
            let prev_ascii = idx == 0 || sample[idx - 1] < 0x80;
            let next_ascii = idx + 1 >= sample.len() || sample[idx + 1] < 0x80;
            let isolated = prev_ascii && next_ascii;
            let is_common_western = matches!(
                b,
                0x85 // …
                    | 0x91..=0x94 // ‘ ’ “ ”
                    | 0x96..=0x97 // – —
                    | 0xA0 // NBSP
                    | 0xA1 | 0xBF // ¡ ¿
                    | 0xAB | 0xBB // « »
                    | 0xC0..=0xD6
                    | 0xD8..=0xF6
                    | 0xF8..=0xFF // Latin-1 accented letters
            );
            if is_common_western && isolated {
                score += 12;
            } else if is_common_western {
                score += 3;
            } else {
                score -= 6;
            }
        }
    }

    // If high bytes exceed 25% of all script bytes, it's unlikely to be CP1252 Western prose.
    if non_ascii_bytes * 4 > total_bytes_seen {
        return i64::MIN / 4;
    }
    // Bonus when Western punctuation/accents decoded cleanly with zero C1 errors.
    if score > 0 {
        score += (total_ascii_letters.min(2000) / 8) as i64;
    }
    score
}

/// Extract raw NUL-terminated string slices referenced by opcode `3` in a
/// `BurikoCompiledScriptVer1.00` buffer, for fast encoding auto-detection.
pub fn extract_bcs_raw_strings(buf: &[u8]) -> Vec<&[u8]> {
    const MAGIC: &[u8] = b"BurikoCompiledScriptVer1.00\0";
    if !buf.starts_with(MAGIC) || buf.len() < MAGIC.len() + 4 {
        return Vec::new();
    }
    let header_size = u32::from_le_bytes(buf[MAGIC.len()..MAGIC.len() + 4].try_into().unwrap()) as usize;
    let Some(body_start) = header_size.checked_add(0x1c) else {
        return Vec::new();
    };
    if body_start + 28 > buf.len() {
        return Vec::new();
    }
    let mut pos = body_start;
    let mut data_start = buf.len();
    let mut out = Vec::new();
    let mut sampled_bytes = 0usize;

    while pos + 4 <= data_start && sampled_bytes < SAMPLE_BYTE_LIMIT {
        let opcode = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
        pos += 4;
        match opcode {
            0 | 1 | 2 | 0x08 | 0x09 | 0x0a | 0x17 | 0x7e => {
                if pos + 4 > data_start {
                    break;
                }
                pos += 4;
            }
            3 => {
                if pos + 4 > data_start {
                    break;
                }
                let offset = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                let str_off = body_start.saturating_add(offset);
                if let Some(rest) = buf.get(str_off..)
                    && let Some(len) = rest.iter().position(|&b| b == 0)
                {
                    let slice = &rest[..len];
                    if !slice.is_empty() {
                        out.push(slice);
                        sampled_bytes += slice.len();
                    }
                    data_start = data_start.min(str_off);
                }
            }
            0x7b => {
                if pos + 12 > data_start {
                    break;
                }
                pos += 12;
            }
            0x7f => {
                if pos + 8 > data_start {
                    break;
                }
                let offset = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 8;
                let file_off = body_start.saturating_add(offset);
                if file_off < buf.len() {
                    data_start = data_start.min(file_off);
                }
            }
            0x1b => break,
            _ => {}
        }
    }
    out
}

/// Detect the string encoding of a single BCS script buffer.
pub fn detect_bcs_encoding(buf: &[u8]) -> &'static Encoding {
    detect_bcs_encoding_with_fallback(buf, SHIFT_JIS)
}

/// Detect the string encoding of a single BCS script buffer, falling back to
/// `fallback` when the script has too few non-ASCII bytes for legacy scoring.
pub fn detect_bcs_encoding_with_fallback(
    buf: &[u8],
    fallback: &'static Encoding,
) -> &'static Encoding {
    let strings = extract_bcs_raw_strings(buf);
    detect_encoding_from_strings_with_fallback(strings, fallback)
}

/// Conservative single-string UTF-8 check for mixed-encoding scripts.
///
/// Short legacy strings (especially Shift-JIS halfwidth katakana `0xC2..0xDF`
/// or `0xE0..0xEF` sequences) can occasionally pass raw `std::str::from_utf8`.
/// We therefore only override a legacy-encoded single string to UTF-8 when it
/// carries an explicit UTF-8 BOM (`\xEF\xBB\xBF`) or validates as UTF-8 with
/// at least two consecutive 3-byte CJK/kana UTF-8 sequences (`0xE3..=0xEF`).
pub fn has_confident_utf8_cjk(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\xef\xbb\xbf") {
        return true;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut consecutive = 0usize;
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buf).as_bytes();
        if encoded.len() == 3 && (0xE3..=0xEF).contains(&encoded[0]) {
            consecutive += 1;
            if consecutive >= 2 {
                return true;
            }
        } else {
            consecutive = 0;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_shift_jis_japanese() {
        let jp_lines = [
            "「あ……、もうこんな時間なんだ」",
            "気が付くと、空はすっかり青く晴れ渡っていた。",
            "水上由岐は屋上のフェンスに寄りかかりながら、静かに息を吐いた。",
            "それは世界の限界についての物語だった。",
        ];
        let encoded: Vec<Vec<u8>> = jp_lines
            .iter()
            .map(|s| SHIFT_JIS.encode(s).0.into_owned())
            .collect();
        let refs: Vec<&[u8]> = encoded.iter().map(Vec::as_slice).collect();
        assert_eq!(detect_encoding_from_strings(refs), SHIFT_JIS);
    }

    #[test]
    fn detects_gbk_simplified_chinese() {
        let sc_lines = [
            "「啊……已经这个时间了啊。」",
            "回过神来的时候，天空已经彻底放晴了。",
            "水上由岐靠在屋顶的护栏上，静静地叹了一口气。",
            "这是关于世界界限的故事，我们每个人都在其中寻找答案。",
        ];
        let encoded: Vec<Vec<u8>> = sc_lines
            .iter()
            .map(|s| GBK.encode(s).0.into_owned())
            .collect();
        let refs: Vec<&[u8]> = encoded.iter().map(Vec::as_slice).collect();
        assert_eq!(detect_encoding_from_strings(refs), GBK);
    }

    #[test]
    fn detects_big5_traditional_chinese() {
        let tc_lines = [
            "「啊……已經這個時間了啊。」",
            "回過神來的時候，天空已經徹底放晴了。",
            "水上由岐靠在屋頂的護欄上，靜靜地嘆了一口氣。",
            "這是關於世界界限的故事，我們每個人都在其中尋找答案。",
        ];
        let encoded: Vec<Vec<u8>> = tc_lines
            .iter()
            .map(|s| BIG5.encode(s).0.into_owned())
            .collect();
        let refs: Vec<&[u8]> = encoded.iter().map(Vec::as_slice).collect();
        assert_eq!(detect_encoding_from_strings(refs), BIG5);
    }

    #[test]
    fn detects_unmarked_utf8_for_all_languages() {
        let utf8_lines = [
            "“Wait… is it already this late?”",
            "気が付くと、空はすっかり青く晴れ渡っていた。",
            "回过神来的时候，天空已经彻底放晴了。",
        ];
        let refs: Vec<&[u8]> = utf8_lines.iter().map(|s| s.as_bytes()).collect();
        assert_eq!(detect_encoding_from_strings(refs), UTF_8);
    }

    #[test]
    fn detects_mixed_utf8_bom_plus_shift_jis_as_shift_jis_fallback() {
        let mut bom_tc = b"\xef\xbb\xbf".to_vec();
        bom_tc.extend_from_slice("「嘛，這也是理所當然的呢。」".as_bytes());
        let sjis_label = SHIFT_JIS.encode("屋上の空・テスト").0.into_owned();
        let refs = vec![bom_tc.as_slice(), sjis_label.as_slice()];
        assert_eq!(detect_encoding_from_strings(refs), SHIFT_JIS);
    }

    #[test]
    fn detects_windows_1252_english_with_smart_quotes_and_accents() {
        let en_lines: [&[u8]; 4] = [
            b"\"It's already noon,\" Yuki murmured under the bright blue sky.",
            b"She leaned against the rooftop fence\x97watching the clouds drift by\x85",
            b"\x93We can't go back to the caf\xe9 now,\x94 she said quietly.",
            b"Nothing seemed out of place, yet the world felt strangely fragile.",
        ];
        assert_eq!(detect_encoding_from_strings(en_lines), WINDOWS_1252);
    }

    #[test]
    fn confident_utf8_cjk_rejects_short_shift_jis_false_positives() {
        // Two Shift-JIS halfwidth katakana bytes that form a valid 2-byte UTF-8 char (U+00B1)
        assert!(!has_confident_utf8_cjk(&[0xC2, 0xB1]));
        // Pure ASCII
        assert!(!has_confident_utf8_cjk(b"Hello world"));
        // UTF-8 BOM always qualifies
        assert!(has_confident_utf8_cjk(b"\xef\xbb\xbfHello"));
        // Two consecutive 3-byte CJK/kana UTF-8 chars qualify
        assert!(has_confident_utf8_cjk("日本語".as_bytes()));
    }

    #[test]
    fn short_ambiguous_kanji_scripts_preserve_game_level_prior() {
        // 4 bytes (2 kanji, zero kana): too short for noisy GBK vs Shift-JIS heuristics.
        let short_sjis = SHIFT_JIS.encode("設定").0.into_owned();
        assert_eq!(
            detect_encoding_from_strings_with_fallback([short_sjis.as_slice()], SHIFT_JIS),
            SHIFT_JIS
        );
        let short_gbk = GBK.encode("设置").0.into_owned();
        assert_eq!(
            detect_encoding_from_strings_with_fallback([short_gbk.as_slice()], GBK),
            GBK
        );
        // Short Shift-JIS with explicit kana still cleanly identifies as SHIFT_JIS even with GBK prior.
        let short_kana = SHIFT_JIS.encode("はい").0.into_owned();
        assert_eq!(
            detect_encoding_from_strings_with_fallback([short_kana.as_slice()], GBK),
            SHIFT_JIS
        );
    }
}
