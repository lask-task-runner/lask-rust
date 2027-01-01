//! Volumes that hold something of the host (spec 10.11).

use std::fmt;

use super::Mode;

/// Where a volume comes from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VolumeSource {
    /// A host path, absolute and normalized.
    Host(String),
    /// A host path relative to the base directory, normalized: `.` for
    /// the base directory itself, beginning with `..` when it climbs out
    /// of it.
    Base(String),
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Volume {
    pub source: VolumeSource,
    /// Where it is mounted.
    pub target: String,
    pub mode: Mode,
}

impl Volume {
    /// Reads an entry of `volumes` as the client's `--volume` does,
    /// `[<source>:]<target>[:<options>]`. An anonymous volume holds
    /// nothing of the host, and gives nothing.
    ///
    /// ```
    /// use lask_check::access::{Mode, Volume, VolumeSource};
    /// let socket = "/var/run/docker.sock";
    /// assert_eq!(
    ///     Volume::parse("/var/run/docker.sock:/var/run/docker.sock"),
    ///     Some(Volume {
    ///         source: VolumeSource::Host(socket.into()),
    ///         target: socket.into(),
    ///         mode: Mode::Rw,
    ///     }),
    /// );
    /// assert_eq!(
    ///     Volume::parse("cache:/root/.cache:ro,z"),
    ///     Some(Volume {
    ///         source: VolumeSource::Named("cache".into()),
    ///         target: "/root/.cache".into(),
    ///         mode: Mode::Ro,
    ///     }),
    /// );
    /// assert_eq!(Volume::parse("/data"), None);
    /// ```
    ///
    /// The paths are read normalized.
    ///
    /// ```
    /// use lask_check::access::{Volume, VolumeSource::{Base, Host}};
    /// let source = |v: &str| Volume::parse(v).unwrap().source;
    /// assert_eq!(source("/tmp/cache/../../home/me/.ssh:/k"), Host("/home/me/.ssh".into()));
    /// assert_eq!(source("./data/../src:/s"), Base("src".into()));
    /// assert_eq!(source(".:/b"), Base(".".into()));
    /// assert_eq!(source("./../x:/x"), Base("../x".into()));
    /// ```
    pub fn parse(t: &str) -> Option<Volume> {
        let mut fields = t.split(':');
        let (source, target) = (fields.next()?, fields.next()?);
        let read_only = fields
            .flat_map(|f| f.split(','))
            .any(|o| matches!(o, "ro" | "readonly"));
        Some(Volume {
            source: VolumeSource::parse(source),
            target: target.to_string(),
            mode: if read_only { Mode::Ro } else { Mode::Rw },
        })
    }
}

impl VolumeSource {
    /// A source that begins with `/` is a host path, one that begins with
    /// `.` a path relative to the base directory, and any other a named
    /// volume.
    pub fn parse(source: &str) -> VolumeSource {
        if source.starts_with('/') {
            VolumeSource::Host(normalize_path(source))
        } else if source.starts_with('.') {
            VolumeSource::Base(normalize_path(source))
        } else {
            VolumeSource::Named(source.to_string())
        }
    }

    /// Whether a host path, mounted, gives the container what the host
    /// has: the root; the kernel's interfaces; the socket or the state of
    /// a container engine, which starts any container with any option;
    /// the host's configuration and root's home; and any directory that
    /// holds one of those. The path is read without following a link. One
    /// relative to the base directory does when it climbs out of it,
    /// since where it lands depends on where the base directory is, or
    /// when it ends in an engine's socket.
    ///
    /// ```
    /// use lask_check::access::VolumeSource;
    /// let host = |p: &str| VolumeSource::Host(p.into()).is_host_equivalent();
    /// for p in [
    ///     "/", "/var/run/docker.sock", "/var/run", "/run/user/1000/podman/podman.sock",
    ///     "/proc/1", "/etc", "/var/run/../lib/docker",
    /// ] {
    ///     assert!(host(p), "{p}");
    /// }
    /// for p in ["/home/me/.cfg", "/tmp/cache", "/var/lib/app"] {
    ///     assert!(!host(p), "{p}");
    /// }
    /// ```
    ///
    /// A rootless engine has its socket in `/run/user/<uid>`.
    ///
    /// ```
    /// use lask_check::access::VolumeSource;
    /// let host = |p: &str| VolumeSource::Host(p.into()).is_host_equivalent();
    /// let paths = ["/run/user/1000", "/run/user", "/run/user/1000/app", "/run/user/me"];
    /// assert_eq!(paths.map(host), [true, true, true, false]);
    /// ```
    ///
    /// ```
    /// use lask_check::access::VolumeSource;
    /// let base = |p: &str| VolumeSource::Base(p.into()).is_host_equivalent();
    /// assert_eq!(["src", "../x", "run/docker.sock"].map(base), [false, true, true]);
    /// ```
    pub fn is_host_equivalent(&self) -> bool {
        const SENSITIVE: &[&str] = &[
            "/var/run/docker.sock",
            "/run/docker.sock",
            "/var/run/containerd",
            "/run/containerd",
            "/var/run/podman",
            "/run/podman",
            "/var/lib/docker",
            "/var/lib/containerd",
            "/var/lib/containers",
            "/etc",
            "/root",
            "/boot",
        ];
        const SOCKETS: &[&str] = &[
            "/docker.sock",
            "/podman.sock",
            "/containerd.sock",
            "/buildkitd.sock",
        ];
        let is_socket = |path: &str| SOCKETS.iter().any(|s| path.ends_with(s));
        match self {
            VolumeSource::Named(_) => false,
            VolumeSource::Base(p) => {
                let path = normalize_path(p);
                path.split('/').next() == Some("..") || is_socket(&format!("/{path}"))
            }
            VolumeSource::Host(p) => {
                let path = normalize_path(&format!("/{p}"));
                let holds = |a: &str| is_under(a, &path);
                path == "/"
                    || ["/proc", "/sys", "/dev"].iter().any(|a| is_under(&path, a))
                    || SENSITIVE.iter().any(|a| is_under(&path, a) || holds(a))
                    || is_rootless(&path)
                    || is_socket(&path)
            }
        }
    }

    /// Whether a source that a constraint lists admits another: the same
    /// host path or one under it, or the same named volume (spec 10.11).
    pub(super) fn covers(&self, other: &VolumeSource) -> bool {
        match (self, other) {
            (VolumeSource::Host(k), VolumeSource::Host(p)) => {
                is_under(&normalize_path(p), &normalize_path(k))
            }
            (VolumeSource::Named(k), VolumeSource::Named(n)) => k == n,
            _ => false,
        }
    }
}

/// Whether an absolute path is another one or under it.
fn is_under(path: &str, parent: &str) -> bool {
    parent == "/"
        || path
            .strip_prefix(parent)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `/run/user/<uid>`, what is under it, and what holds it.
fn is_rootless(path: &str) -> bool {
    let path = path.strip_prefix("/var").unwrap_or(path);
    let Some(rest) = path.strip_prefix("/run/user") else {
        return false;
    };
    let mut parts = rest.split('/').skip(1);
    rest.is_empty()
        || rest.starts_with('/')
            && parts
                .next()
                .is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()))
}

/// As it is shown: a path relative to the base directory with a leading
/// `./`.
impl fmt::Display for VolumeSource {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            VolumeSource::Base(p) if p != "." && !p.split('/').any(|c| c == "..") => {
                write!(f, "./{p}")
            }
            VolumeSource::Host(t) | VolumeSource::Base(t) | VolumeSource::Named(t) => {
                f.write_str(t)
            }
        }
    }
}

/// A path without its empty and `.` components, each `..` resolved
/// against the component before it, as written, following no link. `..`
/// at the root is the root; a relative path that climbs out of where it
/// starts keeps its leading `..`, and one that stays there is `.`.
///
/// ```
/// use lask_check::access::normalize_path;
/// let paths = ["/a/./b//c/", "/a/../..", "/", "./a/../b", "./x/../..", "."];
/// assert_eq!(paths.map(normalize_path), ["/a/b/c", "/", "/", "b", "..", "."]);
/// ```
pub fn normalize_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => match parts.last() {
                Some(&last) if last != ".." => {
                    parts.pop();
                }
                _ if absolute => {}
                _ => parts.push(c),
            },
            _ => parts.push(c),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".into()
    } else {
        joined
    }
}
