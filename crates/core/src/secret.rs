//! Secret bytes: wiped on drop, never copied, never printed.

use std::fmt;

use zeroize::Zeroizing;

/// A passphrase or key. No `Clone`; `Debug` shows neither bytes nor length.
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    pub fn new(bytes: Vec<u8>) -> Self {
        Secret(Zeroizing::new(bytes))
    }

    /// Takes the text's own buffer (no copy is left behind).
    pub fn from_string(text: String) -> Self {
        Secret::new(text.into_bytes())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod debug {
        use super::*;

        #[test]
        fn secret_shows_no_bytes_or_length() {
            // Arrange
            let s = Secret::from_string("hunter2hunter2".to_string());
            // Act
            let shown = format!("{s:?} {s:#?}");
            // Assert
            assert_eq!(shown, "Secret(..) Secret(..)");
        }
    }

    mod as_bytes {
        use super::*;

        #[test]
        fn from_string_returns_the_same_bytes() {
            // Arrange
            let s = Secret::from_string("abc".to_string());
            // Act
            let bytes = s.as_bytes().to_vec();
            // Assert
            assert_eq!(bytes, b"abc");
        }

        #[test]
        fn new_empty_is_empty() {
            // Arrange / Act
            let s = Secret::new(Vec::new());
            // Assert
            assert!(s.is_empty());
        }
    }
}
