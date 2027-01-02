//! What the listings of `lask envs` share (spec 11.4): the program, and
//! what of it is looked at.

use lask_check::loader::Files;
use lask_check::resolve::Key;
use lask_compile::{Compiled, compile_unconstrained};

use crate::args::Matches;
use crate::common::{Common, Done};
use crate::functions::Functions;
use crate::project::{Labels, Project};
use crate::reached::head_and_kind;
use lask_check::deps::lock::LockFile;
use lask_compile::image::HeadImage;

pub struct Listing {
    pub common: Common,
    pub compiled: Compiled,
    /// The function that what is listed has to be reached from, if one is
    /// given.
    pub scope: Option<Key>,
    pub lock: Option<LockFile>,
    pub labels: Labels,
}

impl Listing {
    pub fn of(given: &Matches) -> Done<Listing> {
        let common = Common::with_entry(given)?;
        let compiled = common.compile()?;
        Listing::new(common, compiled, given)
    }

    /// The listing of a program that may break its access constraints,
    /// which is what it then shows.
    pub fn unconstrained(given: &Matches) -> Done<Listing> {
        let common = Common::with_entry(given)?;
        let compiled = compile_unconstrained(&Files, &common.module)
            .map_err(|errors| common.refuse(&errors))?;
        Listing::new(common, compiled, given)
    }

    fn new(common: Common, compiled: Compiled, given: &Matches) -> Done<Listing> {
        let scope = Functions::of(&compiled).scope(&common, &given.words)?;
        let project = Project::open(&common)?;
        let lock = project.prior_lock();
        let labels = Labels::new(&project.base, lock.as_ref());
        Ok(Listing {
            common,
            compiled,
            scope,
            lock,
            labels,
        })
    }
}

/// How a listing heads an environment, with its platform, and its kind.
pub fn labelled(image: &HeadImage) -> (String, &'static str) {
    let (head, kind) = head_and_kind(image);
    match image {
        HeadImage::Registry(_, Some(platform)) => (format!("{head} ({platform})"), kind),
        _ => (head, kind),
    }
}

/// The host comes first, and what the program does not show last.
pub fn order_of(kind: &str) -> u8 {
    match kind {
        "local" => 0,
        "dynamic" => 2,
        _ => 1,
    }
}
