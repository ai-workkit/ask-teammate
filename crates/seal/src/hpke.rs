//! RFC 9180의 짜임은 `mls-rs-crypto-hpke`가 하고, 곡선과 해시와 암호는 `aws-lc-rs`가 함.
//! 여기서는 둘을 잇기만 함. 규격 그대로라서 다른 구현으로 바꿔도 지난 글을 읽을 수 있음

use crate::Error;
use aws_lc_rs::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{PrivateKey, UnparsedPublicKey, X25519 as CURVE, agree};
use aws_lc_rs::error::{KeyRejected, Unspecified};
use aws_lc_rs::hmac;
use mls_rs_core::crypto::{HpkeCiphertext, HpkePublicKey, HpkeSecretKey};
use mls_rs_core::error::IntoAnyError;
use mls_rs_crypto_hpke::{dhkem::DhKem, hpke::Hpke};
use mls_rs_crypto_traits::{AeadId, AeadType, DhType, KdfId, KdfType, KemId, SamplingMethod};

const KEY: usize = 32;

/// aws-lc-rs가 거절한 것. 까닭은 밖으로 내지 않음
#[derive(Debug)]
struct Refused;

impl IntoAnyError for Refused {}

impl From<Unspecified> for Refused {
    fn from(_: Unspecified) -> Self {
        Self
    }
}

impl From<KeyRejected> for Refused {
    fn from(_: KeyRejected) -> Self {
        Self
    }
}

fn public_bytes(secret: &PrivateKey) -> Result<[u8; KEY], Refused> {
    let public = secret.compute_public_key()?;
    public.as_ref().try_into().map_err(|_| Refused)
}

#[derive(Clone)]
struct X25519;

impl DhType for X25519 {
    type Error = Refused;

    /// 나눈 비밀이 모두 0이 되는 공개 열쇠는 aws-lc-rs가 거절함(RFC 9180의 7.1.4)
    fn dh(&self, secret: &HpkeSecretKey, public: &HpkePublicKey) -> Result<Vec<u8>, Refused> {
        let secret = PrivateKey::from_private_key(&CURVE, secret)?;
        let public = UnparsedPublicKey::new(&CURVE, public);
        agree(&secret, public, Refused, |shared| Ok(shared.to_vec()))
    }

    fn generate(&self) -> Result<(HpkeSecretKey, HpkePublicKey), Refused> {
        let secret = crate::random::<KEY>().map_err(|_| Refused)?.to_vec().into();
        let public = self.to_public(&secret)?;
        Ok((secret, public))
    }

    fn to_public(&self, secret: &HpkeSecretKey) -> Result<HpkePublicKey, Refused> {
        let secret = PrivateKey::from_private_key(&CURVE, secret)?;
        Ok(public_bytes(&secret)?.to_vec().into())
    }

    fn bitmask_for_rejection_sampling(&self) -> SamplingMethod {
        SamplingMethod::HpkeWithoutBitmask
    }

    fn secret_key_size(&self) -> usize {
        KEY
    }

    fn public_key_size(&self) -> usize {
        KEY
    }

    fn public_key_validate(&self, key: &HpkePublicKey) -> Result<(), Refused> {
        if key.len() == KEY {
            Ok(())
        } else {
            Err(Refused)
        }
    }
}

#[derive(Clone)]
struct HkdfSha256;

/// RFC 5869
impl KdfType for HkdfSha256 {
    type Error = Refused;

    fn kdf_id(&self) -> u16 {
        KdfId::HkdfSha256 as u16
    }

    fn extract(&self, salt: &[u8], ikm: &[u8]) -> Result<Vec<u8>, Refused> {
        let salt = hmac::Key::new(hmac::HMAC_SHA256, salt);
        Ok(hmac::sign(&salt, ikm).as_ref().to_vec())
    }

    fn expand(&self, prk: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, Refused> {
        let prk = hmac::Key::new(hmac::HMAC_SHA256, prk);
        let mut out = Vec::new();
        let mut last = Vec::new();
        for n in 1u8..=255 {
            if out.len() >= len {
                break;
            }
            let mut mac = hmac::Context::with_key(&prk);
            mac.update(&last);
            mac.update(info);
            mac.update(&[n]);
            last = mac.sign().as_ref().to_vec();
            out.extend_from_slice(&last);
        }
        if out.len() < len {
            return Err(Refused);
        }
        out.truncate(len);
        Ok(out)
    }

    fn extract_size(&self) -> usize {
        KdfId::HkdfSha256.extract_size()
    }
}

#[derive(Clone)]
struct ChaCha;

fn cipher(key: &[u8]) -> Result<LessSafeKey, Refused> {
    Ok(LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key)?))
}

impl AeadType for ChaCha {
    type Error = Refused;

    fn aead_id(&self) -> u16 {
        AeadId::Chacha20Poly1305 as u16
    }

    fn seal(
        &self,
        key: &[u8],
        data: &[u8],
        aad: Option<&[u8]>,
        nonce: &[u8],
    ) -> Result<Vec<u8>, Refused> {
        let nonce = Nonce::try_assume_unique_for_key(nonce)?;
        let aad = Aad::from(aad.unwrap_or_default());
        let mut out = data.to_vec();
        cipher(key)?.seal_in_place_append_tag(nonce, aad, &mut out)?;
        Ok(out)
    }

    fn open(
        &self,
        key: &[u8],
        sealed: &[u8],
        aad: Option<&[u8]>,
        nonce: &[u8],
    ) -> Result<Vec<u8>, Refused> {
        let nonce = Nonce::try_assume_unique_for_key(nonce)?;
        let aad = Aad::from(aad.unwrap_or_default());
        let mut out = sealed.to_vec();
        let text = cipher(key)?.open_in_place(nonce, aad, &mut out)?.len();
        out.truncate(text);
        Ok(out)
    }

    fn key_size(&self) -> usize {
        AeadId::Chacha20Poly1305.key_size()
    }

    fn nonce_size(&self) -> usize {
        AeadId::Chacha20Poly1305.nonce_size()
    }
}

fn suite() -> Hpke<DhKem<X25519, HkdfSha256>, HkdfSha256, ChaCha> {
    let kem = KemId::DhKemX25519Sha256;
    let kem = DhKem::new(X25519, HkdfSha256, kem as u16, kem.n_secret());
    Hpke::new(kem, HkdfSha256, Some(ChaCha))
}

pub(crate) fn public_of(secret: &[u8; KEY]) -> Result<[u8; KEY], Error> {
    PrivateKey::from_private_key(&CURVE, secret)
        .map_err(Refused::from)
        .and_then(|secret| public_bytes(&secret))
        .map_err(|_| Error::Key)
}

/// 앞의 32바이트는 이번 글에만 쓴 공개 열쇠, 뒤는 암호문
pub(crate) fn seal(to: &[u8; KEY], info: &[u8], aad: &[u8], text: &[u8]) -> Result<Vec<u8>, Error> {
    let sealed = suite()
        .seal(&to.to_vec().into(), info, None, Some(aad), text)
        .map_err(|_| Error::Sealed)?;
    Ok([sealed.kem_output, sealed.ciphertext].concat())
}

pub(crate) fn open(
    secret: &[u8; KEY],
    public: &[u8; KEY],
    info: &[u8],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Vec<u8>, Error> {
    let (kem_output, ciphertext) = sealed.split_first_chunk::<KEY>().ok_or(Error::Sealed)?;
    let sealed = HpkeCiphertext {
        kem_output: kem_output.to_vec(),
        ciphertext: ciphertext.to_vec(),
    };
    suite()
        .open(
            &sealed,
            &secret.to_vec().into(),
            &public.to_vec().into(),
            info,
            None,
            Some(aad),
        )
        .map(|text| text.to_vec())
        .map_err(|_| Error::Sealed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    /// RFC 9180 부록 A.2.1(DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20Poly1305)의
    /// 첫 암호문. 규격과 다르게 이었으면 열리지 않음
    #[test]
    fn opens_the_rfc_9180_vector() {
        let secret: [u8; 32] =
            bytes("8057991eef8f1f1af18f4a9491d16a1ce333f695d4db8e38da75975c4478e0fb")
                .try_into()
                .unwrap();
        let public: [u8; 32] =
            bytes("4310ee97d88cc1f088a5576c77ab0cf5c3ac797f3d95139c6c84b5429c59662a")
                .try_into()
                .unwrap();
        assert_eq!(public_of(&secret), Ok(public));
        let enc = bytes("1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a");
        let ct = bytes(
            "1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db\
             21993c62ce81883d2dd1b51a28",
        );
        let info = bytes("4f6465206f6e2061204772656369616e2055726e");
        let sealed = [enc, ct].concat();
        let text = open(&secret, &public, &info, &bytes("436f756e742d30"), &sealed).unwrap();
        assert_eq!(text, b"Beauty is truth, truth beauty");
        assert_eq!(
            open(&secret, &public, &info, &bytes("436f756e742d31"), &sealed),
            Err(Error::Sealed)
        );
    }

    /// RFC 5869 부록 A.1. 지금의 묶음은 한 블록(32바이트)까지만 꺼내 위의 시험 값으로는 둘째
    /// 블록을 보지 못함
    #[test]
    fn derives_more_than_one_block_like_rfc_5869() {
        let prk = HkdfSha256
            .extract(&bytes("000102030405060708090a0b0c"), &[0x0b; 22])
            .unwrap();
        let info = bytes("f0f1f2f3f4f5f6f7f8f9");
        assert_eq!(
            HkdfSha256.expand(&prk, &info, 42).unwrap(),
            bytes(
                "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf\
                 34007208d5b887185865"
            )
        );
    }

    /// 나눈 비밀이 늘 0이 되는 공개 열쇠로는 봉하지 않음
    #[test]
    fn refuses_a_small_order_key() {
        assert_eq!(seal(&[0; 32], b"", b"", b"x"), Err(Error::Sealed));
    }

    #[test]
    fn refuses_a_short_envelope() {
        let secret = [7; 32];
        let public = public_of(&secret).unwrap();
        for len in [0, 31, 32, 47] {
            assert_eq!(
                open(&secret, &public, b"", b"", &vec![9; len]),
                Err(Error::Sealed)
            );
        }
    }
}
