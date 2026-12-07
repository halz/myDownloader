//! Message types, Noise helpers, chunking and the application messages.

use crate::keys::DeviceKeys;
use crate::{DeviceKind, Role};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use snow::{Builder, HandshakeState, TransportState};

pub const T_HS1: u8 = 0x01;
pub const T_HS2: u8 = 0x02;
pub const T_DATA: u8 = 0x03;
pub const T_PAIR1: u8 = 0x05;
pub const T_PAIR2: u8 = 0x06;
pub const T_CLOSED: u8 = 0x07;

pub const KK: &str = "Noise_KK_25519_ChaChaPoly_BLAKE2s";
pub const IKPSK2: &str = "Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s";

/// Plaintext bytes per chunk.
pub const CHUNK: usize = 60000;
/// A reassembled application message.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// A WebSocket message.
pub const MAX_WS_MESSAGE: usize = 64 * 1024;

/// WebSocket close codes.
pub const CLOSE_REPLACED: u16 = 4001;
pub const CLOSE_BAD_IDENTITY: u16 = 4003;
pub const CLOSE_BAD_MESSAGE: u16 = 4004;
pub const CLOSE_RATE: u16 = 4008;

/// A message that does not decrypt or parse. Carries nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bad;

pub fn prologue(host_id: &str) -> Vec<u8> {
    let mut p = b"myDownloader/1 ".to_vec();
    p.extend_from_slice(host_id.as_bytes());
    p
}

fn params(s: &str) -> snow::params::NoiseParams {
    s.parse().expect("fixed Noise pattern")
}

/// KK, controller side. The host's static key is known from pairing.
pub fn kk_initiator(
    keys: &DeviceKeys,
    host_key: &[u8; 32],
    host_id: &str,
) -> Result<HandshakeState, String> {
    let plog = prologue(host_id);
    Builder::new(params(KK))
        .local_private_key(keys.private())
        .and_then(|b| b.remote_public_key(host_key))
        .and_then(|b| b.prologue(&plog))
        .and_then(|b| b.build_initiator())
        .map_err(|_| "Noise setup failed".to_string())
}

/// KK, host side, for the controller whose static key is in the list.
pub fn kk_responder(
    keys: &DeviceKeys,
    controller_key: &[u8; 32],
    host_id: &str,
) -> Result<HandshakeState, String> {
    let plog = prologue(host_id);
    Builder::new(params(KK))
        .local_private_key(keys.private())
        .and_then(|b| b.remote_public_key(controller_key))
        .and_then(|b| b.prologue(&plog))
        .and_then(|b| b.build_responder())
        .map_err(|_| "Noise setup failed".to_string())
}

pub fn pair_initiator(
    keys: &DeviceKeys,
    host_key: &[u8; 32],
    host_id: &str,
    psk: &[u8; 32],
) -> Result<HandshakeState, String> {
    let plog = prologue(host_id);
    Builder::new(params(IKPSK2))
        .psk(2, psk)
        .and_then(|b| b.local_private_key(keys.private()))
        .and_then(|b| b.remote_public_key(host_key))
        .and_then(|b| b.prologue(&plog))
        .and_then(|b| b.build_initiator())
        .map_err(|_| "Noise setup failed".to_string())
}

pub fn pair_responder(
    keys: &DeviceKeys,
    host_id: &str,
    psk: &[u8; 32],
) -> Result<HandshakeState, String> {
    let plog = prologue(host_id);
    Builder::new(params(IKPSK2))
        .psk(2, psk)
        .and_then(|b| b.local_private_key(keys.private()))
        .and_then(|b| b.prologue(&plog))
        .and_then(|b| b.build_responder())
        .map_err(|_| "Noise setup failed".to_string())
}

pub fn hs_write(hs: &mut HandshakeState, payload: &[u8]) -> Result<Vec<u8>, Bad> {
    let mut buf = vec![0u8; 65535];
    let n = hs.write_message(payload, &mut buf).map_err(|_| Bad)?;
    buf.truncate(n);
    Ok(buf)
}

pub fn hs_read(hs: &mut HandshakeState, msg: &[u8]) -> Result<Vec<u8>, Bad> {
    let mut buf = vec![0u8; 65535];
    let n = hs.read_message(msg, &mut buf).map_err(|_| Bad)?;
    buf.truncate(n);
    Ok(buf)
}

pub fn with_type(t: u8, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 1);
    v.push(t);
    v.extend_from_slice(body);
    v
}

/// A session after the handshake: encrypts application messages into
/// `0x03` WebSocket messages and reassembles what arrives.
pub struct Session {
    st: TransportState,
    partial: Vec<u8>,
}

impl Session {
    pub fn new(st: TransportState) -> Session {
        Session {
            st,
            partial: vec![],
        }
    }

    /// The `0x03` messages for one application message.
    pub fn seal(&mut self, msg: &[u8]) -> Result<Vec<Vec<u8>>, Bad> {
        let mut out = vec![];
        let n = msg.len().div_ceil(CHUNK).max(1);
        for i in 0..n {
            let part = &msg[(i * CHUNK).min(msg.len())..((i + 1) * CHUNK).min(msg.len())];
            let mut plain = Vec::with_capacity(part.len() + 1);
            plain.push(if i + 1 == n { 0 } else { 1 });
            plain.extend_from_slice(part);
            let mut buf = vec![0u8; plain.len() + 16 + 8];
            let len = self.st.write_message(&plain, &mut buf).map_err(|_| Bad)?;
            buf.truncate(len);
            out.push(with_type(T_DATA, &buf));
        }
        Ok(out)
    }

    /// Decrypts one `0x03` message body (type byte removed). `Ok(Some(..))`
    /// when it completes an application message.
    pub fn open(&mut self, body: &[u8]) -> Result<Option<Vec<u8>>, Bad> {
        let mut buf = vec![0u8; body.len()];
        let n = self.st.read_message(body, &mut buf).map_err(|_| Bad)?;
        if n == 0 {
            return Err(Bad);
        }
        let more = match buf[0] {
            0 => false,
            1 => true,
            _ => return Err(Bad),
        };
        if self.partial.len() + n - 1 > MAX_MESSAGE {
            return Err(Bad);
        }
        self.partial.extend_from_slice(&buf[1..n]);
        if more {
            Ok(None)
        } else {
            Ok(Some(std::mem::take(&mut self.partial)))
        }
    }
}

// ------------------------------------------------------------- payloads

#[derive(Serialize, Deserialize)]
pub struct Hello1 {
    pub name: String,
    pub kind: DeviceKind,
    pub app: String,
}

#[derive(Serialize, Deserialize)]
pub struct Hello2 {
    pub name: String,
    pub role: Role,
    pub app: String,
    pub addresses: Vec<String>,
    pub port: u16,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairRequest {
    pub name: String,
    pub kind: DeviceKind,
    pub device_id: String,
    pub app: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairReply {
    pub access_token: String,
    pub host_name: String,
    pub role: Role,
    pub addresses: Vec<String>,
    pub port: u16,
}

/// Application messages inside a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum App {
    Req {
        id: u32,
        cmd: String,
        #[serde(default)]
        args: Value,
    },
    Res {
        id: u32,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Attach {
        on: bool,
    },
    Evt {
        name: String,
        #[serde(default)]
        payload: Value,
    },
    Ping,
    Pong,
}

impl App {
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("app message serializes")
    }
    pub fn from_bytes(b: &[u8]) -> Option<App> {
        serde_json::from_slice(b).ok()
    }
    pub fn ok(id: u32, result: Value) -> App {
        App::Res {
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }
    pub fn err(id: u32, error: String) -> App {
        App::Res {
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Session, Session) {
        let a = DeviceKeys::generate();
        let b = DeviceKeys::generate();
        let mut i = kk_initiator(&a, b.public(), &b.device_id()).unwrap();
        let mut r = kk_responder(&b, a.public(), &b.device_id()).unwrap();
        let m1 = hs_write(&mut i, b"hi").unwrap();
        assert_eq!(hs_read(&mut r, &m1).unwrap(), b"hi");
        let m2 = hs_write(&mut r, b"yo").unwrap();
        assert_eq!(hs_read(&mut i, &m2).unwrap(), b"yo");
        (
            Session::new(i.into_transport_mode().unwrap()),
            Session::new(r.into_transport_mode().unwrap()),
        )
    }

    #[test]
    fn a_message_over_60000_bytes_is_chunked_and_reassembled() {
        let (mut a, mut b) = pair();
        let msg: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
        let parts = a.seal(&msg).unwrap();
        assert_eq!(parts.len(), 3);
        assert!(parts
            .iter()
            .all(|p| p.len() <= MAX_WS_MESSAGE && p[0] == T_DATA));
        let mut got = None;
        for (i, p) in parts.iter().enumerate() {
            let r = b.open(&p[1..]).unwrap();
            if i + 1 < parts.len() {
                assert!(r.is_none());
            } else {
                got = r;
            }
        }
        assert_eq!(got.unwrap(), msg);
    }

    #[test]
    fn empty_and_exact_multiple_messages() {
        let (mut a, mut b) = pair();
        for len in [0usize, 1, CHUNK, CHUNK + 1, 2 * CHUNK] {
            let msg = vec![7u8; len];
            let mut got = None;
            for p in a.seal(&msg).unwrap() {
                got = b.open(&p[1..]).unwrap();
            }
            assert_eq!(got.unwrap(), msg, "{len}");
        }
    }

    #[test]
    fn a_flipped_bit_fails_to_decrypt() {
        let (mut a, mut b) = pair();
        let mut p = a.seal(b"{\"t\":\"ping\"}").unwrap().remove(0);
        let last = p.len() - 1;
        p[last] ^= 1;
        assert!(b.open(&p[1..]).is_err());
    }

    #[test]
    fn wrong_key_cannot_complete_kk() {
        let a = DeviceKeys::generate();
        let evil = DeviceKeys::generate();
        let host = DeviceKeys::generate();
        let mut i = kk_initiator(&evil, host.public(), &host.device_id()).unwrap();
        let mut r = kk_responder(&host, a.public(), &host.device_id()).unwrap();
        let m1 = hs_write(&mut i, b"hi").unwrap();
        assert!(hs_read(&mut r, &m1).is_err());
    }

    #[test]
    fn app_messages_use_the_contract_shapes() {
        let m = App::Req {
            id: 3,
            cmd: "list_packages".into(),
            args: serde_json::json!({}),
        };
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            serde_json::json!({"t":"req","id":3,"cmd":"list_packages","args":{}})
        );
        assert_eq!(
            serde_json::to_value(App::err(1, "no".into())).unwrap(),
            serde_json::json!({"t":"res","id":1,"ok":false,"error":"no"})
        );
        assert!(matches!(
            App::from_bytes(br#"{"t":"ping"}"#),
            Some(App::Ping)
        ));
        assert!(App::from_bytes(br#"{"t":"zzz"}"#).is_none());
    }
}
