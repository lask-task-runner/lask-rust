//! What a container reaches past itself (spec 10.2, 10.11): the mount of
//! the base directory, the volumes and the network. The elaborator checks
//! what is written as a literal, the runtime mounts what the options say,
//! and `lask envs` lists it.

mod constraint;
mod network;
mod volume;

pub use constraint::{
    AccessSet, Channel, Constraint, Finding, InboundBound, NetBound, Profile, SecretBound,
    VolumeBound, admits_nothing,
};
pub use network::{EgressEntry, EgressHost, InboundEntry, NetClass, NetReach, Ports, Published};
pub use volume::{Volume, VolumeSource, normalize_path};

/// What a mount permits, narrowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    None,
    Ro,
    Rw,
}

impl Mode {
    pub fn text(self) -> &'static str {
        match self {
            Mode::None => "none",
            Mode::Ro => "ro",
            Mode::Rw => "rw",
        }
    }

    /// Reads a mode, or says why it is none.
    ///
    /// ```
    /// use lask_check::access::Mode;
    /// assert_eq!(Mode::parse("ro"), Ok(Mode::Ro));
    /// assert_eq!(
    ///     Mode::parse("read-only").unwrap_err(),
    ///     r#"'read-only' is not a mode: give "rw", "ro" or "none""#,
    /// );
    /// ```
    pub fn parse(t: &str) -> Result<Mode, String> {
        match t {
            "none" => Ok(Mode::None),
            "ro" => Ok(Mode::Ro),
            "rw" => Ok(Mode::Rw),
            _ => Err(format!(
                "'{t}' is not a mode: give \"rw\", \"ro\" or \"none\""
            )),
        }
    }
}

/// Where the base directory is mounted when `base_mount` is not given
/// (spec 10.5).
pub const DEFAULT_BASE_MOUNT: &str = "/work";

/// Checks a `base_mount` (spec 10.2): an absolute, normalized POSIX path,
/// other than the root and the trees the engine provides itself. A comma
/// would split the field of `--mount` it is given in.
///
/// ```
/// use lask_check::access::check_base_mount;
/// assert_eq!(check_base_mount("/src"), Ok(()));
/// assert_eq!(
///     check_base_mount("/src/").unwrap_err(),
///     "'base_mount' must be normalized: no empty, '.' or '..' component and no trailing '/'",
/// );
/// assert_eq!(
///     check_base_mount("/proc/x").unwrap_err(),
///     "'base_mount' must not be /proc, /sys or /dev, or under them",
/// );
/// ```
pub fn check_base_mount(t: &str) -> Result<(), String> {
    let why = match t.strip_prefix('/') {
        None => "must be an absolute path, such as \"/src\"",
        Some("") => "must not be '/'",
        Some(rest) if !is_normalized(rest) => {
            "must be normalized: no empty, '.' or '..' component and no trailing '/'"
        }
        Some(rest) if matches!(rest.split('/').next(), Some("proc" | "sys" | "dev")) => {
            "must not be /proc, /sys or /dev, or under them"
        }
        Some(rest) if rest.contains(',') => "must not contain a comma",
        Some(_) => return Ok(()),
    };
    Err(format!("'base_mount' {why}"))
}

/// Whether a relative path is written with no empty, `.` or `..`
/// component.
fn is_normalized(path: &str) -> bool {
    path.split('/').all(|c| !matches!(c, "" | "." | ".."))
}

/// What the mount of the base directory permits (spec 10.2): paths
/// relative to it with their modes, `.` among them, shortest first, so
/// that a longer path is mounted over the shorter one it is under.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AccessTable(Vec<(String, Mode)>);

/// The components of a key of a table; none for `.`.
fn key_parts(key: &str) -> Vec<&str> {
    if key == "." {
        vec![]
    } else {
        key.split('/').collect()
    }
}

impl AccessTable {
    /// The table that a mode alone gives.
    pub fn scalar(mode: Mode) -> AccessTable {
        AccessTable(vec![(".".into(), mode)])
    }

    /// Reads a `base_access` table.
    ///
    /// ```
    /// use lask_check::access::{AccessTable, Mode};
    /// let table = AccessTable::parse(&[("dist", "rw"), (".", "ro")]).unwrap();
    /// assert_eq!(
    ///     table.entries(),
    ///     [(".".to_string(), Mode::Ro), ("dist".to_string(), Mode::Rw)],
    /// );
    /// assert_eq!(
    ///     AccessTable::parse(&[("dist", "rw")]).unwrap_err(),
    ///     r#"a 'base_access' table must give ".", the mode of every path no other key names"#,
    /// );
    /// assert_eq!(
    ///     AccessTable::parse(&[(".", "ro"), ("../x", "rw")]).unwrap_err(),
    ///     "'../x' must be a path inside the base directory, written relative to it without '.' or '..'",
    /// );
    /// ```
    pub fn parse<S: AsRef<str>>(table: &[(S, S)]) -> Result<AccessTable, String> {
        let mut entries = Vec::new();
        for (k, v) in table {
            let (k, v) = (k.as_ref(), v.as_ref());
            if k != "." {
                if k.starts_with('/') || !is_normalized(k) {
                    return Err(format!(
                        "'{k}' must be a path inside the base directory, written relative to it without '.' or '..'"
                    ));
                }
                if k.contains(',') {
                    return Err(format!("'{k}' must not contain a comma"));
                }
            }
            entries.push((k.to_string(), Mode::parse(v)?));
        }
        if !entries.iter().any(|(k, _)| k == ".") {
            return Err(
                "a 'base_access' table must give \".\", the mode of every path no other key names"
                    .into(),
            );
        }
        entries.sort_by(|(a, _), (b, _)| (key_parts(a).len(), a).cmp(&(key_parts(b).len(), b)));
        Ok(AccessTable(entries))
    }

    pub fn entries(&self) -> &[(String, Mode)] {
        &self.0
    }

    /// The mode the table gives a path: that of the longest key that is
    /// the path or one of its ancestors.
    ///
    /// ```
    /// use lask_check::access::{AccessTable, Mode};
    /// let table = AccessTable::parse(&[(".", "ro"), ("dist", "rw")]).unwrap();
    /// assert_eq!(table.mode_at("dist/a.js"), Mode::Rw);
    /// assert_eq!(table.mode_at("distx"), Mode::Ro);
    /// ```
    pub fn mode_at(&self, path: &str) -> Mode {
        let path = key_parts(path);
        let holding = |(k, _): &&(String, Mode)| path.starts_with(&key_parts(k));
        // The entries are ordered by their lengths, shortest first.
        self.0
            .iter()
            .rfind(holding)
            .map_or(Mode::Rw, |(_, mode)| *mode)
    }
}
