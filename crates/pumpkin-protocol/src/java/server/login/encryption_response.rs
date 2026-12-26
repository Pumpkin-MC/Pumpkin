use pumpkin_util::version::JavaMinecraftVersion;

use crate::java::client::login::X509_XDH_PUBLIC_KEY_MAX_SIZE;
use crate::{MultiVersionJavaPacket, ReadingError, ServerPacket, ser::NetworkReadExt};

pub const KEY_EXCHANGE_SIGNATURE_SIZE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
//#[java_packet(KEY)]
pub enum SEncryptionResponse {
    Rsa {
        shared_secret: Box<[u8]>,
        verify_token: Box<[u8]>,
    },
    KeyExchange {
        client_key: Box<[u8]>,
        signature: [u8; KEY_EXCHANGE_SIGNATURE_SIZE],
    },
}

impl MultiVersionJavaPacket for SEncryptionResponse {
    fn to_id(_version: JavaMinecraftVersion) -> i32 {
        1
    }
}

impl<'a> ServerPacket<'a> for SEncryptionResponse {
    fn read(mut read: &mut &'a [u8], version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        if *version >= JavaMinecraftVersion::V_26_4 {
            let length = read.get_var_int()?.0 as usize;
            if length > X509_XDH_PUBLIC_KEY_MAX_SIZE {
                return Err(ReadingError::TooLarge("client_key".into()));
            }
            let mut client_key = vec![0u8; length];
            read.read_bytes_to_buf(&mut client_key)?;
            let mut signature = [0u8; KEY_EXCHANGE_SIGNATURE_SIZE];
            read.read_bytes_to_buf(&mut signature)?;
            return Ok(Self::KeyExchange {
                client_key: client_key.into_boxed_slice(),
                signature,
            });
        }
        let shared_secret = read_encryption_buffer(&mut read, *version)?;
        let verify_token = if version >= &JavaMinecraftVersion::V_1_19
            && version < &JavaMinecraftVersion::V_1_19_3
        {
            let has_verify_token = read.get_bool()?;
            if has_verify_token {
                read_encryption_buffer(&mut read, *version)?
            } else {
                let _salt = read.get_i64_be()?;
                let _signature = read_encryption_buffer(&mut read, *version)?;
                Box::new([])
            }
        } else {
            read_encryption_buffer(&mut read, *version)?
        };
        Ok(Self::Rsa {
            shared_secret,
            verify_token,
        })
    }
}

impl crate::ClientPacket for SEncryptionResponse {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        use crate::ser::NetworkWriteExt;
        let (shared_secret, verify_token) = match self {
            Self::KeyExchange {
                client_key,
                signature,
            } => {
                write.write_var_int(&crate::VarInt(client_key.len() as i32))?;
                write.write_all(client_key)?;
                write.write_all(signature)?;
                return Ok(());
            }
            Self::Rsa {
                shared_secret,
                verify_token,
            } => (shared_secret, verify_token),
        };
        if *version <= JavaMinecraftVersion::V_1_7_6 {
            write.write_i16_be(shared_secret.len() as i16)?;
            write.write_all(shared_secret)?;
            write.write_i16_be(verify_token.len() as i16)?;
            write.write_all(verify_token)?;
            return Ok(());
        }
        write.write_var_int(&crate::VarInt(shared_secret.len() as i32))?;
        write.write_all(shared_secret)?;
        if version >= &JavaMinecraftVersion::V_1_19 && version < &JavaMinecraftVersion::V_1_19_3 {
            write.write_bool(true)?;
        }
        write.write_var_int(&crate::VarInt(verify_token.len() as i32))?;
        write.write_all(verify_token)?;
        Ok(())
    }
}

fn read_encryption_buffer(
    read: &mut impl NetworkReadExt,
    version: JavaMinecraftVersion,
) -> Result<Box<[u8]>, ReadingError> {
    let length = if version <= JavaMinecraftVersion::V_1_7_6 {
        let len = read.get_i16_be()?;
        if len < 0 {
            return Err(ReadingError::Message(
                "Key was smaller than nothing! Weird key!".into(),
            ));
        }
        len as usize
    } else {
        read.get_var_int()?.0 as usize
    };
    if length > 256 {
        return Err(ReadingError::Message("Encryption payload too large".into()));
    }
    let mut data = vec![0u8; length];
    read.read_bytes_to_buf(&mut data)?;
    Ok(data.into_boxed_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_26_4_key_exchange() {
        let mut bytes = vec![2, 0xAA, 0xBB];
        bytes.extend_from_slice(&[7; KEY_EXCHANGE_SIGNATURE_SIZE]);
        let packet =
            SEncryptionResponse::read(&mut bytes.as_slice(), &JavaMinecraftVersion::V_26_4)
                .unwrap();
        assert_eq!(
            packet,
            SEncryptionResponse::KeyExchange {
                client_key: Box::new([0xAA, 0xBB]),
                signature: [7; KEY_EXCHANGE_SIGNATURE_SIZE],
            }
        );
    }

    #[test]
    fn rejects_oversized_26_4_key() {
        let mut bytes = vec![129, 1];
        bytes.extend_from_slice(&[0; 129 + KEY_EXCHANGE_SIGNATURE_SIZE]);
        assert!(
            SEncryptionResponse::read(&mut bytes.as_slice(), &JavaMinecraftVersion::V_26_4)
                .is_err()
        );
    }

    #[test]
    fn has_verify_token_flag_only_in_1_19_to_1_19_2() {
        let expected = SEncryptionResponse::Rsa {
            shared_secret: Box::new([1, 2]),
            verify_token: Box::new([3, 4]),
        };
        let plain = [2, 1, 2, 2, 3, 4];
        let flagged = [2, 1, 2, 1, 2, 3, 4];
        for (version, bytes) in [
            (JavaMinecraftVersion::V_1_18_2, &plain[..]),
            (JavaMinecraftVersion::V_1_19, &flagged[..]),
            (JavaMinecraftVersion::V_1_19_1, &flagged[..]),
            (JavaMinecraftVersion::V_1_19_3, &plain[..]),
            (JavaMinecraftVersion::V_1_20, &plain[..]),
            (JavaMinecraftVersion::V_1_20_2, &plain[..]),
        ] {
            let mut read = bytes;
            assert_eq!(
                SEncryptionResponse::read(&mut read, &version).unwrap(),
                expected,
                "{version:?}"
            );
            assert!(read.is_empty(), "{version:?}");
            let mut written = Vec::new();
            crate::ClientPacket::write_packet_data(&expected, &mut written, &version).unwrap();
            assert_eq!(written, bytes, "{version:?}");
        }
    }
}
