//! Device keys and device ids.

use crate::util::{b64, base32, rand_bytes, unb64};
use blake2::{Blake2s256, Digest};
use curve25519_dalek::montgomery::MontgomeryPoint;
use zeroize::Zeroize;

/// One static X25519 key pair per device.
pub struct DeviceKeys {
    private: [u8; 32],
    public: [u8; 32],
}

impl DeviceKeys {
    pub fn generate() -> DeviceKeys {
        Self::from_private(rand_bytes::<32>())
    }

    pub fn from_private(private: [u8; 32]) -> DeviceKeys {
        let public = MontgomeryPoint::mul_base_clamped(private).to_bytes();
        DeviceKeys { private, public }
    }

    pub fn from_private_b64(s: &str) -> Option<DeviceKeys> {
        let v = unb64(s)?;
        let k: [u8; 32] = v.try_into().ok()?;
        Some(Self::from_private(k))
    }

    pub fn private_b64(&self) -> String {
        b64(&self.private)
    }

    pub(crate) fn private(&self) -> &[u8; 32] {
        &self.private
    }

    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }

    pub fn device_id(&self) -> String {
        device_id(&self.public)
    }
}

impl Drop for DeviceKeys {
    fn drop(&mut self) {
        self.private.zeroize();
    }
}

impl std::fmt::Debug for DeviceKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DeviceKeys({})", self.device_id())
    }
}

/// First 16 bytes of BLAKE2s-256(public key), base32 (26 characters).
pub fn device_id(public: &[u8]) -> String {
    let h = Blake2s256::digest(public);
    base32(&h[..16])
}

pub fn is_device_id(s: &str) -> bool {
    s.len() == 26
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_key_follows_from_private_and_id_has_26_chars() {
        let k = DeviceKeys::generate();
        let again = DeviceKeys::from_private_b64(&k.private_b64()).unwrap();
        assert_eq!(k.public(), again.public());
        assert_eq!(k.device_id().len(), 26);
        assert!(is_device_id(&k.device_id()));
        assert_ne!(DeviceKeys::generate().device_id(), k.device_id());
    }

    #[test]
    fn debug_output_has_no_key_material() {
        let k = DeviceKeys::generate();
        let s = format!("{k:?}");
        assert!(!s.contains(&k.private_b64()));
    }
}
