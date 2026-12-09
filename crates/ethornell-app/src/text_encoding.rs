//! Game text encodings with automatic scenario script detection.
//!
//! By default (`nls = "auto"` or omitted), system internals use Shift-JIS while
//! scenario scripts (`data01*.arc`) are statistically auto-detected across
//! UTF-8 (with or without BOM), Shift-JIS (CP932), GBK/GB18030 (CP936),
//! Big5 (CP950), and Windows-1252 (CP1252) so players never have to convert
//! scripts or guess codepages manually.

use encoding_rs::{BIG5, Encoding, GBK, SHIFT_JIS, UTF_8, WINDOWS_1252};
use ethornell_core::{EthornellError, Result};
use std::{io, path::Path};

const CONFIG_FILE: &str = "config.toml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextEncoding {
    Auto,
    #[default]
    ShiftJis,
    Gbk,
    Big5,
    Windows1252,
    Utf8,
}

impl std::str::FromStr for TextEncoding {
    type Err = String;

    fn from_str(label: &str) -> std::result::Result<Self, Self::Err> {
        match label.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "shift_jis" | "shift-jis" | "sjis" | "cp932" => Ok(Self::ShiftJis),
            "gbk" | "gb18030" | "cp936" | "windows-936" => Ok(Self::Gbk),
            "big5" | "cp950" | "windows-950" => Ok(Self::Big5),
            "windows-1252" | "windows1252" | "cp1252" | "latin1" | "iso-8859-1" => {
                Ok(Self::Windows1252)
            }
            "utf8" | "utf-8" => Ok(Self::Utf8),
            _ => Err(format!(
                "unsupported text encoding {label:?}; use auto, sjis, gbk, big5, cp1252 or utf8"
            )),
        }
    }
}

impl TextEncoding {
    /// Resolve an explicit encoding to its `encoding_rs::Encoding`, returning
    /// `None` for `TextEncoding::Auto`.
    pub fn to_encoding(self) -> Option<&'static Encoding> {
        match self {
            Self::Auto => None,
            Self::ShiftJis => Some(SHIFT_JIS),
            Self::Gbk => Some(GBK),
            Self::Big5 => Some(BIG5),
            Self::Windows1252 => Some(WINDOWS_1252),
            Self::Utf8 => Some(UTF_8),
        }
    }

    fn resolve_or_sjis(self) -> &'static Encoding {
        self.to_encoding().unwrap_or(SHIFT_JIS)
    }

    fn from_encoding(enc: &'static Encoding) -> Self {
        if enc == UTF_8 {
            Self::Utf8
        } else if enc == GBK {
            Self::Gbk
        } else if enc == BIG5 {
            Self::Big5
        } else if enc == WINDOWS_1252 {
            Self::Windows1252
        } else {
            Self::ShiftJis
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GameEncodings {
    pub system_nls: TextEncoding,
    pub nls: Option<TextEncoding>,
    pub system_nls_explicit: bool,
    pub detected_scenario: Option<TextEncoding>,
}

impl GameEncodings {
    pub(crate) fn read(root: &Path) -> Result<Self> {
        Self::from_file(std::fs::read(root.join(CONFIG_FILE)))
    }

    pub(crate) fn from_file(file: io::Result<Vec<u8>>) -> Result<Self> {
        let bytes = match file {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        let invalid = |message: String| EthornellError::Parse(format!("{CONFIG_FILE}: {message}"));
        let text = std::str::from_utf8(&bytes).map_err(|error| invalid(error.to_string()))?;
        let document = text
            .trim_start_matches('\u{feff}')
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| invalid(error.to_string()))?;
        let Some(game) = document.get("game") else {
            return Ok(Self::default());
        };
        let game = game
            .as_table_like()
            .ok_or_else(|| invalid("game must be a table".into()))?;
        let read_encoding = |key: &str| -> Result<Option<TextEncoding>> {
            game.get(key)
                .map(|item| {
                    item.as_str()
                        .ok_or_else(|| invalid(format!("game.{key} must be a string")))?
                        .parse()
                        .map_err(|error| invalid(format!("game.{key}: {error}")))
                })
                .transpose()
        };
        let system_raw = read_encoding("system_nls")?;
        if matches!(system_raw, Some(TextEncoding::Auto)) {
            return Err(invalid(
                "game.system_nls cannot be \"auto\"; use an explicit codepage or set game.nls = \"auto\"".into(),
            ));
        }
        let encoding_override = read_encoding("encoding_override")?;
        let nls = encoding_override.or(read_encoding("nls")?);
        Ok(Self {
            system_nls: system_raw.unwrap_or_default(),
            nls,
            system_nls_explicit: system_raw.is_some(),
            detected_scenario: None,
        })
    }

    pub(crate) fn with_desktop_override(mut self, encoding: Option<TextEncoding>) -> Result<Self> {
        let legacy = std::env::var("ETHORNELL_TEXT_ENCODING").ok();
        self.nls = match encoding {
            Some(encoding) => Some(encoding),
            None => match legacy.as_deref() {
                Some(label) => Some(label.parse().map_err(|error| {
                    EthornellError::Parse(format!("ETHORNELL_TEXT_ENCODING: {error}"))
                })?),
                None => self.nls,
            },
        };
        Ok(self)
    }

    /// Automatically detect the scenario script encoding from `data01*.arc` (or
    /// any BCS scenario scripts in `manager`) when `nls` is `Auto` or left
    /// unspecified with default `system_nls`.
    pub(crate) fn resolve_auto(mut self, manager: &ethornell_archive::ResourceManager) -> Self {
        let should_detect = match self.nls {
            Some(TextEncoding::Auto) => true,
            None => !self.system_nls_explicit,
            Some(_) => false,
        };
        if !should_detect {
            return self;
        }
        if let Some(detected) = detect_scenario_encoding_from_manager(manager) {
            tracing::info!(
                encoding = detected.name(),
                "auto-detected scenario script text encoding"
            );
            self.detected_scenario = Some(TextEncoding::from_encoding(detected));
        }
        self
    }

    pub(crate) fn system(self) -> &'static Encoding {
        self.system_nls.resolve_or_sjis()
    }

    pub(crate) fn scenario(self) -> &'static Encoding {
        match self.nls {
            Some(TextEncoding::Auto) => self
                .detected_scenario
                .unwrap_or(self.system_nls)
                .resolve_or_sjis(),
            Some(explicit) => explicit.resolve_or_sjis(),
            None => self
                .detected_scenario
                .unwrap_or(self.system_nls)
                .resolve_or_sjis(),
        }
    }

    pub(crate) fn open_game(self, root: &Path) -> Result<ethornell_archive::ResourceManager> {
        ethornell_archive::ResourceManager::open_game_with_encoding(
            root,
            ethornell_archive::ResourceBudget::default(),
            self.system(),
        )
    }

    pub(crate) fn use_cjk_font(self) -> bool {
        self.system() == GBK
            || self.scenario() == GBK
            || self.system() == BIG5
            || self.scenario() == BIG5
            || self.system() == UTF_8
            || self.scenario() == UTF_8
    }

    pub(crate) fn configure_vm(self, vm: &mut ethornell_vm::Vm) {
        let explicit_scenario = match self.nls {
            Some(TextEncoding::Auto) => None,
            Some(explicit) => Some(explicit.resolve_or_sjis()),
            None if self.system_nls_explicit => Some(self.system()),
            None => None,
        };
        vm.set_game_encodings_auto(self.system(), self.scenario(), explicit_scenario);
    }
}

fn detect_scenario_encoding_from_manager(
    manager: &ethornell_archive::ResourceManager,
) -> Option<&'static Encoding> {
    const MAX_SCRIPTS_TO_SAMPLE: usize = 12;
    const MAX_TOTAL_BYTES: usize = 64 * 1024;
    const BCS_MAGIC: &[u8] = b"BurikoCompiledScriptVer1.00\0";

    let mut buffers: Vec<Vec<u8>> = Vec::new();
    let mut entries = manager.list();
    // Prioritize `data01*.arc` scenario archives before other archives so we
    // sample actual dialogue prose instead of system boilerplate.
    entries.sort_by_key(|e| {
        let arc = e
            .archive_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let prio = if arc.starts_with("data01") {
            0u8
        } else if arc.starts_with("data") {
            1u8
        } else {
            2u8
        };
        (prio, arc, e.entry_name.to_ascii_lowercase())
    });

    let mut total_string_bytes = 0usize;
    for entry in entries {
        if buffers.len() >= MAX_SCRIPTS_TO_SAMPLE || total_string_bytes >= MAX_TOTAL_BYTES {
            break;
        }
        // Skip obvious media/image extensions without reading them.
        if let Some(ext) = Path::new(&entry.entry_name)
            .extension()
            .and_then(|s| s.to_str())
        {
            let ext_lower = ext.to_ascii_lowercase();
            if matches!(
                ext_lower.as_str(),
                "ogg" | "wav" | "mp3" | "mp4" | "mpg" | "wmv" | "png" | "jpg" | "bmp" | "ttf" | "otf"
            ) {
                continue;
            }
        }
        let Ok((prefix, _)) = manager.read_by_entry_decoded_prefix(&entry, BCS_MAGIC.len()) else {
            continue;
        };
        if !prefix.starts_with(BCS_MAGIC) {
            continue;
        }
        let Ok(bytes) = manager.read_by_entry_decoded(&entry) else {
            continue;
        };
        let raw_strings = ethornell_script::encoding_detect::extract_bcs_raw_strings(&bytes);
        if raw_strings.is_empty() {
            continue;
        }
        total_string_bytes += raw_strings.iter().map(|s| s.len()).sum::<usize>();
        buffers.push(bytes);
    }

    if buffers.is_empty() {
        return None;
    }

    let all_strings: Vec<&[u8]> = buffers
        .iter()
        .flat_map(|buf| ethornell_script::encoding_detect::extract_bcs_raw_strings(buf))
        .collect();
    if all_strings.is_empty() {
        return None;
    }
    Some(ethornell_script::encoding_detect::detect_encoding_from_strings(all_strings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_encodings_parse_explicit_and_auto_modes() {
        let read =
            |text: &str| GameEncodings::from_file(Ok(format!("[game]\n{text}").into_bytes()));
        let default = GameEncodings::from_file(Err(io::ErrorKind::NotFound.into())).unwrap();
        assert_eq!(default.system(), SHIFT_JIS);
        assert_eq!(default.scenario(), SHIFT_JIS);

        let inherited = read("system_nls = \"gbk\"").unwrap();
        assert_eq!(inherited.system(), GBK);
        assert_eq!(inherited.scenario(), GBK);
        assert!(inherited.system_nls_explicit);

        let separate = read("system_nls = \"sjis\"\nnls = \"UTF-8\"").unwrap();
        assert_eq!(separate.system(), SHIFT_JIS);
        assert_eq!(separate.scenario(), UTF_8);

        let big5 = read("nls = \"big5\"").unwrap();
        assert_eq!(big5.scenario(), BIG5);

        let cp1252 = read("nls = \"cp1252\"").unwrap();
        assert_eq!(cp1252.scenario(), WINDOWS_1252);

        let auto = read("nls = \"auto\"").unwrap();
        assert_eq!(auto.nls, Some(TextEncoding::Auto));
        assert_eq!(auto.scenario(), SHIFT_JIS);

        let override_gbk = read("encoding_override = \"gbk\"").unwrap();
        assert_eq!(override_gbk.nls, Some(TextEncoding::Gbk));
        assert_eq!(override_gbk.scenario(), GBK);

        let override_wins = read("nls = \"sjis\"\nencoding_override = \"big5\"").unwrap();
        assert_eq!(override_wins.scenario(), BIG5);

        assert!(read("system_nls = \"auto\"").is_err());
        assert!(read("system_nls = 932").is_err());
    }
}
