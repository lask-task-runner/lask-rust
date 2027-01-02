//! The servers: the language server and the trace viewer (spec 11.1,
//! 11.13).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

mod lsp_serve {
    use super::*;

    #[test]
    fn starts_the_language_server_and_serve_its_former_name_is_no_command() {
        let tmp = folder();
        let named = tmp.lask("lsp serve");
        assert_eq!(named.code, 0);
        let former = tmp.lask("serve");
        assert_eq!(former.code, 4);
        assert_contains!(former.err, "Invalid argument `serve'");
    }

    #[test]
    fn lists_lsp_and_otel_in_the_help_and_not_serve() {
        let tmp = folder();
        let r = tmp.lask("--help");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "  lsp ");
        assert_contains!(r.out, "  otel ");
        assert_lacks!(r.out, "  serve ");
    }
}

mod otel_serve {
    use super::*;

    #[test]
    fn pulls_and_runs_the_viewer_on_local_ports_and_stops_and_removes_it_on() {
        let engine = FakeEngine::new("docker");
        let dir = folder().on(&engine);
        let viewer = dir.start("otel serve --ui-port 13000");
        wait_until(|| viewer.out().contains("Ctrl-C"));
        let banner = lines(&viewer.out());
        assert!(
            banner
                .iter()
                .any(|l| l.starts_with("Grafana:    http://localhost:13000")),
            "{banner:?}"
        );
        let export = "export OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318";
        assert!(banner.iter().any(|l| l.contains(export)), "{banner:?}");
        assert!(has(&banner, "The logs of lask runs:"), "{banner:?}");
        assert_eq!(viewer.signalled("INT").code, 0);
        let cs = engine.calls();
        assert!(
            cs.iter().any(|c| c.starts_with("pull grafana/otel-lgtm:")),
            "{cs:?}"
        );
        let run = "run --rm --name lask-otel --label io.lask.server=otel -p 127.0.0.1:13000:3000 -p 127.0.0.1:4318:4318 grafana/otel-lgtm:";
        assert!(cs.iter().any(|c| c.starts_with(run)), "{cs:?}");
        assert!(has(&cs, "stop -t 5 lask-otel"), "{cs:?}");
    }

    #[test]
    fn ends_with_exit_code_0_when_otel_stop_stops_it() {
        let engine = FakeEngine::new("docker");
        let dir = folder().on(&engine);
        let viewer = dir.start("otel serve");
        wait_until(|| viewer.out().contains("Ctrl-C"));
        let stopped = dir.lask("otel stop");
        assert_eq!(stopped.code, 0);
        assert_contains!(stopped.err, "stopped lask-otel");
        assert_eq!(viewer.end().code, 0);
    }

    #[test]
    fn leaves_the_viewer_running_under_detach_once_it_is_up() {
        let engine = FakeEngine::new("docker");
        let tmp = folder().on(&engine);
        let r = tmp.lask("otel serve --detach");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "Grafana:    http://localhost:3000");
        assert_contains!(r.out, "lask otel stop");
        let cs = engine.calls();
        assert!(cs.iter().any(|c| c.starts_with("run -d --rm --name lask-otel --label io.lask.server=otel ")), "{cs:?}");
        assert!(has(&cs, "logs -f lask-otel"), "{cs:?}");
        assert!(!has(&cs, "stop -t 5 lask-otel"), "{cs:?}");
    }

    #[test]
    fn stops_a_detached_viewer_that_does_not_come_up_and_reports_what_it_wrote() {
        let engine = FakeEngine::new("docker");
        engine.write("otel-dies", "");
        let tmp = folder().on(&engine);
        let r = tmp.lask("otel serve -d");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-ENV-RESOLVE: the server did not start");
        assert_contains!(r.err, "cannot bind");
        let cs = engine.calls();
        assert!(has(&cs, "stop -t 5 lask-otel"), "{cs:?}");
    }

    #[test]
    fn does_not_start_a_second_viewer() {
        let engine = FakeEngine::new("docker");
        engine.write("otel-running", "");
        let tmp = folder().on(&engine);
        let r = tmp.lask("otel serve");
        assert_eq!(r.code, 3);
        assert_contains!(
            r.err,
            "E-IO-ENV-RESOLVE: lask-otel is already running; `lask otel stop` stops it"
        );
        let cs = engine.calls();
        assert!(!cs.iter().any(|c| c.starts_with("run ")), "{cs:?}");
    }

    #[test]
    fn reports_a_viewer_that_does_not_start_with_what_it_wrote_as_an_i_o() {
        let engine = FakeEngine::new("docker");
        engine.write(
            "otel-fails",
            "Bind for 127.0.0.1:3000 failed: port is already allocated\n",
        );
        let tmp = folder().on(&engine);
        let r = tmp.lask("otel serve");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-ENV-RESOLVE: the server did not start");
        assert_contains!(r.err, "port is already allocated");
    }

    #[test]
    fn fails_when_the_container_engine_cannot_be_reached() {
        let engine = FakeEngine::new("docker");
        engine.write("daemon-down", "");
        let tmp = folder().on(&engine);
        let r = tmp.lask("otel serve");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-ENV-RESOLVE");
    }
}

mod otel_stop {
    use super::*;

    #[test]
    fn stops_a_detached_viewer() {
        let engine = FakeEngine::new("docker");
        let tmp = folder().on(&engine);
        let started = tmp.lask("otel serve --detach");
        assert_eq!(started.code, 0);
        let r = tmp.lask("otel stop");
        assert_eq!(r.code, 0);
        assert_contains!(r.err, "stopped lask-otel");
        assert!(engine.has("stopped-lask-otel"));
    }

    #[test]
    fn succeeds_saying_so_when_no_viewer_is_running() {
        let engine = FakeEngine::new("docker");
        let tmp = folder().on(&engine);
        let r = tmp.lask("otel stop");
        assert_eq!(r.code, 0);
        assert_contains!(r.err, "lask-otel is not running");
        let cs = engine.calls();
        assert!(!cs.iter().any(|c| c.starts_with("stop ")), "{cs:?}");
    }

    #[test]
    fn fails_when_the_container_engine_cannot_be_reached() {
        let engine = FakeEngine::new("docker");
        engine.write("daemon-down", "");
        let tmp = folder().on(&engine);
        let r = tmp.lask("otel stop");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-ENV-RESOLVE");
    }
}
