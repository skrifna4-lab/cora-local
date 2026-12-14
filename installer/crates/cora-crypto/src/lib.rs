pub mod fingerprint;
pub mod license;

pub use fingerprint::{extract_drive_letter, get_disk_device_info, get_pc_device_info, BindMode, DeviceInfo};
pub use license::{open_license, read_license_mode, seal_license, sha256_file, LicensePayload};

use hmac::Hmac;
use pbkdf2::pbkdf2;
use sha2::Sha256;

const PASSWORD_SALT_HEX: &str = "9aadae6d8b7352157cea68addc3123e4";
const PASSWORD_HASH_HEX: &str = "e1c27cdfc11b992270779f94dcf54f5f0b7b5f04b663c28672093eb680aa56a6";
const PASSWORD_ROUNDS: u32 = 100_000;

pub fn verify_password(input: &str) -> bool {
    let Ok(salt) = hex::decode(PASSWORD_SALT_HEX) else {
        return false;
    };
    let Ok(expected) = hex::decode(PASSWORD_HASH_HEX) else {
        return false;
    };
    let mut derived = [0u8; 32];
    if pbkdf2::<Hmac<Sha256>>(input.trim().as_bytes(), &salt, PASSWORD_ROUNDS, &mut derived).is_err() {
        return false;
    }
    if expected.len() != derived.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (a, b) in derived.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_password_verification() {
        assert!(!verify_password("wrong-password"));
        assert!(!verify_password("invalid-case-test"));
        assert!(!verify_password(""));
        let expected_hash = hex::decode(PASSWORD_HASH_HEX).unwrap();
        assert_eq!(expected_hash.len(), 32);
    }

    #[test]
    fn test_license_seal_open_and_tamper() {
        let payload = LicensePayload {
            mode: "usb".into(),
            device_label: "D: (Kingston)".into(),
            installed_at: "2026-12-13T20:30:00Z".into(),
            vsix_sha256: "abc123".into(),
            version: "1.0.3".into(),
        };
        let sealed = seal_license(BindMode::Usb, "fp-usb-device-1", &payload).unwrap();
        let opened = open_license(&sealed, |m| {
            assert_eq!(m, BindMode::Usb);
            Ok("fp-usb-device-1".to_string())
        })
        .unwrap();
        assert_eq!(opened.device_label, "D: (Kingston)");

        // Wrong fingerprint must fail
        let wrong_fp = open_license(&sealed, |_| Ok("fp-other-usb".to_string()));
        assert!(wrong_fp.is_err());

        // Tampered byte must fail
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        assert!(open_license(&tampered, |_| Ok("fp-usb-device-1".to_string())).is_err());
    }
}
