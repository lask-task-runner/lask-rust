//! A stand-in for an OpenTelemetry collector, which takes OTLP as JSON.

use lask_syntax::json::Json;
use lask_testing::server::{Reply, Request, Server};

use crate::harness::text;

/// A span or a log record, as it was sent.
pub struct Sent(Json);

pub struct Collector(Server);

impl Collector {
    pub fn new() -> Collector {
        Collector(Server::start(|request| {
            let known = ["/v1/traces", "/v1/logs"].contains(&&*request.target);
            Reply::json(if known { 200 } else { 404 }, &Json::object::<&str>([]))
        }))
    }

    pub fn url(&self) -> String {
        self.0.address()
    }

    /// The requests so far to a path.
    pub fn requests(&self, path: &str) -> Vec<Request> {
        let mut requests = self.0.seen();
        requests.retain(|request| request.target == path);
        requests
    }

    pub fn spans(&self) -> Vec<Sent> {
        self.sent("/v1/traces", ["resourceSpans", "scopeSpans", "spans"])
    }

    pub fn logs(&self) -> Vec<Sent> {
        self.sent("/v1/logs", ["resourceLogs", "scopeLogs", "logRecords"])
    }

    /// What was sent to a path: what each request has under three keys, one
    /// in the other.
    fn sent(&self, path: &str, keys: [&str; 3]) -> Vec<Sent> {
        let requests = self.requests(path);
        let bodies = requests.iter().map(|r| Json::parse(&r.body).unwrap());
        let under = |json: Json, key: &str| json.get(key).unwrap().as_array().unwrap().to_vec();
        bodies
            .flat_map(|body| under(body, keys[0]))
            .flat_map(|resource| under(resource, keys[1]))
            .flat_map(|scope| under(scope, keys[2]))
            .map(Sent)
            .collect()
    }
}

impl Sent {
    pub fn text(&self, key: &str) -> &str {
        text(&self.0, key)
    }

    /// The text of a log record.
    pub fn body(&self) -> &str {
        text(self.0.get("body").unwrap(), "stringValue")
    }

    /// An attribute, which is of this type of OTLP.
    pub fn attribute(&self, kind: &str, name: &str) -> Option<&str> {
        let attributes = self.0.get("attributes")?.as_array()?;
        let attribute = attributes.iter().find(|a| text(a, "key") == name)?;
        attribute.get("value")?.get(kind)?.as_str()
    }

    /// Whether a span ended in an error.
    pub fn failed(&self) -> bool {
        let code = self.0.get("status").and_then(|status| status.get("code"));
        code.and_then(Json::as_i64) == Some(2)
    }
}

/// The only one of some that is wanted.
pub fn only(sent: &[Sent], wanted: impl Fn(&Sent) -> bool) -> &Sent {
    let found: Vec<&Sent> = sent.iter().filter(|one| wanted(one)).collect();
    assert_eq!(found.len(), 1);
    found[0]
}

pub fn named<'a>(spans: &'a [Sent], name: &str) -> &'a Sent {
    only(spans, |span| span.text("name") == name)
}
