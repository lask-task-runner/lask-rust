//! The tables of `envs`, `deps` and `secrets` (spec 11.4).

use lask::table::{Cell, Tone, seconds, short_digest, short_path, table};

fn rows(rows: &[&[&str]]) -> Vec<Vec<Cell>> {
    let row = |row: &&[&str]| row.iter().map(|c| Cell::from(*c)).collect();
    rows.iter().map(row).collect()
}

#[test]
fn a_column_is_as_wide_as_its_widest_cell_and_two_spaces_apart() {
    let shown = table(false, &["A", "BB"], &rows(&[&["xxx", "y"], &["z", "wwww"]]));
    assert_eq!(shown, ["A    BB", "xxx  y", "z    wwww"]);
}

#[test]
fn no_line_ends_in_spaces_with_an_empty_last_cell_either() {
    let shown = table(false, &["A", "B"], &rows(&[&["x", ""]]));
    assert_eq!(shown, ["A  B", "x"]);
}

#[test]
fn a_character_is_one_column_wide() {
    let shown = table(
        false,
        &["PINNED", "X"],
        &rows(&[&["—", "a"], &["…/b", "c"]]),
    );
    assert_eq!(shown, ["PINNED  X", "—       a", "…/b     c"]);
}

#[test]
fn a_color_is_given_when_asked_for_and_not_counted_in_the_width() {
    let row = [vec![Cell("ok".into(), Tone::Ok), Cell::from("x")]];
    assert_eq!(table(false, &["S", "T"], &row), ["S   T", "ok  x"]);
    let painted = ["S   T", "\x1b[32mok\x1b[0m  x"];
    assert_eq!(table(true, &["S", "T"], &row), painted);
}

#[test]
fn a_digest_a_hash_and_the_tag_of_a_recipe_are_cut_to_twelve_digits() {
    for (text, short) in [
        ("sha256:be7c8de0160a0123456789", "sha256:be7c8de0160a"),
        ("sha256-df8d3acd40bd0123456789", "sha256-df8d3acd40bd"),
        ("lask/b61fd44bd7eb0123456789", "lask/b61fd44bd7eb"),
    ] {
        assert_eq!(short_digest(text), short);
    }
}

#[test]
fn a_pinned_reference_is_shown_by_its_digest() {
    let pinned = "alpine:3.20@sha256:6f3c8a1e09bd0123456789";
    assert_eq!(short_digest(pinned), "sha256:6f3c8a1e09bd");
}

#[test]
fn what_is_no_digest_is_left_as_it_is() {
    assert_eq!(short_digest("—"), "—");
    assert_eq!(short_digest("v1.2.3"), "v1.2.3");
}

#[test]
fn the_hash_in_the_path_of_a_cached_dependency_is_left_out() {
    let path = ".lask/deps/sha256-0123456789abcdef/lib/Dockerfile";
    assert_eq!(short_path(path), ".lask/deps/…/lib/Dockerfile");
}

#[test]
fn a_path_without_a_hash_is_left_as_it_is() {
    assert_eq!(short_path("infra/Dockerfile"), "infra/Dockerfile");
}

#[test]
fn times_are_in_tenths_of_a_second_and_from_a_minute_in_minutes_and_seconds() {
    assert_eq!(seconds(0.44), "0.4s");
    assert_eq!(seconds(14.2), "14.2s");
    assert_eq!(seconds(72.0), "1m12s");
}
