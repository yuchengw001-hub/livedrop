#![cfg(windows)]
use livedrop_windows::{
    engine::Desktop,
    native::{wide, WinDesktop},
};
use std::{process::Command, ptr, sync::atomic::Ordering::*};
use windows_sys::Win32::{System::StationsAndDesktops::*, UI::WindowsAndMessaging::*};
#[test]
#[ignore = "Uses an isolated noninteractive window station clipboard; explicitly run outside sandbox"]
fn isolated_native_clipboard_roundtrip() {
    if std::env::var_os("LIVEDROP_ISOLATED_CLIPBOARD").is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "isolated_native_clipboard_roundtrip",
                "--nocapture",
            ])
            .env("LIVEDROP_ISOLATED_CLIPBOARD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    // Private station owns a separate clipboard; never open WinSta0 or switch the visible desktop.
    unsafe {
        let station = CreateWindowStationW(
            wide(&format!("LiveDropClipboardTest{}", std::process::id())).as_ptr(),
            0,
            0x037f,
            ptr::null(),
        );
        assert!(
            !station.is_null(),
            "private test window station: {}",
            std::io::Error::last_os_error()
        );
        assert_ne!(SetProcessWindowStation(station), 0);
        let desktop = CreateDesktopW(
            wide("Default").as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
            ptr::null(),
        );
        assert!(!desktop.is_null());
        assert_ne!(SetThreadDesktop(desktop), 0);
        let window = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("LiveDrop isolated clipboard owner").as_ptr(),
            0,
            0,
            0,
            100,
            100,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
        );
        assert!(!window.is_null());
        let native = WinDesktop::default();
        native.window.store(window as isize, SeqCst);
        for text in ["中文 UTF-16 → UTF-8 🔐\nLiveDrop", "", "repeated"] {
            let before = native.clipboard_sequence();
            native.clipboard_set(text).unwrap();
            assert!(native.clipboard_sequence() != before);
            assert_eq!(native.clipboard_get().unwrap().as_deref(), Some(text));
        }
        assert!(native.clipboard_set("bad\0text").is_err());
        assert!(native.clipboard_set(&"x".repeat(65537)).is_err());
        DestroyWindow(window);
        // OS closes station/desktop handles when this short-lived child exits.
    }
    println!("PASS native Windows clipboard: isolated Unicode/emoji/empty text roundtrip; user clipboard untouched");
}
