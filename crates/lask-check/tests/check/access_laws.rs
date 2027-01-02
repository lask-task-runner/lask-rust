//! Laws of the access checker (spec 10.11, 10.12) over random
//! constraints, uses and entries: narrowing a constraint never admits
//! more, widening what a use reaches never admits more, what is written
//! two ways that mean one thing is judged one way, and implication is
//! what the checker says it is.
//!
//! The corpus pins programs; these pin the relation they are judged by.

use std::net::IpAddr;

use lask_check::access::{
    AccessSet, AccessTable, Constraint, EgressEntry, EgressHost, Finding, InboundBound,
    InboundEntry, Mode, NetBound, NetClass, NetReach, Ports, Profile, Published, SecretBound,
    Volume, VolumeBound, VolumeSource, admits_nothing,
};
use lask_syntax::span::Span;
use lask_testing::random::{Gen, check_cases};

const MODES: [Mode; 3] = [Mode::None, Mode::Ro, Mode::Rw];
const CLASSES: [NetClass; 3] = [NetClass::None, NetClass::Default, NetClass::Host];

fn check(property: impl Fn(&mut Gen)) {
    check_cases(500, property);
}

fn admits(constraint: &Constraint, access: &AccessSet) -> bool {
    constraint.check(access).is_empty()
}

// Random values.

/// Each of these or not.
fn some_of<T: Clone>(g: &mut Gen, items: &[T]) -> Vec<T> {
    let items = items.iter().filter(|_| g.bool());
    items.cloned().collect()
}

fn name(g: &mut Gen) -> String {
    let labels = ["api", "github", "com", "registry", "npmjs", "org", "a", "b"];
    g.many(1, 3, |g| *g.pick(&labels)).join(".")
}

fn egress_entry(g: &mut Gen) -> EgressEntry {
    let host = match g.weighted(&[4, 3, 1]) {
        0 => EgressHost::Name(name(g)),
        1 => EgressHost::Wildcard(name(g)),
        _ => EgressHost::Address(IpAddr::from([(); 4].map(|()| g.int(0, 255) as u8))),
    };
    let port = *g.pick(&[80, 443]);
    EgressEntry { host, port }
}

fn egress_entries(g: &mut Gen) -> Vec<EgressEntry> {
    g.many(0, 4, egress_entry)
}

fn inbound_entry(g: &mut Gen) -> InboundEntry {
    let address = *g.pick(&["127.0.0.1", "0.0.0.0", "10.1.2.3", "::1", "::"]);
    let ports = g.maybe(|g| {
        let first = g.int(1, 65000);
        Ports(first as u16, g.int(first, (first + 20).min(65535)) as u16)
    });
    InboundEntry {
        address: address.parse().unwrap(),
        ports,
    }
}

/// An absolute path of a few components, none of them `.` or `..`.
fn path(g: &mut Gen) -> String {
    let components = [
        "var",
        "run",
        "lib",
        "docker",
        "docker.sock",
        "tmp",
        "cache",
        "home",
        "me",
        "etc",
        "proc",
        "user",
        "1000",
    ];
    format!("/{}", g.many(0, 4, |g| *g.pick(&components)).join("/"))
}

/// A path written otherwise that names the same.
fn rewritten(g: &mut Gen, path: &str) -> String {
    let mut out = Vec::new();
    for component in path.split('/').filter(|c| !c.is_empty()) {
        match g.index(4) {
            0 => out.extend([component, "."]),
            1 => out.extend([component, ""]),
            2 => out.extend(["x", "..", component]),
            _ => out.push(component),
        }
    }
    format!("/{}", out.join("/"))
}

fn source(g: &mut Gen) -> VolumeSource {
    if g.bool() {
        let paths = ["/tmp/cache", "/tmp/cache/npm", "/srv/data", "/srv"];
        VolumeSource::Host((*g.pick(&paths)).into())
    } else {
        VolumeSource::Named((*g.pick(&["cache", "data"])).into())
    }
}

/// A table of the base directory and of `dist`.
fn table(root: Mode, dist: Mode) -> AccessTable {
    AccessTable::parse(&[(".", root.text()), ("dist", dist.text())]).unwrap()
}

fn any_table(g: &mut Gen) -> AccessTable {
    table(*g.pick(&MODES), *g.pick(&MODES))
}

fn constraint(g: &mut Gen) -> Constraint {
    Constraint {
        files: g.maybe(any_table),
        volumes: g.maybe(|g| {
            if g.bool() {
                VolumeBound::Any
            } else {
                VolumeBound::Listed(g.many(0, 2, |g| (source(g), *g.pick(&MODES))))
            }
        }),
        outbound: g.maybe(|g| {
            if g.bool() {
                NetBound::Class(*g.pick(&[NetClass::None, NetClass::Default]))
            } else {
                NetBound::Egress(egress_entries(g))
            }
        }),
        inbound: g.maybe(|g| {
            if g.bool() {
                InboundBound::Any
            } else {
                InboundBound::Listed(g.many(0, 2, inbound_entry))
            }
        }),
        secrets: None,
        runs: g.maybe(|g| some_of(g, &[Profile::Local, Profile::Container])),
    }
}

fn published(g: &mut Gen) -> Published {
    let addresses: &[&str] = g.pick(&[&["127.0.0.1"][..], &["0.0.0.0", "::"], &["::1"]]);
    let ports = g.maybe(|g| {
        let port = g.int(8000, 8010) as u16;
        Ports(port, port)
    });
    Published {
        addresses: addresses.iter().map(|a| a.parse().unwrap()).collect(),
        ports,
    }
}

fn the_host() -> AccessSet {
    AccessSet::Host("#local".into())
}

fn access(g: &mut Gen) -> AccessSet {
    if g.chance(1, 7) {
        return the_host();
    }
    AccessSet::Container {
        files: Some(any_table(g)),
        volumes: Some(g.many(0, 2, |g| Volume {
            source: source(g),
            target: "/m".into(),
            mode: *g.pick(&[Mode::Ro, Mode::Rw]),
        })),
        network: Some(if g.bool() {
            NetReach::Class(*g.pick(&CLASSES), None)
        } else {
            NetReach::Egress(egress_entries(g))
        }),
        published: Some(g.many(0, 2, published)),
    }
}

/// A use of which only the network is known.
fn only_network(network: NetReach) -> AccessSet {
    AccessSet::Container {
        files: None,
        volumes: None,
        network: Some(network),
        published: None,
    }
}

fn remapped(t: &AccessTable, f: impl Fn(Mode) -> Mode) -> AccessTable {
    let entries = t.entries().iter().map(|(k, m)| (&**k, f(*m).text()));
    AccessTable::parse(&entries.collect::<Vec<_>>()).unwrap()
}

/// Narrows a constraint in a few ways: a lower mode, an entry it no
/// longer admits, or the narrowest bound for what it left unbounded.
fn narrow(g: &mut Gen, c: &mut Constraint) {
    for _ in 0..g.index(4) {
        match g.index(5) {
            0 => {
                let lower = |m| if m == Mode::Rw { Mode::Ro } else { Mode::None };
                c.files = Some(match &c.files {
                    Some(t) => remapped(t, lower),
                    None => AccessTable::scalar(Mode::None),
                });
            }
            1 => {
                c.volumes = Some(VolumeBound::Listed(match c.volumes.take() {
                    Some(VolumeBound::Listed(v)) => v.into_iter().skip(1).collect(),
                    _ => vec![],
                }));
            }
            2 => {
                c.outbound = Some(match c.outbound.take() {
                    Some(NetBound::Egress(e)) if !e.is_empty() => NetBound::Egress(e[1..].to_vec()),
                    Some(NetBound::Egress(e)) => NetBound::Egress(e),
                    _ => NetBound::Class(NetClass::None),
                });
            }
            3 => {
                c.inbound = Some(InboundBound::Listed(match c.inbound.take() {
                    Some(InboundBound::Listed(e)) => e.into_iter().skip(1).collect(),
                    _ => vec![],
                }));
            }
            _ => {
                let runs = c.runs.take().unwrap_or_default();
                c.runs = Some(runs.into_iter().skip(1).collect());
            }
        }
    }
}

/// Widens what a use reaches in a few ways: a higher mode, another
/// volume, a wider network, another entry of egress, or another port.
fn widen(g: &mut Gen, access: &mut AccessSet) {
    let AccessSet::Container {
        files: Some(files),
        volumes: Some(volumes),
        network: Some(network),
        published: Some(published),
    } = access
    else {
        return;
    };
    for _ in 0..g.index(4) {
        match g.index(5) {
            0 => {
                let raise = |m| if m == Mode::None { Mode::Ro } else { Mode::Rw };
                *files = remapped(files, raise);
            }
            1 => volumes.push(Volume {
                source: VolumeSource::Host("/srv/other".into()),
                target: "/o".into(),
                mode: Mode::Rw,
            }),
            2 => {
                *network = match network {
                    NetReach::Class(NetClass::None, w) => {
                        NetReach::Class(NetClass::Default, w.take())
                    }
                    NetReach::Class(_, w) => NetReach::Class(NetClass::Host, w.take()),
                    NetReach::Egress(_) => NetReach::Class(NetClass::Default, None),
                };
            }
            3 => {
                if let NetReach::Egress(entries) = network {
                    entries.push(EgressEntry::parse("elsewhere.example:443").unwrap());
                }
            }
            _ => published.push(Published {
                addresses: vec!["0.0.0.0".parse().unwrap()],
                ports: Some(Ports(9999, 9999)),
            }),
        }
    }
}

// Entries of `egress` (spec 10.12).

#[test]
fn an_entry_covers_itself() {
    check(|g| {
        let entry = egress_entry(g);
        assert!(entry.covers(&entry), "{entry}");
    });
}

/// Over every name and wildcard of up to three labels.
#[test]
fn covers_transitively() {
    let mut names = vec![String::new()];
    let mut entries = Vec::new();
    for _ in 0..3 {
        let longer = names
            .iter()
            .flat_map(|n| ["a", "b"].map(|l| format!("{l}.{n}")));
        names = longer.collect();
        for name in &names {
            let name = name.trim_end_matches('.').to_string();
            for host in [EgressHost::Name(name.clone()), EgressHost::Wildcard(name)] {
                entries.push(EgressEntry { host, port: 443 });
            }
        }
    }
    assert_eq!(entries.len(), 2 * (2 + 4 + 8));
    for a in &entries {
        for b in entries.iter().filter(|b| a.covers(b)) {
            for c in entries.iter().filter(|c| b.covers(c)) {
                assert!(a.covers(c), "{a} covers {b}, which covers {c}");
            }
        }
    }
}

#[test]
fn no_entry_covers_one_on_another_port() {
    check(|g| {
        let (a, mut b) = (egress_entry(g), egress_entry(g));
        b.port = if a.port == 443 { 80 } else { 443 };
        assert!(!a.covers(&b), "{a} {b}");
    });
}

#[test]
fn a_wildcard_never_covers_its_own_domain() {
    check(|g| {
        let (domain, port) = (name(g), *g.pick(&[80, 443]));
        let on = |host| EgressEntry { host, port };
        let wildcard = on(EgressHost::Wildcard(domain.clone()));
        assert!(!wildcard.covers(&on(EgressHost::Name(domain))));
    });
}

#[test]
fn what_is_written_reads_back_as_the_same_entry() {
    check(|g| {
        let entry = egress_entry(g);
        assert_eq!(EgressEntry::parse(&entry.to_string()), Ok(entry));
    });
}

#[test]
fn reads_a_name_in_any_case_and_with_a_final_dot_as_the_same_name() {
    assert_eq!(
        EgressEntry::parse("Registry.NPMjs.org.:443").unwrap(),
        EgressEntry::parse("registry.npmjs.org:443").unwrap()
    );
}

// Entries of `inbound` (spec 10.11).

#[test]
fn what_is_written_reads_back_as_the_same_entry_of_inbound() {
    check(|g| {
        let entry = inbound_entry(g);
        assert_eq!(InboundEntry::parse(&entry.to_string()), Ok(entry));
    });
}

// Paths that give what the host has (spec 10.11).

fn is_host(path: &str) -> bool {
    VolumeSource::Host(path.into()).is_host_equivalent()
}

#[test]
fn a_path_written_with_dots_means_the_path_it_resolves_to() {
    check(|g| {
        let path = path(g);
        let same = rewritten(g, &path);
        assert_eq!(is_host(&same), is_host(&path), "{same} is {path}");
    });
}

#[test]
fn what_is_under_the_kernels_trees_or_an_engines_state_is_the_host() {
    check(|g| {
        let rest = path(g);
        for base in [
            "/proc",
            "/sys",
            "/dev",
            "/var/lib/docker",
            "/run/containerd",
            "/etc",
        ] {
            assert!(is_host(&format!("{base}{rest}")), "{base}{rest}");
        }
    });
}

#[test]
fn every_directory_that_holds_a_path_of_an_engine_or_the_host_is_the_host() {
    for path in [
        "/var/run/docker.sock",
        "/run/podman",
        "/var/lib/containerd",
        "/root",
    ] {
        for (at, _) in path.match_indices('/') {
            let above = &path[..at.max(1)];
            assert!(is_host(above), "{above}");
        }
    }
}

#[test]
fn a_path_ending_in_an_engines_socket_is_the_host_wherever_it_is() {
    check(|g| {
        let path = path(g);
        for socket in ["docker", "podman", "containerd", "buildkitd"] {
            let socket = format!("{path}/{socket}.sock");
            assert!(is_host(&socket), "{socket}");
        }
    });
}

#[test]
fn the_directory_a_rootless_engine_keeps_its_socket_in_is_the_host() {
    assert!(is_host("/run/user/1000"));
}

// A use against a constraint (spec 10.11).

#[test]
fn no_constraint_finds_nothing() {
    check(|g| assert_eq!(Constraint::default().check(&access(g)), []));
}

#[test]
fn the_host_exceeds_every_component_a_constraint_gives_but_secrets() {
    check(|g| {
        let c = constraint(g);
        let found = c.check(&the_host());
        let fields: Vec<&str> = found.iter().map(Finding::field).collect();
        for (field, given) in [
            ("files", c.files.is_some()),
            ("volumes", c.volumes.is_some()),
            ("outbound", c.outbound.is_some()),
            ("inbound", c.inbound.is_some()),
        ] {
            assert!(!given || fields.contains(&field), "{field} of {c}");
        }
    });
}

#[test]
fn a_narrower_constraint_never_admits_what_a_wider_one_does_not() {
    check(|g| {
        let (wide, access) = (constraint(g), access(g));
        let mut narrower = wide.clone();
        narrow(g, &mut narrower);
        assert!(
            admits(&wide, &access) || !admits(&narrower, &access),
            "{narrower} admits what {wide} does not: {access:?}"
        );
    });
}

#[test]
fn a_use_that_reaches_more_is_never_admitted_where_one_that_reaches_less_is_not() {
    check(|g| {
        let (c, less) = (constraint(g), access(g));
        let mut more = less.clone();
        widen(g, &mut more);
        assert!(
            admits(&c, &less) || !admits(&c, &more),
            "{c} admits {more:?} and not {less:?}"
        );
    });
}

fn outbound(bound: NetBound) -> Constraint {
    Constraint {
        outbound: Some(bound),
        ..Constraint::default()
    }
}

#[test]
fn an_outbound_class_admits_every_narrower_one() {
    for bound in CLASSES {
        for reach in CLASSES {
            let access = only_network(NetReach::Class(reach, None));
            let admitted = admits(&outbound(NetBound::Class(bound)), &access);
            assert_eq!(admitted, reach <= bound, "{bound:?} {reach:?}");
        }
    }
}

#[test]
fn an_egress_bound_admits_a_use_whose_entries_it_covers_and_no_other() {
    check(|g| {
        let (bound, used) = (egress_entries(g), egress_entries(g));
        let covered = used.iter().all(|u| bound.iter().any(|b| b.covers(u)));
        let constraint = outbound(NetBound::Egress(bound));
        let access = only_network(NetReach::Egress(used));
        assert_eq!(admits(&constraint, &access), covered);
    });
}

#[test]
fn judges_a_volume_by_the_path_it_resolves_to_not_by_how_it_is_written() {
    let host = |p: &str| VolumeSource::Host(p.into());
    let bound = Constraint {
        volumes: Some(VolumeBound::Listed(vec![(host("/tmp/cache"), Mode::Rw)])),
        ..Constraint::default()
    };
    let found = bound.check(&AccessSet::Container {
        files: None,
        volumes: Some(vec![Volume {
            source: host("/tmp/cache/../../home/me/.ssh"),
            target: "/k".into(),
            mode: Mode::Rw,
        }]),
        network: None,
        published: None,
    });
    let fields: Vec<&str> = found.iter().map(Finding::field).collect();
    assert_eq!(fields, ["volumes"]);
}

// Implication between constraints (spec 10.11): that of one constraint to
// another is exactly that every use within the first is within the
// second. The constraints here are made from a few entries that bear on
// one another.

fn volume_pool() -> Vec<(VolumeSource, Mode)> {
    let host = |p: &str| VolumeSource::Host(p.into());
    vec![
        (host("/data"), Mode::Ro),
        (host("/data/sub"), Mode::Rw),
        (host("/opt"), Mode::Rw),
        (VolumeSource::Named("cache".into()), Mode::Rw),
    ]
}

fn egress_pool() -> Vec<EgressEntry> {
    let entries = [
        "*.github.com:443",
        "api.github.com:443",
        "registry.npmjs.org:443",
        "*.npmjs.org:443",
        "example.com:80",
    ];
    entries.map(|t| EgressEntry::parse(t).unwrap()).to_vec()
}

fn inbound_pool() -> Vec<InboundEntry> {
    let entries = [
        "127.0.0.1",
        "::1",
        "0.0.0.0",
        "::",
        "127.0.0.1:8000-8010",
        "127.0.0.1:8080",
        "0.0.0.0:80",
    ];
    entries.map(|t| InboundEntry::parse(t).unwrap()).to_vec()
}

fn mostly<T>(g: &mut Gen, f: impl FnOnce(&mut Gen) -> T) -> Option<T> {
    g.chance(2, 3).then(|| f(g))
}

fn related(g: &mut Gen) -> Constraint {
    Constraint {
        files: mostly(g, |g| {
            let dot = *g.pick(&["none", "ro", "rw"]);
            if g.bool() {
                return AccessTable::scalar(Mode::parse(dot).unwrap());
            }
            let rest = [
                ("src", *g.pick(&["ro", "rw"])),
                ("dist", "rw"),
                ("dist/x", "none"),
                (".git", "none"),
            ];
            let table = [&[(".", dot)], &some_of(g, &rest)[..]].concat();
            AccessTable::parse(&table).unwrap()
        }),
        volumes: mostly(g, |g| {
            if g.bool() {
                VolumeBound::Any
            } else {
                VolumeBound::Listed(some_of(g, &volume_pool()))
            }
        }),
        outbound: mostly(g, |g| {
            if g.bool() {
                NetBound::Class(*g.pick(&[NetClass::None, NetClass::Default]))
            } else {
                NetBound::Egress(some_of(g, &egress_pool()))
            }
        }),
        inbound: mostly(g, |g| {
            if g.bool() {
                InboundBound::Any
            } else {
                InboundBound::Listed(some_of(g, &inbound_pool()))
            }
        }),
        secrets: None,
        runs: mostly(g, |g| some_of(g, &[Profile::Local, Profile::Container])),
    }
}

fn publishes(entry: InboundEntry) -> Published {
    Published {
        addresses: vec![entry.address],
        ports: entry.ports,
    }
}

fn at_t((source, mode): (VolumeSource, Mode)) -> Volume {
    Volume {
        source,
        target: "/t".into(),
        mode,
    }
}

fn related_use(g: &mut Gen) -> AccessSet {
    if g.chance(1, 7) {
        return the_host();
    }
    let given = related(g).files;
    let files = [
        AccessTable::scalar(Mode::Rw),
        AccessTable::scalar(Mode::None),
        given.unwrap_or(AccessTable::scalar(Mode::Ro)),
    ];
    let other = (VolumeSource::Named("other".into()), Mode::Rw);
    let volumes = [volume_pool(), vec![other]].concat();
    let mut ports: Vec<Published> = inbound_pool().into_iter().map(publishes).collect();
    ports.push(Published::parse("8080:80"));
    // Now and then the option of a component is computed.
    fn known<T>(g: &mut Gen, f: impl FnOnce(&mut Gen) -> T) -> Option<T> {
        g.chance(5, 6).then(|| f(g))
    }
    AccessSet::Container {
        files: known(g, |g| g.pick(&files).clone()),
        volumes: known(g, |g| some_of(g, &volumes).into_iter().map(at_t).collect()),
        network: known(g, |g| {
            if g.bool() {
                NetReach::Class(*g.pick(&CLASSES), None)
            } else {
                NetReach::Egress(some_of(g, &egress_pool()))
            }
        }),
        published: known(g, |g| some_of(g, &ports)),
    }
}

/// Uses that tell two constraints apart: the host, and containers that
/// reach as little as any constraint admits in every component but one,
/// in which they reach as far as either names, or further, or which is
/// not known, as where its option is computed. A use is checked component
/// by component, so these are enough.
fn witnesses(a: &Constraint, b: &Constraint) -> Vec<AccessSet> {
    let quiet = || {
        (
            AccessTable::scalar(Mode::None),
            vec![],
            NetReach::Class(NetClass::None, Some("none".into())),
            vec![],
        )
    };
    let container = |(files, volumes, network, published)| AccessSet::Container {
        files: Some(files),
        volumes: Some(volumes),
        network: Some(network),
        published: Some(published),
    };
    let mut files = vec![AccessTable::scalar(Mode::Rw), AccessTable::scalar(Mode::Ro)];
    let mut volumes: Vec<(VolumeSource, Mode)> = vec![
        (VolumeSource::Host("/elsewhere".into()), Mode::Rw),
        (VolumeSource::Named("other".into()), Mode::Rw),
        (VolumeSource::Base("./cache".into()), Mode::Rw),
    ];
    let mut networks = vec![
        NetReach::Class(NetClass::Default, None),
        NetReach::Class(NetClass::Host, Some("host".into())),
        NetReach::Egress(vec![EgressEntry::parse("elsewhere.example:443").unwrap()]),
    ];
    let mut ports = ["8080:80", "80", "192.0.2.1:8080:80"]
        .map(Published::parse)
        .to_vec();
    for c in [a, b] {
        files.extend(c.files.clone());
        if let Some(VolumeBound::Listed(listed)) = &c.volumes {
            volumes.extend(listed.iter().cloned());
        }
        if let Some(NetBound::Egress(listed)) = &c.outbound {
            networks.extend(listed.iter().map(|e| NetReach::Egress(vec![e.clone()])));
        }
        if let Some(InboundBound::Listed(listed)) = &c.inbound {
            ports.extend(listed.iter().cloned().map(publishes));
        }
    }
    let mut out = vec![the_host(), container(quiet())];
    out.extend(
        files
            .into_iter()
            .map(|f| container((f, quiet().1, quiet().2, quiet().3))),
    );
    for volume in volumes {
        out.push(container((
            quiet().0,
            vec![at_t(volume)],
            quiet().2,
            quiet().3,
        )));
    }
    for network in networks {
        out.push(container((quiet().0, quiet().1, network, quiet().3)));
    }
    for port in ports {
        out.push(container((quiet().0, quiet().1, quiet().2, vec![port])));
    }
    for unknown in 0..4 {
        let (files, volumes, network, published) = quiet();
        out.push(AccessSet::Container {
            files: (unknown != 0).then_some(files),
            volumes: (unknown != 1).then_some(volumes),
            network: (unknown != 2).then_some(network),
            published: (unknown != 3).then_some(published),
        });
    }
    out
}

#[test]
fn implies_exactly_where_the_first_admits_no_use_the_second_does_not() {
    check_cases(2000, |g| {
        let (a, b) = (related(g), related(g));
        let told_apart = witnesses(&a, &b)
            .into_iter()
            .find(|u| admits(&a, u) && !admits(&b, u));
        assert_eq!(
            a.implies(&b),
            told_apart.is_none(),
            "{a}\n{b}\n{told_apart:?}"
        );
    });
}

#[test]
fn implies_soundly_on_any_use() {
    check_cases(2000, |g| {
        let (a, b, access) = (related(g), related(g), related_use(g));
        let holds = !(a.implies(&b) && admits(&a, &access)) || admits(&b, &access);
        assert!(holds, "{a}\n{b}\n{access:?}");
    });
}

#[test]
fn implies_no_bound_on_what_the_first_leaves_out() {
    let contained = Constraint {
        runs: Some(vec![Profile::Container]),
        ..Constraint::default()
    };
    let files = Constraint {
        files: Some(AccessTable::scalar(Mode::Rw)),
        ..contained.clone()
    };
    let volumes = Constraint {
        volumes: Some(VolumeBound::Any),
        ..contained.clone()
    };
    let inbound = Constraint {
        inbound: Some(InboundBound::Any),
        ..contained.clone()
    };
    for bounded in [files, volumes, inbound] {
        assert!(!contained.implies(&bounded), "{bounded}");
        assert!(bounded.implies(&contained), "{bounded}");
    }
}

#[test]
fn implies_reflexively_and_transitively() {
    check_cases(1000, |g| {
        let (a, mut b) = (related(g), related(g));
        assert!(a.implies(&a), "{a}");
        // Three made apart are seldom related.
        if g.bool() {
            b = a.clone();
            b.runs = None;
        }
        let c = Constraint {
            files: None,
            ..b.clone()
        };
        let c = if g.bool() { c } else { related(g) };
        if a.implies(&b) && b.implies(&c) {
            assert!(a.implies(&c), "{a}\n{b}\n{c}");
        }
    });
}

#[test]
fn compares_secrets_by_the_names_they_give() {
    let secrets = |bound| Constraint {
        secrets: Some(bound),
        ..Constraint::default()
    };
    let named = |names: &[&str]| {
        let names = names.iter().map(|n| ((*n).into(), Span::NONE));
        secrets(SecretBound::Named(names.collect()))
    };
    let none = secrets(SecretBound::None);
    assert!(named(&["token"]).implies(&named(&["token", "key"])));
    assert!(!named(&["token", "key"]).implies(&named(&["token"])));
    assert!(none.implies(&named(&["token"])));
    assert!(!named(&["token"]).implies(&none));
    assert!(!Constraint::default().implies(&named(&[])));
}

#[test]
fn nothing_is_admitted_by_terms_no_single_use_fits() {
    let runs = |p| Constraint {
        runs: Some(vec![p]),
        ..Constraint::default()
    };
    let no_network = outbound(NetBound::Class(NetClass::None));
    assert!(admits_nothing(&[&runs(Profile::Local), &no_network]));
    let (local, container) = (runs(Profile::Local), runs(Profile::Container));
    assert!(admits_nothing(&[&local, &container]));
}

#[test]
fn nothing_is_admitted_exactly_where_no_use_fits_every_term() {
    check_cases(2000, |g| {
        let (a, b) = (related(g), related(g));
        let fits = |u: &AccessSet| admits(&a, u) && admits(&b, u);
        let fitting = witnesses(&a, &b).into_iter().find(fits);
        let nothing = admits_nothing(&[&a, &b]);
        assert_eq!(nothing, fitting.is_none(), "{a}\n{b}\n{fitting:?}");
    });
}
