//! The per-session SMB password: random, url-safe, never stored.

use std::io::Read;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use cryptic_vaults_core::secret::Secret;
use zeroize::Zeroizing;

use crate::config;
use crate::error::Error;

/// The password text for these random bytes: url-safe base64 without padding (24 bytes make 32 characters).
pub fn password_from(bytes: &[u8]) -> Secret {
    Secret::from_string(URL_SAFE_NO_PAD.encode(bytes))
}

/// A fresh password from the system's random source.
pub fn new_password() -> Result<Secret, Error> {
    let mut bytes = Zeroizing::new(vec![0u8; config::SMB_PASSWORD_BYTES]);
    std::fs::File::open(config::SMB_RANDOM_SOURCE)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| Error::io(format!("reading {}", config::SMB_RANDOM_SOURCE), e))?;
    Ok(password_from(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    mod password_from {
        use super::*;

        #[test]
        fn is_url_safe_base64_without_padding() {
            // Arrange
            let bytes = [0xfbu8, 0xff, 0xfe, 0x00, 0x10, 0x83];
            // Act
            let pw = password_from(&bytes);
            // Assert
            assert_eq!(pw.as_bytes(), b"-__-ABCD");
        }

        #[test]
        fn twenty_four_bytes_give_32_characters_of_the_url_safe_alphabet() {
            // Arrange / Act
            let pw = password_from(&[0xff; 24]);
            // Assert
            assert_eq!(pw.as_bytes().len(), 32);
            assert!(pw
                .as_bytes()
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_'));
        }
    }

    mod new_password {
        use super::*;

        #[test]
        fn two_passwords_differ_and_have_the_expected_length() {
            // Arrange / Act
            let a = new_password();
            let b = new_password();
            // Assert
            let (a, b) = (
                a.map(|s| s.as_bytes().to_vec()).unwrap_or_default(),
                b.map(|s| s.as_bytes().to_vec()).unwrap_or_default(),
            );
            assert_eq!((a.len(), b.len()), (32, 32));
            assert_ne!(a, b);
        }
    }
}
