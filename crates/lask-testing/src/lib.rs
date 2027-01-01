//! What the tests of the Lask crates share: random input for property
//! tests, and assertions.

pub mod files;
pub mod random;
pub mod server;
pub mod syntax_gen;
pub mod table;
pub mod vault;

/// Asserts that a text has another in it.
#[macro_export]
macro_rules! assert_contains {
    ($text:expr, $part:expr $(,)?) => {{
        let (text, part) = (&$text, &$part);
        assert!(text.contains(&part[..]), "{part:?} is not in {text:?}");
    }};
}

/// Asserts that a text does not have another in it.
#[macro_export]
macro_rules! assert_lacks {
    ($text:expr, $part:expr $(,)?) => {{
        let (text, part) = (&$text, &$part);
        assert!(!text.contains(&part[..]), "{part:?} is in {text:?}");
    }};
}
