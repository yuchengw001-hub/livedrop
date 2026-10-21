//! Stage-0 transport probe. No input, clipboard, or file commands exist on this channel.
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_FRAME: usize = 1024;
const PING: &[u8] = b"LiveDrop/0 ping";
const PONG: &[u8] = b"LiveDrop/0 pong";

pub struct Identity {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}
impl Identity {
    pub fn public_certificate(&self) -> &[u8] {
        self.cert.as_ref()
    }
    pub fn ephemeral() -> Result<Self> {
        let key = rcgen::KeyPair::generate()?;
        let cert =
            rcgen::CertificateParams::new(vec!["livedrop.local".into()])?.self_signed(&key)?;
        Ok(Self {
            cert: cert.der().clone(),
            key: PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        })
    }
}
pub fn fingerprint(cert: &[u8]) -> String {
    format!("{:x}", Sha256::digest(cert))
}
fn roots(peer: &CertificateDer<'static>) -> Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    store.add(peer.clone())?;
    Ok(store)
}
fn client_config(own: &Identity, peer: &CertificateDer<'static>) -> Result<Arc<ClientConfig>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots(peer)?)
        .with_client_auth_cert(vec![own.cert.clone()], own.key.clone_key())?;
    config.alpn_protocols = vec![b"livedrop-probe/0".to_vec()];
    Ok(Arc::new(config))
}
fn server_config(own: &Identity, peer: &CertificateDer<'static>) -> Result<Arc<ServerConfig>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots(peer)?),
        provider.clone(),
    )
    .build()?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![own.cert.clone()], own.key.clone_key())?;
    config.alpn_protocols = vec![b"livedrop-probe/0".to_vec()];
    Ok(Arc::new(config))
}
// Nonblocking OS calls with one absolute deadline: neither a stalled read nor
// a slow-drip peer can extend the entire TLS exchange indefinitely. In particular,
// shutdown on a cloned Windows socket did not interrupt a pending blocking recv.
struct DeadlineStream {
    socket: TcpStream,
    deadline: Instant,
}
impl DeadlineStream {
    fn new(socket: TcpStream, duration: Duration) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        socket.set_nodelay(true)?;
        Ok(Self {
            socket,
            deadline: Instant::now() + duration,
        })
    }
    fn remaining(&self) -> io::Result<()> {
        if Instant::now() >= self.deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "probe exchange deadline expired",
            ))
        } else {
            Ok(())
        }
    }
}
impl Read for DeadlineStream {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            self.remaining()?;
            match self.socket.read(bytes) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                result => return result,
            }
        }
    }
}
impl Write for DeadlineStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            self.remaining()?;
            match self.socket.write(bytes) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                result => return result,
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.remaining()?;
        self.socket.flush()
    }
}
fn verify_peer(
    certs: Option<&[CertificateDer<'_>]>,
    expected: &CertificateDer<'_>,
    protocol: Option<rustls::ProtocolVersion>,
    alpn: Option<&[u8]>,
) -> Result<()> {
    if protocol != Some(rustls::ProtocolVersion::TLSv1_3)
        || alpn != Some(b"livedrop-probe/0")
        || certs.and_then(|c| c.first()).map(|c| c.as_ref()) != Some(expected.as_ref())
    {
        return Err("peer identity, TLS version, or protocol mismatch".into());
    }
    Ok(())
}
pub fn write_frame(w: &mut impl Write, body: &[u8]) -> Result<()> {
    if body.is_empty() || body.len() > MAX_FRAME {
        return Err("invalid frame length".into());
    }
    w.write_all(&(body.len() as u32).to_be_bytes())?;
    w.write_all(body)?;
    w.flush()?;
    Ok(())
}
pub fn read_frame(r: &mut impl Read) -> Result<Vec<u8>> {
    let mut header = [0; 4];
    r.read_exact(&mut header)?;
    let size = u32::from_be_bytes(header) as usize;
    if size == 0 || size > MAX_FRAME {
        return Err("invalid frame length".into());
    }
    let mut body = vec![0; size];
    r.read_exact(&mut body)?;
    Ok(body)
}
fn accept_until(listener: &TcpListener) -> Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match listener.accept() {
            Ok((socket, _)) => return Ok(socket),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err("accept timed out after 30s".into())
            }
            Err(e) => return Err(e.into()),
        }
    }
}
fn serve(
    listener: TcpListener,
    config: Arc<ServerConfig>,
    peer: CertificateDer<'static>,
) -> Result<()> {
    let socket = accept_until(&listener)?;
    let socket = DeadlineStream::new(socket, Duration::from_secs(5))?;
    let mut stream = StreamOwned::new(ServerConnection::new(config)?, socket);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock)?;
    }
    verify_peer(
        stream.conn.peer_certificates(),
        &peer,
        stream.conn.protocol_version(),
        stream.conn.alpn_protocol(),
    )?;
    if read_frame(&mut stream)? != PING {
        return Err("unexpected probe message/version".into());
    }
    write_frame(&mut stream, PONG)?;
    stream.conn.send_close_notify();
    stream.flush()?;
    Ok(())
}
fn connect(
    addr: SocketAddr,
    config: Arc<ClientConfig>,
    peer: &CertificateDer<'static>,
) -> Result<()> {
    let socket = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    let socket = DeadlineStream::new(socket, Duration::from_secs(5))?;
    let mut stream = StreamOwned::new(
        ClientConnection::new(config, ServerName::try_from("livedrop.local")?)?,
        socket,
    );
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock)?;
    }
    verify_peer(
        stream.conn.peer_certificates(),
        peer,
        stream.conn.protocol_version(),
        stream.conn.alpn_protocol(),
    )?;
    write_frame(&mut stream, PING)?;
    if read_frame(&mut stream)? != PONG {
        return Err("unexpected probe response/version".into());
    }
    stream.conn.send_close_notify();
    stream.flush()?;
    Ok(())
}
fn roundtrip(untrusted_client: bool, untrusted_server: bool) -> Result<(bool, bool)> {
    let server = Identity::ephemeral()?;
    let client = Identity::ephemeral()?;
    let stranger = Identity::ephemeral()?;
    let server_trust = if untrusted_client {
        &stranger.cert
    } else {
        &client.cert
    };
    let client_trust = if untrusted_server {
        &stranger.cert
    } else {
        &server.cert
    };
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let sc = server_config(&server, server_trust)?;
    let expected = server_trust.clone();
    let cc = client_config(&client, client_trust)?;
    let handle = std::thread::spawn(move || serve(listener, sc, expected));
    let client_result = connect(addr, cc, client_trust);
    let server_result = handle.join().map_err(|_| "server worker panicked")?;
    if untrusted_client || untrusted_server {
        let rejection = if untrusted_client {
            &server_result
        } else {
            &client_result
        };
        let cert_rejected = rejection.as_ref().err().is_some_and(|error| {
            error
                .downcast_ref::<io::Error>()
                .and_then(|e| e.get_ref())
                .and_then(|e| e.downcast_ref::<rustls::Error>())
                .is_some_and(|e| matches!(e, rustls::Error::InvalidCertificate(_)))
        });
        if !cert_rejected {
            return Err(format!("expected certificate rejection, got client={client_result:?}, server={server_result:?}").into());
        }
    } else if client_result.is_err() || server_result.is_err() {
        return Err(format!(
            "trusted exchange failed: client={client_result:?}, server={server_result:?}"
        )
        .into());
    }
    Ok((client_result.is_ok(), server_result.is_ok()))
}
pub fn self_test() -> Result<()> {
    if roundtrip(false, false)? != (true, true) {
        return Err("trusted mTLS exchange failed".into());
    }
    if roundtrip(true, false)? != (false, false) {
        return Err("untrusted client was accepted".into());
    }
    if roundtrip(false, true)? != (false, false) {
        return Err("untrusted server was accepted".into());
    }
    println!("PASS: TLS1.3 mutual authentication, ping/pong, unknown client/server rejected (loopback only)");
    Ok(())
}

/// Out-of-band public certificate exchange; no private key is ever written to disk.
/// Each process requires explicit full-fingerprint consent. Trust expires on exit.
pub fn interactive_probe(mode: &str, addr: &str, public_path: &str, peer_path: &str) -> Result<()> {
    if mode != "tls-listen" && mode != "tls-connect" {
        return Err("unknown TLS mode".into());
    }
    let addr: SocketAddr = addr.parse()?;
    if addr.ip().is_unspecified() || addr.ip().is_multicast() {
        return Err("use a specific local/LAN IP, not a wildcard/multicast address".into());
    }
    let own = Identity::ephemeral()?;
    let mut public = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(public_path)?;
    public.write_all(own.cert.as_ref())?;
    public.sync_all()?;
    println!(
        "Own public certificate saved. SHA-256: {}",
        fingerprint(own.cert.as_ref())
    );
    println!(
        "Exchange PUBLIC .der files using a trusted channel. Compare fingerprints on BOTH screens."
    );
    println!("When peer file is ready, press Enter. Keys and trust expire on process exit.");
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let file = std::fs::File::open(peer_path)?;
    if !file.metadata()?.is_file() {
        return Err("peer certificate must be a regular file".into());
    }
    let mut peer_bytes = Vec::new();
    file.take(16_385).read_to_end(&mut peer_bytes)?;
    if peer_bytes.is_empty() || peer_bytes.len() > 16_384 {
        return Err("invalid public certificate size".into());
    }
    let peer = CertificateDer::from(peer_bytes);
    roots(&peer)?; // Parse certificate before asking the user to confirm its identity.
    if peer == own.cert {
        return Err("refusing self-pairing: peer identity equals local identity".into());
    }
    let expected = fingerprint(peer.as_ref());
    println!(
        "Peer SHA-256: {expected}\nCompare with the other screen, then type: CONFIRM {expected}"
    );
    line.clear();
    io::stdin().read_line(&mut line)?;
    if line.trim() != format!("CONFIRM {expected}") {
        return Err("fingerprint confirmation refused".into());
    }
    if mode == "tls-listen" {
        let config = server_config(&own, &peer)?;
        let listener = TcpListener::bind(addr)?;
        println!("Listening for one authenticated probe connection (30s deadline)");
        serve(listener, config, peer)?;
    } else if mode == "tls-connect" {
        connect(addr, client_config(&own, &peer)?, &peer)?;
    } else {
        return Err("unknown TLS mode".into());
    }
    println!("PASS: authenticated encrypted probe exchange; no remote input enabled");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trusted_mutual_tls() {
        assert_eq!(roundtrip(false, false).unwrap(), (true, true));
    }
    #[test]
    fn unknown_client_rejected() {
        assert_eq!(roundtrip(true, false).unwrap(), (false, false));
    }
    #[test]
    fn unknown_server_rejected() {
        assert_eq!(roundtrip(false, true).unwrap(), (false, false));
    }
    #[test]
    fn client_without_certificate_rejected_by_mutual_tls() {
        let server = Identity::ephemeral().unwrap();
        let expected_client = Identity::ephemeral().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let config = server_config(&server, &expected_client.cert).unwrap();
        let thread = std::thread::spawn(move || serve(listener, config, expected_client.cert));
        let mut client =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_root_certificates(roots(&server.cert).unwrap())
                .with_no_client_auth();
        client.alpn_protocols = vec![b"livedrop-probe/0".to_vec()];
        assert!(connect(addr, Arc::new(client), &server.cert).is_err());
        let error = thread.join().unwrap().unwrap_err();
        let native_error = error
            .downcast_ref::<io::Error>()
            .and_then(|e| e.get_ref())
            .and_then(|e| e.downcast_ref::<rustls::Error>());
        assert!(
            matches!(native_error, Some(rustls::Error::NoCertificatesPresented)),
            "unexpected rejection: {error}"
        );
    }
    #[test]
    fn wrong_alpn_rejected_during_handshake() {
        let server = Identity::ephemeral().unwrap();
        let client = Identity::ephemeral().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let sc = server_config(&server, &client.cert).unwrap();
        let mut cc = (*client_config(&client, &server.cert).unwrap()).clone();
        cc.alpn_protocols = vec![b"unrecognized-protocol".to_vec()];
        let thread = std::thread::spawn(move || serve(listener, sc, client.cert));
        assert!(connect(addr, Arc::new(cc), &server.cert).is_err());
        let error = thread.join().unwrap().unwrap_err();
        let native_error = error
            .downcast_ref::<io::Error>()
            .and_then(|e| e.get_ref())
            .and_then(|e| e.downcast_ref::<rustls::Error>());
        assert!(
            matches!(native_error, Some(rustls::Error::NoApplicationProtocol)),
            "unexpected rejection: {error}"
        );
    }
    #[test]
    fn malformed_frames_fail_without_allocation() {
        for n in [0u32, 1025, u32::MAX] {
            assert!(read_frame(&mut &n.to_be_bytes()[..]).is_err());
        }
        assert!(read_frame(&mut &b"\0\0\0\x03ab"[..]).is_err());
        assert!(write_frame(&mut Vec::new(), &[]).is_err());
        assert!(write_frame(&mut Vec::new(), &[0; 1025]).is_err());
        let mut encoded = Vec::new();
        write_frame(&mut encoded, PING).unwrap();
        assert_eq!(read_frame(&mut &encoded[..]).unwrap(), PING);
    }
    #[test]
    fn pin_and_protocol_checked() {
        let a = Identity::ephemeral().unwrap();
        let b = Identity::ephemeral().unwrap();
        assert!(verify_peer(
            Some(std::slice::from_ref(&a.cert)),
            &b.cert,
            Some(rustls::ProtocolVersion::TLSv1_3),
            Some(b"livedrop-probe/0")
        )
        .is_err());
        assert!(verify_peer(
            None,
            &a.cert,
            Some(rustls::ProtocolVersion::TLSv1_3),
            Some(b"livedrop-probe/0")
        )
        .is_err());
        assert!(verify_peer(
            Some(std::slice::from_ref(&a.cert)),
            &a.cert,
            None,
            Some(b"livedrop-probe/0")
        )
        .is_err());
        assert!(verify_peer(
            Some(std::slice::from_ref(&a.cert)),
            &a.cert,
            Some(rustls::ProtocolVersion::TLSv1_3),
            None
        )
        .is_err());
    }
    #[test]
    fn stalled_peer_is_disconnected_by_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let mut server = DeadlineStream::new(server, Duration::from_millis(50)).unwrap();
        let start = Instant::now();
        let result = server.read(&mut [0; 1]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(client);
    }
    #[test]
    fn slow_drip_does_not_extend_exchange_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let mut server = DeadlineStream::new(server, Duration::from_millis(50)).unwrap();
        let sender = std::thread::spawn(move || {
            for _ in 0..20 {
                if client.write_all(&[1]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let start = Instant::now();
        assert_eq!(
            server.read_exact(&mut [0; 20]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(server);
        sender.join().unwrap();
    }
}
