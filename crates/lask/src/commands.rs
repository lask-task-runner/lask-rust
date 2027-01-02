//! The commands of lask: what each takes, and what it does (spec 11.1).

use crate::args::{Command, Kind, Matches, Opt, Positional, Takes, Value, What};
use crate::common::{Done, Exit, IO, say};
use crate::{access, cmd, complete, deps, envs, fmt, otel, repl, run, secrets, sync};

/// What a command does with the command line that it was given.
pub type Action = fn(&Matches) -> Done;

const fn flag(long: &'static str, help: &'static str) -> Takes {
    option(long, None, Value::Flag, help)
}

const fn option(
    long: &'static str,
    short: Option<char>,
    value: Value,
    help: &'static str,
) -> Takes {
    Takes::Opt(Opt {
        long,
        short,
        value,
        help,
    })
}

const fn word(name: &'static str, what: What) -> Positional {
    Positional {
        name,
        what,
        help: "",
    }
}

const COMMON: &[Takes] = &[
    option(
        "module",
        None,
        Value::Module("PATH"),
        "Path to the entry module (default: main.lask here or in the nearest directory above)",
    ),
    option(
        "output",
        None,
        Value::OneOf(&[
            ("text", "Human-readable"),
            ("json", "Machine-readable"),
            ("pretty-json", "Formatted JSON"),
        ]),
        "What stdout is written in: the result of eval, or the report of a command",
    ),
    option(
        "log-format",
        None,
        Value::OneOf(&[("text", "Human-readable"), ("json", "JSON Lines")]),
        "What stderr is written in: logs and diagnostics, as text or JSON Lines",
    ),
    option(
        "trace-id",
        None,
        Value::Text("ID"),
        "Trace identifier for this execution",
    ),
    flag("no-color", "Disable colored output"),
];

/// The options of the commands that evaluate (spec 12.9).
const OBSERVED: &[Takes] = &[
    flag(
        "summary",
        "End with a summary of the run and its commands on stderr",
    ),
    option(
        "otlp-endpoint",
        None,
        Value::Text("URL"),
        "Send the trace of the run to this OTLP/HTTP endpoint",
    ),
];

const RUN: &[Takes] = &[
    option(
        "arg-decode",
        None,
        Value::OneOf(&[
            ("text", "Every argument is a String"),
            ("json", "Every argument is JSON"),
            ("auto", "JSON when it parses, else String"),
        ]),
        "How to decode function arguments (default: auto)",
    ),
    option(
        "help",
        Some('h'),
        Value::Flag,
        "Show the help of FUNCTION, or list the module's functions",
    ),
    flag("confirm", "Approve the confirmation lask.json asks for"),
    Takes::AtMostOne(word("FUNCTION", What::Function)),
    Takes::Any(word("ARGS", What::Any)),
];

/// The function that a listing is for: a name, or those of the namespaces
/// it is in and its own.
const FUNCTION: &[Takes] = &[Takes::Any(word("FUNCTION", What::Function))];

const VERBOSE_COMMANDS: &[Takes] = &[flag(
    "verbose",
    "List each command, where it is written, in place of its programs",
)];

const VERBOSE_FILES: &[Takes] = &[flag(
    "verbose",
    "Also list the files read and written by path",
)];

const fn action(
    name: &'static str,
    about: &'static str,
    takes: &'static [&'static [Takes]],
    action: Action,
) -> Command<Action> {
    Command {
        name,
        about,
        kind: Kind::Action {
            takes,
            hands_over: false,
            action,
        },
    }
}

/// A command whose words after the first belong to what that names.
const fn calling(
    name: &'static str,
    about: &'static str,
    takes: &'static [&'static [Takes]],
    action: Action,
) -> Command<Action> {
    Command {
        name,
        about,
        kind: Kind::Action {
            takes,
            hands_over: true,
            action,
        },
    }
}

const fn group(
    name: &'static str,
    about: &'static str,
    sections: &'static [(&'static str, &'static [Command<Action>])],
) -> Command<Action> {
    Command {
        name,
        about,
        kind: Kind::Group(sections),
    }
}

const COMMANDS: &str = "Available commands:";

pub static LASK: Command<Action> = group(
    "lask",
    "",
    &[
        (
            "Run tasks:",
            &[
                calling(
                    "run",
                    "Run a function (its result is not printed)",
                    &[COMMON, OBSERVED, RUN],
                    |given| run::run(given, false),
                ),
                calling(
                    "eval",
                    "Run a function and print its result",
                    &[COMMON, OBSERVED, RUN],
                    |given| run::run(given, true),
                ),
                calling(
                    "cmd",
                    "Run a declared command in its declared environment",
                    &[
                        COMMON,
                        OBSERVED,
                        &[
                            option(
                                "help",
                                Some('h'),
                                Value::Flag,
                                "Show this help text and list the module's commands",
                            ),
                            Takes::AtMostOne(word("COMMAND", What::Command)),
                            Takes::Any(word("ARGS", What::Any)),
                        ],
                    ],
                    cmd::cmd,
                ),
                action(
                    "repl",
                    "Start an interactive session",
                    &[COMMON],
                    repl::repl,
                ),
            ],
        ),
        (
            "Set up the project:",
            &[
                action(
                    "sync",
                    "Fetch dependencies, pull and build images (with FUNCTION, only those it \
                     uses), and write the lock file",
                    &[
                        COMMON,
                        &[
                            flag(
                                "frozen",
                                "Fail instead of updating lask.json or the lock file",
                            ),
                            flag(
                                "prune",
                                "Remove the dependencies no .lask file of the project imports",
                            ),
                        ],
                        FUNCTION,
                    ],
                    sync::sync,
                ),
                group(
                    "deps",
                    "List, graph, add and remove dependencies",
                    &[(COMMANDS, DEPS)],
                ),
                group(
                    "envs",
                    "List environments, their images, and whether each is present",
                    &[(COMMANDS, ENVS)],
                ),
                group(
                    "secrets",
                    "List and check secret references",
                    &[(COMMANDS, SECRETS)],
                ),
            ],
        ),
        (
            "Develop:",
            &[
                action(
                    "check",
                    "Statically validate the module",
                    &[COMMON],
                    run::check,
                ),
                action(
                    "fmt",
                    "Format the project's .lask files",
                    &[
                        COMMON,
                        &[
                            flag(
                                "check",
                                "List the files that are not formatted, and change none",
                            ),
                            flag("stdin", "Format standard input to standard output"),
                            Takes::Any(Positional {
                                name: "PATH",
                                what: What::Source,
                                help: "Files and directories to format (default: the module's \
                                       directory)",
                            }),
                        ],
                    ],
                    fmt::fmt,
                ),
                group(
                    "lsp",
                    "Start the language server editors talk to",
                    &[(
                        COMMANDS,
                        &[action(
                            "serve",
                            "Start the language server, on stdin and stdout",
                            &[],
                            |_| match lask_lsp::serve() {
                                Ok(0) => Ok(()),
                                Ok(code) => Err(Exit(code.into())),
                                Err(why) => {
                                    say(&format!("lask lsp serve: {why}"));
                                    Err(IO)
                                }
                            },
                        )],
                    )],
                ),
                group(
                    "otel",
                    "Start and stop a local trace viewer for runs",
                    &[(COMMANDS, OTEL)],
                ),
                action(
                    "completion",
                    "Print the shell completion script",
                    &[&[Takes::One(Positional {
                        name: "bash|zsh|fish",
                        what: What::OneOf(complete::SHELLS),
                        help: "",
                    })]],
                    complete::script,
                ),
                action("version", "Print the lask version", &[], |_| {
                    crate::common::print(&format!("lask {}", crate::observe::VERSION));
                    Ok(())
                }),
            ],
        ),
    ],
);

const DEPS: &[Command<Action>] = &[
    action(
        "list",
        "List the dependencies, what lask.json requests and the lock pins, and whether each is in \
         use",
        &[COMMON],
        deps::list,
    ),
    action(
        "graph",
        "Show the dependency graph the lock records",
        &[
            COMMON,
            &[
                Takes::AtMostOne(Positional {
                    name: "NAME",
                    what: What::Dependency,
                    help: "Show only the paths that reach this dependency",
                }),
                option(
                    "depth",
                    None,
                    Value::Number("N"),
                    "Show N levels of dependencies",
                ),
            ],
        ],
        deps::graph,
    ),
    action(
        "add",
        "Fetch a source, record it with its content hash, and cache it",
        &[
            COMMON,
            &[
                Takes::One(word("NAME", What::Any)),
                Takes::OneOf(&[
                    (
                        Opt {
                            long: "git",
                            short: None,
                            value: Value::Text("URL"),
                            help: "Git repository URL",
                        },
                        Some(Opt {
                            long: "rev",
                            short: None,
                            value: Value::Text("REV"),
                            help: "Tag or commit (default: the latest release tag)",
                        }),
                    ),
                    (
                        Opt {
                            long: "url",
                            short: None,
                            value: Value::Text("URL"),
                            help: "Archive or single .lask file URL",
                        },
                        None,
                    ),
                ]),
            ],
        ],
        deps::add,
    ),
    action(
        "rm",
        "Remove a dependency no module imports, with what only it needed",
        &[COMMON, &[Takes::One(word("NAME", What::Dependency))]],
        deps::remove,
    ),
];

const ENVS: &[Command<Action>] = &[
    action(
        "list",
        "List the environments, what the lock resolves them to, what requires them, and whether \
         each image is on the container engine",
        &[COMMON, FUNCTION],
        envs::list,
    ),
    action(
        "commands",
        "List the programs tasks run in each environment",
        &[COMMON, FUNCTION, VERBOSE_COMMANDS],
        envs::commands,
    ),
    action(
        "files",
        "List the host files each environment's commands may reach",
        &[COMMON, FUNCTION, VERBOSE_FILES],
        access::files,
    ),
    action(
        "network",
        "List the networks each environment's commands may reach",
        &[COMMON, FUNCTION],
        access::network,
    ),
    action(
        "access",
        "List the host files and networks each environment's commands may reach",
        &[COMMON, FUNCTION],
        access::access,
    ),
    action(
        "secrets",
        "List the secrets each environment's commands are given, and how",
        &[COMMON, FUNCTION],
        access::secrets,
    ),
];

const SECRETS: &[Command<Action>] = &[
    action(
        "list",
        "List the secret references in the environment, without reaching any store",
        &[COMMON, FUNCTION],
        secrets::list,
    ),
    action(
        "check",
        "Check that each store can be reached, logged in to and read from",
        &[
            COMMON,
            FUNCTION,
            &[flag(
                "read",
                "Also read each value (issues a dynamic secret, then revokes it)",
            )],
        ],
        secrets::check,
    ),
];

const OTEL: &[Command<Action>] = &[
    action(
        "serve",
        "Run a local trace viewer (Grafana) to send the traces of runs to",
        &[&[
            option(
                "detach",
                Some('d'),
                Value::Flag,
                "Leave the viewer running in the background once it is up",
            ),
            option(
                "ui-port",
                None,
                Value::Number("PORT"),
                "Host port of Grafana (default: 3000)",
            ),
            option(
                "otlp-port",
                None,
                Value::Number("PORT"),
                "Host port of the OTLP/HTTP endpoint (default: 4318)",
            ),
        ]],
        otel::serve,
    ),
    action(
        "stop",
        "Stop the trace viewer and remove it",
        &[],
        otel::stop,
    ),
];

/// The help of the options of `run`, `eval` or `cmd`, which goes before a
/// list of what there is to run.
pub fn options_help(name: &str) -> String {
    let command = LASK.command(name).expect("a command of lask");
    let about = match name {
        "run" => "Run a function (result is not printed)",
        _ => command.about,
    };
    command.help_about(&format!("lask {name}"), about)
}
