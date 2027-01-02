use std::process::ExitCode;

use lask::args::Parsed;
use lask::commands::LASK;
use lask::common::{Done, Exit, USAGE, print, say};
use lask_runtime::reaper;

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1);
    let args: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = match &words[..] {
        // What a shell asks for its completion (spec 11.7) is answered
        // before the command line is read: whatever it is, the exit code is
        // 0 and standard error is left alone.
        ["__complete", rest @ ..] => {
            let words = rest.iter().position(|w| *w == "--");
            lask::complete::answer(&args[1 + words.map_or(0, |at| at + 1)..]);
            0
        }
        // The reaper that a lask starts before its first container (spec
        // 11.12) is lask itself, so that nothing else has to be installed.
        [reaper::COMMAND, given @ ..] => {
            if let [client, owner] = given {
                reaper::run(client, owner);
            }
            0
        }
        _ => {
            reaper::enable();
            let done = command(&args);
            // Lask has removed what it started.
            reaper::release();
            done.map_or_else(|Exit(code)| code, |()| 0)
        }
    };
    ExitCode::from(code as u8)
}

fn command(args: &[String]) -> Done {
    match LASK.parse(args) {
        Ok(Parsed::Run(action, given)) => action(&given),
        Ok(Parsed::Help(help)) => {
            print(&help);
            Ok(())
        }
        Err(why) => {
            say(&format!("E-CLI-USAGE: {why}"));
            Err(USAGE)
        }
    }
}
