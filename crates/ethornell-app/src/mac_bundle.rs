//! Standalone macOS `.app` game-folder resolution:
//! - Captures folders dropped onto the `.app` or Dock icon via `kAEOpenDocuments`.
//! - Persists the chosen game directory in `NSUserDefaults` using a
//!   Security-Scoped Bookmark (gracefully falling back to a standard persistent
//!   bookmark when running unsigned / non-sandboxed).
//! - Presents a native `NSOpenPanel` on first launch (or when Option is held on
//!   launch, or from the `Change Game Folder…` menu item).

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy, NSEvent,
    NSEventMask, NSEventModifierFlags, NSOpenPanel,
};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSBundle, NSDate, NSDefaultRunLoopMode, NSString,
    NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions, NSUserDefaults,
};

const BOOKMARK_DEFAULTS_KEY: &str = "EthornellGameDirectoryBookmark";
const NS_MODAL_RESPONSE_OK: isize = 1;
// FourCC constants from Carbon/AEDataModel.h:
const K_CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
const K_AE_OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const KEY_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_FILE_URL: u32 = u32::from_be_bytes(*b"furl");

/// RAII handle keeping a macOS security-scoped game folder accessible until
/// engine shutdown.
pub(crate) struct GameFolderAccess {
    path: PathBuf,
    scoped_url: Option<Retained<NSURL>>,
}

impl GameFolderAccess {
    pub(crate) fn plain(path: PathBuf) -> Self {
        Self {
            path,
            scoped_url: None,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for GameFolderAccess {
    fn drop(&mut self) {
        if let Some(url) = self.scoped_url.take() {
            autoreleasepool(|_| {
                // SAFETY: `scoped_url` is only set when `startAccessingSecurityScopedResource`
                // returned `true` for this exact `NSURL`.
                unsafe {
                    url.stopAccessingSecurityScopedResource();
                }
            });
        }
    }
}

#[derive(Default)]
struct OpenDocState {
    dropped_folder: RefCell<Option<PathBuf>>,
}

define_class!(
    // SAFETY: `NSObject` is the standard root class; `OpenDocReceiver` is
    // registered and unregistered on the main thread inside
    // `capture_launched_open_folder` before `winit` takes over `NSApplication`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OpenDocState]
    struct OpenDocReceiver;

    impl OpenDocReceiver {
        // SAFETY: Selector matches `NSAppleEventManager` event handler signature
        // `(NSAppleEventDescriptor*, NSAppleEventDescriptor*) -> void`.
        #[unsafe(method(handleOpenDocuments:withReplyEvent:))]
        fn handle_open_documents(
            &self,
            event: &NSAppleEventDescriptor,
            _reply: &NSAppleEventDescriptor,
        ) {
            if let Some(folder) = extract_folder_from_open_event(event) {
                *self.ivars().dropped_folder.borrow_mut() = Some(folder);
            }
        }
    }
);

fn extract_folder_from_open_event(event: &NSAppleEventDescriptor) -> Option<PathBuf> {
    // SAFETY: `paramDescriptorForKeyword:` takes an `AEKeyword` (`u32`) and
    // returns an optional `NSAppleEventDescriptor*`.
    let direct: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { objc2::msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT] };
    let direct = direct?;
    let count = direct.numberOfItems();
    if count > 0 {
        for index in 1..=count {
            if let Some(item) = direct.descriptorAtIndex(index)
                && let Some(path) = descriptor_to_directory(&item)
            {
                return Some(path);
            }
        }
        return None;
    }
    descriptor_to_directory(&direct)
}

fn descriptor_to_directory(desc: &NSAppleEventDescriptor) -> Option<PathBuf> {
    let url = desc.fileURLValue().or_else(|| {
        // SAFETY: `coerceToDescriptorType:` takes a `DescType` (`u32`) and
        // returns an optional coerced `NSAppleEventDescriptor*`.
        let coerced: Option<Retained<NSAppleEventDescriptor>> =
            unsafe { objc2::msg_send![desc, coerceToDescriptorType: TYPE_FILE_URL] };
        coerced?.fileURLValue()
    })?;
    let path = PathBuf::from(url.path()?.to_string());
    if path.is_dir() {
        Some(path)
    } else {
        path.parent().filter(|p| p.is_dir()).map(Path::to_path_buf)
    }
}

/// Returns the `.app` bundle directory if the current process is executing from
/// inside a macOS application bundle.
pub(crate) fn current_app_bundle_path() -> Option<PathBuf> {
    autoreleasepool(|_| {
        let path = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
        let is_app = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
        is_app.then_some(path)
    })
}

/// Quick top-level sanity check that a directory looks like a BGI/Ethornell
/// game folder (contains at least one `.arc` archive or `BGI.exe`).
pub(crate) fn has_game_archives(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if lower.ends_with(".arc") || lower == "bgi.exe" {
            return true;
        }
    }
    false
}

/// Persist `path` as the default game directory bookmark for this `.app` bundle.
pub(crate) fn save_game_bookmark(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    autoreleasepool(|_| {
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath_isDirectory(&ns_path, true);
        // Prefer a Security-Scoped Bookmark when supported (sandboxed / signed
        // bundles); fall back to a standard persistent bookmark otherwise.
        let data = url
            .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::WithSecurityScope,
                None,
                None,
            )
            .or_else(|_| {
                url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                    NSURLBookmarkCreationOptions::empty(),
                    None,
                    None,
                )
            });
        let Ok(data) = data else {
            tracing::warn!(path = %path.display(), "failed to create macOS game folder bookmark");
            return false;
        };
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str(BOOKMARK_DEFAULTS_KEY);
        let obj: &AnyObject = &data;
        // SAFETY: `NSData` is a valid property-list object for `NSUserDefaults`.
        unsafe {
            defaults.setObject_forKey(Some(obj), &key);
        }
        true
    })
}

/// Resolve the previously saved bookmark from `NSUserDefaults`, starting
/// security-scoped access if granted by macOS.
pub(crate) fn resolve_saved_game_bookmark() -> Option<GameFolderAccess> {
    autoreleasepool(|_| {
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str(BOOKMARK_DEFAULTS_KEY);
        let data = defaults.dataForKey(&key)?;

        let mut is_stale = Bool::NO;
        // SAFETY: `&mut is_stale` is a valid non-null `Bool` out-pointer.
        let resolved = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                &data,
                NSURLBookmarkResolutionOptions::WithSecurityScope,
                None,
                &mut is_stale,
            )
        }
        .or_else(|_| {
            is_stale = Bool::NO;
            // SAFETY: `&mut is_stale` is a valid non-null `Bool` out-pointer.
            unsafe {
                NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                    &data,
                    NSURLBookmarkResolutionOptions::empty(),
                    None,
                    &mut is_stale,
                )
            }
        })
        .ok()?;

        let path = PathBuf::from(resolved.path()?.to_string());
        if !path.is_dir() {
            tracing::warn!(
                path = %path.display(),
                "saved game folder bookmark target no longer exists"
            );
            return None;
        }
        // SAFETY: `resolved` is a live `NSURL` returned by `URLByResolvingBookmarkData`.
        let accessed = unsafe { resolved.startAccessingSecurityScopedResource() };
        if is_stale.as_bool() {
            let _ = save_game_bookmark(&path);
        }
        Some(GameFolderAccess {
            path,
            scoped_url: accessed.then_some(resolved),
        })
    })
}

/// Pump initial AppleEvents briefly on cold `.app` launch so a folder dropped
/// onto the `.app` or Dock icon arrives before we fall back to the saved
/// bookmark or `NSOpenPanel`.
fn capture_launched_open_folder() -> Option<PathBuf> {
    if super::host_dialog::host_dialogs_suppressed() || current_app_bundle_path().is_none() {
        return None;
    }
    let mtm = MainThreadMarker::new()?;
    autoreleasepool(|_| {
        let app = NSApplication::sharedApplication(mtm);
        let allocated = mtm.alloc::<OpenDocReceiver>().set_ivars(OpenDocState::default());
        // SAFETY: `allocated` has initialized ivars and calls `-[NSObject init]`.
        let receiver: Retained<OpenDocReceiver> =
            unsafe { objc2::msg_send![super(allocated), init] };
        let manager = NSAppleEventManager::sharedAppleEventManager();
        // SAFETY: `receiver` implements `handleOpenDocuments:withReplyEvent:` and
        // is unregistered before returning from this function; `AEEventClass` and
        // `AEEventID` are `u32` FourCC codes.
        unsafe {
            let _: () = objc2::msg_send![
                &*manager,
                setEventHandler: &*receiver,
                andSelector: sel!(handleOpenDocuments:withReplyEvent:),
                forEventClass: K_CORE_EVENT_CLASS,
                andEventID: K_AE_OPEN_DOCUMENTS
            ];
        }

        // Pump briefly for a cold-launch `odoc` AppleEvent without delaying
        // normal double-click launches perceptibly.
        let deadline = NSDate::dateWithTimeIntervalSinceNow(0.06);
        for _ in 0..8 {
            if receiver.ivars().dropped_folder.borrow().is_some() {
                break;
            }
            // SAFETY: `NSDefaultRunLoopMode` is a valid AppKit/Foundation static mode string.
            let mode = unsafe { NSDefaultRunLoopMode };
            let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&deadline),
                mode,
                true,
            ) else {
                break;
            };
            app.sendEvent(&event);
        }

        // SAFETY: Unregisters the exact `(K_CORE_EVENT_CLASS, K_AE_OPEN_DOCUMENTS)`
        // handler registered above before `receiver` is dropped.
        unsafe {
            let _: () = objc2::msg_send![
                &*manager,
                removeEventHandlerForEventClass: K_CORE_EVENT_CLASS,
                andEventID: K_AE_OPEN_DOCUMENTS
            ];
        }
        let dropped = receiver.ivars().dropped_folder.borrow_mut().take();
        dropped
    })
}

/// Present macOS's native `NSOpenPanel` to pick a BGI game directory.
/// Validates that the picked folder contains `.arc` archives (or `BGI.exe`),
/// letting the user retry if they accidentally picked a parent folder.
pub(crate) fn choose_game_folder_native(prompt: &str) -> Option<PathBuf> {
    if super::host_dialog::host_dialogs_suppressed() {
        return None;
    }
    let mtm = MainThreadMarker::new()?;
    autoreleasepool(|_| {
        let app = NSApplication::sharedApplication(mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);

        loop {
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseDirectories(true);
            panel.setCanChooseFiles(false);
            panel.setAllowsMultipleSelection(false);
            panel.setMessage(Some(&NSString::from_str(prompt)));
            panel.setPrompt(Some(&NSString::from_str("Open Game")));

            if panel.runModal() != NS_MODAL_RESPONSE_OK {
                return None;
            }
            let Some(url) = panel.URL() else {
                return None;
            };
            let Some(ns_path) = url.path() else {
                return None;
            };
            let path = PathBuf::from(ns_path.to_string());
            if has_game_archives(&path) {
                return Some(path);
            }

            let alert = NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str("No Game Archives Found"));
            alert.setInformativeText(&NSString::from_str(&format!(
                "\"{}\" does not contain any BGI .arc files.\n\nPlease select the folder that directly contains data01*.arc and system.arc.",
                path.display()
            )));
            alert.addButtonWithTitle(&NSString::from_str("Choose Again"));
            alert.addButtonWithTitle(&NSString::from_str("Cancel"));
            if alert.runModal() != NSAlertFirstButtonReturn {
                return None;
            }
        }
    })
}

/// Resolve the game directory for a launch:
/// 1. Explicit CLI argument (never overwrites the `.app` bookmark).
/// 2. Holding Option (`⌥`) on `.app` launch forces `NSOpenPanel` to pick a new folder.
/// 3. Folder dropped onto the `.app` or Dock icon (saved as the new bookmark).
/// 4. Previously saved Security-Scoped Bookmark in `NSUserDefaults`.
/// 5. First-launch native `NSOpenPanel` (saved as bookmark on selection).
pub(crate) fn resolve_launch_game_folder(cli_game: Option<PathBuf>) -> Option<GameFolderAccess> {
    if let Some(path) = cli_game {
        return Some(GameFolderAccess::plain(path));
    }

    let in_app = current_app_bundle_path().is_some();
    let force_picker =
        in_app && NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Option);

    if !force_picker {
        if let Some(dropped) = capture_launched_open_folder() {
            if has_game_archives(&dropped) {
                let _ = save_game_bookmark(&dropped);
                return resolve_saved_game_bookmark().or_else(|| Some(GameFolderAccess::plain(dropped)));
            }
            tracing::warn!(
                path = %dropped.display(),
                "dropped folder does not contain BGI .arc files; falling back to picker"
            );
        }
        if in_app && let Some(saved) = resolve_saved_game_bookmark() {
            return Some(saved);
        }
    }

    let chosen = choose_game_folder_native(
        "Select your Subarashiki Hibi / Wonderful Everyday game folder (containing .arc files)",
    )?;
    if in_app {
        let _ = save_game_bookmark(&chosen);
        resolve_saved_game_bookmark().or_else(|| Some(GameFolderAccess::plain(chosen)))
    } else {
        Some(GameFolderAccess::plain(chosen))
    }
}

/// Bind a game directory explicitly as the `.app` default bookmark (`--bind-game`).
pub(crate) fn bind_default_game_folder(path: &Path) -> ethornell_core::Result<()> {
    if !path.is_dir() {
        return Err(ethornell_core::EthornellError::Other(format!(
            "game folder does not exist: {}",
            path.display()
        )));
    }
    if !has_game_archives(path) {
        return Err(ethornell_core::EthornellError::Other(format!(
            "no BGI .arc archives found in {}",
            path.display()
        )));
    }
    if !save_game_bookmark(path) {
        return Err(ethornell_core::EthornellError::Other(format!(
            "failed to persist macOS bookmark for {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_game_archives_detects_arc_and_bgi_exe() {
        let root = std::env::temp_dir().join(format!(
            "ethornell-mac-bundle-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert!(!has_game_archives(&root));

        std::fs::write(root.join("readme.txt"), b"hi").unwrap();
        assert!(!has_game_archives(&root));

        std::fs::write(root.join("data01000.arc"), b"PackFile").unwrap();
        assert!(has_game_archives(&root));

        let _ = std::fs::remove_dir_all(&root);
    }
}
