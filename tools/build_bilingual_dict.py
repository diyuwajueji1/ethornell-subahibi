#!/usr/bin/env python3
"""Generate a bilingual JP (full-kanji furigana) + translated lookup TSV for ethornell-subahibi.

Works with any translated game directory (English, Simplified Chinese,
Traditional Chinese, etc.) and automatically detects script encodings
(Shift-JIS, GBK, Big5, Windows-1252, UTF-8 with or without BOM) — no script
encoding conversion needed!

Requires your own legally obtained Japanese original and translated game
directories (specifically their `data01*.arc` scenario archives) plus a built
`ethornell` binary for exact BCS disassembly alignment.

Usage:
  uv run --with fugashi --with unidic-lite --with pykakasi \
    python3 tools/build_bilingual_dict.py \
      --jp-game /path/to/Subahibi_JP \
      --tl-game /path/to/Subahibi_EN_or_CN \
      --ethornell ./target/release/ethornell \
      --out ./subahibi_bilingual.tsv

Or for pure Japanese with full-kanji furigana only:
  uv run --with fugashi --with unidic-lite --with pykakasi \
    python3 tools/build_bilingual_dict.py \
      --jp-game /path/to/Subahibi_JP \
      --jp-only \
      --ethornell ./target/release/ethornell \
      --out ./subahibi_bilingual.tsv

Optional:
  --glossary path/to/glossary.json
      JSON mapping phrase -> [[sub_surface, reading_or_null], ...] for character
      name or special term readings (e.g. {"水上由岐": [["水上","みなかみ"],["由岐","ゆき"]]}).
  --choices-tsv path/to/choices.tsv
      Optional TSV of `choice_resource<TAB>jp_text<TAB>translated_text` for
      untranslated choice banner images.
"""

import argparse
import concurrent.futures
import glob
import json
import os
import re
import subprocess
import tempfile
from collections import Counter, defaultdict

import fugashi
import pykakasi

tagger = fugashi.Tagger()
kks = pykakasi.kakasi()


def is_kanji(ch: str) -> bool:
    cp = ord(ch)
    return (
        (0x4E00 <= cp <= 0x9FFF)
        or (0x3400 <= cp <= 0x4DBF)
        or (0xF900 <= cp <= 0xFAFF)
        or ch in ("々", "ヶ", "ヵ", "〆")
    )


def has_kanji(s: str) -> bool:
    return any(is_kanji(c) for c in s)


def kata_to_hira(s: str) -> str:
    return "".join(chr(ord(c) - 0x60) if 0x30A1 <= ord(c) <= 0x30F6 else c for c in s)


# Generic Japanese honorific / compound reading disambiguations
DEFAULT_GLOSSARY: dict[str, list[tuple[str, str | None]]] = {
    "お嬢様": [("お", None), ("嬢様", "じょうさま")],
    "お兄様": [("お", None), ("兄様", "にいさま")],
    "お姉様": [("お", None), ("姉様", "ねえさま")],
    "お客様": [("お", None), ("客様", "きゃくさま")],
    "ご主人様": [("ご", None), ("主人様", "しゅじんさま")],
    "お疲れ様": [("お", None), ("疲", "つか"), ("れ", None), ("様", "さま")],
    "皆様": [("皆様", "みなさま")],
    "王様": [("王様", "おうさま")],
    "お姫様": [("お", None), ("姫様", "ひめさま")],
    "旦那様": [("旦那様", "だんなさま")],
    "奥様": [("奥様", "おくさま")],
    "貴様": [("貴様", "きさま")],
}

DEFAULT_CHAR_FALLBACK: dict[str, str] = {
    "私": "わたし",
    "僕": "ぼく",
    "俺": "おれ",
    "君": "きみ",
    "彼": "かれ",
    "彼女": "かのじょ",
    "誰": "だれ",
    "何": "なに",
    "人": "ひと",
    "事": "こと",
    "時": "とき",
    "今": "いま",
    "日": "ひ",
    "空": "そら",
    "世界": "せかい",
    "様": "さま",
}


def align_token_kanji(surface: str, reading_hira: str, base_offset: int) -> list[tuple[int, int, str]]:
    """Strip matching kana prefix/suffix (okurigana) and attach reading to kanji span."""
    if not has_kanji(surface) or not reading_hira:
        return []
    s = surface
    r = reading_hira
    start = 0
    end = len(s)

    while start < end and not is_kanji(s[start]):
        ch = kata_to_hira(s[start])
        if r.startswith(ch):
            r = r[len(ch) :]
            start += 1
        else:
            break

    while end > start and not is_kanji(s[end - 1]):
        ch = kata_to_hira(s[end - 1])
        if r.endswith(ch) and len(r) > len(ch):
            r = r[: -len(ch)]
            end -= 1
        else:
            break

    core = s[start:end]
    if not core or not r or not has_kanji(core):
        return []

    # Split interspersed kana inside a single token (e.g. 思い出す)
    if any(not is_kanji(c) for c in core):
        parts = re.split(r"([^\u4e00-\u9fff\u3400-\u4dbf\uf900-\ufaff々ヶヵ〆]+)", core)
        spans: list[tuple[int, int, str]] = []
        pos_s = start
        rem_r = r
        for i, part in enumerate(parts):
            if not part:
                continue
            if has_kanji(part):
                next_kana = kata_to_hira(parts[i + 1]) if i + 1 < len(parts) and parts[i + 1] else ""
                if next_kana and next_kana in rem_r[1:]:
                    idx = rem_r.index(next_kana, 1)
                    sub_r = rem_r[:idx]
                    rem_r = rem_r[idx:]
                else:
                    sub_r = rem_r
                    rem_r = ""
                if sub_r:
                    spans.append((base_offset + pos_s, base_offset + pos_s + len(part), sub_r))
            else:
                k = kata_to_hira(part)
                if rem_r.startswith(k):
                    rem_r = rem_r[len(k) :]
            pos_s += len(part)
        if spans:
            return spans

    return [(base_offset + start, base_offset + end, r)]


def fallback_reading(surface: str) -> str:
    if surface in DEFAULT_CHAR_FALLBACK:
        return DEFAULT_CHAR_FALLBACK[surface]
    res = kks.convert(surface)
    hira = "".join(item.get("hira", "") for item in res)
    return kata_to_hira(hira)


def annotate_plain(
    text: str,
    base_offset: int,
    glossary: dict[str, list[tuple[str, str | None]]],
    glossary_keys: list[str],
) -> list[tuple[int, int, str]]:
    spans: list[tuple[int, int, str]] = []
    n = len(text)
    i = 0
    plain_start = 0

    def flush_plain(seg: str, seg_off: int) -> None:
        if not seg or not has_kanji(seg):
            return
        pos = 0
        for word in tagger(seg):
            surf = word.surface
            idx = seg.find(surf, pos)
            if idx < 0:
                continue
            pos = idx + len(surf)
            if not has_kanji(surf):
                continue
            kana = getattr(word.feature, "kana", None) or getattr(word.feature, "pron", None)
            if kana and kana != "*":
                hira = kata_to_hira(kana)
            else:
                hira = fallback_reading(surf)
            tok_spans = align_token_kanji(surf, hira, seg_off + idx)
            if tok_spans:
                spans.extend(tok_spans)
            else:
                # Per-kanji fallback to guarantee 100% kanji coverage
                for k_i, ch in enumerate(surf):
                    if is_kanji(ch):
                        rd = fallback_reading(ch)
                        if rd and rd != ch:
                            spans.append((seg_off + idx + k_i, seg_off + idx + k_i + 1, rd))

    while i < n:
        matched = None
        for key in glossary_keys:
            if text.startswith(key, i):
                matched = key
                break
        if matched is not None:
            flush_plain(text[plain_start:i], base_offset + plain_start)
            cur = i
            for sub, rd in glossary[matched]:
                if rd:
                    spans.append((base_offset + cur, base_offset + cur + len(sub), rd))
                cur += len(sub)
            i += len(matched)
            plain_start = i
        else:
            i += 1
    flush_plain(text[plain_start:], base_offset + plain_start)
    spans.sort(key=lambda x: x[0])
    return spans


def encode_spans(spans: list[tuple[int, int, str]]) -> str:
    return ";".join(f"{s}:{e}={r}" for s, e, r in spans)


def escape_tsv(s: str) -> str:
    return s.replace("\\", "\\\\").replace("\t", "\\t").replace("\r", "").replace("\n", "\\n")


def extract_scenario_arcs(ethornell_bin: str, game_dir: str, out_root: str) -> None:
    for arc in sorted(glob.glob(os.path.join(game_dir, "data01*.arc"))):
        arc_out = os.path.join(out_root, os.path.basename(arc))
        os.makedirs(arc_out, exist_ok=True)
        subprocess.check_call(
            [ethornell_bin, "extract", arc, "--out", arc_out],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )


def disasm_strings(ethornell_bin: str, path: str, encoding: str) -> dict[int, str]:
    raw = subprocess.check_output(
        [ethornell_bin, "disasm", "--json", "--text-encoding", encoding, path]
    )
    insns = json.loads(raw)
    out: dict[int, str] = {}
    for insn in insns:
        if insn.get("opcode") == 3 and insn.get("string_refs"):
            txt = insn["string_refs"][0].get("text", "")
            if txt.startswith("\ufeff"):
                txt = txt[1:]
            if txt:
                out[insn["addr"]] = txt
    return out


def main() -> None:
    ap = argparse.ArgumentParser(
        description="Build JP-primary bilingual (EN/SC/TC/etc.) + full-kanji furigana TSV."
    )
    ap.add_argument("--jp-game", required=True, help="Path to Japanese original game directory")
    ap.add_argument(
        "--tl-game",
        "--cn-game",
        dest="tl_game",
        help="Path to translated game directory (English/Chinese/etc.; omit with --jp-only)",
    )
    ap.add_argument("--jp-only", action="store_true", help="Generate full-kanji furigana TSV for a pure Japanese game")
    ap.add_argument("--ethornell", required=True, help="Path to built ethornell CLI binary")
    ap.add_argument("--out", required=True, help="Output TSV path")
    ap.add_argument(
        "--jp-encoding",
        default="auto",
        help="BCS encoding of JP scripts: auto, sjis, utf8, ... (default: auto)",
    )
    ap.add_argument(
        "--tl-encoding",
        "--cn-encoding",
        dest="tl_encoding",
        default="auto",
        help="BCS encoding of translated scripts: auto, utf8, gbk, big5, cp1252, sjis (default: auto)",
    )
    ap.add_argument("--glossary", help="Optional custom glossary JSON file")
    ap.add_argument("--choices-tsv", help="Optional choice banner TSV (resource<TAB>jp<TAB>translated)")
    args = ap.parse_args()
    if not args.jp_only and not args.tl_game:
        ap.error("--tl-game (or --cn-game) is required unless --jp-only is set")

    glossary = dict(DEFAULT_GLOSSARY)
    if args.glossary:
        with open(args.glossary, encoding="utf-8") as f:
            user_g = json.load(f)
        for k, v in user_g.items():
            glossary[k] = [(sub, rd) for sub, rd in v]
    glossary_keys = sorted(glossary.keys(), key=len, reverse=True)

    with tempfile.TemporaryDirectory(prefix="ethornell-bilingual-") as tmp:
        jp_root = os.path.join(tmp, "jp")
        cn_root = os.path.join(tmp, "cn")
        print("Extracting data01*.arc scenario archives...")
        extract_scenario_arcs(args.ethornell, args.jp_game, jp_root)
        if not args.jp_only:
            extract_scenario_arcs(args.ethornell, args.tl_game, cn_root)

        script_pairs: list[tuple[str, str, str | None]] = []
        for arc_dir in sorted(glob.glob(os.path.join(jp_root, "data01*.arc"))):
            arc_name = os.path.basename(arc_dir)
            for jp_path in sorted(glob.glob(os.path.join(arc_dir, "*"))):
                script = os.path.basename(jp_path)
                if args.jp_only:
                    script_pairs.append((script.lower(), jp_path, None))
                else:
                    cn_path = os.path.join(cn_root, arc_name, script)
                    if os.path.isfile(cn_path):
                        script_pairs.append((script.lower(), jp_path, cn_path))

        def align_one(item: tuple[str, str, str | None]) -> tuple[str, list[tuple[str, str]]]:
            sk, jp_p, cn_p = item
            jmap = disasm_strings(args.ethornell, jp_p, args.jp_encoding)
            if cn_p is None:
                return sk, [(s1, s1) for s1 in jmap.values()]
            cmap = disasm_strings(args.ethornell, cn_p, args.tl_encoding)
            return sk, [(s1, cmap[a]) for a, s1 in jmap.items() if a in cmap]

        print(f"Disassembling and aligning {len(script_pairs)} scenario script pairs...")
        tl_to_jp_counts: dict[str, Counter] = defaultdict(Counter)
        scoped_tl_to_jp: dict[tuple[str, str], str] = {}
        jp_to_tl_counts: dict[str, Counter] = defaultdict(Counter)
        scoped_jp_to_tl: dict[tuple[str, str], str] = {}
        same_jp_texts: set[str] = set()
        speakers_seen: set[str] = set()

        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            for script_key, aligned in pool.map(align_one, script_pairs):
                for s1, s2 in aligned:
                    if s1 != s2:
                        tl_to_jp_counts[s2][s1] += 1
                        scoped_tl_to_jp[(script_key, s2)] = s1
                        jp_to_tl_counts[s1][s2] += 1
                        scoped_jp_to_tl[(script_key, s1)] = s2
                    elif has_kanji(s1):
                        same_jp_texts.add(s1)
                        if len(s1) <= 12 and not any(c in s1 for c in "「」。、…！？\n"):
                            speakers_seen.add(s1)

    choice_rows: list[tuple[str, str, str]] = []
    if args.choices_tsv:
        with open(args.choices_tsv, encoding="utf-8") as f:
            for line in f:
                line = line.rstrip("\r\n")
                if not line or line.startswith("#"):
                    continue
                parts = line.split("\t")
                if len(parts) >= 3:
                    choice_rows.append((parts[0], parts[1], parts[2]))

    unique_jp = set()
    for cnt in tl_to_jp_counts.values():
        unique_jp.update(cnt.keys())
    unique_jp.update(jp_to_tl_counts.keys())
    unique_jp.update(same_jp_texts)
    for _, jp_c, _ in choice_rows:
        unique_jp.add(jp_c)

    print(f"Annotating {len(unique_jp)} unique JP strings with full-kanji furigana...")
    ruby_cache: dict[str, str] = {}
    total_kanji = 0
    covered_kanji = 0
    for jp in unique_jp:
        spans = annotate_plain(jp, 0, glossary, glossary_keys)
        ruby_cache[jp] = encode_spans(spans)
        cov = set()
        for s, e, _ in spans:
            cov.update(range(s, e))
        for idx, ch in enumerate(jp):
            if is_kanji(ch):
                total_kanji += 1
                if idx in cov:
                    covered_kanji += 1

    lines_out: list[str] = []
    # Forward entries (translated script -> JP primary + furigana; raw script acts as subtitle)
    for tl_text, cnt in sorted(tl_to_jp_counts.items()):
        best_jp, _ = cnt.most_common(1)[0]
        lines_out.append(f"L\t{escape_tsv(tl_text)}\t{escape_tsv(best_jp)}\t{ruby_cache[best_jp]}")
    # Reverse bidirectional entries (original JP script -> JP primary + furigana + explicit subtitle)
    # Allows one universal TSV to power BOTH translated-archive builds (15th TC / EN)
    # and untouched-JP-archive builds (e.g. HD with external Windows hook wrapper).
    for jp_text, cnt in sorted(jp_to_tl_counts.items()):
        if jp_text not in tl_to_jp_counts:
            best_tl, _ = cnt.most_common(1)[0]
            lines_out.append(
                f"L\t{escape_tsv(jp_text)}\t{escape_tsv(jp_text)}\t{ruby_cache[jp_text]}\t{escape_tsv(best_tl)}"
            )
    for jp in sorted(same_jp_texts):
        if jp not in tl_to_jp_counts and jp not in jp_to_tl_counts:
            lines_out.append(f"L\t{escape_tsv(jp)}\t{escape_tsv(jp)}\t{ruby_cache[jp]}")
    for (script_key, tl_text), jp_text in sorted(scoped_tl_to_jp.items()):
        best_jp, _ = tl_to_jp_counts[tl_text].most_common(1)[0]
        if jp_text != best_jp:
            lines_out.append(
                f"P\t{script_key}\t{escape_tsv(tl_text)}\t{escape_tsv(jp_text)}\t{ruby_cache[jp_text]}"
            )
    for (script_key, jp_text), tl_text in sorted(scoped_jp_to_tl.items()):
        if jp_text not in tl_to_jp_counts:
            best_tl, _ = jp_to_tl_counts[jp_text].most_common(1)[0]
            if tl_text != best_tl:
                lines_out.append(
                    f"P\t{script_key}\t{escape_tsv(jp_text)}\t{escape_tsv(jp_text)}\t{ruby_cache[jp_text]}\t{escape_tsv(tl_text)}"
                )
    for sp in sorted(speakers_seen):
        spans = annotate_plain(sp, 0, glossary, glossary_keys)
        if spans:
            lines_out.append(f"S\t{escape_tsv(sp)}\t{encode_spans(spans)}")
    for res_name, jp_c, cn_c in choice_rows:
        lines_out.append(
            f"C\t{res_name}\t{escape_tsv(jp_c)}\t{ruby_cache[jp_c]}\t{escape_tsv(cn_c)}"
        )

    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as f:
        f.write("\n".join(lines_out) + "\n")

    pct = (100.0 * covered_kanji / total_kanji) if total_kanji else 100.0
    print(f"Wrote {len(lines_out)} entries to {args.out} (kanji coverage: {covered_kanji}/{total_kanji} = {pct:.3f}%)")


if __name__ == "__main__":
    main()
