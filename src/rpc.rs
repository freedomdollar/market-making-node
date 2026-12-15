use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// simplewallet with --jwt-secret also rejects every request whose Origin is not the Zano Companion extension
// (src/common/extension_http_origin_verifier.h in the Zano repo), and no flag turns that check off.
const WALLET_ORIGIN: &str = "chrome-extension://akcgnllhhhkcpmlenfpicmcpgfpindlb";

/// How long any one call may take, unless it sets a limit of its own.
const TIMEOUT: Duration = Duration::from_secs(40);

/// The one HTTP client, shared for its connection pool and timeout.
pub static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .build()
        .into()
});

/// The wallet or node answered and turned the call down, so nothing it was asked to do was done. Every other way
/// a call can fail (no answer in time, a broken connection, a reply that cannot be read) leaves that open: the
/// wallet may have sent a transaction whose ID never reached us.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Whether `error` is a call that was turned down, not one whose outcome is unknown.
pub fn refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refused>().is_some()
}

/// JSON-RPC 2.0 call to a Zano daemon or, with `jwt_secret`, to a simplewallet started with that --jwt-secret.
pub fn call(url: &str, method: &str, params: Value, jwt_secret: Option<&str>) -> Result<Value> {
    call_within(TIMEOUT, url, method, params, jwt_secret)
}

/// The same call, given up after `timeout`: for where a slow answer is as good as none.
pub fn call_within(
    timeout: Duration,
    url: &str,
    method: &str,
    params: Value,
    jwt_secret: Option<&str>,
) -> Result<Value> {
    let body = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": params}).to_string();
    let mut request = AGENT
        .post(format!("{}/json_rpc", url.trim_end_matches('/')))
        .config()
        .timeout_global(Some(timeout))
        .build()
        .header("Content-Type", "application/json");
    if let Some(secret) = jwt_secret {
        let exp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 60;
        // header_raw keeps the capital O: simplewallet compares this one header name case-sensitively.
        request = request
            .header_raw("Origin", WALLET_ORIGIN.as_bytes())
            .header(
                "Zano-Access-Token",
                access_token(secret, &body, &random_hex(), exp),
            );
    }
    let mut reply: Value = request
        .send(&body)
        .and_then(|mut response| response.body_mut().read_json())
        .with_context(|| format!("{method} on {url}"))?;
    if !reply["error"].is_null() {
        return Err(Refused(format!("{method} on {url}: {}", reply["error"])).into());
    }
    Ok(reply["result"].take())
}

/// The token simplewallet checks: HS256 over a claim set that binds it to this exact request body. The wallet
/// decodes with the standard base64 alphabet, not the URL-safe one JWT libraries produce, and refuses a reused salt.
fn access_token(secret: &str, body: &str, salt: &str, exp: u64) -> String {
    let b64 = |bytes: &[u8]| STANDARD_NO_PAD.encode(bytes);
    let claims =
        json!({"body_hash": hex(&Sha256::digest(body)), "salt": salt, "exp": exp}).to_string();
    let signed = format!(
        "{}.{}",
        b64(br#"{"alg":"HS256","typ":"JWT"}"#),
        b64(claims.as_bytes())
    );
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(signed.as_bytes());
    format!("{signed}.{}", b64(&mac.finalize().into_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 128 random bits from the OS, for secrets and salts.
pub fn random_hex() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random source failed");
    hex(&bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn access_token_matches_reference() {
        // Reference computed with Python's hmac/hashlib/base64 over the same claims; simplewallet accepts this layout.
        let token = super::access_token(
            "s3cret",
            r#"{"id":0,"jsonrpc":"2.0","method":"getaddress","params":{}}"#,
            "0a1b2c",
            1_800_000_000,
        );
        assert_eq!(
            token,
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJib2R5X2hhc2giOiJmNTU5YWViMTQyMzBjMTYzY2I1MTUyYjJjNzc5OTIyMjQxNzIzYjc5NTAzOTE2ZDYyYmU5ZjI5MDQxOTVjMzMzIiwiZXhwIjoxODAwMDAwMDAwLCJzYWx0IjoiMGExYjJjIn0.WtQBW6QSmsgPvjRhXXG6M7+w7E1fOGVj8iS9vXp4uDA"
        );
    }
}
