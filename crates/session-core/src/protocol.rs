use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_FRAME: usize = 524_288;
pub const CHUNK: usize = 65_536;
pub const MAX_TEXT: usize = 65_536;
pub const LOCAL: u8 = 0;
pub const PENDING: u8 = 1;
pub const SENDING: u8 = 2;
pub const RECEIVING: u8 = 3;
pub const VERSION: u16 = 4;
pub const DRAG_IDLE: u8 = 0;
pub const DRAG_PREPARING: u8 = 1;
pub const DRAG_ARMING: u8 = 2;
pub const DRAG_ACTIVE: u8 = 3;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
impl Screen {
    pub fn valid(self) -> bool {
        self.width > 1
            && self.height > 1
            && self.width <= 65536
            && self.height <= 65536
            && self.x.unsigned_abs() < 1_000_000
            && self.y.unsigned_abs() < 1_000_000
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum Input {
    Move {
        x: i32,
        y: i32,
    },
    Key {
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    Button {
        button: u8,
        down: bool,
    },
    Wheel {
        delta: i16,
        horizontal: bool,
    },
}
impl Input {
    pub fn valid(&self, screen: Screen) -> bool {
        match *self {
            Self::Move { x, y } => x >= 0 && y >= 0 && x < screen.width && y < screen.height,
            Self::Key { vk, scan, .. } => (8..=254).contains(&vk) && scan <= 255,
            Self::Button { button, .. } => (1..=5).contains(&button),
            Self::Wheel { delta, .. } => delta != 0,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum Message {
    Hello {
        version: u16,
        name: String,
        screen: Screen,
    },
    Ping {},
    Latency {
        id: u64,
        reply: bool,
    },
    Take {
        lease: u64,
        right: bool,
        fraction: u16,
        drag: Option<String>,
    },
    Grant {
        lease: u64,
    },
    Return {
        lease: u64,
    },
    Input {
        lease: u64,
        event: Input,
    },
    Clipboard {
        seq: u64,
        hash: String,
        text: String,
    },
    FileClipboardConsent {
        enabled: bool,
    },
    FileClipboardOffer(Offer),
    Offer(Offer),
    DragConsent {
        enabled: bool,
    },
    DragOffer(Offer),
    DragManifest {
        id: String,
        entries: Vec<crate::bundle::Description>,
        return_lease: Option<u64>,
    },
    DragReturn {
        id: String,
        lease: u64,
        fraction: u16,
    },
    DragDropped {
        id: String,
    },
    DragReady {
        id: String,
    },
    DragResult {
        id: String,
        accepted: bool,
    },
    Accept {
        id: String,
        offset: u64,
        prefix: String,
    },
    Chunk {
        id: String,
        offset: u64,
        data: String,
    },
    Ack {
        id: String,
        offset: u64,
    },
    Restart {
        id: String,
    },
    Finish {
        id: String,
    },
    Complete {
        id: String,
    },
    Cancel {
        id: String,
        reason: String,
    },
}
impl Message {
    pub fn validate(&self) -> crate::Result<()> {
        match self {
            Self::Hello {
                version,
                name,
                screen,
            } => {
                if *version != VERSION
                    || !screen.valid()
                    || name.is_empty()
                    || name.chars().count() > 64
                    || name.chars().any(char::is_control)
                {
                    return Err("invalid Hello".into());
                }
            }
            Self::Latency { id, .. } => {
                if *id == 0 {
                    return Err("invalid latency probe".into());
                }
            }
            Self::Take { lease, .. } | Self::Grant { lease } | Self::Return { lease } => {
                if *lease == 0 {
                    return Err("invalid control lease".into());
                }
                if let Self::Take { drag: Some(id), .. } = self {
                    if !hex(id, 32) {
                        return Err("invalid drag lease".into());
                    }
                }
            }
            Self::Input { lease, event } => {
                if *lease == 0
                    || !event.valid(Screen {
                        x: 0,
                        y: 0,
                        width: 65536,
                        height: 65536,
                    })
                {
                    return Err("invalid input fields".into());
                }
            }
            Self::Clipboard { seq, hash, text } => {
                if *seq == 0 || !hex(hash, 64) || text.len() > MAX_TEXT || text.contains('\0') {
                    return Err("invalid clipboard fields".into());
                }
            }
            Self::Offer(offer) | Self::DragOffer(offer) | Self::FileClipboardOffer(offer) => {
                return offer.validate()
            }
            Self::FileClipboardConsent { .. } => {}
            Self::DragReady { id } | Self::DragResult { id, .. } | Self::DragDropped { id } => {
                if !hex(id, 32) {
                    return Err("invalid drag id".into());
                }
            }
            Self::DragConsent { .. } => {}
            Self::DragReturn { id, lease, .. } => {
                if !hex(id, 32) || *lease == 0 {
                    return Err("invalid drag return lease".into());
                }
            }
            Self::DragManifest {
                id,
                entries,
                return_lease,
            } => {
                if !hex(id, 32) || *return_lease == Some(0) {
                    return Err("invalid drag manifest id".into());
                }
                crate::bundle::validate_description(entries)?;
            }
            Self::Accept { id, offset, prefix } => {
                if !hex(id, 32) || !hex(prefix, 64) || *offset > (1u64 << 40) {
                    return Err("invalid resume fields".into());
                }
            }
            Self::Chunk { id, offset, data } => {
                if !hex(id, 32) || *offset > (1u64 << 40) || data.len() > CHUNK.div_ceil(3) * 4 {
                    return Err("invalid chunk fields".into());
                }
            }
            Self::Ack { id, offset } => {
                if !hex(id, 32) || *offset > (1u64 << 40) {
                    return Err("invalid acknowledgement fields".into());
                }
            }
            Self::Restart { id } | Self::Finish { id } | Self::Complete { id } => {
                if !hex(id, 32) {
                    return Err("invalid transfer id".into());
                }
            }
            Self::Cancel { id, reason } => {
                if !hex(id, 32) || reason.len() > 256 {
                    return Err("invalid cancellation fields".into());
                }
            }
            Self::Ping {} => {}
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub hash: String,
}
impl Offer {
    pub fn validate(&self) -> crate::Result<()> {
        if !hex(&self.id, 32) || !hex(&self.hash, 64) || self.size > (1u64 << 40) {
            return Err("invalid transfer metadata".into());
        }
        crate::files::safe_name(&self.name)?;
        Ok(())
    }
}
pub fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn random_id() -> crate::Result<String> {
    use ring::rand::SecureRandom;
    let mut b = [0; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| "secure random unavailable")?;
    Ok(b.iter().map(|v| format!("{v:02x}")).collect())
}
pub fn encode(message: &Message) -> crate::Result<Vec<u8>> {
    let body = serde_json::to_vec(message)?;
    if body.len() > MAX_FRAME {
        return Err("frame too large".into());
    }
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend(body);
    Ok(frame)
}
pub fn decode(buffer: &mut Vec<u8>) -> crate::Result<Option<Message>> {
    if buffer.len() < 4 {
        return Ok(None);
    }
    let n = u32::from_be_bytes(buffer[..4].try_into()?) as usize;
    if n == 0 || n > MAX_FRAME {
        return Err("invalid message length".into());
    }
    if buffer.len() < n + 4 {
        return Ok(None);
    }
    let message: Message = serde_json::from_slice(&buffer[4..n + 4])?;
    message.validate()?;
    buffer.drain(..n + 4);
    Ok(Some(message))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing_rejects_hostile_lengths_and_unknown_fields() {
        for n in [0u32, MAX_FRAME as u32 + 1, u32::MAX] {
            assert!(decode(&mut n.to_be_bytes().to_vec()).is_err());
        }
        let mut frame = encode(&Message::Ping {}).unwrap();
        assert!(matches!(
            decode(&mut frame).unwrap(),
            Some(Message::Ping {})
        ));
        assert!(frame.is_empty());
        assert!(serde_json::from_str::<Message>(r#"{"type":"Ping","payload":7}"#).is_err());
    }
    #[test]
    fn input_and_offer_bounds() {
        let s = Screen {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        assert!(!Input::Move { x: 1920, y: 0 }.valid(s));
        assert!(!Screen { x: i32::MIN, ..s }.valid());
        assert!(!Input::Key {
            vk: 65535,
            scan: 0,
            extended: false,
            down: true
        }
        .valid(s));
        assert!(Offer {
            id: "a".repeat(32),
            name: "../secret".into(),
            size: 1,
            hash: "a".repeat(64)
        }
        .validate()
        .is_err());
    }
}
