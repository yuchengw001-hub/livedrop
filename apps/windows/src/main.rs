#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
fn main() {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let directory = args
            .windows(2)
            .find(|v| v[0] == "--profile")
            .map(|v| std::path::PathBuf::from(&v[1]))
            .unwrap_or_else(livedrop_windows::storage::default_directory);
        let result = (|| -> livedrop_windows::Result<()> {
            if let Some(path) = args.windows(2).find(|v| v[0] == "--drag-trace") {
                livedrop_windows::diagnostics::start_trace(std::path::Path::new(&path[1]))?;
            }
            livedrop_windows::gui::run(
                directory,
                args.iter().any(|v| v == "--smoke"),
                args.windows(2)
                    .find(|v| v[0] == "--snapshot")
                    .map(|v| std::path::PathBuf::from(&v[1])),
            )
        })();
        if let Err(error) = result {
            if args.iter().any(|v| v == "--smoke") {
                eprintln!("LiveDrop smoke failed: {error}");
                std::process::exit(1);
            }
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                    std::ptr::null_mut(),
                    livedrop_windows::native::wide(&format!("LiveDrop 无法启动：{error}")).as_ptr(),
                    livedrop_windows::native::wide("LiveDrop").as_ptr(),
                    windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
                );
            }
            std::process::exit(1);
        }
    }
    #[cfg(not(windows))]
    eprintln!("This LiveDrop client currently supports Windows only; macOS adapter is planned.");
}
