use std::path::PathBuf;
use std::process::Command;

/// Unit tests drive host-facing selectors with dummy arguments; they must never
/// open a real dialog or touch the desktop, so every entry point answers as if
/// the user had cancelled.
pub(crate) fn host_dialogs_suppressed() -> bool {
    cfg!(test) || std::env::var_os("ETHORNELL_NO_HOST_DIALOGS").is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathDialogMode {
    OpenFile,
    SaveFile,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathDialogFilter {
    pub label: String,
    pub extension: String,
}

fn clean_output(bytes: &[u8]) -> Option<String> {
    let value = String::from_utf8_lossy(bytes).trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn choose_path_platform(
    mode: PathDialogMode,
    title: &str,
    initial_directory: &str,
    default_name: &str,
    _filters: &[PathDialogFilter],
) -> Option<String> {
    let script = match mode {
        PathDialogMode::OpenFile => {
            r#"on run argv
set promptText to item 1 of argv
set initialPath to item 2 of argv
if initialPath is "" then
    set chosenItem to choose file with prompt promptText
else
    set chosenItem to choose file with prompt promptText default location POSIX file initialPath
end if
return POSIX path of chosenItem
end run"#
        }
        PathDialogMode::SaveFile => {
            r#"on run argv
set promptText to item 1 of argv
set initialPath to item 2 of argv
set defaultName to item 3 of argv
if initialPath is "" then
    set chosenItem to choose file name with prompt promptText default name defaultName
else
    set chosenItem to choose file name with prompt promptText default location POSIX file initialPath default name defaultName
end if
return POSIX path of chosenItem
end run"#
        }
        PathDialogMode::Folder => {
            r#"on run argv
set promptText to item 1 of argv
set initialPath to item 2 of argv
if initialPath is "" then
    set chosenItem to choose folder with prompt promptText
else
    set chosenItem to choose folder with prompt promptText default location POSIX file initialPath
end if
return POSIX path of chosenItem
end run"#
        }
    };
    let mut command = Command::new("/usr/bin/osascript");
    command
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(title)
        .arg(initial_directory);
    if mode == PathDialogMode::SaveFile {
        command.arg(default_name);
    }
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| clean_output(&output.stdout))
        .flatten()
}

pub(crate) fn choose_path(
    mode: PathDialogMode,
    title: &str,
    initial_directory: &str,
    default_name: &str,
    filters: &[PathDialogFilter],
) -> Option<String> {
    if host_dialogs_suppressed() {
        return None;
    }
    choose_path_platform(mode, title, initial_directory, default_name, filters).map(|path| {
        let path = PathBuf::from(path);
        path.to_string_lossy().into_owned()
    })
}

fn show_text_platform(title: &str, text: &str) -> bool {
    let script = r#"on run argv
set dialogTitle to item 1 of argv
set dialogText to item 2 of argv
display dialog dialogText with title dialogTitle buttons {"Cancel", "OK"} default button "OK" cancel button "Cancel"
return "OK"
end run"#;
    Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(title)
        .arg(text.chars().take(8_000).collect::<String>())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub(crate) fn show_text(title: &str, text: &str) -> bool {
    if host_dialogs_suppressed() {
        return false;
    }
    show_text_platform(title, text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MessageDialogKind {
    Information,
    YesNo,
    OkCancel,
    RetryCancel,
}

fn show_message_platform(
    kind: MessageDialogKind,
    title: &str,
    text: &str,
    default_first: bool,
) -> Option<bool> {
    let (first, second) = match kind {
        MessageDialogKind::Information => ("OK", ""),
        MessageDialogKind::YesNo => ("Yes", "No"),
        MessageDialogKind::OkCancel => ("OK", "Cancel"),
        MessageDialogKind::RetryCancel => ("Retry", "Quit"),
    };
    let default = if default_first || second.is_empty() { first } else { second };
    let buttons = if second.is_empty() {
        format!(r#"buttons {{"{first}"}} default button "{first}""#)
    } else {
        format!(
            r#"buttons {{"{second}", "{first}"}} default button "{default}" cancel button "{second}""#
        )
    };
    let activate = "tell application \"System Events\" to activate\n";
    let script = format!(
        "on run argv\nset dialogTitle to item 1 of argv\nset dialogText to item 2 of argv\n{activate}display dialog dialogText with title dialogTitle {buttons}\nreturn \"1\"\nend run"
    );
    let status = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(title)
        .arg(text.chars().take(8_000).collect::<String>())
        .status()
        .ok()?;
    Some(status.success())
}

/// MessageBoxA as used by sub_46BC80. `default_first` keeps the first
/// button (OK / Yes) as the default; otherwise MB_DEFBUTTON2 makes the second
/// (Cancel / No) the default.
pub(crate) fn show_message(
    kind: MessageDialogKind,
    title: &str,
    text: &str,
    default_first: bool,
) -> Option<bool> {
    if host_dialogs_suppressed() {
        return None;
    }
    show_message_platform(kind, title, text, default_first)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextInputConstraint {
    Any,
    SignedDecimal,
    Alphanumeric,
}

fn truncate_shift_jis(text: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let mut output = String::new();
    for ch in text.chars() {
        let mut candidate = output.clone();
        candidate.push(ch);
        if encoding_rs::SHIFT_JIS.encode(&candidate).0.len() > max_bytes {
            break;
        }
        output.push(ch);
    }
    output
}

pub(crate) fn constrain_text(text: &str, max_bytes: usize, constraint: TextInputConstraint) -> String {
    let filtered = match constraint {
        TextInputConstraint::Any => text.to_string(),
        TextInputConstraint::SignedDecimal => {
            let mut output = String::new();
            for (index, ch) in text.chars().enumerate() {
                if ch.is_ascii_digit() || (index == 0 && ch == '-') {
                    output.push(ch);
                }
            }
            output
        }
        TextInputConstraint::Alphanumeric => text
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .collect(),
    };
    truncate_shift_jis(&filtered, max_bytes)
}

fn prompt_text_platform(title: &str, prompt: &str, initial: &str) -> Option<String> {
    let script = r#"on run argv
set dialogTitle to item 1 of argv
set promptText to item 2 of argv
set initialText to item 3 of argv
set answer to display dialog promptText with title dialogTitle default answer initialText buttons {"Cancel", "OK"} default button "OK" cancel button "Cancel"
return text returned of answer
end run"#;
    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(title)
        .arg(prompt)
        .arg(initial)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| clean_output_preserve_empty(&output.stdout))
        .flatten()
}

fn clean_output_preserve_empty(bytes: &[u8]) -> Option<String> {
    Some(
        String::from_utf8_lossy(bytes)
            .trim_end_matches(['\r', '\n'])
            .to_string(),
    )
}

pub(crate) fn prompt_text(
    title: &str,
    prompt: &str,
    initial: &str,
    max_bytes: usize,
    constraint: TextInputConstraint,
) -> Option<String> {
    if host_dialogs_suppressed() {
        return None;
    }
    let value = prompt_text_platform(title, prompt, initial)?;
    Some(constrain_text(&value, max_bytes, constraint))
}

pub(crate) fn prompt_two_fields(
    title: &str,
    first_label: &str,
    first_initial: &str,
    first_max_bytes: usize,
    first_constraint: TextInputConstraint,
    second_label: &str,
    second_initial: &str,
    second_max_bytes: usize,
    second_constraint: TextInputConstraint,
) -> Option<[String; 2]> {
    let first = prompt_text(
        title,
        first_label,
        first_initial,
        first_max_bytes,
        first_constraint,
    )?;
    let second = prompt_text(
        title,
        second_label,
        second_initial,
        second_max_bytes,
        second_constraint,
    )?;
    Some([first, second])
}

pub(crate) fn prompt_segmented(
    title: &str,
    prompt: &str,
    segment_count: usize,
    max_bytes_per_segment: usize,
    constraint: TextInputConstraint,
) -> Option<String> {
    let mut segments = Vec::with_capacity(segment_count);
    for index in 0..segment_count {
        let label = if prompt.is_empty() {
            format!("Part {}", index + 1)
        } else {
            format!("{prompt} ({}/{segment_count})", index + 1)
        };
        segments.push(prompt_text(
            title,
            &label,
            "",
            max_bytes_per_segment,
            constraint,
        )?);
    }
    Some(segments.join("-"))
}

fn choose_item_platform(title: &str, prompt: &str, options: &[String]) -> Option<String> {
    if options.is_empty() {
        return Some(String::new());
    }
    let script = r#"on run argv
set dialogTitle to item 1 of argv
set promptText to item 2 of argv
set itemList to items 3 thru -1 of argv
set answer to choose from list itemList with title dialogTitle with prompt promptText OK button name "OK" cancel button name "Cancel"
if answer is false then error number -128
return item 1 of answer
end run"#;
    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(title)
        .arg(prompt)
        .args(options)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| clean_output(&output.stdout))
        .flatten()
}

pub(crate) fn choose_item(title: &str, prompt: &str, options: &[String]) -> Option<String> {
    if host_dialogs_suppressed() {
        return None;
    }
    choose_item_platform(title, prompt, options)
}

pub(crate) fn prompt_date_fields(
    title: &str,
    initial_fields: [String; 4],
    month_index: i32,
    day_index: i32,
) -> Option<([String; 4], i32, i32)> {
    let labels = ["Field 1", "Field 2", "Field 3", "Field 4"];
    let mut fields = initial_fields;
    for index in 0..4 {
        fields[index] = prompt_text(
            title,
            labels[index],
            &fields[index],
            10,
            TextInputConstraint::Any,
        )?;
    }
    let month = prompt_text(
        title,
        "Month (1-12)",
        &(month_index.clamp(0, 11) + 1).to_string(),
        2,
        TextInputConstraint::SignedDecimal,
    )?
    .parse::<i32>()
    .unwrap_or(1)
    .clamp(1, 12)
        - 1;
    let days = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let max_day = days[month as usize];
    let day = prompt_text(
        title,
        "Day",
        &(day_index.clamp(0, max_day - 1) + 1).to_string(),
        2,
        TextInputConstraint::SignedDecimal,
    )?
    .parse::<i32>()
    .unwrap_or(1)
    .clamp(1, max_day)
        - 1;
    Some((fields, month, day))
}

fn set_wallpaper_platform(path: &str, _style: i32, _tile: i32) -> bool {
    let script = r#"on run argv
set imagePath to item 1 of argv
tell application "System Events"
repeat with oneDesktop in desktops
set picture of oneDesktop to POSIX file imagePath
end repeat
end tell
end run"#;
    Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(path)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub(crate) fn set_wallpaper(path: &str, style: i32, tile: i32) -> bool {
    if super::file_policy::restricted() || host_dialogs_suppressed() {
        return false;
    }
    set_wallpaper_platform(path, style, tile)
}
