//! Signature Version 4, by which AWS knows who sends a request.

use std::time::SystemTime;

use hmac::{Hmac, KeyInit, Mac};
use lask_eval::events::{hex, timestamp};
use sha2::{Digest, Sha256};

#[derive(Clone, PartialEq, Eq)]
pub struct Keys {
    pub id: String,
    pub secret: String,
    /// That of credentials which expire.
    pub token: Option<String>,
}

/// What of a request is signed. Every one is a POST without a query.
pub struct Request<'a> {
    pub method: &'a str,
    /// With its port, if that is not the one of the scheme.
    pub host: &'a str,
    pub path: &'a str,
    /// By their names in lower case.
    pub headers: &'a [(String, String)],
    pub payload: &'a [u8],
}

fn hmac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("a key of any length is one");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hash(bytes: impl AsRef<[u8]>) -> String {
    hex(&Sha256::digest(bytes))
}

/// The headers that sign a request, besides its own: `x-amz-date`,
/// `x-amz-security-token` when the keys have one, and `authorization`.
///
/// This is the test `get-vanilla` of AWS:
///
/// ```
/// use std::time::{Duration, UNIX_EPOCH};
/// use lask_runtime::secret::aws::{Keys, Request, sign};
///
/// let keys = Keys {
///     id: "AKIDEXAMPLE".into(),
///     secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
///     token: None,
/// };
/// let request = Request {
///     method: "GET",
///     host: "example.amazonaws.com",
///     path: "/",
///     headers: &[],
///     payload: b"",
/// };
/// let at = UNIX_EPOCH + Duration::from_secs(1_440_938_160);
/// let signed = sign(&keys, "us-east-1", "service", at, &request);
/// assert_eq!(signed.last().unwrap().1, "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31");
/// ```
pub fn sign(
    keys: &Keys,
    region: &str,
    service: &str,
    at: SystemTime,
    request: &Request,
) -> Vec<(String, String)> {
    // 2015-08-30T12:36:00.000Z as 20150830T123600Z
    let time = timestamp(at).replace(['-', ':'], "");
    let time = format!("{}Z", &time[..15]);
    let day = &time[..8];
    let mut added = vec![("x-amz-date".to_string(), time.clone())];
    let token = keys.token.iter();
    added.extend(token.map(|t| ("x-amz-security-token".to_string(), t.clone())));

    let host = ("host".to_string(), request.host.to_string());
    let mut signed: Vec<&(String, String)> = [&host].into_iter().collect();
    signed.extend(request.headers.iter().chain(&added));
    signed.sort();
    let names: Vec<&str> = signed.iter().map(|(name, _)| name.as_str()).collect();
    let names = names.join(";");
    let header = |(name, value): &&(String, String)| format!("{name}:{}\n", value.trim());
    let headers: String = signed.iter().map(header).collect();
    let canonical = format!(
        "{}\n{}\n\n{headers}\n{names}\n{}",
        request.method,
        request.path,
        hash(request.payload)
    );

    let scope = [day, region, service, "aws4_request"];
    let mut key = format!("AWS4{}", keys.secret).into_bytes();
    for part in scope {
        key = hmac(&key, part);
    }
    let scope = scope.join("/");
    let signature = hmac(
        &key,
        &format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", hash(canonical)),
    );
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={}",
        keys.id,
        hex(&signature)
    );
    added.push(("authorization".into(), authorization));
    added
}
