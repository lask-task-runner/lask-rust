//! Where an environment says a command runs (spec 10.4), what the client
//! of the engine is given for it (10.2, 10.5), and commands on the host.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use lask_compile::image::Recipe;
use lask_eval::host::Host;
use lask_eval::task::{Abandoned, Stop, Task};
use lask_eval::value::{EnvValue, Kind, Record, Value};
use lask_runtime::container::engine::Engine;
use lask_runtime::container::mounts::BaseMount;
use lask_runtime::container::run::{ExecSpec, RunSpec, client_env, file_env};
use lask_runtime::environment::{Image, Place};
use lask_runtime::process::{self, live_of, stop_tree};
use lask_runtime::telemetry::command_log::CommandKind;
use lask_syntax::code::ErrorCode;
use lask_syntax::number::Number;
use lask_testing::{assert_lacks, files::TempDir};

use crate::fake::{Machine, Recorder, alpine, docker, options, strings, table};
use crate::process_stop::pids;

fn recipe(context: &str) -> Recipe {
    Recipe {
        dockerfile: "infra/Dockerfile".into(),
        context: context.into(),
        inputs: vec![],
        build_args: vec![],
        platform: None,
        network: None,
    }
}

fn container(image: Image, options: Record) -> Place {
    Place::Container { image, options }
}

fn registry() -> Place {
    container(Image::Registry("alpine:3.20".into()), Record::new())
}

fn place<const N: usize>(params: [(&str, Value); N]) -> Place {
    Place::of(&docker(options(params))).unwrap()
}

const DOCKERFILE: (&str, &str) = ("dockerfile", "infra/Dockerfile");

fn dockerfile() -> (&'static str, Value) {
    (DOCKERFILE.0, DOCKERFILE.1.into())
}

#[test]
fn local_is_the_host() {
    assert_eq!(Place::of(&EnvValue::local()).unwrap(), Place::Host);
}

#[test]
fn an_image_is_one_of_a_registry() {
    assert_eq!(Place::of(&alpine()).unwrap(), registry());
}

#[test]
fn the_context_of_a_recipe_is_the_directory_of_its_dockerfile() {
    let expected = container(Image::Recipe(recipe("infra")), Record::new());
    assert_eq!(place([dockerfile()]), expected);
}

#[test]
fn a_context_that_is_given_stays() {
    let expected = container(Image::Recipe(recipe(".")), Record::new());
    assert_eq!(place([dockerfile(), ("context", ".".into())]), expected);
}

#[test]
fn a_recipe_has_its_build_arguments_and_the_platform_it_also_runs_on() {
    let given = [
        ("build_args", table([("V", "1".into())])),
        ("platform", "linux/amd64".into()),
    ];
    let built = Recipe {
        build_args: vec![("V".into(), "1".into())],
        platform: Some("linux/amd64".into()),
        ..recipe("infra")
    };
    let [args, platform] = given.clone();
    assert_eq!(
        place([dockerfile(), args, platform]),
        container(Image::Recipe(built), options(given))
    );
}

#[test]
fn a_container_needs_an_image_or_a_recipe() {
    let why = Place::of(&docker(Record::new())).unwrap_err();
    assert_eq!(why.code, Some(ErrorCode::IoEnvResolve));
}

fn session(params: Record) -> EnvValue {
    EnvValue {
        kind: Kind::Session,
        params,
    }
}

#[test]
fn a_session_is_its_container_and_what_it_was_started_on() {
    let origin = alpine();
    let params = options([
        ("container", "lask-1".into()),
        ("origin", origin.clone().into()),
    ]);
    let expected = Place::Session {
        container: "lask-1".into(),
        origin: Arc::new(origin),
    };
    assert_eq!(Place::of(&session(params)).unwrap(), expected);
}

#[test]
fn an_environment_that_names_no_place_is_refused() {
    assert!(Place::of(&session(options([("host", "h".into())]))).is_err());
}

fn run_of(base: &str, options: Record, stdin: bool, command: &str) -> Vec<String> {
    let spec = RunSpec {
        base: base.into(),
        name: Some("lask-0".into()),
        image: "alpine:3.20".into(),
        options,
        stdin,
        terminal: false,
        entrypoint: "/bin/sh".into(),
        command: vec!["-c".into(), command.into()],
        mounts: vec![BaseMount::default_of(base)],
    };
    spec.args(Engine::Docker, None)
}

/// The run of a command, with what the options add written as `<options>`.
fn expected(base: &str, flags: &str, options: &str, command: &str) -> Vec<String> {
    let args = format!(
        "run --rm --pull=never --name lask-0 {flags} \
         --mount type=bind,source={base},target=/work -w /work \
         --entrypoint /bin/sh {options} alpine:3.20 -c"
    );
    let args = args.split_whitespace().map(str::to_string);
    args.chain([command.to_string()]).collect()
}

#[test]
fn a_command_runs_in_the_base_directory_mounted_in_the_container() {
    let memory = options([("memory", "4g".into())]);
    assert_eq!(
        run_of("/proj", memory, false, "uname -a"),
        expected("/proj", "--init", "--memory 4g", "uname -a")
    );
}

#[test]
fn what_is_written_to_a_file_is_the_input_and_not_on_the_command_line() {
    let write = "cat > 'out.txt'";
    assert_eq!(
        run_of("/proj", Record::new(), true, write),
        expected("/proj", "-i --init", "", write)
    );
}

#[test]
fn a_colon_in_the_base_directory_does_not_end_it() {
    assert_eq!(
        run_of("/tmp/a:b", Record::new(), false, "uname -a"),
        expected("/tmp/a:b", "--init", "", "uname -a")
    );
}

#[test]
fn a_command_in_a_session_is_given_no_run_option_again() {
    let spec = ExecSpec {
        container: "lask-1".into(),
        env: vec![("LASK_SESSION_EXEC".into(), "lask-2".into())],
        command: ["/bin/sh", "-c", "make"].map(str::to_string).to_vec(),
        ..ExecSpec::default()
    };
    assert_eq!(
        spec.args().join(" "),
        "exec --env LASK_SESSION_EXEC=lask-2 lask-1 /bin/sh -c make"
    );
}

#[test]
fn a_command_in_a_session_has_its_input_and_a_user_when_asked() {
    let spec = ExecSpec {
        container: "lask-1".into(),
        stdin: true,
        user: Some("0".into()),
        command: vec!["true".into()],
        ..ExecSpec::default()
    };
    assert_eq!(spec.args().join(" "), "exec -i --user 0 lask-1 true");
}

fn args<const N: usize>(given: [(&str, Value); N]) -> Vec<String> {
    run_of("/proj", options(given), false, "uname -a")
}

/// What the run options add: what is between the entrypoint and the image.
fn added<const N: usize>(given: [(&str, Value); N]) -> String {
    let args = args(given);
    let start = args.iter().position(|a| a == "/bin/sh").unwrap() + 1;
    let end = args.iter().position(|a| a == "alpine:3.20").unwrap();
    args[start..end].join(" ")
}

#[test]
fn a_scalar_option_is_one_flag() {
    let given = [
        ("memory", "4g".into()),
        ("cpus", Number::new(15, -1).into()),
        ("pids_limit", Value::int(256)),
        ("user", "1000:1000".into()),
        ("platform", "linux/amd64".into()),
        ("network", "none".into()),
    ];
    assert_eq!(
        added(given),
        "--cpus 1.5 --memory 4g --network none --pids-limit 256 \
         --platform linux/amd64 --user 1000:1000"
    );
}

#[test]
fn options_are_in_the_order_of_their_names() {
    let (memory, cpus) = (("memory", "4g".into()), ("cpus", Value::int(2)));
    assert_eq!(added([memory.clone(), cpus.clone()]), added([cpus, memory]));
}

#[test]
fn a_list_repeats_its_flag() {
    let tmpfs = strings(["/tmp", "/run"]);
    assert_eq!(added([("tmpfs", tmpfs)]), "--tmpfs /tmp --tmpfs /run");
}

#[test]
fn a_table_is_joined_as_its_flag_expects() {
    let hosts = table([("api", "10.0.0.2".into())]);
    assert_eq!(added([("add_hosts", hosts)]), "--add-host api:10.0.0.2");
}

fn pairs<const N: usize>(pairs: [(&str, &str); N]) -> Vec<(Arc<str>, String)> {
    pairs.map(|(k, v)| (k.into(), v.into())).to_vec()
}

/// The option `env` with some variables, which are all `v`.
fn variables<const N: usize>(names: [&str; N]) -> (&'static str, Value) {
    ("env", table(names.map(|n| (n, "v".into()))))
}

#[test]
fn a_variable_is_named_on_the_command_line_and_its_value_given_to_the_client() {
    let env = table([("CI", Value::int(1)), ("TOKEN", "s3cr3t".into())]);
    assert_eq!(added([("env", env.clone())]), "--env CI --env TOKEN");
    assert_eq!(
        client_env(Engine::Docker, &options([("env", env)])),
        pairs([("CI", "1"), ("TOKEN", "s3cr3t")])
    );
}

#[test]
fn a_variable_that_docker_reads_itself_is_given_in_a_file() {
    let env = variables(["DOCKER_HOST", "HTTPS_PROXY", "no_proxy", "PATH", "HOME"]);
    assert_eq!(added([env.clone()]), "");
    let given = options([env]);
    assert!(client_env(Engine::Docker, &given).is_empty());
    assert_eq!(
        file_env(Engine::Docker, &given),
        pairs([
            ("DOCKER_HOST", "v"),
            ("HOME", "v"),
            ("HTTPS_PROXY", "v"),
            ("PATH", "v"),
            ("no_proxy", "v")
        ])
    );
    let spec = RunSpec {
        options: given,
        ..RunSpec::default()
    };
    let args = spec.args(Engine::Docker, Some(Path::new("/tmp/lask-env-x/env")));
    let at = args.iter().position(|a| a == "--env-file").unwrap();
    assert_eq!(args[at + 1], "/tmp/lask-env-x/env");
    assert_lacks!(args.join(" "), "=v");
}

#[test]
fn a_variable_that_podman_or_nerdctl_reads_itself_is_given_in_a_file() {
    let given = options([variables([
        "CONTAINER_HOST",
        "CONTAINERD_ADDRESS",
        "XDG_RUNTIME_DIR",
        "TOKEN",
    ])]);
    let names = |variables: Vec<(Arc<str>, String)>| {
        let names = variables.iter().map(|(name, _)| name.to_string());
        names.collect::<Vec<_>>().join(" ")
    };
    for (engine, client, file) in [
        (
            Engine::Podman,
            "CONTAINERD_ADDRESS TOKEN",
            "CONTAINER_HOST XDG_RUNTIME_DIR",
        ),
        (
            Engine::Nerdctl,
            "CONTAINER_HOST TOKEN",
            "CONTAINERD_ADDRESS XDG_RUNTIME_DIR",
        ),
    ] {
        let spec = RunSpec {
            options: given.clone(),
            ..RunSpec::default()
        };
        let args = spec.args(engine, None);
        let named = args.windows(2).filter(|w| w[0] == "--env");
        let named: Vec<&str> = named.map(|w| &*w[1]).collect();
        assert_eq!(named.join(" "), client);
        assert_eq!(names(client_env(engine, &given)), client);
        assert_eq!(names(file_env(engine, &given)), file);
    }
}

#[test]
fn null_is_left_out_and_an_empty_string_is_not() {
    let null = Value::Null;
    let nulls = [
        ("user", null.clone()),
        ("init", null.clone()),
        ("cpus", null.clone()),
    ];
    assert_eq!(added(nulls), "");
    let given = [
        ("env", table([("A", null.clone()), ("B", "".into())])),
        ("tmpfs", vec![null, "/t".into()].into()),
    ];
    assert_eq!(added(given), "--env B --tmpfs /t");
}

#[test]
fn a_switch_that_is_false_adds_nothing() {
    assert_eq!(added([("read_only", true.into())]), "--read-only");
    assert_eq!(added([("read_only", false.into())]), "");
}

#[test]
fn an_init_process_runs_unless_it_is_turned_off() {
    let inits = |args: Vec<String>| args.iter().filter(|a| *a == "--init").count();
    assert_eq!(inits(args([])), 1);
    assert_eq!(inits(args([("init", true.into())])), 1);
    assert_eq!(inits(args([("init", Value::Null)])), 1);
    assert_eq!(inits(args([("init", false.into())])), 0);
}

#[test]
fn a_working_directory_that_is_given_comes_after_the_default_and_wins() {
    assert_eq!(
        args([("workdir", "/work/web".into())]),
        expected("/proj", "--init", "-w /work/web", "uname -a")
    );
}

#[test]
fn what_is_for_the_image_is_no_option_of_the_run() {
    let build = table([("VERSION", "1.2.3".into())]);
    let given = [("image", "alpine:3.20".into()), ("build_args", build)];
    assert_eq!(added(given), "");
}

fn local(command: &str) -> (i32, String, String) {
    let machine = Machine::local("/tmp", vec![]);
    machine.run(&EnvValue::local(), command).unwrap()
}

#[test]
fn a_command_on_the_host_gives_its_output_and_its_exit_code() {
    assert_eq!(
        local("echo out; echo err 1>&2; exit 3"),
        (3, "out\n".into(), "err\n".into())
    );
}

#[test]
fn a_command_on_the_host_runs_in_the_base_directory() {
    let (code, out, _) = local("pwd");
    assert_eq!(code, 0);
    assert!(out == "/tmp\n" || out == "/private/tmp\n", "{out}");
}

fn recording() -> (Machine, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let machine = Machine::local("/tmp", vec![recorder.clone()]);
    (machine, recorder)
}

fn logged(command: &str) -> ((i32, String, String), Arc<Recorder>) {
    let (machine, recorder) = recording();
    (machine.run(&EnvValue::local(), command).unwrap(), recorder)
}

#[test]
fn what_a_command_writes_is_logged_in_order_between_its_start_and_exit() {
    let (ran, log) = logged("echo one; echo two; echo err 1>&2; exit 5");
    assert_eq!(ran, (5, "one\ntwo\n".into(), "err\n".into()));
    let kinds = log.kinds();
    assert_eq!(kinds.first(), Some(&CommandKind::Start));
    assert_eq!(kinds.last(), Some(&CommandKind::Exit(5)));
    assert_eq!(log.written(1), ["one", "two"]);
    assert_eq!(log.written(2), ["err"]);
}

#[test]
fn a_command_that_writes_nothing_is_logged_too() {
    let kinds = logged("true").1.kinds();
    assert_eq!(kinds, [CommandKind::Start, CommandKind::Exit(0)]);
}

#[test]
fn a_last_line_without_an_end_is_a_line_and_stays_so_in_the_result() {
    let (ran, log) = logged("printf 'no-newline'");
    assert_eq!(ran, (0, "no-newline".into(), "".into()));
    assert_eq!(log.written(1), ["no-newline"]);
}

#[test]
fn each_line_of_the_log_has_the_environment_and_the_command() {
    let (_, log) = logged("true");
    for event in log.commands.lock().unwrap().iter() {
        assert_eq!((&*event.env, &*event.command), ("#local", "true"));
    }
}

#[test]
fn commands_are_counted_from_one() {
    let (machine, log) = recording();
    for command in ["echo a", "echo b"] {
        machine.run(&EnvValue::local(), command).unwrap();
    }
    for event in log.commands.lock().unwrap().iter() {
        let number = if &*event.command == "echo a" { 1 } else { 2 };
        assert_eq!(event.number, number);
    }
}

#[test]
fn a_secret_is_masked_in_the_log_and_not_in_the_result() {
    let (machine, log) = recording();
    machine.secrets.register("sup3rsecret");
    let command = "echo sup3rsecret; echo sup3rsecret 1>&2";
    let ran = machine.run(&EnvValue::local(), command).unwrap();
    assert_eq!(ran, (0, "sup3rsecret\n".into(), "sup3rsecret\n".into()));
    assert_eq!(log.written(1), ["***"]);
    assert_eq!(log.written(2), ["***"]);
    for event in log.commands.lock().unwrap().iter() {
        assert_lacks!(event.command, "sup3rsecret");
    }
}

#[test]
fn an_abandoned_command_is_stopped_with_what_it_started_and_logged_as_killed() {
    let dir = TempDir::new();
    let recorder = Arc::new(Recorder::default());
    let machine = Machine::local(&dir.join(""), vec![recorder.clone()]);
    let task = Task::new();
    let signals = task.signals().clone();
    thread::scope(|scope| {
        scope.spawn(|| {
            pids(&dir, "pids", 2);
            signals.send(Abandoned::Cancelled);
        });
        let command = "echo $$ > pids; sleep 30 & echo $! >> pids; wait";
        let using = machine.using(&task);
        let ended = machine.host.run(using, &EnvValue::local(), command);
        assert!(matches!(ended, Err(Stop::Abandoned(_))));
    });
    assert!(live_of(&pids(&dir, "pids", 2)).is_empty());
    let kinds = recorder.kinds();
    assert_eq!(kinds, [CommandKind::Start, CommandKind::Killed]);
}

#[test]
fn what_ignores_the_request_to_end_is_killed_once_the_grace_period_is_over() {
    let mut command = Command::new("sh");
    command.args(["-c", "trap '' TERM; sleep 30"]);
    let mut child = process::start(&mut command).unwrap();
    thread::sleep(Duration::from_millis(200));
    stop_tree(&mut child, Duration::from_secs(1));
    assert!(live_of(&[child.id()]).is_empty());
}

#[test]
fn an_environment_is_shown_as_a_program_writes_it() {
    assert_eq!(Place::Host.shown().0, "#local");
    assert_eq!(registry().shown().0, "#alpine:3.20");
}

#[test]
fn a_recipe_is_shown_by_its_dockerfile() {
    let place = container(Image::Recipe(recipe("infra")), Record::new());
    assert_eq!(place.shown().0, "#./infra/Dockerfile");
}
