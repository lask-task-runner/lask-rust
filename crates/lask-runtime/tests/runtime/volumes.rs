//! How the base directory and the volumes are mounted (spec 10.2, 10.5),
//! on a real file system.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;

use lask_check::access::{
    AccessTable, Constraint, EgressEntry, InboundBound, InboundEntry, Mode, NetBound, NetClass,
    Profile, VolumeBound, VolumeSource,
};
use lask_compile::facts::{OptionValue, Static, Target};
use lask_compile::image::HeadImage;
use lask_eval::guard::observed_access;
use lask_eval::value::{Record, Value};
use lask_runtime::container::engine::Engine;
use lask_runtime::container::mounts::{
    BaseMount, MountError, base_mounts, runtime_host_paths, with_volumes,
};
use lask_runtime::container::run::RunSpec;
use lask_testing::random::{Gen, check_cases};
use lask_testing::{assert_contains, files::TempDir};

use crate::fake::{options, strings, table};

/// The values that follow an argument each time it is given.
fn given(args: &[String], name: &str) -> Vec<String> {
    let pairs = args.windows(2).filter(|w| w[0] == name);
    pairs.map(|w| w[1].clone()).collect()
}

fn args<const N: usize>(given: [(&str, Value); N], mounts: Vec<BaseMount>) -> Vec<String> {
    let spec = RunSpec {
        base: "/proj".into(),
        image: "alpine:3.20".into(),
        options: options(given),
        entrypoint: "/bin/sh".into(),
        mounts,
        ..RunSpec::default()
    };
    spec.args(Engine::Docker, None)
}

fn bind(source: &str, target: &str, read_only: bool) -> BaseMount {
    BaseMount::Bind {
        source: source.into(),
        target: target.into(),
        read_only,
    }
}

#[test]
fn a_path_is_mounted_over_the_one_it_is_under() {
    let mounts = vec![
        bind("/proj", "/work", true),
        BaseMount::HideFile("/work/.env".into()),
        BaseMount::HideDir("/work/secrets".into()),
        bind("/proj/dist", "/work/dist", false),
    ];
    assert_eq!(
        given(&args([], mounts), "--mount"),
        [
            "type=bind,source=/proj,target=/work,readonly",
            "type=bind,source=/dev/null,target=/work/.env,readonly",
            "type=tmpfs,destination=/work/secrets",
            "type=bind,source=/proj/dist,target=/work/dist",
        ]
    );
}

#[test]
fn a_container_starts_where_the_base_directory_is_unless_workdir_says_otherwise() {
    let (at, workdir) = (
        ("base_mount", "/src".into()),
        ("workdir", "/src/api".into()),
    );
    let starts = |args: Vec<String>| given(&args, "-w");
    assert_eq!(starts(args([at.clone()], vec![])), ["/src"]);
    assert_eq!(starts(args([at, workdir], vec![])), ["/src", "/src/api"]);
    assert_eq!(starts(args([], vec![])), ["/work"]);
}

#[test]
fn base_mount_and_base_access_are_read_from_the_run_options() {
    let dir = TempDir::new();
    let base = dir.path().to_str().unwrap();
    fs::create_dir(dir.join("dist")).unwrap();
    fs::create_dir(dir.join("secrets")).unwrap();
    dir.write(".env", "TOKEN=1");
    let mounts = |given| base_mounts(base, &given);
    assert_eq!(mounts(Record::new()), Ok(vec![bind(base, "/work", false)]));
    let moved = options([("base_mount", "/src".into()), ("base_access", "ro".into())]);
    assert_eq!(mounts(moved), Ok(vec![bind(base, "/src", true)]));
    let none = options([("base_access", "none".into())]);
    assert_eq!(mounts(none), Ok(vec![]));
    let access = table([
        (".", "ro".into()),
        ("dist", "rw".into()),
        (".env", "none".into()),
        ("secrets", "none".into()),
        ("absent", "none".into()),
    ]);
    assert_eq!(
        mounts(options([("base_access", access)])),
        Ok(vec![
            bind(base, "/work", true),
            BaseMount::HideFile("/work/.env".into()),
            BaseMount::Absent("absent".into()),
            bind(&dir.join("dist"), "/work/dist", false),
            BaseMount::HideDir("/work/secrets".into()),
        ])
    );
}

/// A directory with `base` and `outside` in it, and a link in the one that
/// leads to the other.
fn with_an_escape() -> (TempDir, String) {
    let dir = TempDir::new();
    fs::create_dir(dir.join("base")).unwrap();
    fs::create_dir(dir.join("outside")).unwrap();
    symlink(dir.join("outside"), dir.join("base/escape")).unwrap();
    let base = dir.join("base");
    (dir, base)
}

#[track_caller]
fn why_unresolved<T: std::fmt::Debug>(result: Result<T, MountError>) -> String {
    match result {
        Err(MountError::Unresolved(why)) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_path_that_is_absent_or_leads_out_of_the_base_directory_is_refused() {
    let (_dir, base) = with_an_escape();
    let mounts = |path, mode: &str| {
        let access = table([(".", "ro".into()), (path, mode.into())]);
        base_mounts(&base, &options([("base_access", access)]))
    };
    why_unresolved(mounts("nope", "rw"));
    let escaped = why_unresolved(mounts("escape", "ro"));
    assert_contains!(escaped, "outside the base directory");
    // Hiding what leads out reaches nothing, so it is allowed.
    assert!(mounts("escape", "none").is_ok());
}

#[test]
fn a_value_that_no_option_takes_is_refused() {
    let dir = TempDir::new();
    let base = dir.path().to_str().unwrap();
    let table = table([("dist", "rw".into())]);
    for wrong in [
        options([("base_mount", "/".into())]),
        options([("base_access", "readonly".into())]),
        options([("base_access", table)]),
        options([
            ("base_access", "none".into()),
            ("base_mount", "/src".into()),
        ]),
    ] {
        let mounts = base_mounts(base, &wrong);
        assert!(matches!(mounts, Err(MountError::Invalid(_))), "{mounts:?}");
    }
}

/// The volumes of a run in a directory, as the client is given them.
fn volumes(base: &str, host_paths: &[&str], volume: &str) -> Result<String, MountError> {
    let host_paths: Vec<String> = host_paths.iter().map(|p| p.to_string()).collect();
    let options = options([("volumes", strings([volume]))]);
    let options = with_volumes(base, &options, &host_paths)?;
    let volumes = options["volumes"].as_array().unwrap();
    Ok(volumes[0].as_text().unwrap().to_string())
}

#[test]
fn a_volume_of_the_host_is_given_normalized_and_absolute() {
    let dir = TempDir::new();
    let base = dir.join("base");
    fs::create_dir_all(dir.join("base/data")).unwrap();
    let volumes = |v| volumes(&base, &[], v).unwrap();
    assert_eq!(volumes("/tmp/cache/../other:/c:ro"), "/tmp/other:/c:ro");
    assert_eq!(volumes("./data/../data:/d"), format!("{base}/data:/d"));
    assert_eq!(volumes(".:/b"), format!("{base}:/b"));
    assert_eq!(volumes("cache:/k"), "cache:/k");
}

#[test]
fn options_without_volumes_stay_as_they_are() {
    let plain = options([("cpus", Value::int(2))]);
    assert_eq!(with_volumes("/", &plain, &[]), Ok(plain));
}

#[test]
fn a_relative_volume_that_leads_out_of_the_base_directory_is_refused() {
    let (_dir, base) = with_an_escape();
    why_unresolved(volumes(&base, &[], "./../outside:/o"));
    why_unresolved(volumes(&base, &[], "./escape:/o"));
}

#[test]
fn a_link_to_what_gives_the_host_is_refused_and_the_host_as_written_is_not() {
    let dir = TempDir::new();
    let base = dir.path().to_str().unwrap();
    symlink("/etc", dir.join("cfg")).unwrap();
    why_unresolved(volumes(base, &[], &format!("{base}/cfg:/c")));
    assert!(volumes(base, &[], "/etc:/c:ro").is_ok());
}

#[test]
fn a_volume_that_has_a_path_which_gives_the_host_in_this_run_is_refused() {
    let dir = TempDir::new();
    let base = dir.path().to_str().unwrap();
    fs::create_dir_all(dir.join("xdg/inner")).unwrap();
    let xdg = dir.join("xdg");
    let volumes = |v: &str| volumes(base, &[&xdg], v);
    why_unresolved(volumes(&format!("{xdg}:/r")));
    why_unresolved(volumes(&format!("{base}:/r")));
    why_unresolved(volumes("./xdg:/r"));
    assert!(volumes(&format!("{base}/other:/r")).is_ok());
}

/// A part of some items, in their order.
fn some<T: Clone>(g: &mut Gen, items: &[T]) -> Vec<T> {
    items.iter().filter(|_| g.bool()).cloned().collect()
}

fn run_options(g: &mut Gen) -> Record {
    let mut options = Record::new();
    let access = if g.bool() {
        let paths = [
            ("src", "ro"),
            ("dist", "rw"),
            ("dist/x", "none"),
            (".git", "none"),
            (".env", "none"),
        ];
        let mut modes = some(g, &paths);
        modes.push((".", g.pick(&["rw", "ro", "none"])));
        Some((
            modes.contains(&(".", "none")),
            Value::string_map(modes.into_iter().map(|(k, m)| (k, m.into()))),
        ))
    } else {
        let mode = *g.pick(&[None, Some("ro"), Some("none"), Some("rw")]);
        mode.map(|m| (m == "none", m.into()))
    };
    let unmounted = matches!(access, Some((true, _)));
    if let Some((_, access)) = access {
        options.insert("base_access".into(), access);
    }
    if !unmounted && g.bool() {
        options.insert("base_mount".into(), "/src".into());
    }
    let mut list = |name: &str, items: Vec<&str>| {
        if !items.is_empty() || name == "egress" {
            options.insert(name.into(), Value::strings(items));
        }
    };
    let volumes = [
        "/data:/d",
        "/data/sub:/s:ro",
        "cache:/c",
        "/var/run/docker.sock:/sock",
        "/opt/tools:/t:ro",
    ];
    list("volumes", some(g, &volumes));
    if g.chance(1, 5) {
        let hosts = ["registry.npmjs.org:443", "api.github.com:443"];
        list("egress", some(g, &hosts));
    } else {
        let ports = [
            "8080:80",
            "127.0.0.1:8080:80",
            "[::1]:9000:90",
            "53:53/udp",
            "80",
        ];
        list("publish", some(g, &ports));
        let networks = [
            None,
            Some("none"),
            Some("bridge"),
            Some("host"),
            Some("ci_net"),
            Some("container:db"),
        ];
        if let Some(network) = *g.pick(&networks) {
            options.insert("network".into(), network.into());
        }
    }
    options.extend(some(g, &inner_options()));
    options
}

/// Run options that stay inside the container, every one of them.
fn inner_options() -> Vec<(std::sync::Arc<str>, Value)> {
    let texts = [
        ("memory", "1g"),
        ("memory_swap", "2g"),
        ("memory_reservation", "512m"),
        ("cpus", "1.5"),
        ("cpu_shares", "512"),
        ("cpuset_cpus", "0-1"),
        ("cpuset_mems", "0"),
        ("pids_limit", "100"),
        ("shm_size", "64m"),
        ("blkio_weight", "300"),
        ("workdir", "/work/src"),
        ("user", "1000:1000"),
        ("platform", "linux/amd64"),
        ("hostname", "box"),
    ];
    let mut all = options(texts.map(|(k, v)| (k, v.into())));
    all.extend(options([
        ("ulimits", strings(["nofile=1024:2048"])),
        ("env", table([("A", "b".into()), ("HOME", "/root".into())])),
        ("init", false.into()),
        ("read_only", true.into()),
        ("tmpfs", strings(["/tmp"])),
        ("cap_drop", strings(["ALL"])),
        ("dns", strings(["1.1.1.1"])),
        ("dns_search", strings(["example.com"])),
        ("add_hosts", table([("db", "10.0.0.2".into())])),
    ]));
    all.into_iter().collect()
}

fn constraint(g: &mut Gen) -> Constraint {
    let files = match g.index(3) {
        0 => None,
        1 => Some(AccessTable::scalar(*g.pick(&[
            Mode::None,
            Mode::Ro,
            Mode::Rw,
        ]))),
        _ => {
            let tables = [
                [(".", "ro"), ("dist", "rw")],
                [(".", "rw"), (".git", "none")],
                [(".", "rw"), (".env", "none")],
                [(".", "none"), ("src", "ro")],
            ];
            Some(AccessTable::parse(g.pick(&tables)).unwrap())
        }
    };
    let host = |path: &str, mode| (VolumeSource::Host(path.into()), mode);
    let volumes = [
        None,
        Some(VolumeBound::Any),
        Some(VolumeBound::Listed(vec![])),
        Some(VolumeBound::Listed(vec![host("/data", Mode::Rw)])),
        Some(VolumeBound::Listed(vec![
            host("/data", Mode::Ro),
            (VolumeSource::Named("cache".into()), Mode::Rw),
            host("/opt", Mode::Ro),
        ])),
    ];
    let egress = |entries: &[&str]| {
        let entries = entries.iter().map(|e| EgressEntry::parse(e).unwrap());
        Some(NetBound::Egress(entries.collect()))
    };
    let outbound = [
        None,
        Some(NetBound::Class(NetClass::None)),
        Some(NetBound::Class(NetClass::Default)),
        egress(&["*.npmjs.org:443"]),
        egress(&["registry.npmjs.org:443", "api.github.com:443"]),
    ];
    let from = |entries: &[&str]| {
        let entries = entries.iter().map(|e| InboundEntry::parse(e).unwrap());
        Some(InboundBound::Listed(entries.collect()))
    };
    let inbound = [
        None,
        Some(InboundBound::Any),
        from(&[]),
        from(&["127.0.0.1", "::1"]),
        from(&["0.0.0.0", "::"]),
    ];
    let runs = [
        None,
        Some(vec![Profile::Container]),
        Some(vec![Profile::Local]),
        Some(vec![Profile::Local, Profile::Container]),
    ];
    Constraint {
        files,
        volumes: g.pick(&volumes).clone(),
        outbound: g.pick(&outbound).clone(),
        inbound: g.pick(&inbound).clone(),
        secrets: None,
        runs: g.pick(&runs).clone(),
    }
}

#[test]
fn what_the_client_is_given_reaches_what_the_run_options_say() {
    let dir = TempDir::new();
    let base = dir.path().to_str().unwrap();
    for path in ["src", "dist/x", ".git"] {
        fs::create_dir_all(dir.join(path)).unwrap();
    }
    check_cases(300, |g| {
        let (mut options, constraint) = (run_options(g), constraint(g));
        let known = |(k, v): (&std::sync::Arc<str>, &Value)| {
            (k.clone(), OptionValue::Known(Static::of(v).unwrap()))
        };
        let said = Target {
            head: HeadImage::Registry("alpine".into(), None),
            options: options.iter().map(known).collect(),
            via: None,
            secrets: BTreeMap::new(),
        };
        let placed = options.remove("egress").map(|entries| {
            options.insert("network".into(), "lask-in".into());
            let entries = entries.as_array().unwrap().iter();
            let entry = |e: &Value| EgressEntry::parse(e.as_text().unwrap()).unwrap();
            ("lask-in".to_string(), entries.map(entry).collect())
        });
        let options = with_volumes(base, &options, &runtime_host_paths()).unwrap();
        let mounts = base_mounts(base, &options).unwrap();
        let absent = mounts.iter().filter_map(|m| match m {
            BaseMount::Absent(path) => Some(path.clone()),
            _ => None,
        });
        let absent: Vec<String> = absent.collect();
        let spec = RunSpec {
            base: base.into(),
            name: Some("c".into()),
            image: "alpine".into(),
            options,
            entrypoint: "/bin/sh".into(),
            command: vec!["-c".into(), "true".into()],
            mounts,
            ..RunSpec::default()
        };
        let args = spec.args(Engine::Docker, None);
        let observed = observed_access(base, placed.as_ref(), &absent, &args).unwrap();
        let said = said.access();
        assert_eq!(
            constraint.check(&said).is_empty(),
            constraint.check(&observed).is_empty(),
            "{constraint:?}\n{said:?}\n{observed:?}"
        );
    });
}
