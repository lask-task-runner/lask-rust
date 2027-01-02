//! Random access constraints and uses, with what `access` decides of them,
//! for the model in `lean/` to decide again: `scripts/check-lean.sh`.
//!
//! ```sh
//! cargo run --release -p lask-check --example within_cases -- COUNT [SEED]
//! ```
//!
//! Each line is what is given, `=>`, and what is decided, in words with a
//! space between. A list is its length and its items, and `-` is what is
//! left out. `lean/Compare.lean` reads them.

use std::io::Write;

use fastrand::Rng;
use lask_check::access::*;
use lask_syntax::span::Span;

const PARTS: &[&str] = &["a", "b", "ab", "lib"];
const HOST_PATHS: &[&str] = &[
    "/",
    "/a",
    "/a/b",
    "/a/b/a",
    "/ab",
    "/a/../b",
    "/a//b/.",
    "/etc",
    "/etc/a",
    "/var",
    "/var/lib",
    "/var/lib/a",
    "/var/lib/docker",
    "/var/lib/docker/a",
    "/var/run",
    "/var/run/a",
    "/run/user",
    "/run/user/10",
    "/run/user/10/a",
    "/run/user/me",
    "/run/userx",
    "/var/run/user/7",
    "/proc/1",
    "/procx",
    "/sys",
    "/dev/null",
    "/a/docker.sock",
    "/a/docker.sock/b",
    "/a/xdocker.sock",
    "/root",
    "/rootx",
    "/boot/a",
    "/run/podman/podman.sock",
    "/home/../etc",
];
const BASE_PATHS: &[&str] = &[
    ".",
    "./a",
    "./a/b",
    "./a/../..",
    "../a",
    "./run/docker.sock",
    "./..a",
];
const DOMAINS: &[&str] = &["a.b", "b", "c.a.b", "d.c.a.b", "ca.b", "a.a.b", "a.b.a.b"];
const ADDRESSES: &[&str] = &["127.0.0.1", "0.0.0.0", "10.0.0.1", "[::1]", "[::]"];

fn pick<'a>(r: &mut Rng, of: &[&'a str]) -> &'a str {
    of[r.usize(..of.len())]
}

fn some<T>(r: &mut Rng, make: impl FnOnce(&mut Rng) -> T) -> Option<T> {
    (r.u8(..4) != 0).then(|| make(r))
}

fn list<T>(r: &mut Rng, most: usize, mut make: impl FnMut(&mut Rng) -> T) -> Vec<T> {
    (0..r.usize(..=most)).map(|_| make(r)).collect()
}

fn mode(r: &mut Rng) -> Mode {
    [Mode::None, Mode::Ro, Mode::Rw][r.usize(..3)]
}

fn table(r: &mut Rng) -> AccessTable {
    let mut entries = vec![(".".to_string(), mode(r).text().to_string())];
    for _ in 0..r.usize(..4) {
        let parts: Vec<&str> = (0..r.usize(1..4)).map(|_| pick(r, PARTS)).collect();
        let key = parts.join("/");
        if !entries.iter().any(|(k, _)| *k == key) {
            entries.push((key, mode(r).text().to_string()));
        }
    }
    AccessTable::parse(&entries).unwrap()
}

fn mount_mode(r: &mut Rng) -> Mode {
    if r.bool() { Mode::Ro } else { Mode::Rw }
}

fn key(r: &mut Rng) -> VolumeSource {
    let of = if r.u8(..4) == 0 { PARTS } else { HOST_PATHS };
    VolumeSource::parse(pick(r, of))
}

fn volume(r: &mut Rng) -> Volume {
    let source = match r.u8(..6) {
        0 => VolumeSource::parse(pick(r, BASE_PATHS)),
        1 => key(r),
        2 => VolumeSource::parse(pick(r, PARTS)),
        // One that does not give the host, which would end the comparison.
        _ => VolumeSource::parse(pick(r, &HOST_PATHS[1..5])),
    };
    Volume {
        source,
        target: "/t".into(),
        mode: mount_mode(r),
    }
}

fn entry(r: &mut Rng) -> EgressEntry {
    let port = pick(r, &["80", "443"]);
    let domain = pick(r, DOMAINS);
    let host = match r.u8(..5) {
        0 => pick(r, ADDRESSES).to_string(),
        1 | 2 => format!("*.{domain}"),
        _ => domain.to_string(),
    };
    EgressEntry::parse(&format!("{host}:{port}")).unwrap()
}

fn inbound(r: &mut Rng) -> InboundEntry {
    let address = pick(r, ADDRESSES);
    let (a, b) = (r.u16(1..6), r.u16(1..6));
    let ports = match r.u8(..3) {
        0 => String::new(),
        1 => format!(":{a}"),
        _ => format!(":{}-{}", a.min(b), a.max(b)),
    };
    InboundEntry::parse(&format!("{address}{ports}")).unwrap()
}

fn published(r: &mut Rng) -> Published {
    let (a, b) = (r.u16(1..6), r.u16(1..6));
    let ports = match r.u8(..3) {
        0 => String::new(),
        1 => format!("{a}"),
        _ => format!("{}-{}", a.min(b), a.max(b)),
    };
    Published::parse(&match r.u8(..4) {
        0 => format!("{ports}:80"),
        _ => format!("{}:{ports}:80", pick(r, ADDRESSES)),
    })
}

fn constraint(r: &mut Rng) -> Constraint {
    // Most fields are left out of some, so that one may imply another.
    let given = |r: &mut Rng| r.u8(..5) < 2;
    Constraint {
        files: given(r).then(|| table(r)),
        volumes: given(r).then(|| match r.u8(..5) {
            0 => VolumeBound::Any,
            _ => VolumeBound::Listed(list(r, 3, |r| (key(r), mount_mode(r)))),
        }),
        outbound: given(r).then(|| match r.u8(..5) {
            0 => NetBound::Class(NetClass::None),
            1 => NetBound::Class(NetClass::Default),
            _ => NetBound::Egress(list(r, 3, entry)),
        }),
        inbound: given(r).then(|| match r.u8(..5) {
            0 => InboundBound::Any,
            _ => InboundBound::Listed(list(r, 3, inbound)),
        }),
        secrets: given(r).then(|| match r.u8(..4) {
            0 => SecretBound::None,
            _ => SecretBound::Named(list(r, 3, |r| (pick(r, PARTS).into(), Span::NONE))),
        }),
        runs: given(r).then(|| match r.u8(..6) {
            0 => vec![],
            1 => vec![Profile::Local],
            2 => vec![Profile::Local, Profile::Container],
            _ => vec![Profile::Container],
        }),
    }
}

/// The constraint with one field as another has it.
fn changed(r: &mut Rng, c: &Constraint) -> Constraint {
    let (mut c, other) = (c.clone(), constraint(r));
    match r.u8(..6) {
        0 => c.files = other.files,
        1 => c.volumes = other.volumes,
        2 => c.outbound = other.outbound,
        3 => c.inbound = other.inbound,
        4 => c.secrets = other.secrets,
        _ => c.runs = other.runs,
    }
    c
}

/// The words of a line.
#[derive(Default)]
struct Words(Vec<String>);

impl Words {
    fn word(&mut self, w: impl ToString) {
        self.0.push(w.to_string());
    }

    fn list<T>(&mut self, items: &[T], mut write: impl FnMut(&mut Words, &T)) {
        self.word(items.len());
        for item in items {
            write(self, item);
        }
    }

    fn option<T>(&mut self, item: &Option<T>, write: impl FnOnce(&mut Words, &T)) {
        match item {
            None => self.word("-"),
            Some(item) => {
                self.word("+");
                write(self, item);
            }
        }
    }

    fn path(&mut self, path: &str) {
        let parts: Vec<&str> = path
            .split('/')
            .filter(|c| !matches!(*c, "" | "."))
            .collect();
        self.list(&parts, |w, c| w.word(c));
    }

    fn table(&mut self, t: &AccessTable) {
        self.list(t.entries(), |w, (k, m)| {
            w.path(k);
            w.word(m.text());
        });
    }

    fn volume(&mut self, source: &VolumeSource, mode: Mode) {
        match source {
            VolumeSource::Host(p) => {
                self.word("host");
                self.path(p);
            }
            VolumeSource::Base(p) => {
                self.word("base");
                self.path(p);
            }
            VolumeSource::Named(n) => {
                self.word("named");
                self.word(n);
            }
        }
        self.word(mode.text());
    }

    fn entry(&mut self, e: &EgressEntry) {
        let labels = |w: &mut Words, n: &str| {
            let labels: Vec<&str> = n.split('.').collect();
            w.list(&labels, |w, l| w.word(l));
        };
        match &e.host {
            EgressHost::Name(n) => {
                self.word("name");
                labels(self, n);
            }
            EgressHost::Wildcard(n) => {
                self.word("wildcard");
                labels(self, n);
            }
            EgressHost::Address(a) => {
                self.word("address");
                self.word(a);
            }
        }
        self.word(e.port);
    }

    fn listen(&mut self, address: &std::net::IpAddr, ports: &Option<Ports>) {
        self.word(address);
        self.option(ports, |w, Ports(a, b)| {
            w.word(a);
            w.word(b);
        });
    }

    fn constraint(&mut self, c: &Constraint) {
        self.option(&c.files, Words::table);
        self.option(&c.volumes, |w, v| match v {
            VolumeBound::Any => w.word("any"),
            VolumeBound::Listed(l) => w.list(l, |w, (s, m)| w.volume(s, *m)),
        });
        self.option(&c.outbound, |w, b| match b {
            NetBound::Class(c) => w.word(c.text()),
            NetBound::Egress(es) => {
                w.word("egress");
                w.list(es, Words::entry);
            }
        });
        self.option(&c.inbound, |w, b| match b {
            InboundBound::Any => w.word("any"),
            InboundBound::Listed(l) => w.list(l, |w, e| w.listen(&e.address, &e.ports)),
        });
        self.option(&c.secrets, |w, s| match s {
            SecretBound::None => w.word("false"),
            SecretBound::Named(ns) => w.list(ns, |w, (n, _)| w.word(n)),
        });
        self.option(&c.runs, |w, ps| w.list(ps, |w, p| w.word(p.text())));
    }

    /// What is found of each component, in the order of the model.
    fn findings(&mut self, c: &Constraint, access: &AccessSet) {
        let found = c.check(access);
        for field in ["files", "volumes", "outbound", "inbound", "runs"] {
            self.word(match found.iter().find(|f| f.field() == field) {
                None => "fits",
                Some(Finding::Exceeds(..)) => "exceeds",
                Some(Finding::Unproven(_)) => "unproven",
            });
        }
    }
}

fn case(r: &mut Rng) -> Words {
    let mut w = Words::default();
    let a = constraint(r);
    let b = if r.bool() {
        changed(r, &a)
    } else {
        constraint(r)
    };
    w.constraint(&a);
    w.constraint(&b);

    let access = if r.u8(..10) == 0 {
        w.word("local");
        AccessSet::Host("local".into())
    } else {
        // Often what a constraint gives itself, so that it fits.
        let like = if r.bool() { a.clone() } else { b.clone() };
        let files = match &like.files {
            Some(t) if r.bool() => Some(t.clone()),
            _ => some(r, table),
        };
        let volumes = some(r, |r| list(r, 2, volume));
        let network = match &like.outbound {
            Some(NetBound::Egress(es)) if r.bool() => Some(NetReach::Egress(es.clone())),
            _ => some(r, |r| match r.u8(..6) {
                0 => NetReach::Class(NetClass::Default, None),
                1 => NetReach::Class(NetClass::Host, None),
                2 | 3 => NetReach::Class(NetClass::None, None),
                _ => NetReach::Egress(list(r, 2, entry)),
            }),
        };
        let published = some(r, |r| list(r, 2, published));
        w.word("container");
        w.option(&files, Words::table);
        w.option(&volumes, |w, vs| {
            w.list(vs, |w, v| w.volume(&v.source, v.mode))
        });
        w.option(&network, |w, n| match n {
            NetReach::Class(c, _) => w.word(c.text()),
            NetReach::Egress(es) => {
                w.word("egress");
                w.list(es, Words::entry);
            }
        });
        w.option(&published, |w, ps| {
            let opened: Vec<_> = (ps.iter())
                .flat_map(|p| p.addresses.iter().map(|a| (*a, p.ports)))
                .collect();
            w.list(&opened, |w, (a, ports)| w.listen(a, ports));
        });
        let of_host = (volumes.iter().flatten()).any(|v| v.source.is_host_equivalent());
        if of_host {
            AccessSet::Host("volume".into())
        } else {
            AccessSet::Container {
                files,
                volumes,
                network,
                published,
            }
        }
    };
    let (in_env, name) = (r.u8(..4) != 0, some(r, |r| pick(r, PARTS)));
    w.word(in_env);
    w.option(&name, |w, n| w.word(n));
    let source = if r.u8(..4) == 0 {
        VolumeSource::parse(pick(r, BASE_PATHS))
    } else {
        key(r)
    };
    w.volume(&source, Mode::Ro);

    w.word("=>");
    w.word(a.implies(&b));
    w.word(b.implies(&a));
    w.word(admits_nothing(&[&a, &b]));
    for c in [&a, &b] {
        w.findings(c, &access);
        let named = match &c.secrets {
            Some(SecretBound::Named(ns)) => ns.iter().any(|(n, _)| Some(&**n) == name),
            _ => false,
        };
        let channel = match in_env {
            true => Channel::Env("X".into()),
            false => Channel::Command,
        };
        w.word(c.check_secret(&channel, "s", named).is_none());
    }
    w.word(source.is_host_equivalent());
    w
}

fn main() {
    let mut args = std::env::args().skip(1);
    let count: u64 = args.next().map_or(1000, |n| n.parse().unwrap());
    let seed = args
        .next()
        .map_or_else(|| fastrand::u64(..), |s| s.parse().unwrap());
    eprintln!("{count} cases, seed {seed}");
    let mut r = Rng::with_seed(seed);
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for _ in 0..count {
        writeln!(out, "{}", case(&mut r).0.join(" ")).unwrap();
    }
    out.flush().unwrap();
}
