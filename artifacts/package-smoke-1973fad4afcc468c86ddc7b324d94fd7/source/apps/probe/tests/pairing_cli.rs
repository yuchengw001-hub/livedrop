//! Exercises the actual two-process CLI, including explicit consent on both ends.
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

struct Process {
    child: Child,
    lines: Receiver<String>,
}
impl Process {
    fn start(mode: &str, addr: &str, own: &Path, peer: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_livedrop-probe"))
            .args([mode, addr])
            .arg(own)
            .arg(peer)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if sender.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }
    fn until(&self, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("CLI output timeout/early exit");
            if line.contains(expected) {
                return;
            }
        }
    }
    fn confirm(&mut self, peer: &Path, wrong: bool) {
        let fp = livedrop_transport::fingerprint(&std::fs::read(peer).unwrap());
        writeln!(
            self.child.stdin.as_mut().unwrap(),
            "\nCONFIRM {}",
            if wrong { "wrong" } else { &fp }
        )
        .unwrap();
    }
    fn finished(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.success();
            }
            assert!(Instant::now() < deadline, "CLI did not exit in time");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "livedrop-probe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn both_processes_must_confirm_peer_fingerprints() {
    let dir = Directory::new();
    let server_cert = dir.0.join("server.der");
    let client_cert = dir.0.join("client.der");
    // Port 0 is a deliberately loopback-only ephemeral server address in this test.
    // Reserve then release a port; a competing binder causes explicit test failure.
    let reserve = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = reserve.local_addr().unwrap().to_string();
    drop(reserve);
    let mut server = Process::start("tls-listen", &addr, &server_cert, &client_cert);
    server.until("Own public certificate saved");
    let mut client = Process::start("tls-connect", &addr, &client_cert, &server_cert);
    client.until("Own public certificate saved");
    server.confirm(&client_cert, false);
    server.until("Listening for one authenticated");
    client.confirm(&server_cert, false);
    assert!(client.finished());
    assert!(server.finished());
}

#[test]
fn wrong_fingerprint_exits_before_listening() {
    let dir = Directory::new();
    let own = dir.0.join("own.der");
    let peer = dir.0.join("peer.der");
    let identity = livedrop_transport::Identity::ephemeral().unwrap();
    std::fs::write(&peer, identity.public_certificate()).unwrap();
    let mut process = Process::start("tls-listen", "127.0.0.1:0", &own, &peer);
    process.until("Own public certificate saved");
    process.confirm(&peer, true);
    assert!(!process.finished());
    assert!(!process
        .lines
        .try_iter()
        .any(|line| line.contains("Listening for one authenticated")));
}

#[test]
fn self_pairing_and_malformed_public_files_fail_before_confirmation() {
    let dir = Directory::new();
    for (index, bytes) in [
        None,
        Some(vec![]),
        Some(vec![0; 128]),
        Some(vec![0; 16_385]),
    ]
    .into_iter()
    .enumerate()
    {
        let own = dir.0.join(format!("own-{index}.der"));
        let peer = dir.0.join(format!("peer-{index}.der"));
        if let Some(ref bytes) = bytes {
            std::fs::write(&peer, bytes).unwrap();
        }
        let path = if bytes.is_some() { &peer } else { &own };
        let mut process = Process::start("tls-listen", "127.0.0.1:0", &own, path);
        process.until("Own public certificate saved");
        writeln!(process.child.stdin.as_mut().unwrap()).unwrap();
        assert!(!process.finished());
        assert!(!process
            .lines
            .try_iter()
            .any(|line| line.contains("Peer SHA-256:") || line.contains("Listening for")));
    }
}

#[test]
fn public_certificate_output_never_overwrites_existing_file() {
    let dir = Directory::new();
    let own = dir.0.join("existing.der");
    std::fs::write(&own, b"keep-existing-public-file").unwrap();
    let mut process = Process::start("tls-listen", "127.0.0.1:0", &own, &own);
    assert!(!process.finished());
    assert_eq!(std::fs::read(&own).unwrap(), b"keep-existing-public-file");
}
