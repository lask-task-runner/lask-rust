//! Where the credentials for AWS are, which its variables and its shared
//! files say, in the order its SDKs and CLI look:
//!
//! 1. `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and `AWS_SESSION_TOKEN`;
//! 2. `AWS_WEB_IDENTITY_TOKEN_FILE` and `AWS_ROLE_ARN`;
//! 3. the profile (`AWS_PROFILE`, or else `default`) of the shared files:
//!    its keys, its `credential_process`, or, for one that signs in some
//!    other way (SSO, an assumed role), what
//!    `aws configure export-credentials` makes of it;
//! 4. the endpoint for the credentials of a container (ECS, EKS);
//! 5. the metadata service of an instance (EC2).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use lask_eval::text::strip;

use super::Keys;
use crate::secret::{Variables, set, tool};

/// To get the credentials from there is the login.
pub enum Source {
    Known {
        how: String,
        keys: Keys,
    },
    WebIdentity {
        token_file: PathBuf,
        role: String,
        session: String,
    },
    /// A command of a profile that prints them.
    Process {
        profile: String,
        command: String,
    },
    /// The CLI of AWS, for a profile that signs in through it.
    Export {
        aws: PathBuf,
        profile: String,
    },
    Container {
        url: String,
        token: Option<String>,
    },
    Instance {
        endpoint: String,
    },
}

/// The region and the source of an environment, or why there is none.
pub fn find(env: &Variables) -> Result<(String, Source), String> {
    let set = |name| set(env, name);
    let home = Path::new(set("HOME").unwrap_or("/nonexistent"));
    let ini = |variable, name| {
        let path = set(variable).map_or_else(|| home.join(".aws").join(name), PathBuf::from);
        parse_ini(&fs::read_to_string(path).unwrap_or_default())
    };
    let config = ini("AWS_CONFIG_FILE", "config");
    let credentials = ini("AWS_SHARED_CREDENTIALS_FILE", "credentials");
    let named = set("AWS_PROFILE").or(set("AWS_DEFAULT_PROFILE"));
    let name = named.unwrap_or("default");
    let in_config = match name {
        "default" => config.get(name),
        _ => config.get(&format!("profile {name}")),
    };
    let sections = [in_config, credentials.get(name)];
    let exists = sections.iter().any(Option::is_some);
    // What both have is taken from the credentials.
    let settings = sections.into_iter().flatten().flatten();
    let profile: Section = settings.map(|(k, v)| (k.clone(), v.clone())).collect();

    let region = set("AWS_REGION").or(set("AWS_DEFAULT_REGION"));
    let region = region.or(profile.get("region").map(String::as_str));
    let region = region.ok_or("no region: set AWS_REGION, or a region in the profile")?;

    let source = match (set("AWS_ACCESS_KEY_ID"), set("AWS_SECRET_ACCESS_KEY")) {
        (Some(id), Some(secret)) => Source::Known {
            how: "environment".into(),
            keys: Keys {
                id: id.into(),
                secret: secret.into(),
                token: set("AWS_SESSION_TOKEN").map(str::to_string),
            },
        },
        (Some(_), None) => {
            return Err("AWS_ACCESS_KEY_ID is set but AWS_SECRET_ACCESS_KEY is not".into());
        }
        (None, Some(_)) => {
            return Err("AWS_SECRET_ACCESS_KEY is set but AWS_ACCESS_KEY_ID is not".into());
        }
        (None, None) => {
            if let Some(token_file) = set("AWS_WEB_IDENTITY_TOKEN_FILE") {
                let role = set("AWS_ROLE_ARN");
                Source::WebIdentity {
                    token_file: token_file.into(),
                    role: role
                        .ok_or("AWS_WEB_IDENTITY_TOKEN_FILE is set but AWS_ROLE_ARN is not")?
                        .into(),
                    session: set("AWS_ROLE_SESSION_NAME").unwrap_or("lask").into(),
                }
            } else if exists {
                of_profile(env, name, &profile)?
            } else if named.is_some() {
                let place = "the shared config or credentials file";
                return Err(format!("no profile '{name}' in {place}"));
            } else {
                of_machine(env)?
            }
        }
    };
    Ok((region.into(), source))
}

fn of_profile(env: &Variables, name: &str, profile: &Section) -> Result<Source, String> {
    let given = |key| profile.get(key).filter(|v| !v.is_empty()).cloned();
    let keys = (given("aws_access_key_id"), given("aws_secret_access_key"));
    if let (Some(id), Some(secret)) = keys {
        let token = given("aws_session_token");
        return Ok(Source::Known {
            how: format!("profile {name}"),
            keys: Keys { id, secret, token },
        });
    }
    let profile = name.to_string();
    if let Some(command) = given("credential_process") {
        return Ok(Source::Process { profile, command });
    }
    let of_cli = [
        "sso_session",
        "sso_start_url",
        "role_arn",
        "web_identity_token_file",
        "source_profile",
        "login_session",
    ];
    if !of_cli.iter().any(|key| given(key).is_some()) {
        return Err(format!("profile '{name}' has no credentials"));
    }
    match tool::find(env, "aws") {
        Some(aws) => Ok(Source::Export { aws, profile }),
        None => Err(format!(
            "profile '{name}' signs in through the AWS CLI (aws configure export-credentials), \
             and 'aws' is not on PATH"
        )),
    }
}

/// What the container or the instance gives that this runs in.
fn of_machine(env: &Variables) -> Result<Source, String> {
    let set = |name| set(env, name);
    let relative = set("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI");
    let relative = relative.map(|path| format!("http://169.254.170.2{path}"));
    let full = || set("AWS_CONTAINER_CREDENTIALS_FULL_URI").map(str::to_string);
    if let Some(url) = relative.or_else(full) {
        let token = set("AWS_CONTAINER_AUTHORIZATION_TOKEN").map(str::to_string);
        let in_file = || {
            let token = fs::read_to_string(set("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE")?);
            Some(strip(&token.ok()?).to_string())
        };
        let token = token.or_else(in_file);
        return Ok(Source::Container { url, token });
    }
    if set("AWS_EC2_METADATA_DISABLED") == Some("true") {
        let why = "no credentials: set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, or AWS_PROFILE";
        return Err(why.into());
    }
    let endpoint = set("AWS_EC2_METADATA_SERVICE_ENDPOINT").unwrap_or("http://169.254.169.254");
    Ok(Source::Instance {
        endpoint: endpoint.trim_end_matches('/').into(),
    })
}

pub type Section = BTreeMap<String, String>;

/// The sections of a shared file of AWS: `[name]`, and then lines of
/// `key = value`. Comments are skipped, and so are the indented lines of a
/// nested setting.
///
/// ```
/// use lask_runtime::secret::aws::parse_ini;
///
/// let ini = parse_ini(
///     "[default]\nregion = eu-west-1\n# c\n[profile ci]\ns3 =\n  max = 1\naws_access_key_id=AK\n",
/// );
/// assert_eq!(
///     format!("{ini:?}"),
///     r#"{"default": {"region": "eu-west-1"}, "profile ci": {"aws_access_key_id": "AK", "s3": ""}}"#
/// );
/// ```
pub fn parse_ini(text: &str) -> BTreeMap<String, Section> {
    let mut sections = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.split('\n') {
        let content = strip(line);
        if content.is_empty() || content.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let header = content.strip_prefix('[').and_then(|c| c.strip_suffix(']'));
        if let Some(name) = header {
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            sections.entry(name.clone()).or_insert_with(Section::new);
            current = Some(name);
        } else if let Some((key, value)) = content.split_once('=')
            && let Some(section) = current.as_ref().and_then(|name| sections.get_mut(name))
        {
            section.insert(strip(key).into(), strip(value).into());
        }
    }
    sections
}
