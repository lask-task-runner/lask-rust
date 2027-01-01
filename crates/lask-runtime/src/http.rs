//! Requests over HTTP: to secret stores, collectors of telemetry, and the
//! hosts of fetched sources.

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use ureq::Agent;
use ureq::http::{Method, Request};
use ureq::tls::{RootCerts, TlsConfig};

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    headers: Vec<(String, String)>,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// A header, by its name in lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(n, _)| n == name)?;
        Some(&found.1)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One request. An answer with any status is an answer. Why there was none
/// is in a few words, without the request, which may hold a secret.
pub struct Call<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: Option<&'a [u8]>,
    pub timeout: Duration,
}

impl Call<'_> {
    pub fn send(&self) -> Result<Response, String> {
        let method = Method::from_bytes(self.method.as_bytes()).map_err(|e| e.to_string())?;
        let mut request = Request::builder().method(method).uri(self.url);
        for (name, value) in self.headers {
            request = request.header(name, value);
        }
        let invalid = |e: ureq::http::Error| format!("invalid request: {e}");
        let configured = agent()
            .configure_request(
                request
                    .body(self.body.unwrap_or_default().to_vec())
                    .map_err(invalid)?,
            )
            .timeout_global(Some(self.timeout))
            .build();
        let mut response = agent().run(configured).map_err(|e| why(&e))?;
        let headers = response.headers().iter();
        let headers = headers
            .map(|(k, v)| {
                let value = String::from_utf8_lossy(v.as_bytes()).into_owned();
                (k.as_str().to_string(), value)
            })
            .collect();
        let status = response.status().as_u16();
        let mut body = Vec::new();
        let read = response.body_mut().as_reader().read_to_end(&mut body);
        read.map_err(|e| e.to_string())?;
        Ok(Response {
            status,
            body,
            headers,
        })
    }
}

fn why(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "timed out".into(),
        ureq::Error::Io(e) => e.to_string(),
        e => e.to_string(),
    }
}

/// Connections are kept and shared.
fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        // The certificates this machine trusts.
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier);
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .tls_config(tls.build());
        config.build().into()
    })
}
