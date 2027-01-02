//! The check of access constraints at run time (spec 10.11). Just before
//! a use runs, what it is given is read back, for a container from the
//! arguments of the engine client, and held to every constraint that
//! covers it. The static check has shown that it stays within them, so
//! one that does not is a bug in lask, and is refused.
//!
//! What covers a use is every declaration whose code is being evaluated
//! when it runs: each call in progress, and the one that wrote the lambda
//! being run.

use std::collections::BTreeSet;
use std::sync::Arc;

use lask_check::access::{
    AccessSet, AccessTable, Constraint, EgressEntry, Finding, Mode, NetClass, NetReach, Published,
    Volume, VolumeSource, normalize_path,
};
use lask_syntax::code::ErrorCode;
use lask_syntax::token::Name;

use crate::task::Stop;
use crate::value::Failure;

/// One term of a constraint that covers code.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bound {
    /// As it is written: `within Sealed`.
    pub term: String,
    /// What it covers: `main.lask: build`, or `the module main.lask`.
    pub covered: String,
    pub constraint: Constraint,
}

/// What covers the code being evaluated.
#[derive(Clone, Debug, Default)]
pub struct Guard {
    bounds: Arc<BTreeSet<Bound>>,
    /// The declared functions it is evaluated in.
    trail: Trail,
}

/// Names, the last one first, as a list that shares its end: a call
/// deep in a recursion costs no more than another.
#[derive(Clone, Debug, Default)]
struct Trail(Option<Arc<(Name, Trail)>>);

impl Drop for Trail {
    fn drop(&mut self) {
        // One at a time: dropping a long list whole would go as deep.
        let mut next = self.0.take();
        while let Some(mut last) = next.and_then(Arc::into_inner) {
            next = last.1.0.take();
        }
    }
}

impl Trail {
    /// From the first, outermost name on.
    fn names(&self) -> Vec<&str> {
        let mut names = Vec::new();
        let mut at = self;
        while let Some(last) = &at.0 {
            names.push(&*last.0);
            at = &last.1;
        }
        names.reverse();
        names
    }
}

/// An entry of the base directory a run option gives as `none` that the
/// host does not have, which is not mounted.
pub type Absent = String;

/// The network a container is placed on and what it may reach through it
/// (spec 10.12).
pub type Placed = (String, Vec<EgressEntry>);

impl Guard {
    /// The guard of code entered from code this one covers.
    pub fn entering(&self, bounds: &[Bound], function: Option<&Name>) -> Guard {
        let mut guard = self.clone();
        if !bounds.is_empty() {
            Arc::make_mut(&mut guard.bounds).extend(bounds.iter().cloned());
        }
        if let Some(name) = function {
            guard.trail = Trail(Some(Arc::new((name.clone(), self.trail.clone()))));
        }
        guard
    }

    pub fn bounds(&self) -> &BTreeSet<Bound> {
        &self.bounds
    }

    /// Whether anything covers a use. If not, nothing is checked.
    pub fn is_active(&self) -> bool {
        !self.bounds.is_empty()
    }

    pub fn check(&self, access: &AccessSet) -> Result<(), Stop> {
        for bound in self.bounds.iter() {
            if let Some(finding) = bound.constraint.check(access).into_iter().next() {
                let (field, why) = match &finding {
                    Finding::Exceeds(field, why) => (*field, why.as_str()),
                    Finding::Unproven(field) => (*field, "what the engine is given cannot be read"),
                };
                return Err(self.missed(bound, why, Some(field)));
            }
        }
        Ok(())
    }

    /// A use in `#local`, which reaches the whole host.
    pub fn check_host(&self) -> Result<(), Stop> {
        self.check(&AccessSet::Host("#local reaches the whole host".into()))
    }

    /// What [`observed_access`] read. An argument it could not account
    /// for exceeds every bound.
    pub fn check_observed(&self, observed: &Result<AccessSet, String>) -> Result<(), Stop> {
        match (observed, self.bounds.first()) {
            (Ok(access), _) => self.check(access),
            (Err(why), Some(bound)) => Err(self.missed(bound, why, None)),
            (Err(_), None) => Ok(()),
        }
    }

    fn missed(&self, bound: &Bound, why: &str, field: Option<&str>) -> Stop {
        let field = field.map_or(String::new(), |f| format!(" ({f})"));
        let trail = match &self.trail.names()[..] {
            [] => String::new(),
            names => format!(", reached through {}", names.join(" → ")),
        };
        Stop::Missed(Box::new(Failure::runtime(
            ErrorCode::RuntimeWithinMissed,
            format!(
                "{why}, which {} of {} does not allow{field}{trail}; static verification \
                 should have refused it (10.11), so this is a bug in lask: please report it at \
                 https://github.com/lask-task-runner/lask/issues",
                bound.term, bound.covered
            ),
        )))
    }
}

/// The options of the engine client's `run` that stay inside the
/// container, or only name it.
const INNER_OPTIONS: &[&str] = &[
    "--name",
    "-w",
    "--entrypoint",
    "--env-file",
    "--label",
    "--env",
    "--memory",
    "--memory-swap",
    "--memory-reservation",
    "--cpus",
    "--cpu-shares",
    "--cpuset-cpus",
    "--cpuset-mems",
    "--pids-limit",
    "--shm-size",
    "--blkio-weight",
    "--ulimit",
    "--user",
    "--platform",
    "--hostname",
    "--tmpfs",
    "--cap-drop",
    "--dns",
    "--dns-search",
    "--add-host",
];

const INNER_SWITCHES: &[&str] = &["--rm", "--pull=never", "-i", "-t", "--init", "--read-only"];

/// What a container reaches (spec 10.11), read from the arguments of the
/// engine client's `run` alone. An argument it cannot account for is an
/// error: one that may reach past the container in a way no access set
/// has a place for.
///
/// ```
/// use lask_eval::guard::observed_access;
/// use lask_check::access::{AccessSet, Mode, NetClass, NetReach};
/// let observed = |absent: &[&str], args: &str| {
///     let args: Vec<&str> = args.split(' ').collect();
///     let absent: Vec<String> = absent.iter().map(|a| a.to_string()).collect();
///     observed_access("/p", None, &absent, &args)
/// };
/// let none = Some("none".to_string());
/// let files = |absent: &[&str], args: &str| match observed(absent, args).unwrap() {
///     AccessSet::Container { files, volumes, network, published } => {
///         let network_is_given = args.contains("--network none");
///         assert_eq!(network, Some(match network_is_given {
///             true => NetReach::Class(NetClass::None, none.clone()),
///             false => NetReach::Class(NetClass::Default, None),
///         }));
///         assert_eq!((volumes, published), (Some(vec![]), Some(vec![])));
///         let files = files.unwrap();
///         let entry = |(path, mode): &(String, Mode)| format!("{path} {}", mode.text());
///         files.entries().iter().map(entry).collect::<Vec<_>>()
///     }
///     AccessSet::Host(why) => vec![why],
/// };
/// assert_eq!(
///     files(&[], "run --rm --mount type=bind,source=/p,target=/work,readonly -w /work --network none alpine true"),
///     [". ro"]
/// );
/// assert_eq!(
///     files(&[], "run --mount type=bind,source=/p,target=/work --mount type=bind,source=/p/dist,target=/work/dist --mount type=tmpfs,destination=/work/.git alpine"),
///     [". rw", ".git none", "dist rw"]
/// );
/// assert_eq!(
///     files(&[".env"], "run --mount type=bind,source=/p,target=/work alpine"),
///     [". rw", ".env none"]
/// );
/// assert_eq!(
///     files(&[], "run --volume /var/run/docker.sock:/s alpine"),
///     ["the volume \"/var/run/docker.sock\" gives what the host has"]
/// );
/// assert_eq!(
///     observed(&[], "run --privileged alpine").unwrap_err(),
///     "the engine is given --privileged, which no access set has a place for"
/// );
/// ```
pub fn observed_access<S: AsRef<str>>(
    base: &str,
    placed: Option<&Placed>,
    absent: &[Absent],
    args: &[S],
) -> Result<AccessSet, String> {
    let mut args = args.iter().map(AsRef::as_ref);
    if args.next() != Some("run") {
        return Err("the engine is not given a run".into());
    }
    let (mut mounts, mut volumes, mut networks, mut published) = (vec![], vec![], vec![], vec![]);
    loop {
        let option = args.next().ok_or("the engine is given no image")?;
        if INNER_SWITCHES.contains(&option) {
            continue;
        }
        if !option.starts_with('-') {
            break;
        }
        let unknown =
            || format!("the engine is given {option}, which no access set has a place for");
        let values = match option {
            "--mount" => Some(&mut mounts),
            "--volume" => Some(&mut volumes),
            "--network" => Some(&mut networks),
            "--publish" => Some(&mut published),
            o if INNER_OPTIONS.contains(&o) => None,
            _ => return Err(unknown()),
        };
        let value = args.next().ok_or_else(unknown)?;
        if let Some(values) = values {
            values.push(value);
        }
    }

    let mounts: Vec<Mount> = mounts
        .into_iter()
        .map(Mount::parse)
        .collect::<Result<_, _>>()?;
    let (files, bound) = mounted(base, &mounts, absent)?;
    let volumes: Vec<Volume> = volumes
        .into_iter()
        .filter_map(Volume::parse)
        .chain(bound)
        .collect();
    let network = match networks[..] {
        [] => NetReach::Class(NetClass::Default, None),
        [name] => match placed {
            Some((inside, entries)) if name == inside => NetReach::Egress(entries.clone()),
            _ => NetReach::Class(NetClass::of(Some(name)), Some(name.into())),
        },
        _ => return Err("the engine is given more than one network".into()),
    };
    let host = volumes.iter().find(|v| v.source.is_host_equivalent());
    Ok(match host {
        Some(v) => AccessSet::Host(format!(
            "the volume \"{}\" gives what the host has",
            v.source
        )),
        None => AccessSet::Container {
            files: Some(files),
            volumes: Some(volumes),
            network: Some(network),
            published: Some(published.into_iter().map(Published::parse).collect()),
        },
    })
}

/// A `--mount` of the kinds lask gives.
enum Mount<'a> {
    Bind {
        source: &'a str,
        target: &'a str,
        mode: Mode,
    },
    Tmpfs(&'a str),
}

impl Mount<'_> {
    fn parse(text: &str) -> Result<Mount<'_>, String> {
        let value = |key: &str| {
            text.split(',')
                .find_map(|f| f.strip_prefix(key)?.strip_prefix('='))
        };
        let mode = if text.split(',').any(|f| f == "readonly") {
            Mode::Ro
        } else {
            Mode::Rw
        };
        match value("type") {
            Some("bind") => value("source")
                .zip(value("target"))
                .map(|(source, target)| Mount::Bind {
                    source,
                    target,
                    mode,
                }),
            Some("tmpfs") => value("destination").map(Mount::Tmpfs),
            _ => None,
        }
        .ok_or_else(|| {
            format!("the engine is given --mount {text}, which no access set has a place for")
        })
    }
}

/// The path of the host beside or under the base directory, from there:
/// `.` for the base directory itself.
fn inside<'a>(base: &str, path: &'a str) -> Option<&'a str> {
    if path == base {
        return Some(".");
    }
    let rest = path.strip_prefix(base)?.strip_prefix('/')?;
    (!rest.split('/').any(|c| c == "..")).then_some(rest)
}

/// What mounts give of the base directory, and the binds of anything else
/// as volumes.
fn mounted(
    base: &str,
    mounts: &[Mount],
    absent: &[Absent],
) -> Result<(AccessTable, Vec<Volume>), String> {
    const NULL: &str = "/dev/null";
    let base_target = mounts.iter().find_map(|m| match m {
        Mount::Bind { source, target, .. } if *source == base => Some(*target),
        _ => None,
    });
    let under = |target: &str| {
        let rest = target.strip_prefix(base_target?)?.strip_prefix('/')?;
        (!rest.is_empty()).then(|| rest.to_string())
    };
    let (mut binds, mut hidden, mut volumes) = (vec![], vec![], vec![]);
    for mount in mounts {
        match *mount {
            // An empty tmpfs hides a directory, and /dev/null a file
            // (spec 10.2).
            Mount::Tmpfs(target) => hidden.extend(under(target)),
            Mount::Bind {
                source: NULL,
                target,
                mode: Mode::Ro,
            } if under(target).is_some() => hidden.extend(under(target)),
            Mount::Bind {
                source,
                target,
                mode,
            } => match inside(base, source) {
                Some(path) if source != NULL => binds.push((path.to_string(), mode)),
                _ => volumes.push(Volume {
                    source: VolumeSource::Host(normalize_path(source)),
                    target: target.to_string(),
                    mode,
                }),
            },
        }
    }
    let mut table: Vec<(String, Mode)> = Vec::new();
    if !binds.iter().any(|(path, _)| path == ".") {
        table.push((".".into(), Mode::None));
    }
    table.extend(binds);
    table.extend(hidden.into_iter().map(|path| (path, Mode::None)));
    for path in absent {
        if !table.iter().any(|(k, _)| k == path) {
            table.push((path.clone(), Mode::None));
        }
    }
    let written: Vec<(&str, &str)> = table
        .iter()
        .map(|(path, mode)| (path.as_str(), mode.text()))
        .collect();
    let files = AccessTable::parse(&written)
        .map_err(|e| format!("the mounts of the base directory do not read as a table: {e}"))?;
    Ok((files, volumes))
}
