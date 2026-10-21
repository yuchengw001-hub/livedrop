#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("tls-self-test") if args.len() == 1 => livedrop_transport::self_test()?,
        Some("tls-listen" | "tls-connect") if args.len() == 4 => {
            livedrop_transport::interactive_probe(&args[0], &args[1], &args[2], &args[3])?;
        }
        Some("inspect" | "capture" | "inject-test" | "keyboard-test" | "safety-test" | "request-permissions") if args.len() == 1 => {
            #[cfg(windows)] windows::run(&args[0])?;
            #[cfg(target_os = "macos")] macos::run(&args[0])?;
            #[cfg(not(any(windows, target_os = "macos")))] return Err("unsupported native platform".into());
        }
        _ => return Err("Usage: livedrop-probe inspect|capture|inject-test|keyboard-test|safety-test|request-permissions|tls-self-test\n       livedrop-probe tls-listen|tls-connect IP:PORT own-public.der peer-public.der".into()),
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("Probe failed: {e}");
        std::process::exit(1);
    }
}
