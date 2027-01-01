//! The check of access constraints at run time by itself (spec 10.11):
//! what it refuses, and what the arguments of the engine client's `run`
//! are read to reach.

use lask_check::access::{
    AccessSet, AccessTable, Constraint, EgressEntry, Mode, NetClass, NetReach, Profile, Volume,
    VolumeSource,
};
use lask_eval::guard::{Bound, Guard, observed_access};
use lask_eval::task::Stop;
use lask_eval::value::Failure;
use lask_syntax::code::ErrorCode;
use lask_testing::assert_contains;

fn bound(constraint: Constraint) -> Bound {
    Bound {
        term: constraint.to_string(),
        covered: "main.lask: f".into(),
        constraint,
    }
}

#[track_caller]
fn missed(result: Result<(), Stop>) -> Failure {
    match result {
        Err(Stop::Missed(failure)) => *failure,
        other => panic!("not refused: {other:?}"),
    }
}

// A use that is not within them.

#[test]
fn local_is_refused_under_a_constraint_that_bounds_files() {
    let files = bound(Constraint {
        files: Some(AccessTable::scalar(Mode::Ro)),
        ..Constraint::default()
    });
    let guard = Guard::default().entering(&[files], Some(&"f".into()));
    let failure = missed(guard.check_host());
    assert_eq!(failure.code, Some(ErrorCode::RuntimeWithinMissed));
    assert_contains!(
        failure.message(),
        "#local reaches the whole host, which within { files: \"ro\" } of main.lask: f does not \
         allow (files)"
    );
    assert_contains!(failure.message(), "bug in lask");
}

#[test]
fn a_refusal_names_the_declarations_it_is_reached_through() {
    let runs = bound(Constraint {
        runs: Some(vec![Profile::Container]),
        ..Constraint::default()
    });
    let guard = Guard::default()
        .entering(&[runs], Some(&"outer".into()))
        .entering(&[], Some(&"inner".into()));
    let message = missed(guard.check_host()).message();
    assert_contains!(message, "reached through outer → inner");
}

#[test]
fn nothing_is_checked_when_nothing_covers_it() {
    assert!(Guard::default().check_host().is_ok());
}

// What the arguments reach.

fn observed(placed: Option<&(String, Vec<EgressEntry>)>, args: &str) -> Result<AccessSet, String> {
    let args: Vec<&str> = args.split(' ').collect();
    observed_access("/p", placed, &[], &args)
}

/// What a container with no part of the base directory reaches.
fn reaches(volumes: &[Volume], network: NetReach) -> AccessSet {
    AccessSet::Container {
        files: Some(AccessTable::scalar(Mode::None)),
        volumes: Some(volumes.to_vec()),
        network: Some(network),
        published: Some(Vec::new()),
    }
}

#[test]
fn refuses_an_argument_it_cannot_account_for() {
    assert!(observed(None, "run --device /dev/sda alpine").is_err());
}

#[test]
fn refuses_a_mount_it_does_not_know() {
    assert!(observed(None, "run --mount type=volume,source=v,target=/v alpine").is_err());
}

#[test]
fn reads_a_bind_of_anything_but_the_base_directory_as_a_volume() {
    let args = "run --mount type=bind,source=/home/me,target=/h,readonly alpine";
    let volume = Volume {
        source: VolumeSource::Host("/home/me".into()),
        target: "/h".into(),
        mode: Mode::Ro,
    };
    let network = NetReach::Class(NetClass::Default, None);
    assert_eq!(observed(None, args).unwrap(), reaches(&[volume], network));
}

#[test]
fn reads_the_network_of_a_placed_container_as_its_egress() {
    let entries = vec![EgressEntry::parse("registry.npmjs.org:443").unwrap()];
    let placed = ("lask-in".to_string(), entries.clone());
    let access = observed(Some(&placed), "run --network lask-in alpine").unwrap();
    assert_eq!(access, reaches(&[], NetReach::Egress(entries)));
}

#[test]
fn refuses_more_than_one_network() {
    assert!(observed(None, "run --network a --network b alpine").is_err());
}
