use ed25519_dalek::{Signature, Signer, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tracing::warn;
use wasm_encoder::{CustomSection, Encode};
use wasmparser::{Parser, Payload};

pub const WASM_SIGNATURE_SECTION: &str = "wasm_signature";
pub const PUMPKIN_METADATA_SECTION: &str = "pumpkin.metadata";
pub const PUMPKIN_MARKET_PUBLIC_KEY_URL: &str =
    "https://market.pumpkinmc.org/api/v1/rest/public-key";
pub const MARKET_PUBLIC_KEY_ALGORITHM: &str = "Ed25519";

static MARKET_PUBLIC_KEY_CACHE: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PumpkinMetadata {
    pub marketplace_url: String,
    pub plugin_id: i64,
    pub plugin_name: String,
    pub version: String,
    pub dev_id: i64,
    pub dev_name: String,
    pub is_paid: bool,
    pub user_id: i64,
    pub license_key: Option<String>,
    pub issued_at: String,
}

/// Standard W3C Wasm-Sign signature envelope structure
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WasmSignatureEnvelope {
    pub version: u8,
    pub algorithm: String,
    pub public_key_hex: String,
    pub signature_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_signature_hex: Option<String>,
}

/// Builds a canonical, deterministic byte representation of `PumpkinMetadata` for Ed25519 signing.
#[must_use]
pub fn canonical_metadata_bytes(meta: &PumpkinMetadata) -> Vec<u8> {
    let clean_issued_at = meta
        .issued_at
        .split('#')
        .next()
        .unwrap_or(meta.issued_at.as_str());
    format!(
        "pumpkin_meta_v1|url={}|plugin_id={}|name={}|ver={}|dev_id={}|dev_name={}|paid={}|user_id={}|lic={}|issued={}",
        meta.marketplace_url,
        meta.plugin_id,
        meta.plugin_name,
        meta.version,
        meta.dev_id,
        meta.dev_name,
        meta.is_paid,
        meta.user_id,
        meta.license_key.as_deref().unwrap_or(""),
        clean_issued_at,
    )
    .into_bytes()
}

/// Keypair manager for Ed25519 signing and verification.
pub struct KeyManager {
    signing_key: ed25519_dalek::SigningKey,
}

impl KeyManager {
    /// Loads or generates an Ed25519 keypair from a 32-byte secret hex.
    #[must_use]
    pub fn new(secret_hex: &str) -> Self {
        let mut seed = [0u8; 32];
        if let Ok(decoded) = hex::decode(secret_hex)
            && decoded.len() == 32
        {
            seed.copy_from_slice(&decoded);
        }
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        Self { signing_key }
    }

    #[must_use]
    pub fn public_key_hex(&self) -> String {
        hex::encode(self.signing_key.verifying_key().to_bytes())
    }

    /// Sign WASM module using official W3C `wasmsign2::KeyPair` specification.
    #[must_use]
    pub fn sign(&self, data: &[u8]) -> Vec<u8> {
        self.signing_key.sign(data).to_bytes().to_vec()
    }

    /// Signs `PumpkinMetadata` with the marketplace Ed25519 private key.
    #[must_use]
    pub fn sign_metadata(&self, meta: &PumpkinMetadata) -> String {
        let payload = canonical_metadata_bytes(meta);
        hex::encode(self.sign(&payload))
    }
}

fn read_leb128(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        if shift >= 64 {
            return None;
        }
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Some((result, i + 1));
        }
        shift += 7;
    }
    None
}

/// Strips any existing `pumpkin.metadata` and `wasm_signature` sections from a WASM binary.
pub fn strip_pumpkin_sections(wasm_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut last_valid_end = wasm_bytes.len();
    let parser = Parser::new(0);

    for payload in parser.parse_all(wasm_bytes) {
        match payload {
            Ok(Payload::Version { ref range, .. }) => {
                last_valid_end = range.end as usize;
            }
            Ok(Payload::CustomSection(cs)) => {
                if cs.name() == PUMPKIN_METADATA_SECTION
                    || cs.name() == WASM_SIGNATURE_SECTION
                    || cs.name() == "pumpkin.signature"
                {
                } else {
                    last_valid_end = cs.range().end as usize;
                }
            }
            Ok(p) => {
                if let Some((_, range)) = p.as_section() {
                    last_valid_end = range.end as usize;
                }
            }
            Err(_) => {
                // Stopped parsing due to unparsable trailing bytes (e.g. invalid custom section appended)
                break;
            }
        }
    }

    Ok(wasm_bytes[..last_valid_end].to_vec())
}

/// Injects `pumpkin.metadata` and official `wasm_signature` into a WASM binary using `wasmsign2` standard section structure.
pub fn inject_pumpkin_sections(
    wasm_bytes: &[u8],
    meta: &PumpkinMetadata,
    key_manager: &KeyManager,
) -> Result<Vec<u8>, String> {
    let clean_wasm = strip_pumpkin_sections(wasm_bytes)?;

    let meta_json = serde_json::to_vec(meta).map_err(|e| e.to_string())?;

    let mut sign_payload = Vec::new();
    sign_payload.extend_from_slice(&clean_wasm);
    sign_payload.extend_from_slice(&meta_json);

    let raw_sig = key_manager.sign(&sign_payload);
    let sig_envelope = WasmSignatureEnvelope {
        version: 1,
        algorithm: "Ed25519".into(),
        public_key_hex: key_manager.public_key_hex(),
        signature_hex: hex::encode(&raw_sig),
        metadata_signature_hex: Some(key_manager.sign_metadata(meta)),
    };
    let sig_json = serde_json::to_vec(&sig_envelope).map_err(|e| e.to_string())?;

    let meta_section = CustomSection {
        name: PUMPKIN_METADATA_SECTION.into(),
        data: meta_json.as_slice().into(),
    };

    let sig_section = CustomSection {
        name: WASM_SIGNATURE_SECTION.into(),
        data: sig_json.as_slice().into(),
    };

    let mut out = clean_wasm;
    meta_section.encode(&mut out);
    sig_section.encode(&mut out);

    Ok(out)
}

/// Verification result for inspecting a WASM binary.
#[derive(Debug, Serialize, Deserialize)]
pub struct VerificationResult {
    pub is_valid: bool,
    pub is_signed: bool,
    pub error: Option<String>,
    pub metadata: Option<PumpkinMetadata>,
    pub signature_envelope: Option<WasmSignatureEnvelope>,
    pub public_key_hex: String,
}

/// Fetches public key from market REST API, returning cached key if previously fetched.
///
/// # Errors
///
/// Returns an error if the public key cache lock cannot be acquired, if the HTTP request fails,
/// if the response body cannot be read, or if the returned key is empty, is not valid hex, or
/// does not decode to 32 bytes.
pub fn fetch_market_public_key() -> Result<String, String> {
    let mut guard = MARKET_PUBLIC_KEY_CACHE
        .lock()
        .map_err(|e| format!("Failed to acquire public key cache lock: {e}"))?;

    if let Some(ref cached_key) = *guard {
        return Ok(cached_key.clone());
    }

    let body = if let Ok(handle) = tokio::runtime::Handle::try_current() {
        tokio::task::block_in_place(|| {
            handle.block_on(async {
                let client = pumpkin_auth::client_builder()
                    .user_agent("Pumpkin-MC")
                    .build()
                    .map_err(|e| format!("Failed to build HTTP client: {e}"))?;
                let response = client
                    .get(PUMPKIN_MARKET_PUBLIC_KEY_URL)
                    .send()
                    .await
                    .map_err(|e| format!("Failed to fetch public key from market: {e}"))?;
                response
                    .text()
                    .await
                    .map_err(|e| format!("Failed to read public key response: {e}"))
            })
        })?
    } else {
        tokio::runtime::Runtime::new()
            .map_err(|e| format!("Failed to create runtime: {e}"))?
            .block_on(async {
                let client = pumpkin_auth::client_builder()
                    .user_agent("Pumpkin-MC")
                    .build()
                    .map_err(|e| format!("Failed to build HTTP client: {e}"))?;
                let response = client
                    .get(PUMPKIN_MARKET_PUBLIC_KEY_URL)
                    .send()
                    .await
                    .map_err(|e| format!("Failed to fetch public key from market: {e}"))?;
                response
                    .text()
                    .await
                    .map_err(|e| format!("Failed to read public key response: {e}"))
            })?
    };

    let key = parse_market_public_key(&body)?;
    *guard = Some(key.clone());
    Ok(key)
}

/// Extracts the Ed25519 public key from the market REST response.
///
/// The API returns a JSON object (`{"algorithm":"Ed25519","public_key_hex":"..."}`).
fn parse_market_public_key(body: &str) -> Result<String, String> {
    let serde_json::Value::Object(map) = serde_json::from_str(body)
        .map_err(|e| format!("Public key response is not valid JSON: {e}"))?
    else {
        return Err("Public key response has an unexpected format".into());
    };
    let algorithm = map
        .get("algorithm")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Public key response is missing algorithm".to_string())?;
    if algorithm != MARKET_PUBLIC_KEY_ALGORITHM {
        return Err(format!("Unsupported public key algorithm: {algorithm}"));
    }
    let key = map
        .get("public_key_hex")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Public key response is missing public_key_hex".to_string())?
        .trim()
        .to_string();
    if key.is_empty() {
        return Err("Fetched public key is empty".into());
    }
    let decoded =
        hex::decode(&key).map_err(|e| format!("Fetched public key is not valid hex: {e}"))?;
    if decoded.len() != 32 {
        return Err(format!(
            "Fetched public key has invalid length: expected 32 bytes, got {}",
            decoded.len()
        ));
    }
    Ok(key)
}

/// Verifies a WASM binary's pumpkin custom sections against a public key using `wasmsign2`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn verify_pumpkin_wasm(wasm_bytes: &[u8], public_key_hex: &str) -> VerificationResult {
    let clean_wasm = match strip_pumpkin_sections(wasm_bytes) {
        Ok(w) => w,
        Err(e) => {
            return VerificationResult {
                is_valid: false,
                is_signed: false,
                error: Some(format!("Failed to parse WASM structure: {e}")),
                metadata: None,
                signature_envelope: None,
                public_key_hex: public_key_hex.to_string(),
            };
        }
    };

    let mut metadata_raw: Option<Vec<u8>> = None;
    let mut signature_raw: Option<Vec<u8>> = None;

    let parser = Parser::new(0);
    for payload in parser.parse_all(wasm_bytes) {
        if let Ok(Payload::CustomSection(cs)) = payload {
            if cs.name() == PUMPKIN_METADATA_SECTION {
                metadata_raw = Some(cs.data().to_vec());
            } else if cs.name() == WASM_SIGNATURE_SECTION || cs.name() == "pumpkin.signature" {
                signature_raw = Some(cs.data().to_vec());
            }
        }
    }

    if metadata_raw.is_none() || signature_raw.is_none() {
        let clean_wasm = strip_pumpkin_sections(wasm_bytes).unwrap_or_default();
        if clean_wasm.len() < wasm_bytes.len() {
            let trailing = &wasm_bytes[clean_wasm.len()..];

            let mut cursor = 0;
            while cursor < trailing.len() {
                if trailing[cursor] == 0 {
                    cursor += 1;
                }
                if let Some((section_len, len_bytes)) = read_leb128(&trailing[cursor..]) {
                    cursor += len_bytes;
                    let section_end = cursor + section_len as usize;
                    if section_end <= trailing.len() {
                        let section_data = &trailing[cursor..section_end];
                        if let Some((name_len, name_len_bytes)) = read_leb128(section_data)
                            && let name_start = name_len_bytes
                            && let name_end = name_start + name_len as usize
                            && name_end <= section_data.len()
                            && let Ok(name) =
                                std::str::from_utf8(&section_data[name_start..name_end])
                        {
                            let payload_data = &section_data[name_end..];
                            if name == PUMPKIN_METADATA_SECTION {
                                metadata_raw = Some(payload_data.to_vec());
                            } else if name == WASM_SIGNATURE_SECTION || name == "pumpkin.signature"
                            {
                                signature_raw = Some(payload_data.to_vec());
                            }
                        }
                    }
                    cursor = section_end;
                    continue;
                }
                break;
            }
        }
    }

    let (Some(meta_bytes), Some(sig_bytes)) = (metadata_raw, signature_raw) else {
        return VerificationResult {
            is_valid: false,
            is_signed: false,
            error: Some(
                "WASM does not contain Pumpkin Market metadata or standard wasm_signature custom sections."
                    .into(),
            ),
            metadata: None,
            signature_envelope: None,
            public_key_hex: public_key_hex.to_string(),
        };
    };

    let meta: PumpkinMetadata = match serde_json::from_slice(&meta_bytes) {
        Ok(m) => m,
        Err(e) => {
            return VerificationResult {
                is_valid: false,
                is_signed: true,
                error: Some(format!("Failed to parse pumpkin metadata: {e}")),
                metadata: None,
                signature_envelope: None,
                public_key_hex: public_key_hex.to_string(),
            };
        }
    };

    // Extract signature bytes and optional envelope
    let (raw_sig_bytes, sig_envelope) =
        if let Ok(envelope) = serde_json::from_slice::<WasmSignatureEnvelope>(&sig_bytes) {
            let Ok(sig_b) = hex::decode(&envelope.signature_hex) else {
                return VerificationResult {
                    is_valid: false,
                    is_signed: true,
                    error: Some("Invalid signature hex inside signature envelope.".into()),
                    metadata: Some(meta),
                    signature_envelope: None,
                    public_key_hex: public_key_hex.to_string(),
                };
            };
            (sig_b, Some(envelope))
        } else {
            (sig_bytes, None)
        };

    let mut sign_payload = Vec::new();
    sign_payload.extend_from_slice(&clean_wasm);
    sign_payload.extend_from_slice(&meta_bytes);

    // Always verify against the trusted key. The envelope carries a key of its
    // own, but it travels inside the plugin, so trusting it would let any
    // self-signed plugin pass as signed.
    let target_pub_key = public_key_hex.to_string();

    if target_pub_key.is_empty() {
        return VerificationResult {
            is_valid: false,
            is_signed: true,
            error: Some("No trusted public key available to verify against.".into()),
            metadata: Some(meta),
            signature_envelope: sig_envelope,
            public_key_hex: target_pub_key,
        };
    }

    if let Some(envelope) = sig_envelope.as_ref()
        && !envelope
            .public_key_hex
            .eq_ignore_ascii_case(&target_pub_key)
    {
        return VerificationResult {
            is_valid: false,
            is_signed: true,
            error: Some("Signature was not made with the trusted public key.".into()),
            metadata: Some(meta),
            signature_envelope: sig_envelope,
            public_key_hex: target_pub_key,
        };
    }

    let Ok(pub_key_bytes) = hex::decode(&target_pub_key) else {
        return VerificationResult {
            is_valid: false,
            is_signed: true,
            error: Some("Invalid public key hex format.".into()),
            metadata: Some(meta),
            signature_envelope: sig_envelope,
            public_key_hex: target_pub_key,
        };
    };
    let verifying_key = match VerifyingKey::try_from(pub_key_bytes.as_slice()) {
        Ok(vk) => vk,
        Err(e) => {
            return VerificationResult {
                is_valid: false,
                is_signed: true,
                error: Some(format!("Invalid Ed25519 public key: {e}")),
                metadata: Some(meta),
                signature_envelope: sig_envelope,
                public_key_hex: target_pub_key,
            };
        }
    };

    let signature = match Signature::from_slice(&raw_sig_bytes) {
        Ok(sig) => sig,
        Err(e) => {
            return VerificationResult {
                is_valid: false,
                is_signed: true,
                error: Some(format!("Invalid signature bytes: {e}")),
                metadata: Some(meta),
                signature_envelope: sig_envelope,
                public_key_hex: target_pub_key,
            };
        }
    };

    if let Err(e) = verifying_key.verify(&sign_payload, &signature) {
        VerificationResult {
            is_valid: false,
            is_signed: true,
            error: Some(format!("Signature verification failed: {e}")),
            metadata: Some(meta),
            signature_envelope: sig_envelope,
            public_key_hex: target_pub_key,
        }
    } else {
        let mut verified_meta = meta;
        if !verified_meta.issued_at.contains('#')
            && let Some(ref env) = sig_envelope
        {
            let sig_proof = env
                .metadata_signature_hex
                .as_deref()
                .unwrap_or(&env.signature_hex);
            if !sig_proof.is_empty() {
                verified_meta.issued_at = format!("{}#{}", verified_meta.issued_at, sig_proof);
            }
        }
        VerificationResult {
            is_valid: true,
            is_signed: true,
            error: None,
            metadata: Some(verified_meta),
            signature_envelope: sig_envelope,
            public_key_hex: target_pub_key,
        }
    }
}

/// Verifies a WASM plugin binary and logs appropriate warnings if unsigned or invalid.
pub fn verify_wasm_plugin(wasm_bytes: &[u8], path_str: &str) -> VerificationResult {
    let result = verify_with_market_key(wasm_bytes);

    if !result.is_signed {
        warn!(
            "Plugin '{}' is unsigned. Unsigned plugins may come from untrusted sources.",
            path_str
        );
    } else if !result.is_valid {
        warn!(
            "Plugin '{}' signature verification failed: {}",
            path_str,
            result.error.as_deref().unwrap_or("Unknown error")
        );
    }

    result
}

/// Checks if a WASM plugin binary has a valid signature.
#[must_use]
pub fn is_wasm_signed(wasm_bytes: &[u8]) -> bool {
    let result = verify_with_market_key(wasm_bytes);
    result.is_signed && result.is_valid
}

/// Verifies a WASM binary, fetching the market key only for signed plugins.
fn verify_with_market_key(wasm_bytes: &[u8]) -> VerificationResult {
    let result = verify_pumpkin_wasm(wasm_bytes, "");
    if result.is_signed {
        let public_key = fetch_market_public_key().unwrap_or_default();
        return verify_pumpkin_wasm(wasm_bytes, &public_key);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn market_public_key_caching() {
        {
            let mut guard = MARKET_PUBLIC_KEY_CACHE.lock().unwrap();
            *guard = Some("cached_test_key_12345".to_string());
        };

        let key = fetch_market_public_key().expect("Should return cached key");
        assert_eq!(key, "cached_test_key_12345");

        {
            let mut guard = MARKET_PUBLIC_KEY_CACHE.lock().unwrap();
            *guard = None;
        };
    }

    #[test]
    fn parses_market_public_key_response() {
        let key = "714d50b42cc7c56dabf1fa88735974bc333fe1b5b692e9896222928e09710ff4";
        let object = format!(r#"{{"algorithm":"Ed25519","public_key_hex":"{key}"}}"#);
        assert_eq!(parse_market_public_key(&object), Ok(key.to_string()));
        assert!(
            parse_market_public_key(&format!(
                r#"{{"algorithm":"RSA","public_key_hex":"{key}"}}"#
            ))
            .is_err()
        );
        assert!(parse_market_public_key(&format!(r#"{{"public_key_hex":"{key}"}}"#)).is_err());
        assert!(parse_market_public_key(key).is_err());
        assert!(parse_market_public_key(r#"{"algorithm":"Ed25519"}"#).is_err());
        assert!(
            parse_market_public_key(r#"{"algorithm":"Ed25519","public_key_hex":"   "}"#).is_err()
        );
        assert!(parse_market_public_key("   ").is_err());
        assert!(
            parse_market_public_key(r#"{"algorithm":"Ed25519","public_key_hex":"not-hex"}"#)
                .is_err()
        );
        assert!(
            parse_market_public_key(r#"{"algorithm":"Ed25519","public_key_hex":"abcd"}"#).is_err()
        );
        assert!(
            parse_market_public_key(
                r#"{"algorithm":"Ed25519","public_key_hex":"714d50b42cc7c56dabf"}"#
            )
            .is_err()
        );
    }

    fn test_metadata() -> PumpkinMetadata {
        PumpkinMetadata {
            marketplace_url: "https://example.invalid".into(),
            plugin_id: 1,
            plugin_name: "test".into(),
            version: "1.0.0".into(),
            dev_id: 1,
            dev_name: "dev".into(),
            is_paid: false,
            user_id: 1,
            license_key: None,
            issued_at: "1970-01-01T00:00:00Z".into(),
        }
    }

    // The signature envelope carries a public key, but it ships inside the
    // plugin. Verifying against it would let anyone sign their own plugin and
    // have it accepted where only marketplace plugins are allowed.
    #[test]
    fn plugin_signed_with_another_key_is_rejected() {
        let trusted = KeyManager::new(&hex::encode([1u8; 32]));
        let attacker = KeyManager::new(&hex::encode([2u8; 32]));

        let empty_module = b"\0asm\x01\0\0\0";
        let plugin = inject_pumpkin_sections(empty_module, &test_metadata(), &attacker)
            .expect("injecting sections should succeed");

        let result = verify_pumpkin_wasm(&plugin, &trusted.public_key_hex());

        assert!(result.is_signed, "the plugin does carry a signature");
        assert!(
            !result.is_valid,
            "a plugin signed with a key other than the trusted one must not verify"
        );
    }

    #[test]
    fn plugin_signed_with_the_trusted_key_is_accepted() {
        let trusted = KeyManager::new(&hex::encode([1u8; 32]));

        let empty_module = b"\0asm\x01\0\0\0";
        let plugin = inject_pumpkin_sections(empty_module, &test_metadata(), &trusted)
            .expect("injecting sections should succeed");

        let result = verify_pumpkin_wasm(&plugin, &trusted.public_key_hex());

        assert!(result.is_valid, "{:?}", result.error);
    }
}
