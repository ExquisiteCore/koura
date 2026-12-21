use std::fmt;

use aes::cipher::block_padding::Pkcs7;
use aes_gcm::{
    Aes128Gcm, Aes256Gcm, Nonce,
    aead::{Aead, Generate, KeyInit},
};
use bytes::{Bytes, BytesMut};
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use thiserror::Error;

#[derive(Clone, Copy)]
pub enum AesKey<'a> {
    Aes128(&'a [u8; 16]),
    Aes256(&'a [u8; 32]),
}

impl fmt::Debug for AesKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aes128(_) => f.write_str("AesKey::Aes128([REDACTED])"),
            Self::Aes256(_) => f.write_str("AesKey::Aes256([REDACTED])"),
        }
    }
}

impl<'a> AesKey<'a> {
    pub fn from_slice(key: &'a [u8]) -> Result<Self, AesError> {
        match key.len() {
            16 => Ok(Self::Aes128(key.try_into().unwrap())),
            32 => Ok(Self::Aes256(key.try_into().unwrap())),
            len => Err(AesError::WrongKeySize(len)),
        }
    }

    pub fn as_slice(&self) -> &'a [u8] {
        match self {
            Self::Aes128(k) => k.as_slice(),
            Self::Aes256(k) => k.as_slice(),
        }
    }
}

impl<'a> From<&'a [u8; 16]> for AesKey<'a> {
    fn from(key: &'a [u8; 16]) -> Self {
        Self::Aes128(key)
    }
}

impl<'a> From<&'a [u8; 32]> for AesKey<'a> {
    fn from(key: &'a [u8; 32]) -> Self {
        Self::Aes256(key)
    }
}

impl<'a> TryFrom<&'a [u8]> for AesKey<'a> {
    type Error = AesError;

    fn try_from(key: &'a [u8]) -> Result<Self, Self::Error> {
        Self::from_slice(key)
    }
}

#[derive(Debug, Error)]
pub enum AesError {
    #[error("wrong key size: {0}")]
    WrongKeySize(usize),

    #[error("wrong nonce size: {0}")]
    WrongNonceSize(usize),

    #[error("ciphertext too short: {0}")]
    CiphertextTooShort(usize),

    #[error("aes-gcm error")]
    Gcm(#[from] aes_gcm::Error),

    #[error("cbc unpad error")]
    CbcUnpad(#[from] aes::cipher::block_padding::Error),
}

pub fn aes_gcm_encrypt(plaintext: &[u8], key: AesKey<'_>) -> Result<Bytes, AesError> {
    match key {
        AesKey::Aes128(k) => _aes_gcm_encrypt(Aes128Gcm::new(k.into()), plaintext),
        AesKey::Aes256(k) => _aes_gcm_encrypt(Aes256Gcm::new(k.into()), plaintext),
    }
}

fn _aes_gcm_encrypt<C>(cipher: C, plaintext: &[u8]) -> Result<Bytes, AesError>
where
    C: Aead,
{
    let nonce = Nonce::<C::NonceSize>::generate();
    let ciphertext = cipher.encrypt(&nonce, plaintext)?;
    let mut result = BytesMut::with_capacity(nonce.len() + ciphertext.len());
    result.extend_from_slice(&nonce);
    result.extend_from_slice(ciphertext.as_slice());
    Ok(Bytes::from(result))
}

pub fn aes_gcm_decrypt(ciphertext: &[u8], key: AesKey<'_>) -> Result<Bytes, AesError> {
    match key {
        AesKey::Aes128(k) => _aes_gcm_decrypt(Aes128Gcm::new(k.into()), ciphertext),
        AesKey::Aes256(k) => _aes_gcm_decrypt(Aes256Gcm::new(k.into()), ciphertext),
    }
}

fn _aes_gcm_decrypt<C>(cipher: C, ciphertext: &[u8]) -> Result<Bytes, AesError>
where
    C: Aead,
{
    if ciphertext.len() < 12 + 16 {
        return Err(AesError::CiphertextTooShort(ciphertext.len()));
    };
    let nonce = Nonce::<C::NonceSize>::try_from(&ciphertext[..12])
        .map_err(|_| AesError::WrongNonceSize(12))?;
    let ciphertext = &ciphertext[12..];
    let plaintext = cipher.decrypt(&nonce, ciphertext)?;
    Ok(Bytes::from(plaintext))
}

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

pub fn aes_cbc_encrypt(plaintext: &[u8], key: AesKey<'_>, iv: &[u8; 16]) -> Bytes {
    match key {
        AesKey::Aes128(k) => _aes_cbc_encrypt(Aes128CbcEnc::new(k.into(), iv.into()), plaintext),
        AesKey::Aes256(k) => _aes_cbc_encrypt(Aes256CbcEnc::new(k.into(), iv.into()), plaintext),
    }
}

fn _aes_cbc_encrypt<C>(cipher: C, plaintext: &[u8]) -> Bytes
where
    C: BlockModeEncrypt,
{
    let ciphertext = cipher.encrypt_padded_vec::<Pkcs7>(plaintext);
    Bytes::from(ciphertext)
}

pub fn aes_cbc_decrypt(
    ciphertext: &[u8],
    key: AesKey<'_>,
    iv: &[u8; 16],
) -> Result<Bytes, AesError> {
    match key {
        AesKey::Aes128(k) => _aes_cbc_decrypt(Aes128CbcDec::new(k.into(), iv.into()), ciphertext),
        AesKey::Aes256(k) => _aes_cbc_decrypt(Aes256CbcDec::new(k.into(), iv.into()), ciphertext),
    }
}

fn _aes_cbc_decrypt<C>(cipher: C, ciphertext: &[u8]) -> Result<Bytes, AesError>
where
    C: BlockModeDecrypt,
{
    let plaintext = cipher.decrypt_padded_vec::<Pkcs7>(ciphertext)?;
    Ok(Bytes::from(plaintext))
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_aes_gcm() {
        let plaintext = b"hello world";
        let key = AesKey::Aes128(b"1234567812345678");
        let ciphertext = aes_gcm_encrypt(plaintext.as_slice(), key).unwrap();
        let plaintext_ = aes_gcm_decrypt(ciphertext.as_ref(), key).unwrap();
        assert_eq!(plaintext, plaintext_.as_ref());
    }

    #[test]
    fn test_aes_gcm_decrypt() {
        let ciphertext = hex::decode(
            "44764a596129fb1e3e8ce6be7dee545175579fc3064ca7cb41f258010398601f7ea6e2199be6bc",
        )
        .unwrap();
        let key = AesKey::Aes128(b"1234567812345678");
        let plaintext = aes_gcm_decrypt(ciphertext.as_slice(), key).unwrap();
        assert_eq!(plaintext.as_ref(), b"hello world");
    }

    #[test]
    fn test_aes_cbc_encrypt() {
        let plaintext = b"hello world";
        let key = AesKey::Aes128(b"1234567812345678");
        let iv = b"1234567812345678";
        let ciphertext = aes_cbc_encrypt(plaintext, key, iv);
        assert_eq!(hex::encode(ciphertext), "6b64a9337ee7bd562d067547a275fceb");
    }

    #[test]
    fn test_aes_cbc_decrypt() {
        let ciphertext = hex::decode("1f18af426983fa1852e56a1d9e20164a").unwrap();
        let key = AesKey::Aes128(b"8765432187654321");
        let iv = b"1234567812345678";
        let plaintext = aes_cbc_decrypt(ciphertext.as_slice(), key, iv).unwrap();
        assert_eq!(plaintext.as_ref(), b"hello world");
    }
}
