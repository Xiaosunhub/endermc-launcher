//! Persistent storage for third-party (Yggdrasil) accounts, stored as a human-readable
//! JSON file next to the MSA database in the main directory.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A single stored account from a Yggdrasil auth server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAccount {
    /// The Yggdrasil API root URL this account belongs to.
    pub api_root: String,
    /// The profile UUID.
    pub id: Uuid,
    /// The profile name.
    pub name: String,
    /// The current access token.
    pub access_token: String,
    /// The date the account was last refreshed (ISO 8601, just informational).
    pub last_refreshed: Option<String>,
}

/// The root store, saved to `<main-dir>/endermc_accounts.json`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Store {
    /// The client token, generated once and kept forever.
    pub client_token: String,
    #[serde(default)]
    pub accounts: Vec<StoredAccount>,
}

impl Store {

    /// Load the store from the given file, creating a fresh store with a new client
    /// token if the file does not exist.
    pub fn load(file: impl AsRef<Path>) -> Result<(Self, PathBuf), std::io::Error> {
        let path = file.as_ref().to_path_buf();
        if let Ok(content) = std::fs::read_to_string(&path) {
            let store = serde_json::from_str(&content)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
            Ok((store, path))
        } else {
            let store = Store {
                client_token: Uuid::new_v4().to_string(),
                accounts: Vec::new(),
            };
            Ok((store, path))
        }
    }

    /// Save the store to its file, creating the parent directory if needed.
    pub fn save(&self, path: &Path) -> Result<(), std::io::Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        std::fs::write(path, content)
    }

    /// Find a stored account by API root and username (case insensitive).
    pub fn find(&self, api_root: &str, username: &str) -> Option<&StoredAccount> {
        let username_lower = username.to_lowercase();
        self.accounts.iter().find(|account| {
            account.api_root == api_root 
                && account.name.to_lowercase() == username_lower
        })
    }

    /// Find a stored account by API root and profile UUID.
    pub fn find_by_id(&self, api_root: &str, id: Uuid) -> Option<&StoredAccount> {
        self.accounts.iter().find(|account| {
            account.api_root == api_root && account.id == id
        })
    }

    /// Insert or replace an account with the same api_root + id.
    pub fn upsert(&mut self, account: StoredAccount) {
        if let Some(existing) = self.accounts.iter_mut()
            .find(|a| a.api_root == account.api_root && a.id == account.id)
        {
            *existing = account;
        } else {
            self.accounts.push(account);
        }
    }

    /// Remove an account by username, returns true if one was removed.
    pub fn remove_by_name(&mut self, username: &str) -> bool {
        let username_lower = username.to_lowercase();
        let before = self.accounts.len();
        self.accounts.retain(|a| !a.name.to_lowercase().contains(&username_lower));
        self.accounts.len() != before
    }

}
