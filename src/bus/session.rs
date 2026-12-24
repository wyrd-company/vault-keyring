//! Sessions: how a secret is encoded on its way over the bus. The Secret
//! Service specification defines both algorithms, `plain` and
//! `dh-ietf1024-sha256-aes128-cbc-pkcs7`.

use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use hkdf::Hkdf;
use num_bigint_dig::BigUint;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::item::Secret;

pub const PLAIN: &str = "plain";
pub const DH: &str = "dh-ietf1024-sha256-aes128-cbc-pkcs7";

/// The second Oakley group of RFC 2409, section 6.2.
const PRIME: &[u8] = b"FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF";
const PRIME_BYTES: usize = 128;
const BLOCK: usize = 16;

/// The key of a session, or none for a `plain` one.
pub enum Session {
    Plain,
    Encrypted(Zeroizing<[u8; BLOCK]>),
}

impl Session {
    /// Agrees on a key with a client, given its public key. Returns the
    /// session and the public key to answer with, or `None` when the client's
    /// is not one.
    pub fn agree(their_public: &[u8]) -> Option<(Session, Vec<u8>)> {
        let private = BigUint::from_bytes_be(random::<PRIME_BYTES>().as_slice());
        agree_with(&private, their_public)
    }

    /// A secret in the form it travels in: the parameters and the value.
    pub fn encode(&self, secret: &Secret) -> (Vec<u8>, Vec<u8>) {
        match self {
            Session::Plain => (Vec::new(), secret.expose().to_vec()),
            Session::Encrypted(key) => {
                let iv = *random::<BLOCK>();
                let value = cbc::Encryptor::<Aes128>::new(&(**key).into(), &iv.into()).encrypt_padded_vec::<Pkcs7>(secret.expose());
                (iv.to_vec(), value)
            }
        }
    }

    /// The secret in a value that a client sent, or `None` when it was not
    /// encoded for this session.
    pub fn decode(&self, parameters: &[u8], value: &[u8]) -> Option<Secret> {
        match self {
            Session::Plain => Some(Secret::new(value.to_vec())),
            Session::Encrypted(key) => {
                let iv: [u8; BLOCK] = parameters.try_into().ok()?;
                let secret = cbc::Decryptor::<Aes128>::new(&(**key).into(), &iv.into()).decrypt_padded_vec::<Pkcs7>(value).ok()?;
                Some(Secret::new(secret))
            }
        }
    }
}

fn agree_with(private: &BigUint, their_public: &[u8]) -> Option<(Session, Vec<u8>)> {
    let prime = BigUint::parse_bytes(PRIME, 16).expect("a fixed number");
    let theirs = BigUint::from_bytes_be(their_public);
    let one = BigUint::from(1u8);
    // 0, 1 and p - 1 would make a key that anyone can guess.
    if theirs <= one || theirs >= &prime - &one {
        return None;
    }
    let public = BigUint::from(2u8).modpow(private, &prime);
    let shared = padded(&theirs.modpow(private, &prime));
    let mut key = Zeroizing::new([0; BLOCK]);
    Hkdf::<Sha256>::new(None, shared.as_slice()).expand(&[], key.as_mut_slice()).expect("16 bytes is a valid length");
    Some((Session::Encrypted(key), padded(&public).to_vec()))
}

/// A number as big-endian bytes, as long as the prime.
fn padded(number: &BigUint) -> Zeroizing<[u8; PRIME_BYTES]> {
    let bytes = Zeroizing::new(number.to_bytes_be());
    let mut padded = Zeroizing::new([0; PRIME_BYTES]);
    padded[PRIME_BYTES - bytes.len()..].copy_from_slice(&bytes);
    padded
}

pub fn random<const N: usize>() -> Zeroizing<[u8; N]> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::fill(bytes.as_mut_slice()).expect("the operating system supplies random bytes");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_agree_on_a_key_and_read_each_other() {
        let (_, client_public) = agree_with(&BigUint::from(12345u32), &[5]).unwrap();
        let (service, service_public) = Session::agree(&client_public).unwrap();
        let (client, _) = agree_with(&BigUint::from(12345u32), &service_public).unwrap();
        for text in ["", "a login", "exactly 16 bytes"] {
            let secret = Secret::new(text.as_bytes().to_vec());
            let (iv, value) = service.encode(&secret);
            assert_ne!(value, text.as_bytes());
            assert_eq!(client.decode(&iv, &value), Some(secret));
        }
    }

    #[test]
    fn a_guessable_public_key_is_refused() {
        let prime = BigUint::parse_bytes(PRIME, 16).unwrap();
        for weak in [BigUint::from(0u8), BigUint::from(1u8), &prime - &BigUint::from(1u8), prime.clone()] {
            assert!(Session::agree(&weak.to_bytes_be()).is_none());
        }
        assert!(Session::agree(&[]).is_none());
    }

    #[test]
    fn a_value_that_was_not_encoded_for_the_session_is_refused() {
        let (session, _) = agree_with(&BigUint::from(12345u32), &[5]).unwrap();
        assert_eq!(session.decode(&[], b"plain text"), None);
        assert_eq!(session.decode(&[0; 16], b"not whole blocks"), None);
    }
}
