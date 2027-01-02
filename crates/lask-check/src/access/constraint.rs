//! Access constraints (spec 10.11): what `within { ... }` admits, whether
//! a use is within one, and whether one implies another.

use std::collections::BTreeSet;
use std::fmt;

use lask_syntax::span::Span;
use lask_syntax::token::Name;

use super::{
    AccessTable, EgressEntry, InboundEntry, Mode, NetClass, NetReach, Published, Volume,
    VolumeSource,
};

/// The kinds of environment a use runs in (spec 10.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    Local,
    Container,
}

impl Profile {
    pub fn text(self) -> &'static str {
        match self {
            Profile::Local => "local",
            Profile::Container => "container",
        }
    }

    pub fn parse(t: &str) -> Option<Profile> {
        match t {
            "local" => Some(Profile::Local),
            "container" => Some(Profile::Container),
            _ => None,
        }
    }
}

/// What `outbound` admits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetBound {
    /// Up to a class: `false` is none, and `true` the default network.
    Class(NetClass),
    /// What these entries cover.
    Egress(Vec<EgressEntry>),
}

/// What `volumes` admits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VolumeBound {
    Any,
    /// These, each with the widest mode it may be mounted with. `false`
    /// lists none.
    Listed(Vec<(VolumeSource, Mode)>),
}

/// What `inbound` admits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum InboundBound {
    Any,
    /// The ports these cover. `false` lists none.
    Listed(Vec<InboundEntry>),
}

/// What `secrets` admits: none, or those bound to one of the names, each
/// with where it is written, and those only in `env`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecretBound {
    None,
    Named(Vec<(Name, Span)>),
}

/// An access constraint: the bound on each component, where it gives one.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Constraint {
    pub files: Option<AccessTable>,
    pub volumes: Option<VolumeBound>,
    pub outbound: Option<NetBound>,
    pub inbound: Option<InboundBound>,
    pub secrets: Option<SecretBound>,
    /// The kinds of environment it admits; none for `false`.
    pub runs: Option<Vec<Profile>>,
}

/// What a use reaches past its container: each component as its run
/// options give it, or none where an option is computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccessSet {
    Container {
        files: Option<AccessTable>,
        volumes: Option<Vec<Volume>>,
        network: Option<NetReach>,
        published: Option<Vec<Published>>,
    },
    /// The host, which is unbounded in every one, and why: `#local`, or a
    /// volume that gives what the host has.
    Host(String),
}

/// Where a use is not shown to be within a constraint.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Finding {
    /// A component exceeds it, with what it is.
    Exceeds(&'static str, String),
    /// A component cannot be determined.
    Unproven(&'static str),
}

impl Finding {
    pub fn field(&self) -> &'static str {
        match self {
            Finding::Exceeds(field, _) | Finding::Unproven(field) => field,
        }
    }
}

/// How a secret reaches a use.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Channel {
    /// In the value of a variable of `env`.
    Env(Name),
    /// In one of a name that is not known statically.
    EnvComputed,
    /// In another run option, or in a key of `env`.
    Option(Name),
    /// In the command string.
    Command,
    /// In an argument of a filesystem function.
    File,
}

impl Channel {
    fn in_env(&self) -> bool {
        matches!(self, Channel::Env(_) | Channel::EnvComputed)
    }

    /// Whether it puts the secret on a command line of the host, or
    /// writes it (spec 11.4: marked `!`).
    pub fn is_exposed(&self) -> bool {
        !self.in_env()
    }

    /// As a diagnostic says it.
    fn phrase(&self) -> String {
        match self {
            Channel::Env(n) => format!("in the variable {n} of 'env'"),
            Channel::EnvComputed => "in 'env'".into(),
            Channel::Option(n) => format!("in the run option '{n}'"),
            Channel::Command => "in the command string".into(),
            Channel::File => "to a filesystem function".into(),
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Channel::Env(n) => write!(f, "env {n}"),
            Channel::EnvComputed => write!(f, "env (computed)"),
            Channel::Option(n) => write!(f, "option {n}"),
            Channel::Command => write!(f, "command"),
            Channel::File => write!(f, "file"),
        }
    }
}

/// As it is written.
///
/// ```
/// use lask_check::access::*;
/// let constraint = Constraint {
///     files: Some(AccessTable::parse(&[(".", "ro"), ("dist", "rw")]).unwrap()),
///     volumes: Some(VolumeBound::Listed(vec![])),
///     outbound: Some(NetBound::Class(NetClass::None)),
///     runs: Some(vec![Profile::Container]),
///     ..Constraint::default()
/// };
/// assert_eq!(
///     constraint.to_string(),
///     r#"within { files: { ".": "ro", "dist": "rw" }, volumes: false, outbound: false, runs: ["container"] }"#,
/// );
/// ```
impl fmt::Display for Constraint {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // `false` admits nothing, as an empty list would.
        let list = |items: Vec<String>| match &items[..] {
            [] => "false".to_string(),
            items => format!("[{}]", items.join(", ")),
        };
        let entry = |k: &dyn fmt::Display, m: &Mode| format!("\"{k}\": \"{}\"", m.text());
        let mut fields = Vec::new();
        if let Some(files) = &self.files {
            fields.push(match files.entries() {
                [(_, m)] => format!("files: \"{}\"", m.text()),
                entries => {
                    let entries: Vec<String> = entries.iter().map(|(k, m)| entry(k, m)).collect();
                    format!("files: {{ {} }}", entries.join(", "))
                }
            });
        }
        if let Some(volumes) = &self.volumes {
            fields.push(match volumes {
                VolumeBound::Any => "volumes: true".into(),
                VolumeBound::Listed(l) if l.is_empty() => "volumes: false".into(),
                VolumeBound::Listed(l) => {
                    let entries: Vec<String> = l.iter().map(|(s, m)| entry(s, m)).collect();
                    format!("volumes: {{ {} }}", entries.join(", "))
                }
            });
        }
        if let Some(outbound) = &self.outbound {
            let bound = match outbound {
                NetBound::Class(NetClass::None) => "false".into(),
                NetBound::Class(_) => "true".into(),
                NetBound::Egress(es) => list(es.iter().map(|e| format!("\"{e}\"")).collect()),
            };
            fields.push(format!("outbound: {bound}"));
        }
        if let Some(inbound) = &self.inbound {
            let bound = match inbound {
                InboundBound::Any => "true".into(),
                InboundBound::Listed(es) => list(es.iter().map(|e| format!("\"{e}\"")).collect()),
            };
            fields.push(format!("inbound: {bound}"));
        }
        if let Some(secrets) = &self.secrets {
            let bound = match secrets {
                SecretBound::None => "false".into(),
                SecretBound::Named(ns) => {
                    let names: Vec<&str> = ns.iter().map(|(n, _)| &**n).collect();
                    format!("[{}]", names.join(", "))
                }
            };
            fields.push(format!("secrets: {bound}"));
        }
        if let Some(runs) = &self.runs {
            let runs = runs.iter().map(|p| format!("\"{}\"", p.text()));
            fields.push(format!("runs: {}", list(runs.collect())));
        }
        if fields.is_empty() {
            write!(f, "within {{}}")
        } else {
            write!(f, "within {{ {} }}", fields.join(", "))
        }
    }
}

impl Constraint {
    /// Whether it gives any field.
    pub fn bounds(&self) -> bool {
        *self != Constraint::default()
    }

    /// What keeps a use from being within the constraint; nothing when it
    /// is.
    ///
    /// ```
    /// use lask_check::access::*;
    /// let table = |t: &[(&str, &str)]| Some(AccessTable::parse(t).unwrap());
    /// let constraint = Constraint {
    ///     files: table(&[(".", "ro"), ("dist", "rw")]),
    ///     outbound: Some(NetBound::Class(NetClass::None)),
    ///     ..Constraint::default()
    /// };
    /// let within = AccessSet::Container {
    ///     files: table(&[(".", "ro"), ("dist", "rw")]),
    ///     volumes: Some(vec![]),
    ///     network: Some(NetReach::Class(NetClass::None, Some("none".into()))),
    ///     published: Some(vec![]),
    /// };
    /// assert_eq!(constraint.check(&within), []);
    ///
    /// let wider = AccessSet::Container {
    ///     files: table(&[(".", "rw")]),
    ///     volumes: Some(vec![]),
    ///     network: Some(NetReach::Class(NetClass::Default, None)),
    ///     published: Some(vec![]),
    /// };
    /// assert_eq!(constraint.check(&wider), [
    ///     Finding::Exceeds("files", r#""." is "rw", wider than "ro""#.into()),
    ///     Finding::Exceeds("outbound", r#"the network is "default""#.into()),
    /// ]);
    ///
    /// let computed = AccessSet::Container {
    ///     files: table(&[(".", "ro")]),
    ///     volumes: None,
    ///     network: None,
    ///     published: Some(vec![]),
    /// };
    /// assert_eq!(constraint.check(&computed), [Finding::Unproven("outbound")]);
    /// ```
    ///
    /// ```
    /// use lask_check::access::*;
    /// let why = "#local reaches the whole host";
    /// let host = AccessSet::Host(why.into());
    /// let constraint = Constraint {
    ///     files: Some(AccessTable::scalar(Mode::Ro)),
    ///     outbound: Some(NetBound::Class(NetClass::None)),
    ///     ..Constraint::default()
    /// };
    /// assert_eq!(constraint.check(&host), [
    ///     Finding::Exceeds("files", why.into()),
    ///     Finding::Exceeds("outbound", why.into()),
    /// ]);
    /// let containers = Constraint {
    ///     runs: Some(vec![Profile::Container]),
    ///     ..Constraint::default()
    /// };
    /// assert_eq!(containers.check(&host), [Finding::Exceeds("runs", why.into())]);
    /// ```
    ///
    /// ```
    /// use lask_check::access::*;
    /// let constraint = Constraint {
    ///     inbound: Some(InboundBound::Listed(vec![InboundEntry::parse("127.0.0.1").unwrap()])),
    ///     ..Constraint::default()
    /// };
    /// let publishing = AccessSet::Container {
    ///     files: None,
    ///     volumes: None,
    ///     network: None,
    ///     published: Some(vec![Published::parse("8080:80")]),
    /// };
    /// assert_eq!(constraint.check(&publishing), [
    ///     Finding::Exceeds("inbound", "a port is published on 0.0.0.0:8080".into()),
    /// ]);
    /// ```
    pub fn check(&self, access: &AccessSet) -> Vec<Finding> {
        let runs = |p: Profile, why: &str| {
            let left_out = self.runs.as_ref().is_some_and(|ps| !ps.contains(&p));
            left_out.then(|| Finding::Exceeds("runs", why.into()))
        };
        let (files, volumes, network, published) = match access {
            AccessSet::Host(why) => {
                let given = [
                    ("files", self.files.is_some()),
                    ("volumes", self.volumes.is_some()),
                    ("outbound", self.outbound.is_some()),
                    ("inbound", self.inbound.is_some()),
                ];
                return given
                    .into_iter()
                    .filter(|(_, given)| *given)
                    .map(|(field, _)| Finding::Exceeds(field, why.clone()))
                    .chain(runs(Profile::Local, why))
                    .collect();
            }
            AccessSet::Container {
                files,
                volumes,
                network,
                published,
            } => (files, volumes, network, published),
        };
        fn compare<B, T>(
            field: &'static str,
            bound: &Option<B>,
            reach: &Option<T>,
            exceeds: fn(&B, &T) -> Option<String>,
        ) -> Option<Finding> {
            match (bound, reach) {
                (None, _) => None,
                (Some(_), None) => Some(Finding::Unproven(field)),
                (Some(b), Some(r)) => exceeds(b, r).map(|why| Finding::Exceeds(field, why)),
            }
        }
        [
            compare("files", &self.files, files, files_exceed),
            compare("volumes", &self.volumes, volumes, |b, v| {
                volumes_exceed(b, v)
            }),
            compare("outbound", &self.outbound, network, network_exceeds),
            compare("inbound", &self.inbound, published, |b, p| {
                inbound_exceeds(b, p)
            }),
            runs(Profile::Container, "it runs in a container"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Whether it admits a use that reaches the host: one in `#local`, or
    /// with a volume that gives what the host has.
    pub fn admits_host(&self) -> bool {
        self.files.is_none()
            && self.volumes.is_none()
            && self.outbound.is_none()
            && self.inbound.is_none()
            && self.admits_profile(Profile::Local)
    }

    /// Whether it admits a use in a container. Every one that does not
    /// leave containers out admits one that reaches nothing.
    pub fn admits_container(&self) -> bool {
        self.admits_profile(Profile::Container)
    }

    fn admits_profile(&self, p: Profile) -> bool {
        self.runs.as_ref().is_none_or(|ps| ps.contains(&p))
    }

    /// Whether every use within this constraint is within the other. It
    /// is decided component by component, each a small order or a list
    /// compared by coverage, so no solver is needed. A use that reaches
    /// the host is admitted only by a constraint that bounds none of the
    /// four container components, so it is compared apart.
    ///
    /// A component that only the other bounds is not implied, even where
    /// the bound admits everything: a use whose option is computed is
    /// within this constraint, and is not shown to be within the other.
    ///
    /// When it does not hold, this admits a use the other does not, but
    /// for two ways to write what admits nothing: a key of `volumes`
    /// under which every path gives what the host has, such as `/etc`,
    /// and an empty array of `secrets`.
    ///
    /// ```
    /// use lask_check::access::*;
    /// let offline = Constraint {
    ///     outbound: Some(NetBound::Class(NetClass::None)),
    ///     ..Constraint::default()
    /// };
    /// let closed = Constraint {
    ///     inbound: Some(InboundBound::Listed(vec![])),
    ///     ..offline.clone()
    /// };
    /// assert!(closed.implies(&offline));
    /// assert!(!offline.implies(&closed));
    /// let nothing = Constraint { runs: Some(vec![]), ..Constraint::default() };
    /// assert!(nothing.implies(&offline));
    /// let contained = Constraint {
    ///     runs: Some(vec![Profile::Container]),
    ///     ..Constraint::default()
    /// };
    /// let files = Constraint {
    ///     files: Some(AccessTable::scalar(Mode::Rw)),
    ///     ..Constraint::default()
    /// };
    /// assert!(!contained.implies(&files));
    /// ```
    pub fn implies(&self, other: &Constraint) -> bool {
        // One that admits no use implies every constraint.
        admits_nothing(&[self])
            || secrets_imply(&self.secrets, &other.secrets)
                && (!self.admits_host() || other.admits_host())
                && (!self.admits_container()
                    || other.admits_container() && self.containers_imply(other))
    }

    fn containers_imply(&self, other: &Constraint) -> bool {
        let files_within = match (&self.files, &other.files) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => keys(a, b).all(|p| a.mode_at(p) <= b.mode_at(p)),
        };
        let volumes_within = match (&self.volumes, &other.volumes) {
            (_, None) | (Some(_), Some(VolumeBound::Any)) => true,
            (None | Some(VolumeBound::Any), _) => false,
            (Some(VolumeBound::Listed(a)), Some(VolumeBound::Listed(b))) => a
                .iter()
                .all(|(k, m)| b.iter().any(|(l, n)| l.covers(k) && m <= n)),
        };
        let inbound_within = match (&self.inbound, &other.inbound) {
            (_, None) | (Some(_), Some(InboundBound::Any)) => true,
            (None | Some(InboundBound::Any), _) => false,
            (Some(InboundBound::Listed(a)), Some(InboundBound::Listed(b))) => a
                .iter()
                .all(|e| b.iter().any(|f| f.admits(&e.address, e.ports))),
        };
        files_within && volumes_within && self.outbound_implies(other) && inbound_within
    }

    fn outbound_implies(&self, other: &Constraint) -> bool {
        match (&self.outbound, &other.outbound) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(NetBound::Class(NetClass::None)), _) => true,
            (Some(NetBound::Egress(a)), _) if a.is_empty() => true,
            (Some(NetBound::Class(a)), Some(NetBound::Class(b))) => a <= b,
            (Some(NetBound::Egress(_)), Some(NetBound::Class(b))) => *b >= NetClass::Default,
            (Some(NetBound::Class(_)), Some(NetBound::Egress(_))) => false,
            (Some(NetBound::Egress(a)), Some(NetBound::Egress(b))) => {
                a.iter().all(|e| b.iter().any(|f| f.covers(e)))
            }
        }
    }

    /// What keeps a secret reaching a use from being within the
    /// constraint: the channel it is given by, the secret as a diagnostic
    /// names it, and whether it is bound to a name the constraint gives.
    ///
    /// ```
    /// use lask_check::access::*;
    /// use lask_syntax::span::Span;
    /// let constraint = Constraint {
    ///     secrets: Some(SecretBound::Named(vec![("token".into(), Span::NONE)])),
    ///     ..Constraint::default()
    /// };
    /// let token = "'main.lask: token'";
    /// assert_eq!(constraint.check_secret(&Channel::Env("TOKEN".into()), token, true), None);
    /// assert_eq!(
    ///     constraint.check_secret(&Channel::Command, token, true),
    ///     Some(Finding::Exceeds(
    ///         "secrets",
    ///         "the secret 'main.lask: token' is given in the command string".into(),
    ///     )),
    /// );
    /// assert_eq!(
    ///     constraint.check_secret(&Channel::Env("OTHER".into()), "'main.lask: other'", false),
    ///     Some(Finding::Exceeds(
    ///         "secrets",
    ///         "the secret 'main.lask: other' is given in the variable OTHER of 'env'".into(),
    ///     )),
    /// );
    /// ```
    pub fn check_secret(&self, channel: &Channel, secret: &str, named: bool) -> Option<Finding> {
        let admitted = match &self.secrets {
            None => true,
            Some(SecretBound::None) => false,
            Some(SecretBound::Named(_)) => channel.in_env() && named,
        };
        let why = || format!("the secret {secret} is given {}", channel.phrase());
        (!admitted).then(|| Finding::Exceeds("secrets", why()))
    }
}

/// The paths where the mode of either table changes.
fn keys<'t>(a: &'t AccessTable, b: &'t AccessTable) -> impl Iterator<Item = &'t str> {
    let mut seen = BTreeSet::new();
    std::iter::once(".")
        .chain(a.entries().iter().map(|(k, _)| &**k))
        .chain(b.entries().iter().map(|(k, _)| &**k))
        .filter(move |k| seen.insert(*k))
}

fn files_exceed(bound: &AccessTable, files: &AccessTable) -> Option<String> {
    keys(files, bound)
        .map(|p| (p, files.mode_at(p), bound.mode_at(p)))
        .find(|(_, mode, most)| mode > most)
        .map(|(p, mode, most)| {
            let (mode, most) = (mode.text(), most.text());
            format!("\"{p}\" is \"{mode}\", wider than \"{most}\"")
        })
}

fn volumes_exceed(bound: &VolumeBound, volumes: &[Volume]) -> Option<String> {
    let VolumeBound::Listed(listed) = bound else {
        return None;
    };
    let admitted = |v: &&Volume| {
        listed
            .iter()
            .any(|(k, mode)| k.covers(&v.source) && *mode >= v.mode)
    };
    let v = volumes.iter().find(|v| !admitted(v))?;
    Some(format!("\"{}\" is mounted \"{}\"", v.source, v.mode.text()))
}

fn network_exceeds(bound: &NetBound, reach: &NetReach) -> Option<String> {
    match (bound, reach) {
        (NetBound::Class(most), NetReach::Class(class, _)) if class <= most => None,
        (NetBound::Egress(_), NetReach::Class(NetClass::None, _)) => None,
        (_, NetReach::Class(class, written)) => {
            let written = written.as_deref().unwrap_or(class.text());
            Some(format!("the network is \"{written}\""))
        }
        (_, NetReach::Egress(entries)) => {
            // An egress that lists nothing reaches nothing.
            let admitted = |e: &&EgressEntry| match bound {
                NetBound::Class(most) => *most != NetClass::None,
                NetBound::Egress(listed) => listed.iter().any(|b| b.covers(e)),
            };
            let e = entries.iter().find(|e| !admitted(e))?;
            Some(format!("egress lists \"{e}\""))
        }
    }
}

fn inbound_exceeds(bound: &InboundBound, published: &[Published]) -> Option<String> {
    let InboundBound::Listed(listed) = bound else {
        return None;
    };
    let mut opened = published
        .iter()
        .flat_map(|p| p.addresses.iter().map(|a| (*a, p.ports)));
    let (address, ports) = opened.find(|(a, ports)| !listed.iter().any(|e| e.admits(a, *ports)))?;
    let chosen = match ports {
        None => ", on a port the engine chooses",
        Some(_) => "",
    };
    let entry = InboundEntry { address, ports };
    Some(format!("a port is published on {entry}{chosen}"))
}

fn secrets_imply(a: &Option<SecretBound>, b: &Option<SecretBound>) -> bool {
    match (a, b) {
        (_, None) | (Some(SecretBound::None), _) => true,
        (None, _) | (_, Some(SecretBound::None)) => false,
        (Some(SecretBound::Named(a)), Some(SecretBound::Named(b))) => {
            a.iter().all(|(n, _)| b.iter().any(|(m, _)| n == m))
        }
    }
}

/// Whether the terms of a conjunction together admit no use at all: no
/// term admits what every other does. A term gives each component its
/// least value only by admitting none of the host, so the terms admit a
/// use exactly when they all admit the host, or all admit a container.
pub fn admits_nothing(terms: &[&Constraint]) -> bool {
    !terms.iter().all(|c| c.admits_host()) && !terms.iter().all(|c| c.admits_container())
}
