//! What a container is given of the files of the host (spec 10.2, 10.5).

use std::fs;
use std::path::Path;

use lask_check::access::{
    AccessTable, Mode, Volume, VolumeSource, check_base_mount, normalize_path,
};
use lask_check::paths::{is_in, join};
use lask_eval::value::{MapKey, Record, Value};

/// Where the base directory is mounted unless `base_mount` says.
pub const DEFAULT_BASE_MOUNT: &str = "/work";

/// One mount of the base directory, or of something in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseMount {
    Bind {
        source: String,
        target: String,
        read_only: bool,
    },
    /// A directory hidden under an empty `tmpfs`.
    HideDir(String),
    /// A file hidden under one that is empty and cannot be written.
    HideFile(String),
    /// A path given `none` that the host does not have. Nothing is there to
    /// hide, so nothing is mounted, but the check at run time (10.11) takes
    /// it as hidden, as the static one does. From the base directory.
    Absent(String),
}

impl BaseMount {
    /// The base directory, read-write at `/work`.
    pub fn default_of(base: &str) -> BaseMount {
        BaseMount::Bind {
            source: base.into(),
            target: DEFAULT_BASE_MOUNT.into(),
            read_only: false,
        }
    }

    /// The value of `--mount`.
    pub fn arg(&self) -> Option<String> {
        let bind = |source: &str, target: &str, read_only: bool| {
            let mode = if read_only { ",readonly" } else { "" };
            format!("type=bind,source={source},target={target}{mode}")
        };
        match self {
            BaseMount::Bind {
                source,
                target,
                read_only,
            } => Some(bind(source, target, *read_only)),
            BaseMount::HideDir(target) => Some(format!("type=tmpfs,destination={target}")),
            BaseMount::HideFile(target) => Some(bind("/dev/null", target, true)),
            BaseMount::Absent(_) => None,
        }
    }
}

/// Why the run options do not say what to mount.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MountError {
    /// A value that is not one the option takes.
    Invalid(String),
    /// A path the host does not have, or that leads where it must not.
    Unresolved(String),
}

/// A path with its links followed, as far as it exists.
fn resolved(path: &str) -> String {
    let mut prefix = Path::new(path);
    let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(mut real) = prefix.canonicalize() {
            real.extend(rest.iter().rev());
            return real.to_string_lossy().into_owned();
        }
        match (prefix.parent(), prefix.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                prefix = parent;
            }
            _ => return path.into(),
        }
    }
}

/// The mounts `base_mount` and `base_access` ask for (spec 10.2), the
/// shortest path first, so that a longer one is mounted over the shorter
/// it is under. A path given `rw` or `ro` must exist, and lead to somewhere
/// in the base directory.
pub fn base_mounts(base: &str, options: &Record) -> Result<Vec<BaseMount>, MountError> {
    let (target, table) = base_options(options).map_err(MountError::Invalid)?;
    let real_base = resolved(base);
    let mut mounts = Vec::new();
    for (key, mode) in table.entries() {
        let whole = key == ".";
        let (source, target) = if whole {
            (base.to_string(), target.clone())
        } else {
            (join(base, key), format!("{target}/{key}"))
        };
        if *mode == Mode::None {
            match fs::metadata(&source) {
                _ if whole => {}
                Ok(found) if found.is_dir() => mounts.push(BaseMount::HideDir(target)),
                Ok(_) => mounts.push(BaseMount::HideFile(target)),
                Err(_) => mounts.push(BaseMount::Absent(key.clone())),
            }
            continue;
        }
        let unresolved =
            |why: &str| MountError::Unresolved(format!("'{key}' in 'base_access' {why}"));
        if fs::metadata(&source).is_err() {
            return Err(unresolved("does not exist in the base directory"));
        }
        if !is_in(&resolved(&source), &real_base) {
            return Err(unresolved("resolves outside the base directory"));
        }
        mounts.push(BaseMount::Bind {
            source,
            target,
            read_only: *mode == Mode::Ro,
        });
    }
    Ok(mounts)
}

fn base_options(options: &Record) -> Result<(String, AccessTable), String> {
    let given = |name: &str| options.get(name).filter(|v| !matches!(v, Value::Null));
    let target = match given("base_mount") {
        None => None,
        Some(Value::String(target)) => {
            check_base_mount(target)?;
            Some(target.to_string())
        }
        Some(_) => return Err("'base_mount' must be a string".into()),
    };
    let table = match given("base_access") {
        None => AccessTable::scalar(Mode::Rw),
        Some(Value::String(mode)) => AccessTable::scalar(Mode::parse(mode)?),
        Some(Value::Map(map)) => {
            let mut table = Vec::new();
            for (key, mode) in map.iter() {
                match (key, mode) {
                    (MapKey::String(key), Value::String(mode)) => {
                        table.push((key.clone(), mode.clone()));
                    }
                    _ => {
                        let key = key.text();
                        return Err(format!(
                            "the mode of '{key}' in 'base_access' must be a string"
                        ));
                    }
                }
            }
            AccessTable::parse(&table)?
        }
        Some(_) => return Err("'base_access' must be a mode or a table of modes".into()),
    };
    if target.is_some() && matches!(table.entries(), [(_, Mode::None)]) {
        return Err("'base_mount' is given with base_access \"none\", which mounts nothing".into());
    }
    Ok((target.unwrap_or_else(|| DEFAULT_BASE_MOUNT.into()), table))
}

/// Paths that give what the host has, which only a run can know (spec
/// 10.2): the directory `XDG_RUNTIME_DIR` names, where a rootless engine
/// has its socket, and the socket that a `unix://` value of `DOCKER_HOST`
/// or `CONTAINER_HOST` names.
pub fn runtime_host_paths() -> Vec<String> {
    let variable = |name: &str| std::env::var(name).ok();
    let socket = |name: &str| Some(variable(name)?.strip_prefix("unix://")?.to_string());
    let paths = [
        variable("XDG_RUNTIME_DIR"),
        socket("DOCKER_HOST"),
        socket("CONTAINER_HOST"),
    ];
    let paths = paths.into_iter().flatten().filter(|p| p.starts_with('/'));
    paths.map(|p| resolved(&p)).collect()
}

/// The run options with `volumes` as the client is to have them (spec
/// 10.2): each path of the host normalized, and one beginning with `.` made
/// absolute under the base directory. What is mounted is so the path that
/// was checked (10.11). No path may lead, over links, to what gives the
/// host where the path as written does not.
pub fn with_volumes(
    base: &str,
    options: &Record,
    host_paths: &[String],
) -> Result<Record, MountError> {
    let Some(Value::Array(volumes)) = options.get("volumes") else {
        return Ok(options.clone());
    };
    let real_base = resolved(base);
    let volume = |value: &Value| match value {
        Value::String(written) => {
            volume_arg(base, &real_base, written, host_paths).map(Value::from)
        }
        other => Ok(other.clone()),
    };
    let volumes: Vec<Value> = volumes.iter().map(volume).collect::<Result<_, _>>()?;
    let mut options = options.clone();
    options.insert("volumes".into(), volumes.into());
    Ok(options)
}

fn volume_arg(
    base: &str,
    real_base: &str,
    written: &str,
    host_paths: &[String],
) -> Result<String, MountError> {
    let as_is = Ok(written.to_string());
    let Some((volume, (_, rest))) = Volume::parse(written).zip(written.split_once(':')) else {
        return as_is;
    };
    let refused = |why: String| {
        Err(MountError::Unresolved(format!(
            "'{written}' in 'volumes' {why}"
        )))
    };
    let gives_host = |real: &str| {
        refused(format!(
            "resolves to '{real}', which gives what the host has"
        ))
    };
    let holds_host = |real: &str| host_paths.iter().any(|p| is_in(p, real));
    match &volume.source {
        VolumeSource::Named(_) => as_is,
        VolumeSource::Host(path) => {
            let real = resolved(path);
            // On macOS, /etc, /var and /tmp are links to those in /private.
            let gives = |path: &str| VolumeSource::Host(path.into()).is_host_equivalent();
            let unlinked = real.strip_prefix("/private").filter(|r| r.starts_with('/'));
            let reaches = gives(&real) || unlinked.is_some_and(gives) || holds_host(&real);
            if reaches && !volume.source.is_host_equivalent() {
                return gives_host(&real);
            }
            Ok(format!("{path}:{rest}"))
        }
        VolumeSource::Base(relative) => {
            let path = normalize_path(&join(base, relative));
            let real = resolved(&path);
            if !is_in(&real, real_base) {
                return refused("resolves outside the base directory".into());
            }
            let inside = real[real_base.len()..].trim_start_matches('/');
            let gives =
                !inside.is_empty() && VolumeSource::Base(inside.into()).is_host_equivalent();
            if gives || holds_host(&real) {
                return gives_host(&real);
            }
            if path.contains(':') {
                return refused(
                    "is under a base directory whose path holds ':', which --volume would split"
                        .into(),
                );
            }
            Ok(format!("{path}:{rest}"))
        }
    }
}
