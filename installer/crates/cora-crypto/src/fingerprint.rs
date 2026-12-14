use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;
use wmi::{COMLibrary, Variant, WMIConnection};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BindMode {
    Pc = 1,
    Usb = 2,
}

impl BindMode {
    pub fn as_byte(self) -> u8 {
        match self {
            BindMode::Pc => 1,
            BindMode::Usb => 2,
        }
    }

    pub fn from_byte(b: u8) -> Result<Self> {
        match b {
            1 => Ok(BindMode::Pc),
            2 => Ok(BindMode::Usb),
            _ => Err(anyhow!("Modo de licencia desconocido: {b}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BindMode::Pc => "pc",
            BindMode::Usb => "usb",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub mode: BindMode,
    pub fingerprint: String,
    pub label: String,
    pub is_removable: bool,
    pub drive_letter: Option<String>,
}

fn variant_to_string(v: &Variant) -> String {
    match v {
        Variant::String(s) => s.trim().to_string(),
        Variant::I1(n) => n.to_string(),
        Variant::I2(n) => n.to_string(),
        Variant::I4(n) => n.to_string(),
        Variant::I8(n) => n.to_string(),
        Variant::UI1(n) => n.to_string(),
        Variant::UI2(n) => n.to_string(),
        Variant::UI4(n) => n.to_string(),
        Variant::UI8(n) => n.to_string(),
        _ => String::new(),
    }
}

fn query_first_field(conn: &WMIConnection, wql: &str, field: &str) -> String {
    let rows: Vec<HashMap<String, Variant>> = match conn.raw_query(wql) {
        Ok(r) => r,
        Err(_) => return String::new(),
    };
    for row in rows {
        if let Some(val) = row.get(field) {
            let s = variant_to_string(val);
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

fn read_machine_guid() -> String {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok(key) = hklm.open_subkey(r"SOFTWARE\Microsoft\Cryptography") {
        if let Ok(val) = key.get_value::<String, _>("MachineGuid") {
            return val.trim().to_string();
        }
    }
    String::new()
}

pub fn get_pc_device_info() -> Result<DeviceInfo> {
    std::thread::spawn(|| -> Result<DeviceInfo> {
        let com = COMLibrary::new().map_err(|e| anyhow!("Error COM WMI: {e}"))?;
        let conn = WMIConnection::new(com).map_err(|e| anyhow!("Error WMI CIMV2: {e}"))?;

        let uuid = query_first_field(&conn, "SELECT UUID FROM Win32_ComputerSystemProduct", "UUID");
        let board = query_first_field(&conn, "SELECT SerialNumber FROM Win32_BaseBoard", "SerialNumber");
        let cpu = query_first_field(&conn, "SELECT ProcessorId FROM Win32_Processor", "ProcessorId");
        let guid = read_machine_guid();

        if uuid.is_empty() && board.is_empty() && cpu.is_empty() && guid.is_empty() {
            return Err(anyhow!("No se pudo leer ningun identificador fisico de la PC."));
        }

        let canonical = format!(
            "PC|{}|{}|{}|{}",
            uuid.trim().to_ascii_uppercase(),
            board.trim().to_ascii_uppercase(),
            cpu.trim().to_ascii_uppercase(),
            guid.trim().to_ascii_uppercase()
        );
        let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
        let short_id = if !uuid.is_empty() {
            uuid.chars().take(13).collect::<String>()
        } else {
            digest.chars().take(12).collect::<String>()
        };

        Ok(DeviceInfo {
            mode: BindMode::Pc,
            fingerprint: digest,
            label: format!("PC ({short_id})"),
            is_removable: false,
            drive_letter: None,
        })
    })
    .join()
    .map_err(|_| anyhow!("Fallo inesperado consultando hardware de PC"))?
}

pub fn extract_drive_letter(path: &Path) -> Result<String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let s = abs.to_string_lossy();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        Ok(format!("{}:", (bytes[0] as char).to_ascii_uppercase()))
    } else {
        Err(anyhow!("La ruta no tiene una letra de unidad local valida: {trimmed}"))
    }
}

fn normalize_pnp_id(pnp: &str) -> String {
    let t = pnp.trim().to_ascii_uppercase();
    if let Some(pos) = t.rfind('&') {
        let suffix = &t[pos + 1..];
        if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()) {
            return t[..pos].to_string();
        }
    }
    t
}

pub fn get_disk_device_info(path: &Path) -> Result<DeviceInfo> {
    let drive_letter = extract_drive_letter(path)?;
    let drive_for_thread = drive_letter.clone();

    std::thread::spawn(move || -> Result<DeviceInfo> {
        let com = COMLibrary::new().map_err(|e| anyhow!("Error COM WMI: {e}"))?;
        let conn = WMIConnection::new(com).map_err(|e| anyhow!("Error WMI CIMV2: {e}"))?;

        let part_wql = format!(
            "ASSOCIATORS OF {{Win32_LogicalDisk.DeviceID='{}'}} WHERE AssocClass = Win32_LogicalDiskToPartition",
            drive_for_thread
        );
        let part_rows: Vec<HashMap<String, Variant>> = conn
            .raw_query(&part_wql)
            .with_context(|| format!("No se encontro particion para la unidad {drive_for_thread}"))?;

        let part_id = part_rows
            .iter()
            .filter_map(|r| r.get("DeviceID").map(variant_to_string))
            .find(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("No se pudo resolver la particion de {drive_for_thread}"))?;

        let escaped_part = part_id.replace('\'', "\\'");
        let disk_wql = format!(
            "ASSOCIATORS OF {{Win32_DiskPartition.DeviceID='{}'}} WHERE AssocClass = Win32_DiskDriveToDiskPartition",
            escaped_part
        );
        let disk_rows: Vec<HashMap<String, Variant>> = conn
            .raw_query(&disk_wql)
            .with_context(|| format!("No se pudo resolver el disco fisico de {drive_for_thread}"))?;

        let disk = disk_rows
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("No se encontro Win32_DiskDrive para {drive_for_thread}"))?;

        let interface_type = disk.get("InterfaceType").map(variant_to_string).unwrap_or_default();
        let model = disk.get("Model").map(variant_to_string).unwrap_or_default();
        let serial = disk.get("SerialNumber").map(variant_to_string).unwrap_or_default();
        let pnp = disk.get("PNPDeviceID").map(variant_to_string).unwrap_or_default();
        let media_type = disk.get("MediaType").map(variant_to_string).unwrap_or_default();

        let norm_pnp = normalize_pnp_id(&pnp);
        if serial.is_empty() && norm_pnp.is_empty() {
            return Err(anyhow!("El dispositivo {drive_for_thread} no expone un serial fisico verificable."));
        }

        let canonical = format!(
            "USB|{}|{}|{}",
            serial.trim().to_ascii_uppercase(),
            norm_pnp,
            model.trim().to_ascii_uppercase()
        );
        let digest = hex::encode(Sha256::digest(canonical.as_bytes()));

        let iface_upper = interface_type.to_ascii_uppercase();
        let media_lower = media_type.to_ascii_lowercase();
        let is_removable = iface_upper == "USB"
            || media_lower.contains("removable")
            || media_lower.contains("external")
            || norm_pnp.starts_with("USBSTOR\\");

        let model_clean = if model.is_empty() { "Unidad" } else { model.trim() };
        let iface_clean = if interface_type.is_empty() { "DISK" } else { interface_type.trim() };

        Ok(DeviceInfo {
            mode: BindMode::Usb,
            fingerprint: digest,
            label: format!("{drive_for_thread} ({model_clean} · {iface_clean})"),
            is_removable,
            drive_letter: Some(drive_for_thread),
        })
    })
    .join()
    .map_err(|_| anyhow!("Fallo inesperado consultando hardware de disco"))?
}
