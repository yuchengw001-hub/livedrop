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
        let root = std::env::temp_dir().join(format!("ld-file-clipboard-{}", std::process::id()));
        std::fs::create_dir_all(root.join("中文目录/空目录")).unwrap();
        std::fs::write(root.join("中文目录/file.txt"), b"copy only").unwrap();
        let paths = vec![root.join("中文目录"), root.join("中文目录/file.txt")];
        native.clipboard_files_set(&paths).unwrap();
        assert_eq!(native.clipboard_files_get().unwrap().unwrap(), paths);
        assert!(native.clipboard_get().unwrap().is_none());
        {
            use windows::Win32::System::{Com::*, Ole::*};
            OleInitialize(None).unwrap();
            let data = OleGetClipboard().unwrap();
            let mut medium = data
                .GetData(&FORMATETC {
                    cfFormat: 15,
                    ptd: ptr::null_mut(),
                    dwAspect: DVASPECT_CONTENT.0,
                    lindex: -1,
                    tymed: TYMED_HGLOBAL.0 as u32,
                })
                .unwrap();
            assert_eq!(medium.tymed, TYMED_HGLOBAL.0 as u32);
            assert_eq!(
                windows_sys::Win32::UI::Shell::DragQueryFileW(
                    medium.u.hGlobal.0,
                    u32::MAX,
                    ptr::null_mut(),
                    0
                ),
                2
            );
            ReleaseStgMedium(&mut medium);
            drop(data);
            OleUninitialize();
        }
        // Emulate Explorer's cut marker on the isolated clipboard. It must be
        // rejected rather than moved/deleted or mislabelled as a completed copy.
        use windows_sys::Win32::System::{DataExchange::*, Memory::*};
        assert_ne!(OpenClipboard(window), 0);
        let format = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
        let h = GetClipboardData(format);
        let p = GlobalLock(h) as *mut u32;
        assert!(!p.is_null());
        std::ptr::write_unaligned(p, 2);
        GlobalUnlock(h);
        CloseClipboard();
        assert!(native.clipboard_files_get().is_err());
        native.clipboard_files_set(&paths).unwrap();
        assert_eq!(native.clipboard_files_get().unwrap().unwrap(), paths);
        assert!(native.clipboard_files_set(&[]).is_err());
        assert!(native
            .clipboard_files_set(&["relative.txt".into()])
            .is_err());
        native.clipboard_set("replacement").unwrap();
        assert!(native.clipboard_files_get().unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
        DestroyWindow(window);
        // OS closes station/desktop handles when this short-lived child exits.
    }
    println!("PASS native Windows clipboard: isolated Unicode/emoji/empty text roundtrip; user clipboard untouched");
}
