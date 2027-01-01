//! What is known of a value without evaluating the program (spec 10.11,
//! Resolution and Secret flow).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use lask_check::access::Channel;
use lask_check::core::Lambda;
use lask_check::resolve::Key;
use lask_eval::value::{MapKey, Value};
use lask_syntax::number::Number;
use lask_syntax::span::Span;
use lask_syntax::token::Name;

use crate::image::HeadImage;
use crate::lazy::Lazy;

/// A value known without evaluating the program.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Static {
    Text(Name),
    Bool(bool),
    Number(Number),
    Null,
    Array(Vec<Static>),
    Map(Vec<(Name, Static)>),
    Record(Vec<(Name, Static)>),
}

impl Static {
    pub fn value(&self) -> Value {
        match self {
            Static::Text(t) => t.clone().into(),
            Static::Bool(b) => (*b).into(),
            Static::Number(n) => n.clone().into(),
            Static::Null => Value::Null,
            Static::Array(items) => items.iter().map(Static::value).collect::<Vec<_>>().into(),
            Static::Map(entries) => entries
                .iter()
                .map(|(k, v)| (MapKey::String(k.clone()), v.value()))
                .collect::<BTreeMap<_, _>>()
                .into(),
            Static::Record(fields) => fields
                .iter()
                .map(|(k, v)| (k.clone(), v.value()))
                .collect::<BTreeMap<_, _>>()
                .into(),
        }
    }

    /// A value that is data. A map is static when its keys are strings, as
    /// those of every map that decides what a use reaches are.
    pub fn of(value: &Value) -> Option<Static> {
        Some(match value {
            Value::String(t) => Static::Text(t.clone()),
            Value::Bool(b) => Static::Bool(*b),
            Value::Null => Static::Null,
            Value::Number(n) => Static::Number(n.clone()),
            Value::Array(items) => {
                Static::Array(items.iter().map(Static::of).collect::<Option<_>>()?)
            }
            Value::Map(entries) => {
                let entry = |(k, v): (&MapKey, &Value)| match k {
                    MapKey::String(k) => Some((k.clone(), Static::of(v)?)),
                    MapKey::Number(_) => None,
                };
                Static::Map(entries.iter().map(entry).collect::<Option<_>>()?)
            }
            Value::Record(fields) => {
                let field = |(k, v): (&Name, &Value)| Some((k.clone(), Static::of(v)?));
                Static::Record(fields.iter().map(field).collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }

    /// The texts of an array of them, or of one text.
    pub fn texts(&self) -> Option<Vec<&Name>> {
        match self {
            Static::Array(items) => Some(items.iter().filter_map(Static::text).collect()),
            one => Some(vec![one.text()?]),
        }
    }

    fn text(&self) -> Option<&Name> {
        match self {
            Static::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// A run option as it is read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OptionValue {
    Known(Static),
    /// Only the run knows it.
    Computed,
    /// A parameter of the declaration walked on its own gives it, which
    /// each call resolves.
    FromParam,
}

/// The call that gave a use its environment or the value of an option:
/// the declaration it is written in, and where.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Via {
    pub decl: Key,
    pub span: Span,
}

/// An environment that a use may run in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target {
    pub head: HeadImage,
    /// The run options that the listings show.
    pub options: BTreeMap<Name, OptionValue>,
    /// The call that resolved it, if a parameter did.
    pub via: Option<Via>,
    /// The secrets that its run options are given.
    pub secrets: BTreeMap<Channel, Flow>,
}

/// Where a secret originates: a secret binding, or a call of
/// `mark_secret`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Secret {
    /// The declaration it is in.
    pub decl: Key,
    /// What it is bound to. Empty for a call.
    pub name: Name,
    pub kind: SecretKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecretKind {
    /// A top-level value.
    Value,
    Keyword,
    Positional,
    /// A binding in a block.
    Binding,
    Call,
}

/// The secrets a value carries.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Flow {
    pub secrets: BTreeMap<Secret, Carried>,
    /// A parameter of the declaration walked on its own may add to them,
    /// which each call resolves.
    pub param: bool,
}

/// A secret as a value carries it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Carried {
    /// The call that gave it, when a parameter did.
    pub via: Option<Via>,
    /// Every name it was bound to with `!!` on its way, each with the
    /// declaration the binding is in.
    pub names: BTreeSet<(Key, Name)>,
}

impl Flow {
    pub fn join(mut self, other: &Flow) -> Flow {
        for (secret, more) in &other.secrets {
            let carried = self.secrets.entry(secret.clone()).or_default();
            if carried.via.is_none() {
                carried.via.clone_from(&more.via);
            }
            carried.names.extend(more.names.iter().cloned());
        }
        self.param |= other.param;
        self
    }

    pub fn carries(&self) -> bool {
        self.param || !self.secrets.is_empty()
    }

    fn passed_from(&self, call: &Via) -> Flow {
        let mut flow = self.clone();
        for carried in flow.secrets.values_mut() {
            carried.via.get_or_insert_with(|| call.clone());
        }
        flow
    }
}

/// The environments an expression reaches.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Envs {
    pub targets: BTreeSet<Target>,
    /// One that the program does not show may be among them.
    pub dynamic: bool,
    /// One that a parameter gives may be.
    pub param: bool,
}

impl Envs {
    pub fn join(mut self, other: &Envs) -> Envs {
        self.targets.extend(other.targets.iter().cloned());
        self.dynamic |= other.dynamic;
        self.param |= other.param;
        self
    }
}

/// A static value, with the call that gave it, when a parameter did.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Known {
    pub value: Option<Static>,
    pub via: Option<Via>,
}

pub(crate) type Binds<'a> = Rc<BTreeMap<Name, Facts<'a>>>;

/// A function as a value.
#[derive(Clone)]
pub(crate) enum Function<'a> {
    /// A lambda, with what it closes over and the declaration it is
    /// written in.
    Lambda(&'a Arc<Lambda>, Binds<'a>, Key),
    Top(Key),
}

impl Function<'_> {
    /// What tells it from another: not what it closes over.
    fn identity(&self) -> (Option<(&Name, &Name)>, &Key) {
        match self {
            Function::Lambda(l, _, origin) => (Some((&l.module, &l.name)), origin),
            Function::Top(key) => (None, key),
        }
    }
}

/// What an expression can be. Each part is found when it is looked at:
/// most of what a walk passes is never asked what secrets it carries, or
/// for its value.
#[derive(Clone)]
pub(crate) struct Facts<'a>(Lazy<'a, Parts<'a>>);

#[derive(Clone)]
pub(crate) struct Parts<'a> {
    pub envs: Lazy<'a, Envs>,
    pub known: Lazy<'a, Known>,
    pub functions: Lazy<'a, Vec<Function<'a>>>,
    /// What each field of a record or map literal can be, so that a
    /// static field is static even where the rest is not.
    pub fields: Lazy<'a, Option<Fields<'a>>>,
    pub flow: Lazy<'a, Flow>,
}

pub(crate) type Fields<'a> = BTreeMap<Name, Facts<'a>>;

impl<'a> Parts<'a> {
    pub fn unknown() -> Parts<'a> {
        Parts {
            envs: Lazy::new(Envs::default),
            known: Lazy::new(Known::default),
            functions: Lazy::new(Vec::new),
            fields: Lazy::new(|| None),
            flow: Lazy::new(Flow::default),
        }
    }

    pub fn value(value: Static) -> Parts<'a> {
        Parts {
            known: Lazy::new(|| Known {
                value: Some(value),
                via: None,
            }),
            ..Parts::unknown()
        }
    }

    pub fn target(target: Option<Target>) -> Parts<'a> {
        Parts {
            envs: Lazy::new(|| Envs {
                targets: target.into_iter().collect(),
                ..Envs::default()
            }),
            ..Parts::unknown()
        }
    }

    /// The environments, functions and secrets of several values, and
    /// none of their static values.
    pub fn union(all: Vec<Facts<'a>>) -> Parts<'a> {
        let all: Rc<[Facts<'a>]> = all.into();
        let (a, b, c) = (all.clone(), all.clone(), all);
        Parts {
            envs: Lazy::new(move || {
                a.iter()
                    .fold(Envs::default(), |envs, v| envs.join(v.envs()))
            }),
            functions: Lazy::new(move || {
                let mut out = Vec::new();
                b.iter().for_each(|v| add_functions(&mut out, v));
                out
            }),
            flow: Lazy::new(move || {
                c.iter()
                    .fold(Flow::default(), |flow, v| flow.join(v.flow()))
            }),
            ..Parts::unknown()
        }
    }

    /// The same, with nothing said of its value.
    pub fn unvalued(self) -> Parts<'a> {
        let known = self.known;
        Parts {
            known: Lazy::new(move || Known {
                value: None,
                via: known.get().via.clone(),
            }),
            ..self
        }
    }
}

fn add_functions<'a>(out: &mut Vec<Function<'a>>, v: &Facts<'a>) {
    for f in v.functions() {
        if !out.iter().any(|g| g.identity() == f.identity()) {
            out.push(f.clone());
        }
    }
}

impl<'a> From<Parts<'a>> for Facts<'a> {
    fn from(parts: Parts<'a>) -> Facts<'a> {
        Facts(Lazy::of(parts))
    }
}

impl<'a> Facts<'a> {
    pub fn new(find: impl FnOnce() -> Parts<'a> + 'a) -> Facts<'a> {
        Facts(Lazy::new(find))
    }

    pub fn unknown() -> Facts<'a> {
        Parts::unknown().into()
    }

    /// An environment that the program does not show.
    pub fn dynamic() -> Facts<'a> {
        let envs = || Envs {
            dynamic: true,
            ..Envs::default()
        };
        Facts::from(Parts {
            envs: Lazy::new(envs),
            ..Parts::unknown()
        })
    }

    /// A parameter of the declaration walked on its own.
    pub fn param() -> Facts<'a> {
        Facts::from(Parts {
            envs: Lazy::new(|| Envs {
                param: true,
                ..Envs::default()
            }),
            flow: Lazy::new(|| Flow {
                param: true,
                ..Flow::default()
            }),
            ..Parts::unknown()
        })
    }

    pub fn parts(&self) -> &Parts<'a> {
        self.0.get()
    }

    pub fn envs(&self) -> &Envs {
        self.parts().envs.get()
    }

    pub fn known(&self) -> &Known {
        self.parts().known.get()
    }

    pub fn value(&self) -> Option<&Static> {
        self.known().value.as_ref()
    }

    pub fn functions(&self) -> &[Function<'a>] {
        self.parts().functions.get()
    }

    pub fn flow(&self) -> &Flow {
        self.parts().flow.get()
    }

    /// The same, carrying these secrets.
    pub fn with_flow(self, flow: impl FnOnce() -> Flow + 'a) -> Facts<'a> {
        Facts::new(move || Parts {
            flow: Lazy::new(flow),
            ..self.parts().clone()
        })
    }

    /// The same, with the value `compute` finds where the rules leave it
    /// unresolved and no parameter gives it.
    pub fn or_value(self, compute: impl FnOnce() -> Option<Static> + 'a) -> Facts<'a> {
        Facts::new(move || {
            let parts = self.parts().clone();
            Parts {
                known: Lazy::new(move || {
                    let mut known = self.known().clone();
                    if known.value.is_none() && !self.envs().param {
                        known.value = compute();
                    }
                    known
                }),
                ..parts
            }
        })
    }

    /// What each entry of a table or a record can be: those of a literal,
    /// or of a static value.
    pub fn entries(&self) -> Option<Fields<'a>> {
        if let Some(fields) = self.parts().fields.get() {
            return Some(fields.clone());
        }
        match self.value()? {
            Static::Map(kvs) | Static::Record(kvs) => Some(
                kvs.iter()
                    .map(|(k, v)| (k.clone(), Parts::value(v.clone()).into()))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// The value as far as it is static. Of a record or map of which only
    /// some fields are, it holds those, and reading another fails.
    pub fn partial_value(&self) -> Option<Value> {
        if let Some(value) = self.value() {
            return Some(value.value());
        }
        let fields = self.parts().fields.get().as_ref()?;
        let known = fields
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.partial_value()?)));
        Some(known.collect::<BTreeMap<_, _>>().into())
    }

    /// What either of two values can be.
    pub fn join(self, other: Facts<'a>) -> Facts<'a> {
        Facts::new(move || {
            let (a, b) = (self.clone(), other.clone());
            let (c, d) = (self.clone(), other.clone());
            Parts {
                known: Lazy::new(move || Known {
                    value: a.value().filter(|v| b.value() == Some(v)).cloned(),
                    via: a.known().via.as_ref().or(b.known().via.as_ref()).cloned(),
                }),
                fields: Lazy::new(move || {
                    let (c, d) = (c.parts().fields.get(), d.parts().fields.get());
                    (c == d).then(|| c.clone()).flatten()
                }),
                ..Parts::union(vec![self, other])
            }
        })
    }

    /// A value as a parameter of a call gives it: what it reaches was
    /// resolved at that call, unless a call further out did.
    pub fn passed_from(self, call: Rc<Via>) -> Facts<'a> {
        Facts::new(move || {
            let (a, b, c) = (self.clone(), self.clone(), self.clone());
            let (at_a, at_b, at_c) = (call.clone(), call.clone(), call.clone());
            Parts {
                envs: Lazy::new(move || {
                    let envs = a.envs();
                    let targets = envs.targets.iter().cloned().map(|mut t| {
                        t.via.get_or_insert_with(|| (*at_a).clone());
                        t
                    });
                    Envs {
                        targets: targets.collect(),
                        ..*envs
                    }
                }),
                known: Lazy::new(move || {
                    let mut known = b.known().clone();
                    if known.value.is_some() {
                        known.via.get_or_insert_with(|| (*at_b).clone());
                    }
                    known
                }),
                fields: Lazy::new(move || {
                    let fields = c.parts().fields.get().as_ref()?.iter();
                    let passed =
                        fields.map(|(k, v)| (k.clone(), v.clone().passed_from(at_c.clone())));
                    Some(passed.collect())
                }),
                flow: Lazy::new({
                    let v = self.clone();
                    move || v.flow().passed_from(&call)
                }),
                functions: self.parts().functions.clone(),
            }
        })
    }

    /// What a parameter can be when either of two calls gives it. The
    /// first is what an earlier call gave, and is the result when the
    /// second adds nothing to it.
    pub fn widen(&self, new: &Facts<'a>) -> Facts<'a> {
        let old = self.clone();
        let (a, b) = (old.clone(), new.clone());
        let (c, d) = (old.clone(), new.clone());
        let new = new.clone();
        let added = Facts::new(move || Parts {
            envs: Lazy::new(move || {
                let known: BTreeSet<Target> = a.envs().targets.iter().map(unplaced).collect();
                let targets = b.envs().targets.iter();
                Envs {
                    targets: targets
                        .filter(|t| !known.contains(&unplaced(t)))
                        .cloned()
                        .collect(),
                    ..*b.envs()
                }
            }),
            // A secret that both give keeps the call that first gave it.
            flow: Lazy::new(move || {
                let mut flow = d.flow().clone();
                for (secret, carried) in &mut flow.secrets {
                    if c.flow().secrets.contains_key(secret) {
                        carried.via = None;
                    }
                }
                flow
            }),
            ..new.parts().clone()
        });
        old.join(added)
    }

    /// A value bound as a secret. One known to be `null` originates
    /// nothing, since an absent secret has no text (spec 6.10), and nor
    /// does one that carries a secret: it is that secret, marked again, as
    /// a library marks what it is given, and is bound to this name as
    /// well.
    pub fn marked(self, secret: Secret) -> Facts<'a> {
        let v = self.clone();
        self.with_flow(move || {
            let mut flow = v.flow().clone();
            if v.value() == Some(&Static::Null) {
                return flow;
            }
            let name = (secret.kind != SecretKind::Call)
                .then(|| (secret.decl.clone(), secret.name.clone()));
            if flow.secrets.is_empty() {
                flow.secrets.insert(secret, Carried::default());
            }
            for carried in flow.secrets.values_mut() {
                carried.names.extend(name.clone());
            }
            flow
        })
    }
}

/// A target without the calls that gave it and its secrets.
fn unplaced(target: &Target) -> Target {
    let mut target = target.clone();
    target.via = None;
    for flow in target.secrets.values_mut() {
        for carried in flow.secrets.values_mut() {
            carried.via = None;
        }
    }
    target
}

impl Ord for Function<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.identity().cmp(&other.identity())
    }
}

impl Ord for Facts<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.0.is(&other.0) {
            return Ordering::Equal;
        }
        let (a, b) = (self.parts(), other.parts());
        (a.envs.get().cmp(b.envs.get()))
            .then_with(|| a.known.get().cmp(b.known.get()))
            .then_with(|| a.functions.get().cmp(b.functions.get()))
            .then_with(|| a.fields.get().cmp(b.fields.get()))
            .then_with(|| a.flow.get().cmp(b.flow.get()))
    }
}

macro_rules! by_order {
    ($($ty:ident),*) => {$(
        impl PartialOrd for $ty<'_> {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl PartialEq for $ty<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.cmp(other) == Ordering::Equal
            }
        }
        impl Eq for $ty<'_> {}
    )*};
}
by_order!(Function, Facts);
