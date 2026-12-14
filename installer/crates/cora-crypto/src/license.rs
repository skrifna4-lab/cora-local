use crate::fingerprint::BindMode;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, Context, Result};
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

const LICENSE_MAGIC: &[u8; 5] = b"CORA2";
const LICENSE_HEADER_LEN: usize = 22; // 5 magic + 1 mode + 16 salt
const LICENSE_NONCE_LEN: usize = 12;
const LICENSE_KDF_ROUNDS: u32 = 100_000;
const LICENSE_MASTER_APP_KEY: &[u8] = b"CORA-LOCAL-SKRIFNA-AES256-GCM-V2-SEAL";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicensePayload {
    pub mode: String,
    pub device_label: String,
    pub installed_at: String,
    pub vsix_sha256: String,
    pub version: String,
}

fn derive_license_key(mode: BindMode, fingerprint: &str, salt: &[u8; 16]) -> Result<[u8; 32]> {
    let mut ikm = Vec::with_capacity(LICENSE_MASTER_APP_KEY.len() + fingerprint.len() + 8);
    ikm.extend_from_slice(LICENSE_MASTER_APP_KEY);
    ikm.push(b'|');
    ikm.extend_from_slice(mode.as_str().as_bytes());
    ikm.push(b'|');
    ikm.extend_from_slice(fingerprint.as_bytes());

    let mut key = [0u8; 32];
    pbkdf2::<Hmac<Sha256>>(&ikm, salt, LICENSE_KDF_ROUNDS, &mut key)
        .map_err(|_| anyhow!("Error derivando clave de licencia"))?;
    Ok(key)
}

pub fn seal_license(mode: BindMode, fingerprint: &str, payload: &LicensePayload) -> Result<Vec<u8>> {
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; LICENSE_NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    let key = derive_license_key(mode, fingerprint, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| anyhow!("Error inicializando cifrador AES-256-GCM"))?;

    let mut header = Vec::with_capacity(LICENSE_HEADER_LEN);
    header.extend_from_slice(LICENSE_MAGIC);
    header.push(mode.as_byte());
    header.extend_from_slice(&salt);

    let plaintext = serde_json::to_vec(payload).context("Serializando payload de licencia")?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: &plaintext,
                aad: &header,
            },
        )
        .map_err(|_| anyhow!("Error cifrando licencia"))?;

    let mut out = Vec::with_capacity(LICENSE_HEADER_LEN + LICENSE_NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub fn read_license_mode(bytes: &[u8]) -> Result<BindMode> {
    if bytes.len() < LICENSE_HEADER_LEN + LICENSE_NONCE_LEN + 16 {
        return Err(anyhow!("Archivo de licencia truncado o invalido."));
    }
    if &bytes[0..5] != LICENSE_MAGIC {
        return Err(anyhow!("Formato de licencia no reconocido."));
    }
    BindMode::from_byte(bytes[5])
}

pub fn open_license<F>(bytes: &[u8], resolve_fingerprint: F) -> Result<LicensePayload>
where
    F: FnOnce(BindMode) -> Result<String>,
{
    let mode = read_license_mode(bytes)?;
    let header = &bytes[0..LICENSE_HEADER_LEN];
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&bytes[6..22]);
    let nonce = Nonce::from_slice(&bytes[22..34]);
    let ciphertext = &bytes[34..];

    let fingerprint = resolve_fingerprint(mode)?;
    let key = derive_license_key(mode, &fingerprint, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| anyhow!("Error inicializando descifrador AES-256-GCM"))?;

    let plaintext = cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad: header,
            },
        )
        .map_err(|_| {
            anyhow!("Licencia invalida o vinculada a otro dispositivo (hardware no coincide).")
        })?;

    let payload: LicensePayload = serde_json::from_slice(&plaintext)
        .context("Payload de licencia corrupto tras descifrado")?;
    Ok(payload)
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("Abriendo {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
