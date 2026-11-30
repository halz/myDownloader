//! Pairing offers: `mydl1:` + base64url of a JSON object. An offer is a
//! secret: its Debug output shows nothing of it, and errors never quote it.

use crate::keys::{device_id, is_device_id};
use crate::util::{b64, unb64};
use crate::{clean_name, Role, Tuning, MSG_OLDER};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use zeroize::Zeroize;

pub const PREFIX: &str = "mydl1:";
const MAX_OFFER_TEXT: usize = 4096;

/// The offer as it travels.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub v: u32,
    pub host: String,
    pub host_key: String,
    pub host_name: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub token: String,
    pub psk: String,
    pub role: Role,
    pub exp: i64,
}

impl Offer {
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("offer serializes");
        format!("{PREFIX}{}", b64(&json))
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        self.token.zeroize();
        self.psk.zeroize();
    }
}

impl std::fmt::Debug for Offer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Offer(..)")
    }
}

/// An offer that passed the checks, with its binary fields decoded.
pub struct ParsedOffer {
    pub host_id: String,
    pub host_key: [u8; 32],
    pub host_name: String,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
    pub token: String,
    pub psk: [u8; 32],
    pub role: Role,
    pub exp: i64,
}

impl Drop for ParsedOffer {
    fn drop(&mut self) {
        self.token.zeroize();
        self.psk.zeroize();
    }
}

impl std::fmt::Debug for ParsedOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ParsedOffer(..)")
    }
}

/// What a code says, without its secrets (`inspect_pairing_code`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferInfo {
    pub host_name: String,
    pub host_id: String,
    pub role: Role,
    pub addresses: Vec<String>,
    pub port: u16,
    pub expires_at: i64,
}

/// Reads an offer for display: the same checks as pairing, nothing is
/// contacted and the token and PSK are not part of the answer.
pub fn inspect(text: &str, now: i64, tuning: &Tuning) -> Result<OfferInfo, String> {
    let p = parse(text, now, tuning)?;
    Ok(OfferInfo {
        host_name: p.host_name.clone(),
        host_id: p.host_id.clone(),
        role: p.role,
        addresses: p.addresses.iter().map(|a| a.to_string()).collect(),
        port: p.port,
        expires_at: p.exp,
    })
}

const BAD: &str = "This pairing code is not valid";

/// Parses and checks an offer: scheme and version, shape, expiry, that every
/// address is a tailnet address (loopback too with the test switch) and the
/// port is in range, and that the host id belongs to the host key.
pub fn parse(text: &str, now: i64, tuning: &Tuning) -> Result<ParsedOffer, String> {
    let text: String = text.split_whitespace().collect();
    if text.len() > MAX_OFFER_TEXT {
        return Err(BAD.into());
    }
    if let Some(rest) = text.strip_prefix("mydl") {
        // mydl<N>:
        if let Some((n, _)) = rest.split_once(':') {
            if let Ok(n) = n.parse::<u32>() {
                if n > 1 {
                    return Err(MSG_OLDER.into());
                }
            }
        }
    }
    let body = text.strip_prefix(PREFIX).ok_or(BAD)?;
    let json = unb64(body).ok_or(BAD)?;
    let o: Offer = serde_json::from_slice(&json).map_err(|_| BAD.to_string())?;
    if o.v > 1 {
        return Err(MSG_OLDER.into());
    }
    if o.v != 1 {
        return Err(BAD.into());
    }
    if o.exp <= now {
        return Err("This pairing code has expired".into());
    }
    if o.port < 1024 {
        return Err(BAD.into());
    }
    if o.addresses.is_empty() || o.addresses.len() > 8 {
        return Err(BAD.into());
    }
    let mut addresses = vec![];
    for a in &o.addresses {
        let ip: IpAddr = a.parse().map_err(|_| BAD.to_string())?;
        if !crate::net::bindable(&ip, tuning) {
            return Err("This pairing code names an address outside the tailnet".into());
        }
        addresses.push(ip);
    }
    let host_key: [u8; 32] = unb64(&o.host_key)
        .and_then(|v| v.try_into().ok())
        .ok_or(BAD)?;
    if !is_device_id(&o.host) || device_id(&host_key) != o.host {
        return Err(BAD.into());
    }
    let psk: [u8; 32] = unb64(&o.psk).and_then(|v| v.try_into().ok()).ok_or(BAD)?;
    if !crate::identity::token_ok(&o.token) {
        return Err(BAD.into());
    }
    Ok(ParsedOffer {
        host_id: o.host.clone(),
        host_key,
        host_name: clean_name(&o.host_name),
        addresses,
        port: o.port,
        token: o.token.clone(),
        psk,
        role: o.role,
        exp: o.exp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::DeviceKeys;
    use crate::util::rand_bytes;

    fn offer(addr: &str, exp: i64, v: u32) -> (Offer, DeviceKeys) {
        let k = DeviceKeys::generate();
        (
            Offer {
                v,
                host: k.device_id(),
                host_key: b64(k.public()),
                host_name: "Desk".into(),
                addresses: vec![addr.into()],
                port: 47822,
                token: b64(&rand_bytes::<32>()),
                psk: b64(&rand_bytes::<32>()),
                role: Role::Full,
                exp,
            },
            k,
        )
    }

    #[test]
    fn round_trip_and_checks() {
        let t = Tuning::default();
        let (o, _) = offer("100.64.1.2", 2000, 1);
        let p = parse(&o.encode(), 1000, &t).unwrap();
        assert_eq!(p.port, 47822);
        assert_eq!(p.role, Role::Full);
        assert!(parse(&o.encode(), 2000, &t)
            .unwrap_err()
            .contains("expired"));
        let (o, _) = offer("192.168.1.2", 2000, 1);
        assert!(parse(&o.encode(), 1000, &t).is_err());
        let (o, _) = offer("127.0.0.1", 2000, 1);
        assert!(parse(&o.encode(), 1000, &t).is_err());
        let lb = Tuning {
            allow_loopback: true,
            ..Tuning::default()
        };
        assert!(parse(&o.encode(), 1000, &lb).is_ok());
        let (o, _) = offer("100.64.1.2", 2000, 2);
        assert_eq!(parse(&o.encode(), 1000, &t).unwrap_err(), MSG_OLDER);
        let (mut o, _) = offer("100.64.1.2", 2000, 1);
        o.host = DeviceKeys::generate().device_id();
        assert!(parse(&o.encode(), 1000, &t).is_err());
        assert!(parse("hello", 0, &t).is_err());
    }

    #[test]
    fn errors_and_debug_never_contain_the_offer() {
        let t = Tuning::default();
        let (o, _) = offer("100.64.1.2", 500, 1);
        let text = o.encode();
        let e = parse(&text, 1000, &t).unwrap_err();
        assert!(!e.contains(&o.token) && !e.contains(&o.psk) && !e.contains(&text));
        assert_eq!(format!("{o:?}"), "Offer(..)");
    }
}
