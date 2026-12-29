//! The public release contains a signed description of one specific binary.
//! Verify the original bytes before trusting even the version number.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const PUBLIC_KEY: &str = "qnFEEtqFoGavFw+evenfC7Udpmpi1WCXwH6mFI3/z5o=";
const INVALID: &str = "Invalid Windows update manifest.";
const SIGNATURE: &str = "The Windows update signature could not be verified.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    app: String,
    target: String,
    pub version: String,
    pub length: usize,
    sha256: String,
}

fn version(text: &str) -> Result<[u32; 3], String> {
    let mut parts = text.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next().ok_or(INVALID)?;
        *number = part.parse().map_err(|_| INVALID)?;
        if number.to_string() != part {
            return Err(INVALID.into());
        }
    }
    if parts.next().is_some() {
        return Err(INVALID.into());
    }
    Ok(numbers)
}

pub(super) fn check(raw: &[u8]) -> Result<Option<Release>, String> {
    let key = STANDARD.decode(PUBLIC_KEY).map_err(|_| SIGNATURE)?;
    verify(raw, &key, env!("CARGO_PKG_VERSION"))
}

fn verify(raw: &[u8], key: &[u8], installed: &str) -> Result<Option<Release>, String> {
    let envelope: Envelope = serde_json::from_slice(raw).map_err(|_| INVALID)?;
    let bytes = STANDARD.decode(envelope.payload).map_err(|_| INVALID)?;
    let signature = STANDARD.decode(envelope.signature).map_err(|_| SIGNATURE)?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&bytes, &signature)
        .map_err(|_| SIGNATURE)?;
    let release: Release = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if release.app != "dev.audio-recorder.app"
        || release.target != "x86_64-pc-windows-msvc"
        || !(1..=256 * 1024 * 1024).contains(&release.length)
        || release.sha256.len() != 64
        || !release
            .sha256
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(INVALID.into());
    }
    Ok((version(&release.version)? > version(installed)?).then_some(release))
}

impl Release {
    pub fn path(&self) -> String {
        format!("download/v{0}/audio-recorder-{0}-windows-x64.exe", self.version)
    }

    pub fn validate(&self, bytes: &[u8]) -> Result<(), String> {
        if self.length != bytes.len() || format!("{:x}", Sha256::digest(bytes)) != self.sha256 {
            return Err("The download does not match the signed release. Your app is unchanged.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};
    use serde_json::{Value, json};

    fn fixture() -> Value {
        json!({"app":"dev.audio-recorder.app","target":"x86_64-pc-windows-msvc",
               "version":"0.10.0","length":4,"sha256":format!("{:x}", Sha256::digest(b"test"))})
    }

    fn signed(data: &Value) -> (Vec<u8>, Vec<u8>) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[23; 32]).expect("test key");
        let body = data.to_string();
        let raw = json!({"payload": STANDARD.encode(&body),
                         "signature": STANDARD.encode(key.sign(body.as_bytes()).as_ref())});
        (raw.to_string().into_bytes(), key.public_key().as_ref().to_vec())
    }

    #[test]
    fn only_a_newer_signed_version_and_its_exact_binary_are_accepted() {
        let (raw, key) = signed(&fixture());
        let release = verify(&raw, &key, "0.9.9").expect("signed").expect("newer");
        assert_eq!(release.path(), "download/v0.10.0/audio-recorder-0.10.0-windows-x64.exe");
        assert!(release.validate(b"test").is_ok());
        assert!(release.validate(b"test!").is_err());
        assert!(release.validate(b"Test").is_err());
        for installed in ["0.10.0", "1.0.0"] {
            assert!(verify(&raw, &key, installed).expect("signed").is_none());
        }
        assert!(check(&raw).is_err());
        let mut envelope: Value = serde_json::from_slice(&raw).expect("envelope");
        envelope["payload"] = json!(STANDARD.encode(format!("{} ", fixture())));
        assert!(verify(envelope.to_string().as_bytes(), &key, "0.1.0").is_err());
    }

    #[test]
    fn reject_other_apps_architectures_and_noncanonical_versions() {
        for (field, value) in [
            ("app", json!("other")),
            ("target", json!("aarch64-pc-windows-msvc")),
            ("version", json!("0.10.0/../x")),
            ("version", json!("0.10.00")),
            ("version", json!("0.10")),
            ("length", json!(0)),
            ("length", json!(268_435_457)),
            ("sha256", json!("oops")),
            ("url", json!("another mirror")),
        ] {
            let mut data = fixture();
            data[field] = value;
            let (raw, key) = signed(&data);
            assert!(verify(&raw, &key, "0.1.0").is_err());
        }
    }
}
