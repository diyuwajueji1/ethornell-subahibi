use std::cell::RefCell;
use std::path::Path;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, sel};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::NSObject;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication,
    NSBackingStoreType, NSEventModifierFlags, NSMenuItem, NSPanel, NSTextField,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSURL};
use super::mac_storage::Storage;

#[derive(Default)]
pub(super) struct State {
    storage: RefCell<Option<Storage>>,
    inspector: RefCell<Option<(Retained<NSPanel>, Retained<NSTextField>)>>,
}

define_class!(
    // SAFETY: `NSObject` is the standard root class; `MacTools` is pinned to the
    // main thread via `MainThreadOnly` and implements no custom dealloc/copy hooks.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    pub(super) struct MacTools;

    impl MacTools {
        // SAFETY: Selector matches `NSMenuItem` target/action signature `(id) -> void`.
        #[unsafe(method(ethornellSettings:))]
        fn menu_settings(&self, _: &NSObject) {
            self.settings();
        }

        // SAFETY: Selector matches `NSMenuItem` target/action signature `(id) -> void`.
        #[unsafe(method(ethornellChangeGameFolder:))]
        fn menu_change_game_folder(&self, _: &NSObject) {
            self.change_game_folder();
        }

        // SAFETY: Selector matches `NSMenuItem` target/action signature `(id) -> void`.
        #[unsafe(method(ethornellInspector:))]
        fn menu_inspector(&self, _: &NSObject) {
            self.toggle_inspector();
        }
    }
);

impl MacTools {
    pub(super) fn install(storage: Option<Storage>) -> Option<Retained<Self>> {
        let mtm = MainThreadMarker::new()?;
        autoreleasepool(|_| {
            let allocated = mtm.alloc::<Self>().set_ivars(State {
                storage: RefCell::new(storage),
                ..State::default()
            });
            // SAFETY: `allocated` has initialized ivars and invokes `-[NSObject init]`.
            let this: Retained<Self> = unsafe { objc2::msg_send![super(allocated), init] };
            let app = NSApplication::sharedApplication(mtm);
            if let Some(menu) = app
                .mainMenu()
                .and_then(|menu| menu.itemAtIndex(0))
                .and_then(|item| item.submenu())
            {
                for (title, key, action, modifiers) in [
                    (
                        "Save Location…",
                        ",",
                        sel!(ethornellSettings:),
                        NSEventModifierFlags::Command,
                    ),
                    (
                        "Change Game Folder…",
                        "",
                        sel!(ethornellChangeGameFolder:),
                        NSEventModifierFlags::empty(),
                    ),
                    (
                        "Inspector",
                        "i",
                        sel!(ethornellInspector:),
                        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
                    ),
                ] {
                    // SAFETY: `action` matches a registered selector on `MacTools` (`(id) -> void`),
                    // and `this` is retained by `WindowApp` for the entire lifetime of the app menu.
                    let item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            mtm.alloc(),
                            &NSString::from_str(title),
                            Some(action),
                            &NSString::from_str(key),
                        )
                    };
                    // SAFETY: `this` implements `action` and outlives menu dispatch.
                    unsafe {
                        item.setTarget(Some(&this));
                    }
                    item.setKeyEquivalentModifierMask(modifiers);
                    menu.insertItem_atIndex(&item, 1);
                }
            }
            Some(this)
        })
    }

    pub(super) fn settings(&self) {
        let storage = self.ivars().storage.borrow();
        let Some(storage) = storage.as_ref() else { return };
        let mtm = self.mtm();
        autoreleasepool(|_| {
            let alert = NSAlert::new(mtm);
            // Report this session's root even if config.toml changed after launch.
            let isolated = super::file_policy::restricted();
            let path = if isolated { &storage.user } else { &storage.source };
            alert.setMessageText(&NSString::from_str("Save Location"));
            alert.setInformativeText(&NSString::from_str(&format!(
                "{}\n{}\n\n{}",
                if isolated { "Isolated folder" } else { "Game folder" },
                path.display(),
                "To change this after restart, set portable under [storage] in the game’s config.toml. Use true for the game folder or false for isolated saves.",
            )));
            alert.addButtonWithTitle(&NSString::from_str("Open in Finder"));
            alert.addButtonWithTitle(&NSString::from_str("Done"));
            if alert.runModal() == NSAlertFirstButtonReturn {
                open_path(path);
            }
        });
    }

    fn change_game_folder(&self) {
        let Some(chosen) = super::mac_bundle::choose_game_folder_native(
            "Select a new Subarashiki Hibi / Wonderful Everyday game folder",
        ) else {
            return;
        };
        let _ = super::mac_bundle::save_game_bookmark(&chosen);
        let mtm = self.mtm();
        autoreleasepool(|_| {
            let alert = NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str("Game Folder Updated"));
            if let Some(bundle) = super::mac_bundle::current_app_bundle_path() {
                alert.setInformativeText(&NSString::from_str(&format!(
                    "Default game folder is now:\n{}\n\nRestart to load the new folder?",
                    chosen.display()
                )));
                alert.addButtonWithTitle(&NSString::from_str("Restart Now"));
                alert.addButtonWithTitle(&NSString::from_str("Later"));
                if alert.runModal() == NSAlertFirstButtonReturn {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg("-n")
                        .arg(&bundle)
                        .spawn();
                    NSApplication::sharedApplication(mtm).terminate(None);
                }
            } else {
                alert.setInformativeText(&NSString::from_str(&format!(
                    "Default game folder is now:\n{}\n\nRelaunch the app to load the new folder.",
                    chosen.display()
                )));
                alert.addButtonWithTitle(&NSString::from_str("OK"));
                let _ = alert.runModal();
            }
        });
    }

    fn toggle_inspector(&self) {
        let mtm = self.mtm();
        autoreleasepool(|_| {
            let mut panel = self.ivars().inspector.borrow_mut();
            if let Some((window, _)) = panel.as_ref() {
                if window.isVisible() {
                    window.orderOut(None);
                } else {
                    window.orderFront(None);
                }
                return;
            }
            let bounds = NSRect::new(NSPoint::new(0., 0.), NSSize::new(560., 192.));
            let window = NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                bounds,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: Keeping `releasedWhenClosed = false` prevents AppKit from
            // over-releasing the `Retained<NSPanel>` when the user clicks close.
            unsafe {
                window.setReleasedWhenClosed(false);
            }
            window.setFloatingPanel(true);
            window.setTitle(&NSString::from_str("Ethornell Inspector"));
            let label = NSTextField::labelWithString(
                &NSString::from_str("Waiting for a runtime update…"),
                mtm,
            );
            label.setMaximumNumberOfLines(0);
            label.setFrame(NSRect::new(NSPoint::new(16., 12.), NSSize::new(528., 168.)));
            if let Some(content) = window.contentView() {
                content.addSubview(&label);
            }
            window.center();
            window.orderFront(None);
            *panel = Some((window, label));
        });
    }

    pub(super) fn update(&self, text: impl FnOnce() -> String) {
        autoreleasepool(|_| {
            if let Some((window, label)) = self.ivars().inspector.borrow().as_ref()
                && window.isVisible()
            {
                label.setStringValue(&NSString::from_str(&text()));
            }
        });
    }

    pub(super) fn physical_footprint_mib() -> Option<u64> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::uninit();
        // SAFETY: `RUSAGE_INFO_V0` writes an initialized `libc::rusage_info_v0`
        // into `usage` when `proc_pid_rusage` returns `0`.
        let result = unsafe {
            libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V0, usage.as_mut_ptr().cast())
        };
        // SAFETY: `result == 0` guarantees the kernel initialized `usage`.
        (result == 0).then(|| unsafe { usage.assume_init() }.ri_phys_footprint / (1024 * 1024))
    }

    pub(super) fn visible(&self) -> bool {
        self.ivars()
            .inspector
            .borrow()
            .as_ref()
            .is_some_and(|(window, _)| window.isVisible())
    }
}

fn open_path(path: &Path) {
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        NSWorkspace::sharedWorkspace().openURL(&url);
    });
}
