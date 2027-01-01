//! How the options that enter an access set are read (spec 10.2, 10.11,
//! 10.12): every form an entry may take and every one it may not, with
//! what a refusal says. The laws are in `access_laws`.

use std::net::IpAddr;

use lask_check::access::{
    AccessSet, AccessTable, Constraint, EgressEntry, Finding, InboundBound, InboundEntry, Mode,
    NetBound, NetClass, NetReach, Ports, Profile, Published, SecretBound, Volume, VolumeBound,
    VolumeSource, check_base_mount,
};

/// An entry of `egress` as it is written back.
fn entry(t: &str) -> Result<String, String> {
    EgressEntry::parse(t).map(|e| e.to_string())
}

fn inbound(t: &str) -> Result<String, String> {
    InboundEntry::parse(t).map(|e| e.to_string())
}

#[track_caller]
fn reads(read: fn(&str) -> Result<String, String>, forms: &[(&str, &str)]) {
    for (written, back) in forms {
        assert_eq!(read(written).as_deref(), Ok(*back), "{written}");
    }
}

#[track_caller]
fn refuses(entries: &[&str]) {
    for t in entries {
        assert!(entry(t).is_err(), "{t}");
    }
}

fn address(t: &str) -> IpAddr {
    t.parse().unwrap()
}

// Modes (spec 10.2).

const MODES: [(&str, Mode); 3] = [("none", Mode::None), ("ro", Mode::Ro), ("rw", Mode::Rw)];

#[test]
fn reads_the_three_modes_ordered_by_what_they_permit() {
    for (text, mode) in MODES {
        assert_eq!(Mode::parse(text), Ok(mode));
    }
    assert!(Mode::None < Mode::Ro && Mode::Ro < Mode::Rw);
}

#[test]
fn refuses_any_other_mode_naming_the_three() {
    let why = r#"'readonly' is not a mode: give "rw", "ro" or "none""#;
    assert_eq!(Mode::parse("readonly").unwrap_err(), why);
    assert!(Mode::parse("RW").is_err());
    assert!(Mode::parse("").is_err());
}

#[test]
fn writes_each_mode_back_as_it_is_read() {
    for (text, mode) in MODES {
        assert_eq!(mode.text(), text);
    }
}

// `base_mount` (spec 10.2).

#[track_caller]
fn refuses_base_mount(paths: &[&str], why: &str) {
    for path in paths {
        let found = check_base_mount(path).unwrap_err();
        assert_eq!(found, format!("'base_mount' {why}"), "{path}");
    }
}

#[test]
fn accepts_an_absolute_normalized_path() {
    for path in ["/src", "/a/b/c", "/procx", "/devices", "/work"] {
        assert_eq!(check_base_mount(path), Ok(()), "{path}");
    }
}

#[test]
fn refuses_a_relative_path() {
    refuses_base_mount(&["src", ""], "must be an absolute path, such as \"/src\"");
}

#[test]
fn refuses_the_root() {
    refuses_base_mount(&["/"], "must not be '/'");
}

#[test]
fn refuses_a_path_that_is_not_normalized() {
    refuses_base_mount(
        &["/a//b", "/a/./b", "/a/../b", "/a/", "/..", "//a"],
        "must be normalized: no empty, '.' or '..' component and no trailing '/'",
    );
}

#[test]
fn refuses_the_trees_the_engine_provides() {
    refuses_base_mount(
        &["/proc", "/sys/fs", "/dev/shm"],
        "must not be /proc, /sys or /dev, or under them",
    );
}

#[test]
fn refuses_a_comma_which_would_split_the_field_of_mount() {
    refuses_base_mount(&["/a,b"], "must not contain a comma");
}

// `base_access` tables (spec 10.2).

fn table(entries: &[(&str, &str)]) -> Vec<(String, Mode)> {
    let table = AccessTable::parse(entries).unwrap();
    table.entries().to_vec()
}

#[track_caller]
fn refuses_table(entries: &[(&str, &str)], why: &str) {
    assert_eq!(AccessTable::parse(entries).unwrap_err(), why);
}

#[test]
fn orders_the_keys_shortest_first_so_that_a_longer_one_is_mounted_over() {
    let table = table(&[("a/b/c", "none"), ("a", "ro"), (".", "rw"), ("a/b", "rw")]);
    let expected = [
        (".", Mode::Rw),
        ("a", Mode::Ro),
        ("a/b", Mode::Rw),
        ("a/b/c", Mode::None),
    ];
    assert_eq!(table, expected.map(|(k, m)| (k.to_string(), m)));
}

#[test]
fn requires_a_mode_for_the_base_directory_itself() {
    let why = r#"a 'base_access' table must give ".", the mode of every path no other key names"#;
    refuses_table(&[], why);
}

#[test]
fn refuses_a_key_outside_the_base_directory_or_not_normalized() {
    for key in ["/etc", "../up", "a/../b", "./a", "a/", "a//b", ".."] {
        let why = format!(
            "'{key}' must be a path inside the base directory, written relative to it without '.' or '..'"
        );
        refuses_table(&[(".", "ro"), (key, "rw")], &why);
    }
}

#[test]
fn refuses_a_key_with_a_comma() {
    let why = "'a,b' must not contain a comma";
    refuses_table(&[(".", "ro"), ("a,b", "rw")], why);
}

#[test]
fn refuses_a_mode_that_is_not_one() {
    let why = r#"'rx' is not a mode: give "rw", "ro" or "none""#;
    refuses_table(&[(".", "rx")], why);
}

#[test]
fn gives_a_path_the_mode_of_the_longest_key_that_is_it_or_holds_it() {
    let table = [(".", "ro"), ("dist", "rw"), ("dist/secret", "none")];
    let table = AccessTable::parse(&table).unwrap();
    for (path, mode) in [
        ("dist", Mode::Rw),
        ("dist/a.js", Mode::Rw),
        ("dist/secret", Mode::None),
        ("dist/secret/k", Mode::None),
        ("distx", Mode::Ro),
        ("src", Mode::Ro),
        ("dist/secretx", Mode::Rw),
    ] {
        assert_eq!(table.mode_at(path), mode, "{path}");
    }
}

#[test]
fn reads_the_mode_alone_as_the_table_of_the_base_directory() {
    let scalar = AccessTable::scalar(Mode::Ro);
    assert_eq!(scalar.entries(), [(".".to_string(), Mode::Ro)]);
}

/// `.` has no components, so it is above every path.
#[test]
fn compares_keys_by_their_components() {
    let table = AccessTable::parse(&[("a/b", "rw"), (".", "none")]).unwrap();
    assert_eq!(table.mode_at("."), Mode::None);
    assert_eq!(table.mode_at("a"), Mode::None);
    assert_eq!(table.mode_at("a/b"), Mode::Rw);
}

// Volumes, as `--volume` reads them (spec 10.11).

#[track_caller]
fn volume(t: &str, source: VolumeSource, target: &str, mode: Mode) {
    let expected = Volume {
        source,
        target: target.into(),
        mode,
    };
    assert_eq!(Volume::parse(t), Some(expected), "{t}");
}

fn host(path: &str) -> VolumeSource {
    VolumeSource::Host(path.into())
}

fn named(name: &str) -> VolumeSource {
    VolumeSource::Named(name.into())
}

fn source(t: &str) -> VolumeSource {
    Volume::parse(t).unwrap().source
}

#[test]
fn reads_a_host_path_a_named_volume_and_the_mode() {
    volume("/data:/d", host("/data"), "/d", Mode::Rw);
    volume("cache:/c:ro", named("cache"), "/c", Mode::Ro);
    volume("/x:/y:z,ro", host("/x"), "/y", Mode::Ro);
    volume("/x:/y:rw", host("/x"), "/y", Mode::Rw);
}

#[test]
fn reads_an_anonymous_volume_as_holding_nothing_of_the_host() {
    assert_eq!(Volume::parse("/only-a-target"), None);
}

#[test]
fn reads_a_source_with_a_leading_dot_as_relative_to_the_base_directory() {
    assert_eq!(source("./data:/d"), VolumeSource::Base("data".into()));
    let socket = VolumeSource::Base("../../var/run/docker.sock".into());
    assert_eq!(source("./../../var/run/docker.sock:/s"), socket);
}

#[test]
fn reads_a_host_path_normalized() {
    let ssh = source("/tmp/cache/../../home/me/.ssh:/k");
    assert_eq!(ssh, host("/home/me/.ssh"));
}

// The class of a network (spec 10.11).

#[test]
fn reads_none_the_default_a_named_network_and_the_host() {
    for (network, class) in [
        (None, NetClass::Default),
        (Some("none"), NetClass::None),
        (Some("bridge"), NetClass::Default),
        (Some("my_net-1.x"), NetClass::Default),
        (Some("host"), NetClass::Host),
    ] {
        assert_eq!(NetClass::of(network), class, "{network:?}");
    }
}

#[test]
fn reads_the_network_of_another_container_or_namespace_as_the_host() {
    for network in ["container:db", "ns:/proc/1/ns/net", "", "-x", "a b"] {
        assert_eq!(NetClass::of(Some(network)), NetClass::Host, "{network:?}");
    }
}

#[test]
fn writes_each_class_back() {
    let all = [NetClass::None, NetClass::Default, NetClass::Host];
    assert_eq!(all.map(NetClass::text), ["none", "default", "host"]);
}

// Entries of `egress` (spec 10.12).

#[test]
fn reads_a_name_without_regard_to_case_or_a_trailing_dot() {
    reads(
        entry,
        &[
            ("Example.COM:443", "example.com:443"),
            ("example.com.:443", "example.com:443"),
            ("xn--bcher-kva.example:443", "xn--bcher-kva.example:443"),
            ("_srv.example.com:8443", "_srv.example.com:8443"),
        ],
    );
}

#[test]
fn reads_a_wildcard_over_a_domain() {
    reads(
        entry,
        &[
            ("*.example.com:443", "*.example.com:443"),
            ("*.Example.com.:443", "*.example.com:443"),
            ("*.com:443", "*.com:443"),
        ],
    );
}

#[test]
fn refuses_a_wildcard_anywhere_but_the_leftmost_label_or_alone() {
    refuses(&[
        "*:443",
        "a.*.com:443",
        "*.*.com:443",
        "**.com:443",
        "*example.com:443",
        "*.:443",
    ]);
}

#[test]
fn reads_ipv4_and_bracketed_ipv6_addresses() {
    reads(
        entry,
        &[
            ("10.0.0.1:80", "10.0.0.1:80"),
            ("0.0.0.0:1", "0.0.0.0:1"),
            ("255.255.255.255:65535", "255.255.255.255:65535"),
            ("[::1]:443", "[::1]:443"),
            ("[::]:80", "[::]:80"),
            ("[2001:DB8::1]:443", "[2001:db8::1]:443"),
            ("[1:2:3:4:5:6:7:8]:1", "[1:2:3:4:5:6:7:8]:1"),
        ],
    );
}

/// The longest run of zeroes, the first of equal ones, and never a single
/// group.
#[test]
fn writes_ipv6_in_its_shortest_form() {
    reads(
        entry,
        &[
            ("[1:0:0:2:0:0:0:3]:1", "[1:0:0:2::3]:1"),
            ("[1:0:0:2:0:0:3:4]:1", "[1::2:0:0:3:4]:1"),
            ("[1:0:2:3:4:5:6:7]:1", "[1:0:2:3:4:5:6:7]:1"),
            ("[0:0:0:0:0:0:0:1]:1", "[::1]:1"),
            ("[1:0:0:0:0:0:0:0]:1", "[1::]:1"),
            ("[0001:0002::0003]:1", "[1:2::3]:1"),
        ],
    );
}

#[test]
fn reads_an_ipv6_address_that_ends_in_an_ipv4_one() {
    reads(entry, &[("[::ffff:10.0.0.1]:443", "[::ffff:a00:1]:443")]);
}

#[test]
fn refuses_an_ipv6_address_that_is_not_in_brackets() {
    refuses(&["::1:443"]);
}

#[test]
fn refuses_a_malformed_ipv6_address() {
    refuses(&[
        "[1::2::3]:1",
        "[1:2:3:4:5:6:7:8:9]:1",
        "[12345::]:1",
        "[g::]:1",
        "[1:2:3:4:5:6:7]:1",
        "[::1:2:3:4:5:6:7:8]:1",
        "[]:1",
    ]);
}

#[test]
fn refuses_a_port_that_is_missing_out_of_range_signed_padded_or_a_range() {
    refuses(&[
        "a.com",
        "a.com:",
        "a.com:0",
        "a.com:65536",
        "a.com:+443",
        "a.com:0443",
        "a.com:8000-8010",
        "a.com:443 ",
        "a.com:4a3",
        "a.com:999999",
    ]);
}

#[test]
fn refuses_an_address_range_a_scheme_a_path_or_a_user() {
    refuses(&[
        "10.0.0.0/8:443",
        "https://a.com:443",
        "a.com/x:443",
        "u@a.com:443",
        "a com:443",
    ]);
}

#[test]
fn refuses_a_label_that_starts_or_ends_with_a_hyphen_or_is_empty_or_too_long() {
    let label = |n: usize| format!("{}.com:1", "a".repeat(n));
    refuses(&["-a.com:1", "a-.com:1", "a..com:1", ".a.com:1", &label(64)]);
    assert!(entry(&label(63)).is_ok());
}

#[test]
fn refuses_a_name_longer_than_253_characters() {
    let name = vec!["a".repeat(62); 4].join(".");
    assert_eq!(name.len(), 251);
    assert!(entry(&format!("{name}:1")).is_ok());
    refuses(&[&format!("{name}.abc:1")]);
}

#[test]
fn says_what_it_could_not_read() {
    for (t, why) in [
        ("a.com", "'a.com' is not <host>:<port>"),
        ("a.com:0", "'a.com:0' has no port from 1 to 65535"),
        ("[zz]:1", "'[zz]' is not an IPv6 address"),
        (
            "::1:443",
            "'::1:443': an IPv6 address is written in brackets",
        ),
    ] {
        assert_eq!(entry(t).unwrap_err(), why);
    }
}

// What an entry of `egress` covers (spec 10.12).

fn covers(a: &str, b: &str) -> bool {
    let entry = |t| EgressEntry::parse(t).unwrap();
    entry(a).covers(&entry(b))
}

#[test]
fn covers_the_same_host_on_the_same_port_compared_as_read() {
    assert!(covers("Example.com.:443", "example.com:443"));
}

#[test]
fn covers_addresses_only_by_the_same_address() {
    assert!(covers("[::1]:443", "[0:0:0:0:0:0:0:1]:443"));
    assert!(!covers("10.0.0.1:443", "10.0.0.2:443"));
}

#[test]
fn does_not_cover_an_address_by_a_name_or_the_reverse() {
    assert!(!covers("localhost:443", "127.0.0.1:443"));
    assert!(!covers("127.0.0.1:443", "localhost:443"));
}

#[test]
fn does_not_cover_a_name_that_only_ends_in_the_same_letters() {
    assert!(!covers("*.example.com:443", "badexample.com:443"));
}

// Published ports, as `--publish` reads them (spec 10.11).

#[track_caller]
fn published(t: &str, addresses: &[&str], ports: Option<Ports>) {
    let addresses = addresses.iter().map(|a| address(a)).collect();
    assert_eq!(Published::parse(t), Published { addresses, ports }, "{t}");
}

const EVERYWHERE: &[&str] = &["0.0.0.0", "::"];

#[test]
fn reads_an_address_a_host_port_and_a_container_port() {
    let port = Some(Ports(8080, 8080));
    published("127.0.0.1:8080:80", &["127.0.0.1"], port);
    published("[::1]:8080:80", &["::1"], port);
}

#[test]
fn reads_an_entry_that_names_no_address_as_every_interface_of_both_families() {
    published("8080:80", EVERYWHERE, Some(Ports(8080, 8080)));
    published("80", EVERYWHERE, None);
    published("80/udp", EVERYWHERE, None);
}

#[test]
fn reads_ports_the_engine_chooses_where_no_host_port_is_named() {
    published("127.0.0.1::80", &["127.0.0.1"], None);
    published("[::1]::80/tcp", &["::1"], None);
}

#[test]
fn reads_a_port_range() {
    let ports = Some(Ports(8000, 8010));
    published("127.0.0.1:8000-8010:80-90", &["127.0.0.1"], ports);
}

#[test]
fn reads_what_it_cannot_read_as_every_port_on_every_interface() {
    for t in [
        "localhost:8080:80",
        "8080:0",
        "9000-8000:80",
        "a:b:c:d",
        "",
        "[::1:8080:80",
        "127.0.0.1:80",
        "70000:80",
    ] {
        published(t, EVERYWHERE, None);
    }
}

// Entries of `inbound` (spec 10.11).

#[test]
fn reads_an_address_alone_of_either_family() {
    reads(
        inbound,
        &[
            ("127.0.0.1", "127.0.0.1"),
            ("0.0.0.0", "0.0.0.0"),
            ("::1", "::1"),
            ("[::1]", "::1"),
            ("::", "::"),
        ],
    );
}

#[test]
fn reads_an_address_with_a_port_or_a_range() {
    reads(
        inbound,
        &[
            ("127.0.0.1:8080", "127.0.0.1:8080"),
            ("[::1]:8000-8010", "[::1]:8000-8010"),
            ("10.0.0.1:1-65535", "10.0.0.1:1-65535"),
        ],
    );
}

#[test]
fn refuses_any_other_entry_of_inbound() {
    for t in [
        "localhost",
        "localhost:80",
        "127.0.0.1:0",
        "127.0.0.1:65536",
        "127.0.0.1:90-80",
        "127.0.0.1:",
        "1.2.3:80",
        "[::1]:",
        "*:80",
    ] {
        let why = format!("'{t}' is not <addr> or <addr>:<port>, with an IP address");
        assert_eq!(inbound(t).unwrap_err(), why);
    }
}

// What a constraint admits of published ports (spec 10.11).

fn only(entries: &[&str]) -> Constraint {
    let entries = entries.iter().map(|t| InboundEntry::parse(t).unwrap());
    Constraint {
        inbound: Some(InboundBound::Listed(entries.collect())),
        ..Constraint::default()
    }
}

/// What is known only to publish these.
fn publishing(ports: &[&str]) -> AccessSet {
    AccessSet::Container {
        files: None,
        volumes: None,
        network: None,
        published: Some(ports.iter().map(|p| Published::parse(p)).collect()),
    }
}

fn admits(constraint: &Constraint, ports: &[&str]) -> bool {
    constraint.check(&publishing(ports)).is_empty()
}

#[test]
fn admits_a_port_on_a_listed_address() {
    assert!(admits(&only(&["127.0.0.1"]), &["127.0.0.1:8080:80"]));
    let range = only(&["127.0.0.1:8000-8100"]);
    assert!(admits(&range, &["127.0.0.1:8080:80"]));
    assert!(admits(&only(&["[::1]:8080"]), &["[::1]:8080:80"]));
}

#[test]
fn does_not_admit_a_range_wider_than_the_listed_one() {
    let range = only(&["127.0.0.1:8000-8010"]);
    assert!(!admits(&range, &["127.0.0.1:8005-8020:80"]));
}

#[test]
fn admits_a_port_the_engine_chooses_only_by_an_address_listed_with_no_port() {
    assert!(admits(&only(&["127.0.0.1"]), &["127.0.0.1::80"]));
    assert!(!admits(&only(&["127.0.0.1:1-65535"]), &["127.0.0.1::80"]));
}

#[test]
fn admits_an_entry_with_no_address_only_when_both_families_are_listed() {
    assert!(!admits(&only(&["0.0.0.0"]), &["8080:80"]));
    assert!(admits(&only(&["0.0.0.0", "::"]), &["8080:80"]));
}

#[test]
fn compares_addresses_as_addresses_not_as_they_are_written() {
    assert!(admits(&only(&["0:0:0:0:0:0:0:1"]), &["[::1]:8080:80"]));
}

#[test]
fn does_not_take_every_interface_to_admit_one_nor_the_reverse() {
    assert!(!admits(&only(&["127.0.0.1"]), &["0.0.0.0:8080:80"]));
    assert!(!admits(&only(&["0.0.0.0"]), &["127.0.0.1:8080:80"]));
}

#[test]
fn admits_no_port_with_false_and_any_with_true() {
    assert!(!admits(&only(&[]), &["127.0.0.1:8080:80"]));
    assert!(admits(&only(&[]), &[]));
    let any = Constraint {
        inbound: Some(InboundBound::Any),
        ..Constraint::default()
    };
    assert!(admits(&any, &["8080:80"]));
}

#[test]
fn names_where_the_port_is_opened() {
    let found = only(&["127.0.0.1"]).check(&publishing(&["[::1]:9000:80"]));
    let why = "a port is published on [::1]:9000".into();
    assert_eq!(found, [Finding::Exceeds("inbound", why)]);
}

// What a constraint admits of the network (spec 10.11, 10.12).

fn entries(entries: &[&str]) -> Vec<EgressEntry> {
    let entries = entries.iter().map(|t| EgressEntry::parse(t).unwrap());
    entries.collect()
}

/// What a bound on the network finds of a use.
fn found(bound: NetBound, network: NetReach) -> Vec<Finding> {
    let constraint = Constraint {
        outbound: Some(bound),
        ..Constraint::default()
    };
    constraint.check(&AccessSet::Container {
        files: None,
        volumes: None,
        network: Some(network),
        published: None,
    })
}

#[track_caller]
fn within(bound: NetBound, network: NetReach) {
    assert_eq!(found(bound, network), []);
}

#[track_caller]
fn beyond(bound: NetBound, network: NetReach) {
    let found = found(bound, network);
    let fields: Vec<&str> = found.iter().map(Finding::field).collect();
    assert_eq!(fields, ["outbound"]);
}

fn listed(list: &[&str]) -> NetBound {
    NetBound::Egress(entries(list))
}

fn egress(list: &[&str]) -> NetReach {
    NetReach::Egress(entries(list))
}

#[test]
fn admits_egress_by_a_list_that_covers_every_entry() {
    let npm = || listed(&["*.npmjs.org:443"]);
    within(npm(), egress(&["registry.npmjs.org:443"]));
    beyond(npm(), egress(&["npmjs.org:443"]));
}

#[test]
fn admits_egress_with_true_and_an_empty_egress_with_false() {
    within(NetBound::Class(NetClass::Default), egress(&["a.com:443"]));
    within(NetBound::Class(NetClass::None), egress(&[]));
    beyond(NetBound::Class(NetClass::None), egress(&["a.com:443"]));
}

#[test]
fn does_not_admit_the_default_network_by_a_list_but_admits_none() {
    let default = NetReach::Class(NetClass::Default, None);
    beyond(listed(&["a.com:443"]), default);
    let none = NetReach::Class(NetClass::None, Some("none".into()));
    within(listed(&["a.com:443"]), none);
}

#[test]
fn does_not_admit_the_hosts_network_by_true() {
    let host = NetReach::Class(NetClass::Host, Some("host".into()));
    let why = r#"the network is "host""#.into();
    let found = found(NetBound::Class(NetClass::Default), host);
    assert_eq!(found, [Finding::Exceeds("outbound", why)]);
}

// Constraints written back (spec 10.11).

#[test]
fn writes_nothing_for_a_constraint_without_fields() {
    assert_eq!(Constraint::default().to_string(), "within {}");
}

#[test]
fn writes_every_field_in_its_order() {
    let volumes = vec![(host("/tmp/c"), Mode::Ro), (named("cache"), Mode::Rw)];
    let inbound = ["127.0.0.1:8000-8010", "::"].map(|t| InboundEntry::parse(t).unwrap());
    let constraint = Constraint {
        files: Some(AccessTable::scalar(Mode::Rw)),
        volumes: Some(VolumeBound::Listed(volumes)),
        outbound: Some(listed(&["[::1]:443"])),
        inbound: Some(InboundBound::Listed(inbound.to_vec())),
        secrets: Some(SecretBound::None),
        runs: Some(vec![]),
    };
    assert_eq!(
        constraint.to_string(),
        r#"within { files: "rw", volumes: { "/tmp/c": "ro", "cache": "rw" }, outbound: ["[::1]:443"], inbound: ["127.0.0.1:8000-8010", "::"], secrets: false, runs: false }"#
    );
}

#[test]
fn writes_true_and_false_where_they_are_meant() {
    let constraint = Constraint {
        volumes: Some(VolumeBound::Any),
        outbound: Some(NetBound::Class(NetClass::Default)),
        inbound: Some(InboundBound::Any),
        runs: Some(vec![Profile::Local, Profile::Container]),
        ..Constraint::default()
    };
    assert_eq!(
        constraint.to_string(),
        r#"within { volumes: true, outbound: true, inbound: true, runs: ["local", "container"] }"#
    );
}

#[test]
fn writes_an_empty_egress_list_as_false() {
    let constraint = Constraint {
        outbound: Some(listed(&[])),
        inbound: Some(InboundBound::Listed(vec![])),
        ..Constraint::default()
    };
    assert_eq!(
        constraint.to_string(),
        "within { outbound: false, inbound: false }"
    );
}

// Profiles (spec 10.11).

#[test]
fn reads_local_and_container_and_no_other_profile() {
    let (local, container) = (Profile::Local, Profile::Container);
    assert_eq!(
        ["local", "container", "Local", "host"].map(Profile::parse),
        [Some(local), Some(container), None, None]
    );
    assert_eq!(
        [local, container].map(Profile::text),
        ["local", "container"]
    );
}

#[test]
fn counts_a_constraint_that_gives_any_field_as_bounding() {
    assert!(!Constraint::default().bounds());
    let runs = Constraint {
        runs: Some(vec![Profile::Container]),
        ..Constraint::default()
    };
    assert!(runs.bounds());
}
