//! Requests over HTTP: to secret stores, collectors of telemetry, and the
//! hosts of fetched sources.

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use ureq::http::Request;
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::{Agent, AsSendBody, Timeout};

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

/// What requests are sent with. Its connections are kept and shared.
#[derive(Clone)]
pub struct Client(Agent);

impl Client {
    /// The one that follows redirects.
    pub fn following() -> &'static Client {
        static CLIENT: OnceLock<Client> = OnceLock::new();
        CLIENT.get_or_init(|| Client::new(RootCerts::PlatformVerifier, 10))
    }

    /// One that gives a redirect as the answer, for requests that carry a
    /// credential. It trusts the certificates given instead of those this
    /// machine does.
    pub fn direct(trusted: Option<Vec<Certificate<'static>>>) -> Client {
        let roots = match trusted {
            None => RootCerts::PlatformVerifier,
            Some(certificates) => RootCerts::from(certificates),
        };
        Client::new(roots, 0)
    }

    fn new(roots: RootCerts, redirects: u32) -> Client {
        let tls = TlsConfig::builder().root_certs(roots).build();
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(redirects)
            .max_redirects_will_error(false)
            .tls_config(tls)
            .build();
        Client(config.into())
    }

    pub fn send(&self, call: &Call) -> Result<Response, String> {
        match call.body {
            // These methods have a body always, be it empty.
            None if matches!(call.method, "POST" | "PUT") => self.send_with(call, &[][..]),
            None => self.send_with(call, ()),
            Some(body) => self.send_with(call, body),
        }
    }

    fn send_with(&self, call: &Call, body: impl AsSendBody) -> Result<Response, String> {
        let mut request = Request::builder().method(call.method).uri(call.url);
        for (name, value) in call.headers {
            request = request.header(name, value);
        }
        let request = request.body(body);
        let request = request.map_err(|e| format!("invalid request: {e}"))?;
        let configured = self.0.configure_request(request);
        let configured = configured.timeout_global(Some(call.timeout)).build();
        let answer = self.0.run(configured);
        let mut response = answer.map_err(|e| call.why(&e))?;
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

impl Call<'_> {
    fn why(&self, e: &ureq::Error) -> String {
        match e {
            ureq::Error::Timeout(Timeout::Connect) => "connection timed out".into(),
            ureq::Error::Timeout(_) => {
                format!("no response within {} seconds", self.timeout.as_secs())
            }
            ureq::Error::Io(e) => format!("cannot connect: {e}"),
            ureq::Error::BadUri(why) => format!("invalid URL '{}': {why}", self.url),
            e => e.to_string(),
        }
    }
}
