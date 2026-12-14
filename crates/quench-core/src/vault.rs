//! Authenticated encryption vault for OS-local credentials and encrypted config sync.
//!
//! Uses pure-Rust PBKDF2-HMAC-SHA256 key derivation + SHA-256 CTR stream encryption +
//! Encrypt-then-MAC (HMAC-SHA256 verified in constant time). Zero C dependencies so every
//! target platform builds cleanly.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::CoreError;
use crate::settings::AppSettings;

/// Envelope format version identifier.
pub const VAULT_FORMAT_VERSION: &str = "quench-vault-v1";
/// Placeholder prefix written into `settings.json` when a key is stored in the local vault.
pub const VAULT_SECRET_PREFIX: &str = "$VAULT:";
const PBKDF2_ROUNDS: u32 = 20_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultEnvelope {
    version: String,
    rounds: u32,
    salt_b64: String,
    nonce_b64: String,
    ciphertext_b64: String,
    mac_hex: String,
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block_key = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block_key[..32].copy_from_slice(&digest);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block_key[i];
        opad[i] ^= block_key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut result = [0u8; 32];
    result.copy_from_slice(&out);
    result
}

fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 64] {
    let mut out = [0u8; 64];
    for block_idx in 1u32..=2 {
        let mut msg = Vec::with_capacity(salt.len() + 4);
        msg.extend_from_slice(salt);
        msg.extend_from_slice(&block_idx.to_be_bytes());
        let mut u = hmac_sha256(password, &msg);
        let mut t = u;
        for _ in 1..rounds {
            u = hmac_sha256(password, &u);
            for j in 0..32 {
                t[j] ^= u[j];
            }
        }
        let start = ((block_idx - 1) * 32) as usize;
        out[start..start + 32].copy_from_slice(&t);
    }
    out
}

fn xor_keystream(enc_key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter = 0u64;
    for chunk in data.chunks(32) {
        let mut hasher = Sha256::new();
        hasher.update(enc_key);
        hasher.update(nonce);
        hasher.update(counter.to_be_bytes());
        let block = hasher.finalize();
        for (i, &b) in chunk.iter().enumerate() {
            out.push(b ^ block[i]);
        }
        counter = counter.wrapping_add(1);
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn random_16_bytes(domain: &[u8]) -> [u8; 16] {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let tid = format!("{:?}", std::thread::current().id());
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(now.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    hasher.update(tid.as_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

/// Encrypts arbitrary UTF-8 plaintext into a tamper-evident JSON vault envelope.
pub fn encrypt_payload(plaintext: &[u8], passphrase: &str) -> Result<String, CoreError> {
    if passphrase.trim().is_empty() {
        return Err(CoreError::Config(
            "encryption passphrase must not be empty".to_string(),
        ));
    }
    let salt = random_16_bytes(b"quench-vault-salt");
    let nonce = random_16_bytes(b"quench-vault-nonce");
    let derived = pbkdf2_hmac_sha256(passphrase.as_bytes(), &salt, PBKDF2_ROUNDS);
    let mut enc_key = [0u8; 32];
    let mut mac_key = [0u8; 32];
    enc_key.copy_from_slice(&derived[..32]);
    mac_key.copy_from_slice(&derived[32..]);

    let ciphertext = xor_keystream(&enc_key, &nonce, plaintext);
    let mut mac_input = Vec::with_capacity(salt.len() + nonce.len() + ciphertext.len() + 16);
    mac_input.extend_from_slice(VAULT_FORMAT_VERSION.as_bytes());
    mac_input.extend_from_slice(&salt);
    mac_input.extend_from_slice(&nonce);
    mac_input.extend_from_slice(&ciphertext);
    let mac = hmac_sha256(&mac_key, &mac_input);

    let env = VaultEnvelope {
        version: VAULT_FORMAT_VERSION.to_string(),
        rounds: PBKDF2_ROUNDS,
        salt_b64: base64::engine::general_purpose::STANDARD.encode(salt),
        nonce_b64: base64::engine::general_purpose::STANDARD.encode(nonce),
        ciphertext_b64: base64::engine::general_purpose::STANDARD.encode(ciphertext),
        mac_hex: hex::encode(mac),
    };
    serde_json::to_string_pretty(&env)
        .map_err(|err| CoreError::Config(format!("failed to encode vault envelope: {err}")))
}

/// Verifies the HMAC tag and decrypts a JSON vault envelope.
pub fn decrypt_payload(envelope_json: &str, passphrase: &str) -> Result<Vec<u8>, CoreError> {
    if passphrase.trim().is_empty() {
        return Err(CoreError::Config(
            "decryption passphrase must not be empty".to_string(),
        ));
    }
    let env: VaultEnvelope = serde_json::from_str(envelope_json)
        .map_err(|err| CoreError::Config(format!("invalid vault envelope: {err}")))?;
    if env.version != VAULT_FORMAT_VERSION {
        return Err(CoreError::Config(format!(
            "unsupported vault version `{}`",
            env.version
        )));
    }
    let salt = base64::engine::general_purpose::STANDARD
        .decode(env.salt_b64.trim())
        .map_err(|_| CoreError::Config("corrupt vault salt".to_string()))?;
    let nonce_vec = base64::engine::general_purpose::STANDARD
        .decode(env.nonce_b64.trim())
        .map_err(|_| CoreError::Config("corrupt vault nonce".to_string()))?;
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(env.ciphertext_b64.trim())
        .map_err(|_| CoreError::Config("corrupt vault ciphertext".to_string()))?;
    let expected_mac = hex::decode(env.mac_hex.trim())
        .map_err(|_| CoreError::Config("corrupt vault MAC".to_string()))?;
    if nonce_vec.len() != 16 {
        return Err(CoreError::Config("invalid vault nonce length".to_string()));
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&nonce_vec);

    let derived = pbkdf2_hmac_sha256(passphrase.as_bytes(), &salt, env.rounds.max(1));
    let mut enc_key = [0u8; 32];
    let mut mac_key = [0u8; 32];
    enc_key.copy_from_slice(&derived[..32]);
    mac_key.copy_from_slice(&derived[32..]);

    let mut mac_input = Vec::with_capacity(salt.len() + nonce.len() + ciphertext.len() + 16);
    mac_input.extend_from_slice(env.version.as_bytes());
    mac_input.extend_from_slice(&salt);
    mac_input.extend_from_slice(&nonce);
    mac_input.extend_from_slice(&ciphertext);
    let actual_mac = hmac_sha256(&mac_key, &mac_input);
    if !constant_time_eq(&actual_mac, &expected_mac) {
        return Err(CoreError::Config(
            "wrong passphrase or tampered vault bundle".to_string(),
        ));
    }

    Ok(xor_keystream(&enc_key, &nonce, &ciphertext))
}

/// Exports `settings` into an encrypted JSON bundle suitable for backup or cross-device sync.
pub fn export_encrypted_settings(
    settings: &AppSettings,
    passphrase: &str,
) -> Result<String, CoreError> {
    let raw = serde_json::to_vec(settings)
        .map_err(|err| CoreError::Config(format!("failed to serialize settings: {err}")))?;
    encrypt_payload(&raw, passphrase)
}

/// Decrypts and parses an encrypted settings bundle.
pub fn import_encrypted_settings(
    bundle_json: &str,
    passphrase: &str,
) -> Result<AppSettings, CoreError> {
    let plain = decrypt_payload(bundle_json, passphrase)?;
    serde_json::from_slice(&plain)
        .map_err(|err| CoreError::Config(format!("failed to parse decrypted settings: {err}")))
}

/// Writes an encrypted settings sync snapshot to `path` (e.g. a cloud-synced folder).
pub fn sync_push_file(
    settings: &AppSettings,
    path: &Path,
    passphrase: &str,
) -> Result<(), CoreError> {
    let bundle = export_encrypted_settings(settings, passphrase)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| {
            CoreError::Config(format!(
                "failed to create sync directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }
    std::fs::write(path, bundle).map_err(|err| {
        CoreError::Config(format!(
            "failed to write encrypted sync file `{}`: {err}",
            path.display()
        ))
    })
}

/// Reads and decrypts a settings sync snapshot from `path`.
pub fn sync_pull_file(path: &Path, passphrase: &str) -> Result<AppSettings, CoreError> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        CoreError::Config(format!(
            "failed to read encrypted sync file `{}`: {err}",
            path.display()
        ))
    })?;
    import_encrypted_settings(&raw, passphrase)
}

/// Local encrypted credential store (`<data_root>/credentials.vault`) keyed by profile/account id.
///
/// Uses a machine+user-bound key so API keys can stay encrypted on disk instead of appearing in
/// plaintext inside `settings.json`.
pub struct CredentialVault {
    path: PathBuf,
    passphrase: String,
}

impl CredentialVault {
    /// Opens a credential vault rooted at `root` (`<root>/credentials.vault`).
    pub fn open(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "quench-user".to_string());
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "quench-host".to_string());
        let passphrase = format!("quench-local-vault::{user}@{host}::{}", root.display());
        Self {
            path: root.join("credentials.vault"),
            passphrase,
        }
    }

    /// Opens the default platform vault in Quench's data directory.
    pub fn default_location() -> Result<Self, CoreError> {
        Ok(Self::open(crate::paths::data_root()?))
    }

    /// Reads all stored `(key_id, secret)` pairs.
    pub fn load_all(&self) -> Result<BTreeMap<String, String>, CoreError> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(err) => {
                return Err(CoreError::Config(format!(
                    "failed to read credential vault `{}`: {err}",
                    self.path.display()
                )));
            }
        };
        let plain = decrypt_payload(&raw, &self.passphrase)?;
        serde_json::from_slice(&plain)
            .map_err(|err| CoreError::Config(format!("failed to parse credential vault: {err}")))
    }

    /// Stores or removes one secret by `key_id` and persists the vault with restricted permissions.
    pub fn set_secret(&self, key_id: &str, secret: &str) -> Result<(), CoreError> {
        let mut map = self.load_all()?;
        if secret.trim().is_empty() {
            map.remove(key_id);
        } else {
            map.insert(key_id.to_string(), secret.to_string());
        }
        let plain = serde_json::to_vec(&map)
            .map_err(|err| CoreError::Config(format!("failed to serialize vault: {err}")))?;
        let bundle = encrypt_payload(&plain, &self.passphrase)?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                CoreError::Config(format!("failed to create `{}`: {err}", parent.display()))
            })?;
        }
        std::fs::write(&self.path, bundle).map_err(|err| {
            CoreError::Config(format!(
                "failed to write credential vault `{}`: {err}",
                self.path.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Resolves any `$VAULT:<id>` placeholder in `settings.profiles[*].api_key`.
    pub fn hydrate_settings(&self, settings: &mut AppSettings) -> Result<(), CoreError> {
        let needs = settings
            .profiles
            .iter()
            .any(|p| p.api_key.starts_with(VAULT_SECRET_PREFIX));
        if !needs {
            return Ok(());
        }
        let map = self.load_all()?;
        for profile in &mut settings.profiles {
            if let Some(key_id) = profile.api_key.strip_prefix(VAULT_SECRET_PREFIX)
                && let Some(secret) = map.get(key_id)
            {
                profile.api_key = secret.clone();
            }
        }
        Ok(())
    }

    /// Moves plaintext profile keys into the encrypted vault, replacing them with `$VAULT:<id>`.
    pub fn seal_settings(&self, settings: &mut AppSettings) -> Result<usize, CoreError> {
        let mut count = 0usize;
        for profile in &mut settings.profiles {
            let trimmed = profile.api_key.trim();
            if trimmed.is_empty() || trimmed.starts_with(VAULT_SECRET_PREFIX) {
                continue;
            }
            self.set_secret(&profile.id, trimmed)?;
            profile.api_key = format!("{VAULT_SECRET_PREFIX}{}", profile.id);
            count += 1;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_settings_round_trip_and_reject_wrong_passphrase_or_tamper() {
        let mut settings = AppSettings {
            profiles: AppSettings::preset_templates(),
            ..AppSettings::default()
        };
        settings.profiles[0].api_key = "sk-super-secret-12345".to_string();

        let bundle = export_encrypted_settings(&settings, "correct horse battery staple")
            .expect("export bundle");
        assert!(
            !bundle.contains("sk-super-secret"),
            "plaintext API key must never appear in encrypted bundle"
        );

        let restored =
            import_encrypted_settings(&bundle, "correct horse battery staple").expect("import");
        assert_eq!(restored, settings);

        assert!(import_encrypted_settings(&bundle, "wrong passphrase").is_err());

        // Tampering with ciphertext must fail HMAC verification.
        let mut value: serde_json::Value = serde_json::from_str(&bundle).unwrap();
        let ct = value["ciphertext_b64"].as_str().unwrap().to_string();
        let flipped = format!(
            "{}{}",
            if ct.starts_with('A') { 'B' } else { 'A' },
            &ct[1..]
        );
        value["ciphertext_b64"] = serde_json::Value::String(flipped);
        let tampered_json = serde_json::to_string(&value).unwrap();
        assert!(import_encrypted_settings(&tampered_json, "correct horse battery staple").is_err());
    }

    #[test]
    fn credential_vault_seals_and_hydrates_profile_keys() {
        let dir = tempfile::tempdir().unwrap();
        let vault = CredentialVault::open(dir.path());
        let mut settings = AppSettings::default();
        let mut profile = AppSettings::preset_templates().remove(0);
        profile.api_key = "sk-vault-key-999".to_string();
        settings.profiles.push(profile);

        let sealed = vault.seal_settings(&mut settings).unwrap();
        assert_eq!(sealed, 1);
        assert_eq!(settings.profiles[0].api_key, "$VAULT:openai");

        vault.hydrate_settings(&mut settings).unwrap();
        assert_eq!(settings.profiles[0].api_key, "sk-vault-key-999");
    }

    #[test]
    fn sync_push_and_pull_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let sync_file = dir.path().join("cloud").join("quench-sync.vault.json");
        let settings = AppSettings {
            editor_command: Some("code -g".to_string()),
            ..AppSettings::default()
        };
        sync_push_file(&settings, &sync_file, "my-sync-pass").unwrap();
        let pulled = sync_pull_file(&sync_file, "my-sync-pass").unwrap();
        assert_eq!(pulled.editor_command.as_deref(), Some("code -g"));
    }
}
