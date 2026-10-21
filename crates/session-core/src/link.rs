use crate::{
    protocol::{self, Message},
    Result,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName},
    ClientConfig, Connection, RootCertStore, ServerConfig,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
}
impl Identity {
    pub fn generate() -> Result<Self> {
        let key = rcgen::KeyPair::generate()?;
        let cert =
            rcgen::CertificateParams::new(vec!["livedrop.local".into()])?.self_signed(&key)?;
        Ok(Self {
            cert: cert.der().to_vec(),
            key: key.serialize_der(),
        })
    }
    fn key(&self) -> PrivateKeyDer<'static> {
        PrivatePkcs8KeyDer::from(self.key.clone()).into()
    }
    pub fn fingerprint(&self) -> String {
        protocol::hash(&self.cert)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub name: String,
    pub address: SocketAddr,
    pub cert: String,
}
impl Peer {
    pub fn code(&self) -> Result<String> {
        Ok(format!(
            "LD1:{}",
            STANDARD.encode(serde_json::to_vec(self)?)
        ))
    }
    pub fn parse(code: &str) -> Result<Self> {
        if code.len() > 8192 {
            return Err("pairing code too large".into());
        }
        let body = STANDARD.decode(
            code.trim()
                .strip_prefix("LD1:")
                .ok_or("invalid pairing code")?,
        )?;
        let peer: Self = serde_json::from_slice(&body)?;
        if peer.name.is_empty()
            || peer.name.chars().count() > 64
            || peer.name.chars().any(char::is_control)
            || !lan(peer.address.ip())
            || peer.address.port() == 0
        {
            return Err("pairing code must contain a valid LAN address and device name".into());
        }
        peer.der()?;
        Ok(peer)
    }
    pub fn der(&self) -> Result<CertificateDer<'static>> {
        let der = CertificateDer::from(STANDARD.decode(&self.cert)?);
        if der.len() > 4096 {
            return Err("certificate too large".into());
        }
        let mut roots = RootCertStore::empty();
        roots.add(der.clone())?;
        Ok(der)
    }
    pub fn fingerprint(&self) -> Result<String> {
        Ok(protocol::hash(self.der()?.as_ref()))
    }
}
pub fn lan(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        _ => false,
    }
}
fn roots(peer: &Peer) -> Result<RootCertStore> {
    let mut r = RootCertStore::empty();
    r.add(peer.der()?)?;
    Ok(r)
}
pub struct Link {
    pub nonce: u64,
    socket: TcpStream,
    conn: Connection,
    peer: Vec<u8>,
    rx: Vec<u8>,
    tx: VecDeque<Vec<u8>>,
    offset: usize,
    queued: usize,
    started: Instant,
    pub authenticated: bool,
    pub last_rx: Instant,
}
impl Link {
    pub fn client(socket: TcpStream, own: &Identity, peer: &Peer) -> Result<Self> {
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_root_certificates(roots(peer)?)
                .with_client_auth_cert(vec![own.cert.clone().into()], own.key())?;
        config.alpn_protocols = vec![b"livedrop/1".to_vec()];
        let conn = rustls::ClientConnection::new(
            Arc::new(config),
            ServerName::try_from("livedrop.local")?,
        )?;
        Self::new(socket, Connection::Client(conn), peer)
    }
    pub fn server(socket: TcpStream, own: &Identity, peer: &Peer) -> Result<Self> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots(peer)?),
            provider.clone(),
        )
        .build()?;
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![own.cert.clone().into()], own.key())?;
        config.alpn_protocols = vec![b"livedrop/1".to_vec()];
        Self::new(
            socket,
            Connection::Server(rustls::ServerConnection::new(Arc::new(config))?),
            peer,
        )
    }
    fn new(socket: TcpStream, mut conn: Connection, peer: &Peer) -> Result<Self> {
        socket.set_nonblocking(true)?;
        socket.set_nodelay(true)?;
        conn.set_buffer_limit(Some(262144));
        Ok(Self {
            nonce: u64::from_str_radix(&protocol::random_id()?[..16], 16)?.max(1),
            socket,
            conn,
            peer: peer.der()?.to_vec(),
            rx: Vec::new(),
            tx: VecDeque::new(),
            offset: 0,
            queued: 0,
            started: Instant::now(),
            authenticated: false,
            last_rx: Instant::now(),
        })
    }
    pub fn send(&mut self, message: Message) -> Result<()> {
        if !self.authenticated {
            return Err("application message before authentication".into());
        }
        let bytes = protocol::encode(&message)?;
        if self.queued + bytes.len() > 1048576 {
            return Err("outgoing queue overloaded".into());
        }
        self.queued += bytes.len();
        self.tx.push_back(bytes);
        Ok(())
    }
    pub fn idle(&self) -> bool {
        self.queued < 1024 && !self.conn.wants_write()
    }
    pub fn poll(&mut self) -> Result<Vec<Message>> {
        let mut messages = Vec::new();
        if !self.authenticated && self.started.elapsed() > Duration::from_secs(8) {
            return Err("TLS handshake timeout".into());
        }
        for _ in 0..16 {
            match self.conn.read_tls(&mut self.socket) {
                Ok(0) => return Err("peer disconnected".into()),
                Ok(_) => {
                    self.conn.process_new_packets()?;
                    self.authenticate()?;
                    self.read_plain(&mut messages)?;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        self.authenticate()?;
        self.flush_pending()?;
        self.read_plain(&mut messages)?;
        Ok(messages)
    }
    pub fn flush_pending(&mut self) -> Result<()> {
        if self.authenticated {
            while let Some(bytes) = self.tx.front() {
                match self.conn.writer().write(&bytes[self.offset..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        self.offset += n;
                        self.queued -= n;
                        if self.offset == bytes.len() {
                            self.tx.pop_front();
                            self.offset = 0;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        for _ in 0..16 {
            if !self.conn.wants_write() {
                break;
            }
            match self.conn.write_tls(&mut self.socket) {
                Ok(0) => return Err("socket write closed".into()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn authenticate(&mut self) -> Result<()> {
        if !self.authenticated && !self.conn.is_handshaking() {
            if self.conn.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3)
                || self.conn.alpn_protocol() != Some(b"livedrop/1")
                || self
                    .conn
                    .peer_certificates()
                    .and_then(|c| c.first())
                    .map(|c| c.as_ref())
                    != Some(self.peer.as_slice())
            {
                return Err("TLS peer identity/protocol mismatch".into());
            }
            self.authenticated = true;
        }
        Ok(())
    }
    fn read_plain(&mut self, messages: &mut Vec<Message>) -> Result<()> {
        if self.authenticated {
            let mut chunk = [0; 16384];
            for _ in 0..32 {
                match self.conn.reader().read(&mut chunk) {
                    Ok(0) => return Err("TLS stream closed".into()),
                    Ok(n) => {
                        self.rx.extend_from_slice(&chunk[..n]);
                        if self.rx.len() > protocol::MAX_FRAME * 2 {
                            return Err("incoming buffer overflow".into());
                        }
                        while let Some(message) = protocol::decode(&mut self.rx)? {
                            self.last_rx = Instant::now();
                            messages.push(message);
                            if messages.len() > 4096 {
                                return Err("message rate exceeded".into());
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(())
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}
