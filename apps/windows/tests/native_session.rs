#![cfg(windows)]
use base64::{engine::general_purpose::STANDARD, Engine as _};
use livedrop_windows::{
    engine::{Command, Desktop, Engine, Hook, Settings},
    link::{Identity, Peer},
    native::WinDesktop,
    protocol::{Input, LOCAL, SENDING},
};
use std::{
    net::TcpListener,
    sync::{atomic::Ordering::*, Arc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F24};
fn wait(label: &str, mut condition: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(Instant::now() < end, "{label}");
        thread::sleep(Duration::from_millis(2));
    }
}
fn port() -> std::net::SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}
struct Restore(Arc<WinDesktop>, (i32, i32));
// The sender represents another physical computer. Its anchor must not move
// the receiver's real Windows cursor while we verify injected coordinates.
struct SenderDesktop;
impl Desktop for SenderDesktop {
    fn screen(&self) -> livedrop_windows::protocol::Screen {
        desktop_screen()
    }
    fn cursor(&self) -> (i32, i32) {
        (300, 200)
    }
    fn warp(&self, _: i32, _: i32) -> livedrop_windows::Result<()> {
        Ok(())
    }
    fn inject(&self, _: &Input) -> livedrop_windows::Result<()> {
        panic!("sender must not receive input")
    }
    fn release_all(&self) {}
    fn clipboard_sequence(&self) -> u64 {
        0
    }
    fn clipboard_get(&self) -> livedrop_windows::Result<Option<String>> {
        Ok(None)
    }
    fn clipboard_set(&self, _: &str) -> livedrop_windows::Result<()> {
        Ok(())
    }
}
impl Drop for Restore {
    fn drop(&mut self) {
        self.0.release_all();
        let _ = self.0.warp(self.1 .0, self.1 .1);
    }
}
#[test]
#[ignore = "Injects F24 through the actual authenticated Windows session; run explicitly on normal desktop"]
fn actual_tls_session_injects_f24_and_releases_after_disconnect() {
    // Match the desktop application's coordinate space on scaled displays.
    livedrop_windows::native::dpi();
    assert!(
        unsafe { GetAsyncKeyState(VK_F24 as i32) } >= 0,
        "F24 already held"
    );
    let ad = Arc::new(SenderDesktop);
    let bd = Arc::new(WinDesktop::default());
    assert!(
        bd.can_switch(),
        "release physical keys and buttons before the native input test"
    );
    let _restore = Restore(bd.clone(), bd.cursor());
    let ia = Identity::generate().unwrap();
    let ib = Identity::generate().unwrap();
    let sa = Settings {
        name: "native-A".into(),
        listen: port(),
        allow_input: true,
        clipboard: 0,
        ..Settings::default()
    };
    let mut sb = Settings {
        name: "native-B".into(),
        listen: port(),
        allow_input: true,
        clipboard: 0,
        ..Settings::default()
    };
    while sb.listen == sa.listen {
        sb.listen = port();
    }
    let pa = Peer {
        name: sa.name.clone(),
        address: sa.listen,
        cert: STANDARD.encode(&ia.cert),
    };
    let pb = Peer {
        name: sb.name.clone(),
        address: sb.listen,
        cert: STANDARD.encode(&ib.cert),
    };
    let a = Engine::start(ia, sa, Some(pb), ad);
    let b = Engine::start(ib, sb, Some(pa), bd);
    wait("listeners ready", || {
        a.shared.view.lock().unwrap().status.starts_with("等待")
            && b.shared.view.lock().unwrap().status.starts_with("等待")
    });
    a.commands.send(Command::Connect).unwrap();
    wait("TLS connected", || {
        a.shared.connected.load(SeqCst) && b.shared.connected.load(SeqCst)
    });
    a.hooks
        .send(Hook::Begin {
            right: true,
            fraction: 32768,
        })
        .unwrap();
    wait("control grant", || a.shared.mode.load(SeqCst) == SENDING);
    let screen = desktop_screen();
    a.hooks
        .send(Hook::Event(Input::Move { x: 300, y: 200 }))
        .unwrap();
    wait("native cursor position", || {
        let p = actual_cursor();
        (p.0 - screen.x - 300).abs() <= 2 && (p.1 - screen.y - 200).abs() <= 2
    });
    a.hooks
        .send(Hook::Event(Input::Key {
            vk: VK_F24,
            scan: 0,
            extended: false,
            down: true,
        }))
        .unwrap();
    wait(
        "native F24 down",
        || unsafe { GetAsyncKeyState(VK_F24 as i32) } < 0,
    );
    a.commands.send(Command::Disconnect).unwrap();
    wait("native key released after EOF",||unsafe{GetAsyncKeyState(VK_F24 as i32)}>=0&&b.shared.mode.load(SeqCst)==LOCAL&&!b.shared.connected.load(SeqCst));
    println!("PASS actual Windows adapter: authenticated session -> native F24 down -> TCP EOF -> native F24 up");
}
fn desktop_screen() -> livedrop_windows::protocol::Screen {
    livedrop_windows::native::screen()
}
fn actual_cursor() -> (i32, i32) {
    WinDesktop::default().cursor()
}
