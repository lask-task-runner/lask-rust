//! The network of a container (spec 10.11): its class, the destinations
//! `egress` lists (10.12), and the ports it publishes.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// How far a container's network reaches, narrowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetClass {
    None,
    Default,
    Host,
}

impl NetClass {
    pub fn text(self) -> &'static str {
        match self {
            NetClass::None => "none",
            NetClass::Default => "default",
            NetClass::Host => "host",
        }
    }

    /// The class of a value of `network`. One that names the host's
    /// network, or another container's or namespace's, whose reach is not
    /// known, is `host`.
    ///
    /// ```
    /// use lask_check::access::NetClass;
    /// assert_eq!(NetClass::of(None), NetClass::Default);
    /// assert_eq!(NetClass::of(Some("none")), NetClass::None);
    /// assert_eq!(NetClass::of(Some("bridge")), NetClass::Default);
    /// assert_eq!(NetClass::of(Some("ci_net")), NetClass::Default);
    /// assert_eq!(NetClass::of(Some("host")), NetClass::Host);
    /// assert_eq!(NetClass::of(Some("container:db")), NetClass::Host);
    /// ```
    pub fn of(network: Option<&str>) -> NetClass {
        let is_name = |n: &str| {
            n.starts_with(char::is_alphanumeric)
                && n.chars().all(|c| c.is_alphanumeric() || "_.-".contains(c))
        };
        match network {
            None => NetClass::Default,
            Some("none") => NetClass::None,
            Some("host") => NetClass::Host,
            Some(n) if is_name(n) => NetClass::Default,
            Some(_) => NetClass::Host,
        }
    }
}

/// The host of an entry of `egress`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EgressHost {
    /// A domain name, lower-case and without a trailing dot.
    Name(String),
    /// The domain under a wildcard: `example.com` of `*.example.com`.
    Wildcard(String),
    Address(IpAddr),
}

/// One `<host>:<port>` of `egress`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct EgressEntry {
    pub host: EgressHost,
    pub port: u16,
}

impl EgressEntry {
    /// Reads an entry as it is written (spec 10.12, Entries).
    ///
    /// ```
    /// use lask_check::access::{EgressEntry, EgressHost};
    /// assert_eq!(
    ///     EgressEntry::parse("Registry.NPMjs.org.:443"),
    ///     Ok(EgressEntry { host: EgressHost::Name("registry.npmjs.org".into()), port: 443 }),
    /// );
    /// ```
    ///
    /// ```
    /// use lask_check::access::EgressEntry;
    /// let entry = EgressEntry::parse("[2001:0db8:0:0::1]:443").unwrap();
    /// assert_eq!(entry.to_string(), "[2001:db8::1]:443");
    /// ```
    ///
    /// ```
    /// use lask_check::access::EgressEntry;
    /// for (entry, why) in [
    ///     ("example.com", "'example.com' is not <host>:<port>"),
    ///     ("*:443", "'*' is not a domain name or an address"),
    ///     ("example.com:0", "'example.com:0' has no port from 1 to 65535"),
    ///     ("10.0.0.0/8:443", "'10.0.0.0/8' is not a domain name or an address"),
    ///     ("http://x.com:80", "'http://x.com' is not a domain name or an address"),
    /// ] {
    ///     assert_eq!(EgressEntry::parse(entry).unwrap_err(), why);
    /// }
    /// ```
    pub fn parse(t: &str) -> Result<EgressEntry, String> {
        let Some((host, port)) = t.rsplit_once(':').filter(|(h, _)| !h.is_empty()) else {
            return Err(format!("'{t}' is not <host>:<port>"));
        };
        let port = parse_port(port).ok_or(format!("'{t}' has no port from 1 to 65535"))?;
        let host = if let Some(inner) = in_brackets(host) {
            let address = inner.parse::<Ipv6Addr>();
            let address = address.map_err(|_| format!("'{host}' is not an IPv6 address"))?;
            EgressHost::Address(address.into())
        } else if let Ok(address) = host.parse::<Ipv4Addr>() {
            EgressHost::Address(address.into())
        } else if host.parse::<Ipv6Addr>().is_ok() {
            return Err(format!("'{t}': an IPv6 address is written in brackets"));
        } else {
            let name = host.strip_suffix('.').unwrap_or(host).to_lowercase();
            match name.strip_prefix("*.") {
                Some(domain) if is_domain(domain) => EgressHost::Wildcard(domain.into()),
                None if is_domain(&name) => EgressHost::Name(name),
                _ => return Err(format!("'{host}' is not a domain name or an address")),
            }
        };
        Ok(EgressEntry { host, port })
    }

    /// Whether this entry covers another: the same port, and the same
    /// host or a wildcard over it, which may itself be a wildcard of a
    /// longer name.
    ///
    /// ```
    /// use lask_check::access::EgressEntry;
    /// let entry = |t: &str| EgressEntry::parse(t).unwrap();
    /// let wildcard = entry("*.github.com:443");
    /// for (t, covered) in [
    ///     ("api.github.com:443", true),
    ///     ("a.b.github.com:443", true),
    ///     ("*.api.github.com:443", true),
    ///     ("github.com:443", false),
    ///     ("api.github.com:80", false),
    /// ] {
    ///     assert_eq!(wildcard.covers(&entry(t)), covered, "{t}");
    /// }
    /// ```
    pub fn covers(&self, other: &EgressEntry) -> bool {
        let is_under = |n: &str, d: &str| n.strip_suffix(d).is_some_and(|rest| rest.ends_with('.'));
        self.port == other.port
            && match (&self.host, &other.host) {
                (EgressHost::Wildcard(d), EgressHost::Name(n)) => is_under(n, d),
                (EgressHost::Wildcard(d), EgressHost::Wildcard(n)) => n == d || is_under(n, d),
                (a, b) => a == b,
            }
    }
}

/// As Lask writes an entry back: a name lower-case, an IPv6 address in
/// its shortest form.
impl fmt::Display for EgressEntry {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.host {
            EgressHost::Name(n) => write!(f, "{n}")?,
            EgressHost::Wildcard(n) => write!(f, "*.{n}")?,
            EgressHost::Address(a) => write_host(f, a)?,
        }
        write!(f, ":{}", self.port)
    }
}

/// Labels of letters, digits, hyphens and the underscore that some
/// service names carry. An internationalized name is written so too.
fn is_domain(name: &str) -> bool {
    let is_label = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
    };
    name.len() <= 253 && name.split('.').all(is_label)
}

fn in_brackets(t: &str) -> Option<&str> {
    t.strip_prefix('[')?.strip_suffix(']')
}

/// A port from 1 to 65535, without a sign or a leading zero.
fn parse_port(t: &str) -> Option<u16> {
    let digits = t.bytes().all(|b| b.is_ascii_digit());
    (digits && !t.starts_with('0')).then(|| t.parse().ok())?
}

/// An address in its shortest form (RFC 5952), all in hexadecimal.
fn address_text(a: &IpAddr) -> String {
    match a {
        IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some() => {
            let [.., x, y] = v6.segments();
            format!("::ffff:{x:x}:{y:x}")
        }
        a => a.to_string(),
    }
}

/// An address where a port follows it.
fn write_host(f: &mut fmt::Formatter, a: &IpAddr) -> fmt::Result {
    match a {
        IpAddr::V4(_) => f.write_str(&address_text(a)),
        IpAddr::V6(_) => write!(f, "[{}]", address_text(a)),
    }
}

/// What the network of a use reaches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetReach {
    /// A class, with the value of `network` as written.
    Class(NetClass, Option<String>),
    Egress(Vec<EgressEntry>),
}

/// The first and the last port of a range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ports(pub u16, pub u16);

impl Ports {
    fn parse(t: &str) -> Option<Ports> {
        match t.split_once('-') {
            None => parse_port(t).map(|p| Ports(p, p)),
            Some((a, b)) => {
                let (a, b) = (parse_port(a)?, parse_port(b)?);
                (a <= b).then_some(Ports(a, b))
            }
        }
    }
}

impl fmt::Display for Ports {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Ports(a, b) if a == b => write!(f, "{a}"),
            Ports(a, b) => write!(f, "{a}-{b}"),
        }
    }
}

/// What an entry of `publish` opens on the host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Published {
    /// The addresses it listens on. The unspecified ones, `0.0.0.0` and
    /// `::`, are every interface of their family.
    pub addresses: Vec<IpAddr>,
    /// The host ports, or none where the engine chooses them.
    pub ports: Option<Ports>,
}

impl Published {
    /// Reads an entry of `publish` as the client's `--publish` does,
    /// `[[<ip>:][<hostPort>]:]<containerPort>[/<proto>]`. One that names
    /// no address listens on every interface of both families, and one
    /// this does not read is taken to open every port there.
    ///
    /// ```
    /// use lask_check::access::{Ports, Published};
    /// let published = Published::parse("127.0.0.1:8080:80");
    /// assert_eq!(published.addresses, ["127.0.0.1".parse::<std::net::IpAddr>().unwrap()]);
    /// assert_eq!(published.ports, Some(Ports(8080, 8080)));
    /// ```
    ///
    /// ```
    /// use lask_check::access::{Ports, Published};
    /// let published = Published::parse("8000-8010:80-90/udp");
    /// let addresses: Vec<String> = published.addresses.iter().map(|a| a.to_string()).collect();
    /// assert_eq!(addresses, ["0.0.0.0", "::"]);
    /// assert_eq!(published.ports, Some(Ports(8000, 8010)));
    /// ```
    ///
    /// ```
    /// use lask_check::access::Published;
    /// let published = Published::parse("[::1]::80");
    /// assert_eq!(published.addresses, ["::1".parse::<std::net::IpAddr>().unwrap()]);
    /// assert_eq!(published.ports, None);
    /// ```
    pub fn parse(t: &str) -> Published {
        Published::read(t).unwrap_or_else(|| Published {
            addresses: everywhere(),
            ports: None,
        })
    }

    fn read(t: &str) -> Option<Published> {
        let body = t.split('/').next()?;
        let (addresses, rest): (Vec<IpAddr>, &str) = if let Some(v6) = body.strip_prefix('[') {
            let (address, rest) = v6.split_once("]:")?;
            (vec![address.parse::<Ipv6Addr>().ok()?.into()], rest)
        } else if body.matches(':').count() == 2 {
            let (address, rest) = body.split_once(':')?;
            (vec![address.parse::<Ipv4Addr>().ok()?.into()], rest)
        } else {
            (everywhere(), body)
        };
        let (host, container) = match rest.split_once(':') {
            Some((host, container)) => (Some(host).filter(|h| !h.is_empty()), container),
            None => (None, rest),
        };
        Ports::parse(container)?;
        let ports = match host {
            Some(host) => Some(Ports::parse(host)?),
            None => None,
        };
        Some(Published { addresses, ports })
    }
}

fn everywhere() -> Vec<IpAddr> {
    vec![Ipv4Addr::UNSPECIFIED.into(), Ipv6Addr::UNSPECIFIED.into()]
}

/// One entry of a constraint's `inbound`: an address that a port may be
/// published on, and the ports, or none for any.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct InboundEntry {
    pub address: IpAddr,
    pub ports: Option<Ports>,
}

impl InboundEntry {
    /// Reads `<addr>` or `<addr>:<port>`, the port a range where it is
    /// one, and an IPv6 address in brackets when a port follows it: that
    /// would otherwise read as its last group.
    ///
    /// ```
    /// use lask_check::access::{InboundEntry, Ports};
    /// let entry = InboundEntry::parse("127.0.0.1:8080").unwrap();
    /// assert_eq!(entry.address.to_string(), "127.0.0.1");
    /// assert_eq!(entry.ports, Some(Ports(8080, 8080)));
    /// ```
    ///
    /// ```
    /// use lask_check::access::InboundEntry;
    /// let entry = InboundEntry::parse("[::1]:8000-8010").unwrap();
    /// assert_eq!(entry.to_string(), "[::1]:8000-8010");
    /// ```
    ///
    /// ```
    /// use lask_check::access::InboundEntry;
    /// assert_eq!(InboundEntry::parse("::1").unwrap().to_string(), "::1");
    /// ```
    ///
    /// ```
    /// use lask_check::access::InboundEntry;
    /// assert_eq!(
    ///     InboundEntry::parse("localhost").unwrap_err(),
    ///     "'localhost' is not <addr> or <addr>:<port>, with an IP address",
    /// );
    /// ```
    pub fn parse(t: &str) -> Result<InboundEntry, String> {
        InboundEntry::read(t).ok_or(format!(
            "'{t}' is not <addr> or <addr>:<port>, with an IP address"
        ))
    }

    fn read(t: &str) -> Option<InboundEntry> {
        let bracketed = |t: &str| Some(in_brackets(t)?.parse::<Ipv6Addr>().ok()?.into());
        if let Some(address) = bracketed(t).or_else(|| t.parse().ok()) {
            return Some(InboundEntry {
                address,
                ports: None,
            });
        }
        let (host, ports) = t.rsplit_once(':')?;
        let v4 = || Some(host.parse::<Ipv4Addr>().ok()?.into());
        Some(InboundEntry {
            address: bracketed(host).or_else(v4)?,
            ports: Some(Ports::parse(ports)?),
        })
    }

    /// Whether the entry admits publishing on an address the host ports
    /// given. Ports that the engine chooses are held only by an entry
    /// without a port.
    pub(super) fn admits(&self, address: &IpAddr, ports: Option<Ports>) -> bool {
        self.address == *address
            && match (self.ports, ports) {
                (None, _) => true,
                (Some(Ports(lo, hi)), Some(Ports(a, b))) => lo <= a && b <= hi,
                (Some(_), None) => false,
            }
    }
}

impl fmt::Display for InboundEntry {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.ports {
            None => f.write_str(&address_text(&self.address)),
            Some(ports) => {
                write_host(f, &self.address)?;
                write!(f, ":{ports}")
            }
        }
    }
}
