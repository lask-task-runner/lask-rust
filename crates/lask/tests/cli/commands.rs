//! Commands and the environments they run in (spec 16.5, 16.7).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

#[test]
fn runs_local_commands_with_interpolation() {
    let dir = project(&[(
        "main.lask",
        r#"n = "world"
f() = $[#local] echo hello #{n}
"#,
    )]);
    let r = dir.lask("eval f");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "\"hello world\\n\"\n");
}

#[test]
fn envs_lists_referenced_environments() {
    let dir = project(&[(
        "main.lask",
        r"f() = $[#./infra/Dockerfile] make
g() = $[#alpine:3.20] ls
",
    )]);
    let r = dir.lask("envs list");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "infra/Dockerfile");
    assert_contains!(r.out, "alpine:3.20");
}

#[test]
fn limits_envs_to_the_call_graph_of_the_given_function() {
    let dir = project(&[(
        "main.lask",
        r"build_go() = $[#golang:1.22] go build ./...
build_node() = $[#node:20] npm run build
backend() = build_go()
",
    )]);
    let r = dir.lask("envs list backend");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "golang:1.22");
    assert_lacks!(r.out, "node:20");
    let whole = dir.lask("envs list");
    assert_contains!(whole.out, "node:20");
}

#[test]
fn lists_the_programs_run_in_each_environment() {
    let dir = project(&[(
        "main.lask",
        r##"command { "go" } on golang
golang = #golang:1.22
envs: Map<String, Environment> = { "a": #alpine:3.20, "b": #debian:13 }
build() = $ go build ./...
clean() = $[#local] rm -rf dist && { echo done >&2; }
pick(--env: String = "a") = $[envs[env]] make
fixed() = $[envs["b"]] ls
on(image: Environment) = $[image] cat x
with(--image: Environment = #busybox:1.37) = $[image] wc -l x
needs(--image: Environment) = $[image] head x
session() = with_container(#alpine:3.20, \(box) -> do {
  $[box] tar xf x
})
"##,
    )]);
    let r = dir.lask("envs commands --output json");
    assert_eq!(r.code, 0);
    let rows = r.json();
    let programs = |environment: &str| -> Vec<String> {
        let rows = rows.as_array().unwrap().iter();
        let mut rows = rows.filter(|row| text(row, "environment") == environment);
        let programs = rows.next().unwrap().get("programs").unwrap();
        let names = programs.as_array().unwrap().iter();
        let mut names: Vec<String> = names.map(|p| text(p, "program").into()).collect();
        names.sort();
        names
    };
    assert_eq!(programs("#local"), ["echo", "rm"]);
    assert_eq!(programs("#golang:1.22"), ["go"]);
    // A session runs in the environment that it was opened on.
    assert_eq!(programs("#alpine:3.20"), ["make", "tar"]);
    assert_eq!(programs("#debian:13"), ["ls", "make"]);
    assert_eq!(programs("#busybox:1.37"), ["wc"]);
    // A required keyword parameter has no default to follow.
    assert_eq!(programs("(dynamic)"), ["cat", "head", "wc"]);
    let table = dir.lask("envs commands").out;
    assert_contains!(table, "main.lask: pick (envs[env])");
    assert_contains!(
        table,
        "5 environments and (dynamic): 9 programs in 8 commands"
    );
    let verbose = dir.lask("envs commands --verbose build");
    assert_eq!(verbose.code, 0);
    assert_contains!(
        verbose.out,
        "main.lask:4  build  go build ./...  ← command \"go\""
    );
}

#[test]
fn lists_what_each_environments_commands_may_reach_past_the_container() {
    let dir = project(&[(
        "main.lask",
        r##"host = #local
alpine = #alpine:3.20
sealed = #alpine:3.20{network: "none"}
node = #node:24{base_access: { ".": "ro", "dist": "rw" }, network: "none", read_only: true}
deploy() = $[host] echo deploy
build(): String = do {
  $[node] npm run build
  read_file("dist/out.json", node)
}
release_of(e: Runnable): String = $[e] cat /etc/alpine-release
ok(): String = release_of(sealed)
bad(): String = release_of(alpine)
ship() = $[#docker:27{volumes: ["/var/run/docker.sock:/var/run/docker.sock"]}] docker ps
serve() = $[#nginx:1.27{publish: ["8080:80"]}] nginx
probe() = $[runnable(alpine, network = get_env("NET"))] true
moved() = $[#alpine:3.20{base_mount: "/src"}] pwd
"##,
    )]);
    let files = dir.lask("envs files --verbose build");
    assert_eq!(files.code, 0);
    for part in [
        "#node:24{base_access,read_only}",
        "/work/dist",
        "main.lask:8  build  read_file  dist/out.json",
        "1 row (1 registry): 1 unconstrained",
    ] {
        assert_contains!(files.out, part);
    }
    let whole = dir.lask("envs files").out;
    for part in ["/var/run/docker.sock  rw !", "(host)", "/src "] {
        assert_contains!(whole, part);
    }
    let network = dir.lask("envs network");
    assert_eq!(network.code, 0);
    // An environment that a caller passes is listed at that caller.
    for part in [
        "main.lask: ok → release_of",
        "main.lask: bad → release_of",
        "(computed)",
        "8080:80 !",
    ] {
        assert_contains!(network.out, part);
    }
    let access = dir.lask("envs access --output json");
    assert_eq!(access.code, 0);
    let rows = access.json();
    let classes = |environment: &str| -> Vec<&str> {
        let rows = rows.as_array().unwrap().iter();
        let rows = rows.filter(|row| text(row, "environment") == environment);
        let mut classes: Vec<&str> = rows
            .map(|row| text(row.get("network").unwrap(), "class"))
            .collect();
        classes.sort();
        classes
    };
    assert_eq!(classes("#local"), ["host"]);
    assert_eq!(classes("#node:24{base_access,network}"), ["none"]);
    assert_eq!(classes("#alpine:3.20{network}"), ["computed", "none"]);
    assert_eq!(classes("(dynamic)"), ["dynamic"]);
}

#[test]
fn checks_access_constraints_statically_at_the_call_that_resolves_a() {
    let dir = project(&[(
        "main.lask",
        r#"within { volumes: false }
alpine = #alpine:3.20
sealed = #alpine:3.20{network: "none"}
release_of(e: Runnable): String within { outbound: false } = $[e] cat /etc/alpine-release
ok(): String = release_of(sealed)
bad(): String = release_of(alpine)
probe() within { outbound: false } = $[runnable(alpine, network = get_env("NET"))] true
host() within { files: "ro" } = $[#local] ls
ship() = $[#docker:27{volumes: ["/var/run/docker.sock:/var/run/docker.sock"]}] docker ps
twice(f: Function<String>): String within { outbound: false } = f()
pick = release_of
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    let out = r.out;
    assert_contains!(out, "main.lask:6:17-6:35: E-TYPE-WITHIN-EXCEEDED");
    assert_contains!(out, "reached through bad → release_of");
    assert_lacks!(out, "main.lask:5:");
    assert_contains!(out, "main.lask:7:");
    assert_contains!(
        out,
        "E-TYPE-WITHIN-UNPROVEN [static]: 'network' or 'egress' is not known here without running the program"
    );
    assert_contains!(out, "#local reaches the whole host");
    assert_contains!(
        out,
        "the volume \"/var/run/docker.sock\" gives what the host has, which within { volumes: false } of the module does not allow"
    );
    assert_contains!(out, "'release_of' is named as a value");
    let network = dir.lask("envs network");
    assert_eq!(network.code, 0);
    assert_contains!(network.out, "exceeded  main.lask: bad → release_of");
    assert_contains!(network.out, "ok        main.lask: ok → release_of");
    assert_contains!(network.out, "unproven  main.lask: probe");
    let access = dir.lask("envs access release-of");
    assert_contains!(
        access.out,
        "within { volumes: false } and within { outbound: false }"
    );
}

#[test]
fn evaluates_run_options_that_can_only_compute_as_a_library_builds_them() {
    let dir = project(&[
        (
            "lib.lask",
            r##"export mount(dir: String | Null, target: String): Array<String> = case (dir) {
  Null -> []
  else -> ["#{dir}:#{target}"]
}
export setup(--region: String | Null = null, --config_dir: String | Null = null): Record<env: Map<String, String | Null>, volumes: Array<String>> = {
  env: { "REGION": region },
  volumes: mount(config_dir, "/root/.cfg:ro")
}
export env(--region: String | Null = null, --config_dir: String | Null = null): Runnable = do {
  own = setup(region = region, config_dir = config_dir)
  runnable(#alpine:3.20, volumes = concat_array(own.volumes, []))
}
"##,
        ),
        (
            "main.lask",
            r#"within { volumes: false }
import { env } from "./lib.lask"
plain() = $[env(region = get_env("REGION"))] true
mounted() = $[env(config_dir = "/home/me/.cfg")] true
unknown() = $[env(config_dir = get_env("CFG"))] true
"#,
        ),
    ]);
    let r = dir.lask("check");
    let out = r.out;
    assert_lacks!(out, "main.lask:3:");
    assert_contains!(
        out,
        "main.lask:4:13-4:54: E-TYPE-WITHIN-EXCEEDED [static]: \"/home/me/.cfg\" is mounted \"ro\""
    );
    assert_contains!(out, "main.lask:5:13-5:53: E-TYPE-WITHIN-UNPROVEN");
}

#[test]
fn bounds_the_evaluation_of_a_run_option_in_steps_not_in_time() {
    let dir = project(&[(
        "main.lask",
        r#"within { outbound: false }
spin(n: Number): String = spin(n + 1)
none(n: Number): String = size(range(0, n)) < 0 ? "bridge" : "none"
small() = $[runnable(#alpine:3.20, network = none(1000))] true
large() = $[runnable(#alpine:3.20, network = none(2000000))] true
endless() = $[runnable(#alpine:3.20, network = spin(0))] true
"#,
    )]);
    let r = dir.lask("check");
    let out = r.out;
    assert_lacks!(out, "main.lask:4:");
    assert_contains!(out, "main.lask:5:");
    assert_contains!(out, "main.lask:6:");
    assert_eq!(
        picked(&lines(&out), |c| c.contains("E-TYPE-WITHIN-UNPROVEN")).len(),
        2
    );
}

#[test]
fn does_not_bound_the_evaluation_of_a_run() {
    let dir = project(&[(
        "main.lask",
        "none(n: Number): String = size(range(0, n)) < 0 ? \"bridge\" : \"none\"\n",
    )]);
    let e = dir.lask("eval none 2000000");
    assert_eq!(e.out, "\"none\"\n");
}

#[test]
fn reports_a_broken_constraint_in_what_it_covers_at_the_call_that_leads() {
    let dir = project(&[(
        "main.lask",
        r#"c() within { files: "ro" } = do {
  b()
}
b() within { files: "rw" } = do {
  $[#alpine:3.20] touch x
  $[#alpine:3.20] touch y
}
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    assert_contains!(r.out, "main.lask:2:3-2:6: E-TYPE-WITHIN-EXCEEDED");
    assert_lacks!(r.out, "main.lask:5:");
    assert_eq!(
        picked(&lines(&r.out), |c| c.contains("E-TYPE-WITHIN")).len(),
        1
    );
}

#[test]
fn checks_what_an_invocation_gives_a_parameter_before_anything_runs() {
    let dir = project(&[(
        "main.lask",
        "f(--net: String = \"none\"): String within { outbound: false } = $[runnable(#alpine:3.20, network = net)] echo hi\n",
    )]);
    let checked = dir.lask("check");
    assert_eq!(checked.code, 0);
    let widened = dir.lask("eval f --net bridge");
    assert_eq!(widened.code, 1);
    assert_contains!(widened.err, "E-TYPE-WITHIN-EXCEEDED");
    assert_contains!(widened.err, "the network is \"bridge\"");
    let kept = dir.lask("eval f");
    assert_lacks!(kept.err, "E-TYPE-WITHIN");
}

#[test]
fn checks_the_command_words_cmd_runs_against_the_module_constraint() {
    let dir = project(&[(
        "main.lask",
        r#"within { outbound: false }
command { "uname" } on #local
"#,
    )]);
    let checked = dir.lask("check");
    assert_eq!(checked.code, 0);
    let r = dir.lask("cmd uname");
    assert_eq!(r.code, 1);
    assert_contains!(r.err, "E-TYPE-WITHIN-EXCEEDED");
}

#[test]
fn follows_secrets_to_where_they_are_given_and_bounds_them_with_within() {
    let dir = project(&[(
        "main.lask",
        r##"aws(key: String) = #alpine:3.20{env: {"AWS_SECRET_ACCESS_KEY": key}}
whoami(--key!!: String = get_env("K")): String within { secrets: [key] } = $[aws(key)] true
leak(--key!!: String = get_env("K")): String within { secrets: false } = $[#alpine:3.20] echo #{key}
token!!: String = get_env("TOKEN")
counted(): String within { secrets: false } = $[#alpine:3.20] echo #{length(token)} #{token == ""}
cfg = {user: "me", pass: token}
user_only(): String within { secrets: false } = $[#alpine:3.20] echo #{cfg.user}
vars_of(t: String): Map<String, String> = merge({"A": t}, {"B": "b"})
built(): String within { secrets: [token] } = $[#alpine:3.20{env: vars_of(token)}] true
absent_of(--key!!: String | Null = null): Runnable = #alpine:3.20{env: {"K": key}}
absent(): String within { secrets: false } = $[absent_of()] true
named(): String within { secrets: false } = $[#alpine:3.20{hostname: token}] true
shown(xs: Array<String>): Array<String> = for (x: xs) {
  $[#alpine:3.20] echo #{x}
}
calls(): Array<String> = shown([token])
"##,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    assert_contains!(
        r.out,
        "main.lask:3:74-3:101: E-TYPE-WITHIN-EXCEEDED [static]: the secret 'main.lask: leak --key' is given in the command string"
    );
    assert_contains!(
        r.out,
        "main.lask:12:45-12:82: E-TYPE-WITHIN-EXCEEDED [static]: the secret 'main.lask: token' is given in the run option 'hostname'"
    );
    // A secret in the variable that the constraint names, one that is only
    // counted or compared, a field beside it, a key kept through merge, and an
    // absent one are all within.
    let exceeded = picked(&lines(&r.out), |line| line.contains("E-TYPE-WITHIN"));
    assert_eq!(exceeded.len(), 2);
    let listing = dir.lask("envs secrets");
    assert_eq!(listing.code, 0);
    let rows = lines(&listing.out);
    // The one row of a secret and a channel.
    let row = |secret: &str, channel: &str| {
        let found = picked(&rows, |row| row.contains(secret) && row.contains(channel));
        assert_eq!(found.len(), 1, "{secret}, {channel}: {rows:#?}");
        found[0].clone()
    };
    let whoami = row("main.lask: whoami --key", "env AWS_SECRET_ACCESS_KEY");
    assert_contains!(whoami, "ok");
    assert_contains!(row("main.lask: leak --key", "command !"), "exceeded");
    row("main.lask: token", "env A ");
    let token = row("main.lask: token", "command !");
    assert_contains!(token, "main.lask: calls → shown");
    // Nor is `absent_of --key`, which a command line cannot give here.
    assert_lacks!(listing.out, "absent");
    let rows = dir.lask("envs secrets --output json").out;
    assert_contains!(
        rows,
        r#""channel":{"kind":"env","name":"AWS_SECRET_ACCESS_KEY"}"#
    );
    let scoped = dir.lask("envs secrets whoami").out;
    assert_contains!(scoped, "within { secrets: [key] }");
}

#[test]
fn advises_a_secret_on_a_command_line_and_nothing_for_one_given_in_env() {
    let dir = project(&[(
        "main.lask",
        r#"token!!: String = get_env("TOKEN")
inline(): String = $[#alpine:3.20] echo #{token}
given(): String = $[#alpine:3.20{env: {"TOKEN": token}}] echo "$TOKEN"
counted(): String = $[#alpine:3.20] echo #{length(token)}
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 0);
    let advised = picked(&lines(&r.out), |c| c.contains("W-SECRET-COMMAND-LINE"));
    assert_eq!(
        advised,
        [
            "main.lask:2:20-2:49: W-SECRET-COMMAND-LINE [static]: the secret 'main.lask: token' is in the command string, from which the programs the command runs are given it as arguments, which the host's process list shows; give it in 'env' to a program that reads the variable itself"
        ]
    );
}

#[test]
fn admits_a_secret_by_a_name_it_is_bound_to_with() {
    let dir = project(&[(
        "main.lask",
        r#"token!!: String = get_env("TOKEN")
show(v!!: String): String within { secrets: [v] } = $[#alpine:3.20{env: {"V": v}}] true
ok(): String = show(token)
plain(v: String): String within { secrets: false } = $[#alpine:3.20{env: {"V": v}}] true
via_plain(): String = plain(token)
issue(): String within { secrets: [generated] } = do {
  generated!! = random_string(12)
  $[#alpine:3.20{env: {"G": generated}}] true
}
anon(): String within { secrets: [token] } = $[#alpine:3.20{env: {"G": mark_secret(get_env("Z"))}}] true
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    let within_lines = picked(&lines(&r.out), |c| c.contains("E-TYPE-WITHIN"));
    assert_eq!(within_lines.len(), 2);
    assert_contains!(
        r.out,
        "main.lask:5:23-5:35: E-TYPE-WITHIN-EXCEEDED [static]: the secret 'main.lask: token' is given in the variable V of 'env', which within { secrets: false } of 'plain'"
    );
    assert_contains!(
        r.out,
        "bound to no name a constraint can give (bind it with !!)"
    );
}

#[test]
fn rejects_a_secrets_field_that_is_not_one() {
    let dir = project(&[(
        "main.lask",
        r#"token!!: String = get_env("T")
f() within { secrets: [tokn] } = $[#alpine:3.20] true
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    assert_contains!(
        r.out,
        "main.lask:2:24-2:28: E-TYPE-WITHIN-SPEC [static]: 'tokn' is not a secret binding of 'f'"
    );
    let dir = project(&[(
        "main.lask",
        "g() within { secrets: [\"TOKEN\"] } = $[#alpine:3.20] true\n",
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    assert_contains!(
        r.out,
        "'secrets' takes false, or an array of the names of secret bindings, such as [token]"
    );
}

#[test]
fn checks_a_list_written_against_a_union_with_one_array_as_that_array() {
    let dir = project(&[(
        "main.lask",
        r#"takes(--hosts: Array<String> | Null = null): String = "x"
e(): String = takes(hosts = [])
r = #alpine:3.20{egress: []}
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 0);
}

#[test]
fn names_constraints_with_access_and_bounds_runs_and_inbound() {
    let dir = project(&[
        (
            "policy.lask",
            "export access Offline = { runs: [\"container\"], outbound: false, inbound: false, volumes: false }\n",
        ),
        (
            "main.lask",
            r#"import { Offline } from "./policy.lask"
import * as p from "./policy.lask"
access Pure = { runs: false }
access Loop = { inbound: ["127.0.0.1:8080", "::1"] }
a() within Offline = $[#alpine:3.22{network: "none"}] true
b() within p.Offline = $[#alpine:3.22] true
c() within Pure = $[#alpine:3.22] true
d(e: Runnable) within Pure = $[e] true
f() within Pure = "pure"
g() within Loop = $[#nginx:1.27{publish: ["127.0.0.1:8080:80", "[::1]:9000:80"]}] true
h() within Loop = $[#nginx:1.27{publish: ["8080:80"]}] true
i() within { runs: ["container"] } = $[#local] true
j() within { runs: ["local"] } = $[#local] true
k() within { outbound: true, volumes: true } = $[#alpine:3.22{volumes: ["/data:/d"]}] true
"#,
        ),
    ]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    let within_lines = picked(&lines(&r.out), |c| c.contains("E-TYPE-WITHIN"));
    assert_eq!(within_lines.len(), 5);
    assert_contains!(
        r.out,
        "main.lask:6:24-6:44: E-TYPE-WITHIN-EXCEEDED [static]: the network is \"default\", which within p.Offline of 'b' does not allow (outbound)"
    );
    assert_contains!(
        r.out,
        "it runs in a container, which within Pure of 'c' does not allow (runs)"
    );
    assert_contains!(
        r.out,
        "a command runs here, which within Pure of 'd' does not allow (runs)"
    );
    assert_contains!(
        r.out,
        "a port is published on 0.0.0.0:8080, which within Loop of 'h' does not allow (inbound)"
    );
    assert_contains!(
        r.out,
        "#local reaches the whole host, which within { runs: [\"container\"] } of 'i' does not allow (runs)"
    );
    let dir = project(&[(
        "main.lask",
        r#"type T = String
access Pure = { runs: false }
access Named = { secrets: [x] }
k() within T = "x"
l(x: Pure) = x
m() within Pur = 1
n() within { network: "none" } = 1
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    assert_contains!(
        r.out,
        "main.lask:3:28-3:29: E-TYPE-WITHIN-SPEC [static]: an access declaration gives 'secrets' only as false"
    );
    assert_contains!(
        r.out,
        "main.lask:4:12-4:13: E-TYPE-WITHIN-SPEC [static]: 'T' is a type, not an access constraint"
    );
    assert_contains!(
        r.out,
        "main.lask:5:6-5:10: E-NAME-UNDEFINED [static]: 'Pure' is an access constraint, not a type"
    );
    assert_contains!(
        r.out,
        "main.lask:6:12-6:15: E-NAME-UNDEFINED [static]: undefined access constraint: 'Pur'"
    );
    assert_contains!(
        r.out,
        "unknown field 'network': a constraint takes files, volumes, outbound, inbound, secrets and runs"
    );
}

#[test]
fn combines_access_constraints_with_each_conjunct_checked_as_written() {
    let dir = project(&[
        (
            "policy.lask",
            "export access Contained = { runs: [\"container\"] }\n",
        ),
        (
            "main.lask",
            r#"import * as p from "./policy.lask"
access Offline = { outbound: false, inbound: false }
access Sealed = Offline &
  p.Contained
quiet = #alpine:3.22{ base_access: "ro", network: "none" }
a(): String within Sealed & { files: "ro" } = $[quiet] true
b(): String within Sealed = $[#alpine:3.22] true
c(): String within p.Contained & { files: "ro" } = $[#local] true
d(): String within { outbound: ["*.github.com:443"] } & { outbound: ["api.github.com:443", "x.com:443"] } = $[#alpine:3.22{egress: ["api.github.com:443"]}] true
e(): String within { outbound: ["*.github.com:443"] } & { outbound: ["x.com:443"] } = $[#alpine:3.22{egress: ["api.github.com:443"]}] true
f(): String within { files: "ro" } & { files: "rw" } = $[quiet] true
"#,
        ),
    ]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    let within_lines = picked(&lines(&r.out), |c| c.contains("E-TYPE-WITHIN"));
    assert_eq!(within_lines.len(), 4);
    assert_contains!(
        r.out,
        "the network is \"default\", which within Sealed of 'b' does not allow (outbound)"
    );
    assert_contains!(
        r.out,
        "#local reaches the whole host, which within p.Contained of 'c' does not allow (runs)"
    );
    assert_contains!(
        r.out,
        "#local reaches the whole host, which within { files: \"ro\" } of 'c' does not allow (files)"
    );
    assert_contains!(
        r.out,
        "within { outbound: [\"x.com:443\"] } of 'e' does not allow (outbound)"
    );
    let a = dir.lask("envs access a");
    assert_eq!(lines(&a.out)[..1], ["within Sealed & { files: \"ro\" }"]);
    let dir = project(&[(
        "main.lask",
        r#"type T = String
access A = B & { files: "ro" }
access B = A
access C = B & T
access D = { runs: false, runs: false } & { runs: false }
f(): String within C = "x"
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    assert_contains!(
        r.out,
        "main.lask:2:12-2:13: E-TYPE-WITHIN-SPEC [static]: 'A' is written with 'B', which leads back to it"
    );
    assert_contains!(
        r.out,
        "main.lask:3:12-3:13: E-TYPE-WITHIN-SPEC [static]: 'B' is written with 'A', which leads back to it"
    );
    assert_contains!(
        r.out,
        "main.lask:4:16-4:17: E-TYPE-WITHIN-SPEC [static]: 'T' is a type, not an access constraint"
    );
    assert_contains!(
        r.out,
        "main.lask:5:27-5:31: E-TYPE-WITHIN-SPEC [static]: duplicate field 'runs'"
    );
    assert_eq!(
        picked(&lines(&r.out), |c| c.contains("E-TYPE-WITHIN")).len(),
        4
    );
}

#[test]
fn checks_egress_entries_and_what_within_admits_of_them() {
    let dir = project(&[("main.lask", "a = #alpine:3.20{egress: [\"x.com\"]}\n")]);
    let r = dir.lask("check");
    assert_contains!(
        r.out,
        "main.lask:1:27-1:34: E-TYPE-ENV-CONSTRUCT [static]: 'x.com' is not <host>:<port>"
    );
    let dir = project(&[(
        "main.lask",
        "a = #alpine:3.20{egress: [\"x.com:443\"], network: \"none\"}\n",
    )]);
    let r = dir.lask("check");
    assert_contains!(
        r.out,
        "E-TYPE-ENV-CONSTRUCT [static]: 'network' is given with egress"
    );
    let dir = project(&[(
        "main.lask",
        r#"npm = #alpine:3.20{egress: ["registry.npmjs.org:443"]}
a(): String within { outbound: ["registry.npmjs.org:443"] } = $[npm] true
b(): String within { outbound: ["*.github.com:443"] } = $[#alpine:3.20{egress: ["api.github.com:443", "github.com:443"]}] true
c(): String within { outbound: false } = $[#alpine:3.20{egress: []}] true
d(): String within { outbound: ["a.com:443"] } = $[#alpine:3.20] true
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    let within_lines = picked(&lines(&r.out), |c| c.contains("E-TYPE-WITHIN"));
    assert_eq!(within_lines.len(), 2);
    assert_contains!(
        r.out,
        "E-TYPE-WITHIN-EXCEEDED [static]: egress lists \"github.com:443\", which within { outbound: [\"*.github.com:443\"] } of 'b'"
    );
    assert_contains!(
        r.out,
        "E-TYPE-WITHIN-EXCEEDED [static]: the network is \"default\", which within { outbound: [\"a.com:443\"] } of 'd'"
    );
    let network = dir.lask("envs network");
    assert_contains!(network.out, "registry.npmjs.org:443");
    assert_contains!(network.out, "(none)");
    let json = dir.lask("envs network --output json");
    assert_contains!(
        json.out,
        "\"class\":\"egress\",\"egress\":[\"registry.npmjs.org:443\"]"
    );
}

#[test]
fn places_a_container_given_egress_beside_its_proxy_logs_what_it_refuses() {
    let engine = FakeEngine::new("docker");
    let dir = project(&[(
        "main.lask",
        "f(): String = $[#alpine:3.22.2{egress: [\"example.com:443\"]}] echo hi\n",
    )])
    .on(&engine);
    dir.lask("sync");
    engine.write("present/lask-egress-proxy_dev", "[]");
    engine.write(
        "denied",
        "{\"event\":\"denied\",\"destination\":\"other.test:443\",\"reason\":\"not in egress\"}\n",
    );
    engine.write("calls", "");
    let r = dir
        .env(&[("LASK_EGRESS_PROXY_IMAGE", "lask-egress-proxy:dev")])
        .lask("eval f");
    assert_eq!(r.code, 0);
    assert_contains!(r.err, "2| egress denied: other.test:443");
    let cs = engine.calls();
    assert!(
        picked(&cs, |c| c.contains("network create --internal")).len() == 1,
        "{:?}",
        picked(&cs, |c| c.contains("network create --internal"))
    );
    assert!(
        picked(&cs, |c| c.contains("--network name="))
            .iter()
            .all(|c| c.contains("alias=lask-egress-proxy")),
        "{:?}",
        picked(&cs, |c| c.contains("--network name="))
    );
    assert!(
        picked(&cs, |c| c.contains(
            "lask-egress-proxy:dev -listen :3128 example.com:443"
        ))
        .len()
            == 1,
        "{:?}",
        picked(&cs, |c| c.contains(
            "lask-egress-proxy:dev -listen :3128 example.com:443"
        ))
    );
    let workload = picked(&cs, |c| c.starts_with("run ") && c.contains(" --rm "));
    assert!(workload.len() == 1, "{workload:?}");
    assert!(
        workload.iter().all(|c| c.contains("--env-file ")),
        "{workload:?}"
    );
    let given = lines(&engine.read("env"));
    assert!(
        has(&given, "HTTPS_PROXY=http://lask-egress-proxy:3128"),
        "{given:?}"
    );
    assert!(has(&given, "NODE_USE_ENV_PROXY=1"), "{given:?}");
    assert!(workload.iter().all(|c| c.contains("-in ")), "{workload:?}");
    assert!(
        workload
            .iter()
            .all(|c| c.contains("--network lask-egress-")),
        "{workload:?}"
    );
    assert!(
        picked(&cs, |c| c.contains("rm --force lask-egress-")).len() == 1,
        "{:?}",
        picked(&cs, |c| c.contains("rm --force lask-egress-"))
    );
    assert!(
        picked(&cs, |c| c.contains("network rm lask-egress-")).len() == 2,
        "{:?}",
        picked(&cs, |c| c.contains("network rm lask-egress-"))
    );
}

#[test]
fn runs_a_container_given_egress_with_the_proxy_sync_materialized_and_not() {
    let engine = FakeEngine::new("docker");
    let dir = project(&[(
        "main.lask",
        "f(): String = $[#alpine:3.22.2{egress: [\"example.com:443\"]}] echo hi\n",
    )])
    .on(&engine);
    dir.lask("sync");
    let missing = dir
        .env(&[("LASK_EGRESS_PROXY_IMAGE", "lask-egress-proxy:absent")])
        .lask("eval f");
    assert_eq!(missing.code, 3);
    assert_contains!(missing.err, "E-IO-IMAGE-MISSING");
    let named = dir.lask("eval f");
    assert_eq!(named.code, 0);
    let lock = dir.read("lask.lock.json");
    assert_contains!(lock, "#ghcr.io/lask-task-runner/lask-egress-proxy@sha256:");
}

#[test]
fn gives_a_variable_of_env_the_client_reads_itself_in_a_file_on_no_command() {
    let engine = FakeEngine::new("docker");
    let dir = project(&[(
    "main.lask",
    r##"token!!: String = get_env_or("T", "s3cr3t-value")
f(): String within { secrets: [token] } = $[runnable(#alpine:3.22.2, env = {"DOCKER_TOKEN": token, "HTTPS_PROXY": "http://p:3128"})] true
bad(): String = $[runnable(#alpine:3.22.2, env = {"DOCKER_X": "a\nb"})] true
"##,
)])
.on(&engine);
    dir.lask("sync");
    engine.write("calls", "");
    let r = dir.lask("eval f");
    assert_eq!(r.code, 0);
    let runs = picked(&engine.calls(), |c| {
        c.starts_with("run ") && c.contains(" --rm ")
    });
    let [run] = &runs[..] else {
        panic!("{runs:?}");
    };
    assert_lacks!(run, "s3cr3t-value");
    assert_lacks!(run, "http://p:3128");
    let (_, file) = run.split_once("--env-file ").unwrap();
    let given = lines(&engine.read("env"));
    assert!(has(&given, "DOCKER_TOKEN=s3cr3t-value"), "{given:?}");
    assert!(has(&given, "HTTPS_PROXY=http://p:3128"), "{given:?}");
    // The file is removed once the client has ended.
    let file = file.split(' ').next().unwrap();
    assert!(!std::path::Path::new(file).exists());
    // A value that a line of the file cannot hold is refused, and not put on
    // the command line.
    let r = dir.lask("eval bad");
    assert_eq!(r.code, 3);
    assert_contains!(r.err, "cannot hold");
}

#[test]
fn gives_a_containers_command_to_its_shell_on_stdin_on_no_command_line() {
    let engine = FakeEngine::new("docker");
    let dir = project(&[(
        "main.lask",
        r#"token!!: String = get_env_or("T", "s3cr3t-value")
f(): String = $[#alpine:3.22.2] echo marker-#{token}
"#,
    )])
    .on(&engine);
    dir.lask("sync");
    engine.write("calls", "");
    let r = dir.lask("eval f");
    assert_eq!(r.code, 0);
    let cs = engine.calls();
    let runs = picked(&cs, |c| c.starts_with("run ") && c.contains(" --rm "));
    assert!(runs.len() == 1, "{runs:?}");
    assert!(runs.iter().all(|c| c.contains(" -i ")), "{runs:?}");
    assert!(runs.iter().all(|c| c.contains("lask_command=")), "{runs:?}");
    assert!(runs.iter().all(|c| !c.contains("s3cr3t-value")), "{runs:?}");
    assert!(runs.iter().all(|c| !c.contains("marker-")), "{runs:?}");
}

#[test]
fn takes_a_volume_that_gives_what_the_host_has_as_the_host() {
    let dir = project(&[(
        "main.lask",
        r#"within { volumes: { "/var/run": "rw", "/home/me": "ro" } }
ship(): String = $[#docker:27{volumes: ["/var/run/docker.sock:/var/run/docker.sock"]}] docker ps
up(): String = $[#alpine:3.20{volumes: ["/var/run/../lib/docker:/d:ro"]}] ls
cfg(): String = $[#alpine:3.20{volumes: ["/home/me/.cfg:/cfg:ro"]}] ls /cfg
"#,
    )]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    let within_lines = picked(&lines(&r.out), |c| c.contains("E-TYPE-WITHIN"));
    assert_eq!(within_lines.len(), 2);
    assert_contains!(
        r.out,
        "the volume \"/var/run/docker.sock\" gives what the host has"
    );
    assert_contains!(
        r.out,
        "the volume \"/var/lib/docker\" gives what the host has"
    );
    let files = dir.lask("envs files");
    assert_contains!(files.out, "rw ! (host)");
    assert_contains!(files.out, "ro !\n");
}

#[test]
fn builds_a_recipe_given_build_network_none_with_no_network_as_an_image_of() {
    let engine = FakeEngine::new("docker");
    let dir = project(&[
        ("img/Dockerfile", "FROM alpine:3.22.2\n"),
        (
            "main.lask",
            r#"online = #./img/Dockerfile
offline = #./img/Dockerfile(build_network = "none")
a(): String = $[online] true
b(): String = $[offline] true
"#,
        ),
    ])
    .on(&engine);
    let r = dir.lask("sync");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "#./img/Dockerfile (no network)");
    let builds = picked(&engine.calls(), |c| c.starts_with("build "));
    let [one, other] = &builds[..] else {
        panic!("{builds:?}");
    };
    let offline = |build: &str| build.contains("--network none");
    assert_ne!(offline(one), offline(other));
    // Two images, so that the offline one is never the other.
    let tag = |build: &str| {
        let (_, tag) = build.split_once(" -t ").unwrap();
        tag.split(' ').next().unwrap().to_string()
    };
    assert_ne!(tag(one), tag(other));
    assert_contains!(
        dir.read("lask.lock.json"),
        r#"#img/Dockerfile(build_network = \"none\")"#
    );
    let bad = project(&[
        ("main.lask", "x = #./Dockerfile(build_network = \"host\")\n"),
        ("Dockerfile", "FROM alpine\n"),
    ]);
    assert_contains!(
        bad.lask("check").out,
        "'build_network' takes \"none\" or \"default\", not 'host'"
    );
}

#[test]
fn rejects_undefined_environment_names_before_evaluation() {
    let dir = project(&[("main.lask", "f() = $[#env(\"missing\")] ls\n")]);
    let r = dir.lask("run f");
    assert_eq!(r.code, 1);
    assert_contains!(r.err, "E-TYPE-ENV-CONSTRUCT");
}
