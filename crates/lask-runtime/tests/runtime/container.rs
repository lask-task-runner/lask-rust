//! What lask asks of the client of a container engine (spec 10.10).

use std::ffi::OsStr;
use std::sync::Mutex;

use lask_eval::value::{Map, Record, Value};
use lask_runtime::container::engine::{Backend, BuildSpec, Client, Engine, choose};
use lask_runtime::container::mounts::{BaseMount, MountError, base_mounts};
use lask_runtime::container::run::{ExecSpec, RunSpec, base_mount};
use lask_runtime::process;
use lask_runtime::reaper::labelled;
use lask_syntax::number::Number;
use lask_testing::assert_contains;

use crate::fake::{FakeClient, options, strings, table};

fn run_of(options: Record) -> RunSpec {
    RunSpec {
        base: "/p".into(),
        image: "img".into(),
        options,
        entrypoint: "/bin/sh".into(),
        mounts: vec![BaseMount::default_of("/p")],
        ..RunSpec::default()
    }
}

/// What the run options add: what is between the entrypoint and the image.
fn added<const N: usize>(engine: Engine, given: [(&str, Value); N]) -> Vec<String> {
    let args = run_of(options(given)).args(engine, None);
    let args = args.into_iter().skip_while(|a| a != "/bin/sh").skip(1);
    args.take_while(|a| a != "img").collect()
}

#[test]
fn each_resource_limit_is_passed_as_its_flag() {
    let limits = [
        ("memory_swap", "2g".into()),
        ("memory_reservation", "512m".into()),
        ("cpu_shares", Value::int(512)),
        ("cpuset_cpus", "0-1".into()),
        ("cpuset_mems", "0".into()),
        ("shm_size", "64m".into()),
        ("blkio_weight", Value::int(300)),
        ("ulimits", strings(["nofile=1024:2048", "nproc=64"])),
    ];
    assert_eq!(
        added(Engine::Docker, limits).join(" "),
        "--blkio-weight 300 --cpu-shares 512 --cpuset-cpus 0-1 --cpuset-mems 0 \
         --memory-reservation 512m --memory-swap 2g --shm-size 64m \
         --ulimit nofile=1024:2048 --ulimit nproc=64"
    );
}

#[test]
fn the_context_the_confinement_and_the_network_are_passed_as_their_flags() {
    let given = [
        ("hostname", "box".into()),
        ("cap_drop", strings(["ALL"])),
        ("dns", strings(["1.1.1.1"])),
        ("dns_search", strings(["example.com"])),
        ("publish", strings(["8080:80"])),
        ("volumes", strings(["cache:/cache"])),
    ];
    assert_eq!(
        added(Engine::Docker, given).join(" "),
        "--cap-drop ALL --dns 1.1.1.1 --dns-search example.com --hostname box \
         --publish 8080:80 --volume cache:/cache"
    );
}

#[test]
fn a_number_is_written_without_an_exponent() {
    let quarter = Value::Number(Number::new(25, -2));
    assert_eq!(
        added(Engine::Docker, [("cpus", quarter)]),
        ["--cpus", "0.25"]
    );
    let thousand = Value::Number(Number::new(1, 3));
    assert_eq!(
        added(Engine::Docker, [("pids_limit", thousand)]),
        ["--pids-limit", "1000"]
    );
}

#[test]
fn a_list_or_a_table_that_is_not_one_or_is_empty_gives_nothing() {
    let wrong = [
        ("tmpfs", "/tmp".into()),
        ("add_hosts", strings(["a"])),
        ("env", "A=1".into()),
    ];
    assert!(added(Engine::Docker, wrong).is_empty());
    let empty = [("dns", strings([])), ("add_hosts", Map::new().into())];
    assert!(added(Engine::Docker, empty).is_empty());
}

#[test]
fn an_option_that_is_no_flag_is_left_out() {
    let given = [
        ("base_mount", "/src".into()),
        ("base_access", "ro".into()),
        ("egress", strings(["a:1"])),
        ("no_such_option", "x".into()),
    ];
    assert!(added(Engine::Docker, given).is_empty());
}

#[test]
fn the_three_clients_are_given_the_same_options() {
    for engine in Engine::ALL {
        let given = [("memory", "1g".into()), ("user", "1".into())];
        assert_eq!(added(engine, given), ["--memory", "1g", "--user", "1"]);
    }
}

#[test]
fn a_run_has_its_input_a_terminal_and_a_name_when_asked() {
    let spec = RunSpec {
        name: Some("lask-1".into()),
        stdin: true,
        terminal: true,
        ..run_of(Record::new())
    };
    assert_eq!(
        spec.args(Engine::Docker, None)[..8],
        [
            "run",
            "--rm",
            "--pull=never",
            "--name",
            "lask-1",
            "-i",
            "-t",
            "--init"
        ]
    );
}

#[test]
fn a_run_is_labelled_with_its_owner_and_nothing_else_is() {
    let args = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let run = labelled(args(&["run", "--rm"]));
    assert_eq!(run[..2], ["run", "--label"]);
    assert!(run[2].starts_with("io.lask.owner="));
    assert_eq!(run[3..], ["--rm"]);
    assert_eq!(labelled(args(&["exec", "x"])), ["exec", "x"]);
}

#[test]
fn each_kind_of_mount_has_its_own_form() {
    let spec = RunSpec {
        mounts: vec![
            BaseMount::Bind {
                source: "/p".into(),
                target: "/work".into(),
                read_only: true,
            },
            BaseMount::HideDir("/work/secret".into()),
            BaseMount::HideFile("/work/.env".into()),
        ],
        ..run_of(Record::new())
    };
    let args = spec.args(Engine::Docker, None).join(" ");
    for mount in [
        "--mount type=bind,source=/p,target=/work,readonly ",
        "--mount type=tmpfs,destination=/work/secret ",
        "--mount type=bind,source=/dev/null,target=/work/.env,readonly ",
    ] {
        assert_contains!(args, mount);
    }
}

#[test]
fn base_mount_moves_the_working_directory() {
    assert_eq!(
        base_mount(&options([("base_mount", "/src".into())])),
        "/src"
    );
}

#[test]
fn a_base_mount_or_a_mode_of_another_type_is_refused() {
    for wrong in [
        ("base_mount", Value::int(1)),
        ("base_access", Value::int(1)),
        ("base_access", table([(".", Value::int(1))])),
    ] {
        let mounts = base_mounts("/tmp", &options([wrong]));
        assert!(matches!(mounts, Err(MountError::Invalid(_))), "{mounts:?}");
    }
}

#[test]
fn null_is_as_if_base_mount_and_base_access_were_not_given() {
    let given = options([("base_mount", Value::Null), ("base_access", Value::Null)]);
    assert_eq!(
        base_mounts("/tmp", &given),
        Ok(vec![BaseMount::default_of("/tmp")])
    );
}

#[test]
fn a_variable_that_the_client_reads_and_a_file_cannot_hold_is_refused() {
    let client = FakeClient::new(Engine::Docker, "exit 0");
    let env = table([("DOCKER_HOST", "a\nb".into())]);
    let refused = client.client().run(&run_of(options([("env", env)])));
    assert_contains!(refused.err().unwrap().to_string(), "DOCKER_HOST");
}

#[test]
fn the_file_of_variables_is_removed_with_the_run() {
    let client = FakeClient::new(Engine::Docker, "exit 0");
    let env = table([("DOCKER_X", "1".into()), ("TOKEN", "t".into())]);
    let launch = client
        .client()
        .run(&run_of(options([("env", env)])))
        .unwrap();
    let args: Vec<&OsStr> = launch.command.get_args().collect();
    let at = args.iter().position(|a| *a == "--env-file").unwrap();
    let file = std::path::PathBuf::from(args[at + 1]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "DOCKER_X=1\n");
    let token = launch.command.get_envs().find(|(k, _)| *k == "TOKEN");
    assert_eq!(token.unwrap().1, Some(OsStr::new("t")));
    drop(launch);
    assert!(!file.exists());
}

#[test]
fn each_engine_is_asked_whether_it_answers_as_its_client_can() {
    for (engine, args) in [
        (Engine::Docker, "version --format {{.Server.Version}}"),
        (Engine::Podman, "info --format {{.Host.Arch}}"),
        (Engine::Nerdctl, "info --format {{.ServerVersion}}"),
    ] {
        let client = FakeClient::new(engine, "echo 1");
        assert_eq!(client.client().reachable(), Ok(()));
        assert_eq!(client.calls(), [args]);
    }
}

#[test]
fn why_a_client_failed_is_its_first_line_or_a_fatal_message() {
    let why = |engine, body: &str| {
        let client = FakeClient::new(engine, body);
        client.client().reachable().unwrap_err()
    };
    let docker = "echo 'Cannot connect to the Docker daemon' >&2; echo second >&2; exit 1";
    assert_eq!(
        why(Engine::Docker, docker),
        "Cannot connect to the Docker daemon"
    );
    let nerdctl =
        r#"echo 'time="x" level=fatal msg="cannot access containerd socket"' >&2; exit 1"#;
    assert_eq!(
        why(Engine::Nerdctl, nerdctl),
        "cannot access containerd socket"
    );
    assert_eq!(why(Engine::Podman, "exit 3"), "podman failed");
}

fn missing() -> Client {
    Client::at(Engine::Docker, "/nonexistent/docker")
}

#[test]
fn a_client_that_is_not_installed_cannot_be_run() {
    assert_contains!(missing().reachable().unwrap_err(), "cannot run docker");
}

#[test]
fn an_image_is_looked_for_in_the_store() {
    let docker = FakeClient::new(Engine::Docker, r#"[ "$3" = present ] || exit 1"#);
    assert!(docker.client().has_image("present"));
    assert!(!docker.client().has_image("absent"));
    assert_eq!(
        docker.calls(),
        ["image inspect present", "image inspect absent"]
    );
    let nerdctl = FakeClient::new(
        Engine::Nerdctl,
        r#"case "$*" in *present*) echo 'docker.io/library/present:1 sha256:abc';; esac"#,
    );
    assert!(nerdctl.client().has_image("present"));
    assert!(!nerdctl.client().has_image("absent"));
}

#[test]
fn the_digests_of_an_image_are_read_in_the_form_of_each_client() {
    let digests = |engine, body: &str, image: &str| {
        FakeClient::new(engine, body).client().repo_digests(image)
    };
    assert_eq!(
        digests(Engine::Docker, r#"echo '["alpine@sha256:aaa"]'"#, "alpine"),
        Ok(vec!["alpine@sha256:aaa".into()])
    );
    assert_eq!(digests(Engine::Podman, "echo null", "alpine"), Ok(vec![]));
    assert_eq!(
        digests(Engine::Docker, "echo garbage", "alpine"),
        Err("unreadable repository digests for 'alpine'".into())
    );
    let listed = r"printf 'localhost:5000/app:1 sha256:b\ndocker.io/library/alpine:3.20@sha256:c sha256:c\nnodigest\n'";
    assert_eq!(
        digests(Engine::Nerdctl, listed, "x"),
        Ok(vec![
            "localhost:5000/app@sha256:b".into(),
            "docker.io/library/alpine@sha256:c".into()
        ])
    );
}

/// What an operation gave, and what it reported.
fn reporting(
    run: impl FnOnce(&(dyn Fn(&str) + Sync)) -> Result<(), String>,
) -> (Result<(), String>, Vec<String>) {
    let seen = Mutex::new(Vec::new());
    let result = run(&|line| seen.lock().unwrap().push(line.to_string()));
    (result, seen.into_inner().unwrap())
}

#[test]
fn the_layers_docker_pulls_are_reported_as_they_complete() {
    let docker = FakeClient::new(
        Engine::Docker,
        r"printf '3.20: Pulling from library/alpine\nabcdef012345: Pulling fs layer\n0123456789ab: Already exists\nabcdef012345: Pull complete\nDigest: sha256:x\n'",
    );
    let pulled = reporting(|r| docker.client().pull(r, Some("linux/amd64"), "alpine:3.20"));
    let layers = ["layers 0/1", "layers 1/2", "layers 2/2"];
    assert_eq!(pulled, (Ok(()), layers.map(str::to_string).to_vec()));
    assert_eq!(docker.calls(), ["pull --platform linux/amd64 alpine:3.20"]);
}

#[test]
fn why_a_pull_failed_is_the_end_of_what_the_client_wrote() {
    let why = "Error response from daemon: manifest unknown";
    let docker = FakeClient::new(Engine::Docker, &format!("echo '{why}' >&2; exit 1"));
    let pulled = docker.client().pull(&|_| {}, None, "nope:1");
    assert_eq!(pulled, Err(why.into()));
}

#[test]
fn podman_pulls_a_short_name_as_docker_reads_it() {
    let podman = FakeClient::new(Engine::Podman, "exit 0");
    for name in [
        "alpine:3.20",
        "library/alpine",
        "ghcr.io/o/app:1",
        "localhost/app",
        "localhost:5000/app",
        "registry.example.com",
    ] {
        podman.client().pull(&|_| {}, None, name).unwrap();
    }
    assert_eq!(
        podman.calls(),
        [
            "pull docker.io/library/alpine:3.20",
            "pull docker.io/library/alpine",
            "pull ghcr.io/o/app:1",
            "pull localhost/app",
            "pull localhost:5000/app",
            "pull docker.io/library/registry.example.com",
        ]
    );
}

fn recipe() -> BuildSpec {
    BuildSpec {
        dockerfile: "/p/Dockerfile".into(),
        context: "/p".into(),
        tag: "lask/abc".into(),
        args: vec![("B".into(), "2".into()), ("A".into(), "1".into())],
        platform: Some("linux/arm64".into()),
        offline: true,
    }
}

#[test]
fn a_client_that_is_not_installed_cannot_pull_or_build() {
    let pulled = missing().pull(&|_| {}, None, "alpine");
    assert_contains!(pulled.unwrap_err(), "cannot run docker pull");
    let built = missing().build(&|_| {}, &recipe());
    assert_contains!(built.unwrap_err(), "cannot run docker build");
}

#[test]
fn a_build_reports_the_steps_of_buildkit() {
    let docker = FakeClient::new(
        Engine::Docker,
        "echo '#1 [internal] load build definition' >&2; echo '#7 [2/3] RUN apk add make' >&2; echo '#8 DONE 0.1s' >&2",
    );
    let built = reporting(|r| docker.client().build(r, &recipe()));
    let steps = ["[internal] load build definition", "[2/3] RUN apk add make"];
    assert_eq!(built, (Ok(()), steps.map(str::to_string).to_vec()));
    assert_eq!(
        docker.calls(),
        [
            "build --progress=plain -f /p/Dockerfile -t lask/abc --platform linux/arm64 --network none --build-arg A=1 --build-arg B=2 /p"
        ]
    );
}

#[test]
fn a_build_reports_the_steps_of_podman() {
    let podman = FakeClient::new(
        Engine::Podman,
        "echo 'STEP 1/2: FROM alpine'; echo 'STEP 2/2: RUN true'; echo '--> abc'",
    );
    let plain = BuildSpec {
        args: vec![],
        platform: None,
        offline: false,
        ..recipe()
    };
    let built = reporting(|r| podman.client().build(r, &plain));
    let steps = ["[1/2] FROM alpine", "[2/2] RUN true"];
    assert_eq!(built, (Ok(()), steps.map(str::to_string).to_vec()));
    assert_eq!(podman.calls(), ["build -f /p/Dockerfile -t lask/abc /p"]);
}

#[test]
fn a_container_is_stopped_and_then_removed() {
    let docker = FakeClient::new(Engine::Docker, "exit 0");
    docker.client().stop(3, "lask-9");
    assert_eq!(docker.calls(), ["stop -t 3 lask-9", "rm --force lask-9"]);
}

fn failure(engine: Engine, code: i32, stderr: &str) -> Option<String> {
    Client::new(engine).run_failure(code, stderr)
}

#[test]
fn docker_and_podman_fail_themselves_with_125() {
    let unable = failure(Engine::Docker, 125, "Unable to find image\n");
    assert_eq!(unable.as_deref(), Some("Unable to find image"));
    assert_eq!(failure(Engine::Podman, 125, "x").as_deref(), Some("x"));
    assert_eq!(failure(Engine::Docker, 1, "x"), None);
}

#[test]
fn nerdctl_fails_itself_with_a_fatal_line_at_the_end() {
    let fatal = "output\ntime=\"t\" level=fatal msg=\"image not available: \\\"x\\\"\"\n";
    assert_eq!(
        failure(Engine::Nerdctl, 1, fatal).as_deref(),
        Some("image not available: \"x\"")
    );
    assert_eq!(failure(Engine::Nerdctl, 1, "plain error\n"), None);
    let succeeded = "time=\"t\" level=fatal msg=\"x\"";
    assert_eq!(failure(Engine::Nerdctl, 0, succeeded), None);
}

#[test]
fn a_fatal_message_that_is_no_json_string_stays_as_written() {
    let fatal = failure(Engine::Nerdctl, 1, "level=fatal msg=unquoted");
    assert_eq!(fatal.as_deref(), Some("unquoted"));
}

#[test]
fn the_engine_is_the_one_named_whatever_its_case_and_spaces() {
    assert_eq!(choose(Some(" Podman "), None).engine(), Engine::Podman);
}

#[test]
fn the_engine_is_the_first_whose_client_is_on_the_path() {
    let nerdctl = FakeClient::new(Engine::Nerdctl, "exit 0");
    let path = nerdctl.dir().path().as_os_str();
    assert_eq!(choose(None, Some(path)).engine(), Engine::Nerdctl);
}

#[test]
fn the_engine_is_docker_when_no_client_is_installed() {
    let path = Some(OsStr::new("/nonexistent"));
    assert_eq!(choose(Some(""), path).engine(), Engine::Docker);
}

#[test]
fn a_name_of_no_engine_is_why_every_operation_fails() {
    let backend = choose(Some("lxc"), None);
    let why = "LASK_CONTAINER_ENGINE is 'lxc', which is none of docker, podman, nerdctl";
    let refused = Err(why.to_string());
    assert_eq!(backend.daemon(), "a container engine");
    assert_eq!(backend.reachable(), refused);
    assert!(!backend.has_image("x"));
    assert_eq!(backend.repo_digests("x"), Err(why.into()));
    assert_eq!(backend.pull(&|_| {}, None, "x"), refused);
    assert_eq!(backend.build(&|_| {}, &recipe()), refused);
    assert_eq!(backend.client(&["ps"]), Err(why.into()));
    assert_eq!(backend.run_failure(0, "").as_deref(), Some(why));
    backend.stop(0, "x");
    let mut run = backend.run(&run_of(Record::new())).unwrap();
    let ran = process::output(&mut run.command).unwrap();
    assert_eq!(ran.status.code(), Some(125));
    assert_eq!(String::from_utf8(ran.stderr).unwrap(), format!("{why}\n"));
    let mut exec = backend.exec(&ExecSpec::default());
    let ran = process::output(&mut exec.command).unwrap();
    assert_eq!(ran.status.code(), Some(125));
}

#[test]
fn each_engine_has_a_name_that_is_read_back() {
    assert_eq!(
        Engine::ALL.map(Engine::name),
        ["docker", "podman", "nerdctl"]
    );
    assert_eq!(
        ["DOCKER", "nerdctl", "lxc"].map(Engine::parse),
        [Some(Engine::Docker), Some(Engine::Nerdctl), None]
    );
    assert_eq!(
        Engine::ALL.map(|e| Client::new(e).daemon().to_string()),
        ["the Docker daemon", "Podman", "containerd (nerdctl)"]
    );
}
