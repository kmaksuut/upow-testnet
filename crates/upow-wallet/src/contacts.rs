//! Network-scoped local address book with strict Bech32m validation and duplicate detection.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::address::{decode_owner_address, encode_owner_address, AddressError, AddressNetwork};

#[derive(Debug, Error)]
pub enum ContactError {
    #[error("address book I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("address book JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid address: {0}")]
    Address(#[from] AddressError),
    #[error("contact label must be 1..=64 printable characters")]
    InvalidLabel,
    #[error("address already exists under label '{0}'")]
    DuplicateAddress(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContactEntry {
    pub id: String,
    pub network: String,
    pub label: String,
    pub address: String,
    pub owner_hex: String,
    pub note: Option<String>,
    pub updated_unix: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AddressBook {
    pub contacts: Vec<ContactEntry>,
}

impl AddressBook {
    pub fn load_or_empty(path: &Path) -> Result<Self, ContactError> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(raw.trim_start_matches('\u{feff}'))?)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), ContactError> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let bytes = serde_json::to_vec_pretty(self)?;
        let mut tmp = NamedTempFile::new_in(parent)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| ContactError::Io(e.error))?;
        Ok(())
    }

    pub fn upsert(
        &mut self,
        network: AddressNetwork,
        id: Option<String>,
        label: &str,
        address: &str,
        note: Option<String>,
        now_unix: u64,
    ) -> Result<ContactEntry, ContactError> {
        let lbl = label.trim();
        if lbl.is_empty() || lbl.len() > 64 || lbl.chars().any(|c| c.is_control()) {
            return Err(ContactError::InvalidLabel);
        }
        let owner = decode_owner_address(network, address.trim())?;
        let canon = encode_owner_address(network, &owner)?;
        let net_s = network.hrp_str().to_string();
        let eid = id.unwrap_or_else(|| format!("c-{}-{}", now_unix, &owner.to_hex()[..8]));
        if let Some(dup) = self
            .contacts
            .iter()
            .find(|c| c.network == net_s && c.address == canon && c.id != eid)
        {
            return Err(ContactError::DuplicateAddress(dup.label.clone()));
        }
        let entry = ContactEntry {
            id: eid.clone(),
            network: net_s,
            label: lbl.to_string(),
            address: canon,
            owner_hex: owner.to_hex(),
            note: note.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            updated_unix: now_unix,
        };
        if let Some(pos) = self.contacts.iter().position(|c| c.id == eid) {
            self.contacts[pos] = entry.clone();
        } else {
            self.contacts.push(entry.clone());
        }
        self.contacts.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
        Ok(entry)
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.contacts.len();
        self.contacts.retain(|c| c.id != id);
        self.contacts.len() != before
    }
}
