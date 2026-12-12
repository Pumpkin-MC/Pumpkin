use data_encoding::BASE32HEX_NOPAD;
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use pumpkin_util::random::{RandomImpl, legacy_rand::LegacyRand};
use sha2::Sha256;
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

use crate::net::EncryptionError;

type HmacSha256 = Hmac<Sha256>;

pub const SERVER_NAME: &str = "server";

const SALT: [i64; 3] = [
    3_195_254_534_265_565_831,
    8_302_438_179_253_405_948,
    6_794_457_759_077_931_664,
];

const DIGEST_SEPARATOR: u8 = b'+';

/// Length of the authentication digest prefix sent to the session server.
const AUTH_DIGEST_LENGTH: usize = 25;

/// DER prefix of an X.509 `SubjectPublicKeyInfo` for an X25519 key, as Java's `getEncoded` writes it.
const X509_X25519_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];
const X509_X25519_LENGTH: usize = X509_X25519_PREFIX.len() + 32;

fn encode_x509(key: &[u8; 32]) -> [u8; X509_X25519_LENGTH] {
    let mut encoded = [0; X509_X25519_LENGTH];
    encoded[..X509_X25519_PREFIX.len()].copy_from_slice(&X509_X25519_PREFIX);
    encoded[X509_X25519_PREFIX.len()..].copy_from_slice(key);
    encoded
}

fn decode_x509(encoded: &[u8]) -> Option<[u8; 32]> {
    encoded
        .strip_prefix(X509_X25519_PREFIX.as_slice())?
        .try_into()
        .ok()
}

#[derive(Clone, Copy)]
pub struct SessionCommonInfo {
    pub protocol_version: i32,
    pub salt: i64,
    pub authentication_requested: bool,
}

pub struct SessionKeyExchange {
    pub common_info: SessionCommonInfo,
    private_key: [u8; 32],
    public_key: [u8; X509_X25519_LENGTH],
}

impl SessionKeyExchange {
    #[must_use]
    pub fn new_server_side(protocol_version: i32, authentication_requested: bool) -> Self {
        Self::from_private_key(
            rand::random(),
            SessionCommonInfo {
                protocol_version,
                salt: rand::random(),
                authentication_requested,
            },
        )
    }

    fn from_private_key(private_key: [u8; 32], common_info: SessionCommonInfo) -> Self {
        Self {
            common_info,
            private_key,
            public_key: encode_x509(&x25519(private_key, X25519_BASEPOINT_BYTES)),
        }
    }

    #[must_use]
    pub const fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    pub fn create_session_keys(
        &self,
        client_key: &[u8],
        client_name: &str,
    ) -> Result<SessionKeys, EncryptionError> {
        let client_point = decode_x509(client_key).ok_or(EncryptionError::InvalidClientKey)?;
        let shared_secret = x25519(self.private_key, client_point);
        if shared_secret == [0; 32] {
            return Err(EncryptionError::InvalidClientKey);
        }

        let mut salt = Vec::with_capacity(8 * (1 + SALT.len()));
        salt.extend_from_slice(&self.common_info.salt.to_be_bytes());
        for part in SALT {
            salt.extend_from_slice(&part.to_be_bytes());
        }
        let hkdf = Hkdf::<Sha256>::new(Some(&salt), &shared_secret);
        let auth_params = format!("a={SERVER_NAME};b={client_name}");
        let connection_params = format!(
            "{auth_params};protocol={}",
            self.common_info.protocol_version
        );
        let expand = |label: &str, params: &str, out: &mut [u8]| {
            hkdf.expand(format!("{label};{params}").as_bytes(), out)
                .map_err(|_| EncryptionError::FailedDecrypt)
        };

        let mut keys = SessionKeys {
            common_info: self.common_info,
            server_key: self.public_key,
            client_key: encode_x509(&client_point),
            client_name: client_name.to_owned(),
            stream_a_to_b: [0; 16],
            stream_b_to_a: [0; 16],
            auth_signature: [0; 32],
            integrity_signature: [0; 32],
        };
        expand("a_to_b", &connection_params, &mut keys.stream_a_to_b)?;
        expand("b_to_a", &connection_params, &mut keys.stream_b_to_a)?;
        expand("authenticate", &auth_params, &mut keys.auth_signature)?;
        expand("verify", &auth_params, &mut keys.integrity_signature)?;
        Ok(keys)
    }
}

pub struct SessionKeys {
    common_info: SessionCommonInfo,
    server_key: [u8; X509_X25519_LENGTH],
    client_key: [u8; X509_X25519_LENGTH],
    client_name: String,
    stream_a_to_b: [u8; 16],
    stream_b_to_a: [u8; 16],
    auth_signature: [u8; 32],
    integrity_signature: [u8; 32],
}

pub struct StreamKeys {
    pub inbound_key: [u8; 16],
    pub inbound_iv: [u8; 16],
    pub outbound_key: [u8; 16],
    pub outbound_iv: [u8; 16],
}

impl StreamKeys {
    #[must_use]
    pub const fn from_shared_secret(secret: [u8; 16]) -> Self {
        Self {
            inbound_key: secret,
            inbound_iv: secret,
            outbound_key: secret,
            outbound_iv: secret,
        }
    }
}

impl SessionKeys {
    fn mac(key: &[u8]) -> Result<HmacSha256, EncryptionError> {
        <HmacSha256 as KeyInit>::new_from_slice(key).map_err(|_| EncryptionError::FailedDecrypt)
    }

    pub fn verify_integrity(&self, signature: &[u8]) -> Result<(), EncryptionError> {
        let info = &self.common_info;
        let mut mac = Self::mac(&self.integrity_signature)?;
        mac.update(&info.protocol_version.to_be_bytes());
        mac.update(&[DIGEST_SEPARATOR]);
        mac.update(&info.salt.to_be_bytes());
        mac.update(&[DIGEST_SEPARATOR]);
        mac.update(&[if info.authentication_requested { 1 } else { 2 }]);
        mac.update(&[DIGEST_SEPARATOR]);
        mac.update(SERVER_NAME.as_bytes());
        mac.update(&[DIGEST_SEPARATOR]);
        mac.update(&self.server_key);
        mac.update(&[DIGEST_SEPARATOR]);
        mac.update(self.client_name.as_bytes());
        mac.update(&[DIGEST_SEPARATOR]);
        mac.update(&self.client_key);
        mac.verify_slice(signature)
            .map_err(|_| EncryptionError::SignatureMismatch)
    }

    pub fn keys_authentication_digest(&self) -> Result<String, EncryptionError> {
        let mut mac = Self::mac(&self.auth_signature)?;
        mac.update(&self.server_key);
        mac.update(&[DIGEST_SEPARATOR]);
        mac.update(&self.client_key);
        Ok(BASE32HEX_NOPAD.encode(&mac.finalize().into_bytes()[..AUTH_DIGEST_LENGTH]))
    }

    #[must_use]
    pub fn stream_keys(&self, signature: &[u8]) -> StreamKeys {
        let seed = signature.iter().fold(1i32, |hash, &byte| {
            hash.wrapping_mul(31).wrapping_add(i32::from(byte as i8))
        });
        let mut random = LegacyRand::from_seed(i64::from(seed) as u64);
        let server_to_client = next_iv(&mut random);
        let client_to_server = next_iv(&mut random);
        StreamKeys {
            inbound_key: self.stream_b_to_a,
            inbound_iv: client_to_server,
            outbound_key: self.stream_a_to_b,
            outbound_iv: server_to_client,
        }
    }
}

fn next_iv(random: &mut LegacyRand) -> [u8; 16] {
    let mut iv = [0; 16];
    for chunk in iv.chunks_mut(4) {
        let value = random.next_i32();
        for (i, byte) in chunk.iter_mut().enumerate() {
            *byte = (value >> (8 * i)) as u8;
        }
    }
    iv
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scalar bytes `start + 7 * i`.
    fn scalar(start: u8) -> [u8; 32] {
        std::array::from_fn(|i| start.wrapping_add(7 * i as u8))
    }

    /// Vectors from vanilla `SessionKeyExchange`, with the server key from
    /// `scalar(1)`, the client key from `scalar(100)` and the client named "Notch".
    #[test]
    fn matches_vanilla_key_exchange() {
        let server = SessionKeyExchange::from_private_key(
            scalar(1),
            SessionCommonInfo {
                protocol_version: 1_073_742_172,
                salt: -1_234_567_890_123_456_789,
                authentication_requested: true,
            },
        );
        assert_eq!(
            hex::encode(server.public_key()),
            "302a300506032b656e032100c8feca81be196cdf2cadeabf13c4903d7632dce4955aa68b6e5d9adef54e2616"
        );
        let client_key = encode_x509(&x25519(scalar(100), X25519_BASEPOINT_BYTES));
        assert_eq!(
            hex::encode(client_key),
            "302a300506032b656e032100a2ce93c64b85e78a62d23d888e41770269b04dc5565edd1db54030ae3781ef6e"
        );

        let keys = server.create_session_keys(&client_key, "Notch").unwrap();
        let signature =
            hex::decode("82ea16ffafb1811ca20f4b538fb4ed09e5ecd670eaccbf41f3b7eb474e229804")
                .unwrap();
        keys.verify_integrity(&signature).unwrap();
        assert!(keys.verify_integrity(&[0; 32]).is_err());
        assert_eq!(
            keys.keys_authentication_digest().unwrap(),
            "TF46N7AVRJ5PNOUJONAKO5PN3BP7JGB3UTQMBK7S"
        );

        let stream = keys.stream_keys(&signature);
        assert_eq!(
            hex::encode(stream.outbound_key),
            "2d1ba8e8b5360180709f60ba95ccf2ef"
        );
        assert_eq!(
            hex::encode(stream.inbound_key),
            "6287334e78899d73f835d1c415e7d96d"
        );
        assert_eq!(
            hex::encode(stream.outbound_iv),
            "fdd517036241fcab3999c85e81ece9ab"
        );
        assert_eq!(
            hex::encode(stream.inbound_iv),
            "5f804ddd27d3711f2c67bae3439469e8"
        );
    }

    #[test]
    fn rejects_malformed_and_small_order_keys() {
        let server = SessionKeyExchange::new_server_side(1, false);
        assert!(server.create_session_keys(&[0; 44], "a").is_err());
        assert!(
            server
                .create_session_keys(&encode_x509(&[0; 32]), "a")
                .is_err()
        );
    }
}
