//! Semantic types (spec chapter 4): what a type is once its aliases are
//! expanded, which type may stand where another is required (4.4), and
//! the bounds of type parameters.

use crate::token::Name;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

/// How a refinement is held (spec 4.7): the prover proves every crossing
/// into a `where`, and takes the values of a `where!!` to satisfy it.
/// Both are checked when a value crosses at run time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Refinement {
    Proved,
    Assumed,
}

impl Refinement {
    pub fn keyword(self) -> &'static str {
        match self {
            Refinement::Proved => "where",
            Refinement::Assumed => "where!!",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Type {
    Any,
    Number,
    String,
    Bool,
    Null,
    Void,
    Environment,
    /// An environment with its run options (spec 6.7, 15.5).
    /// `Environment` conforms to it.
    Runnable,
    Array(Arc<Type>),
    /// The key type, which is keyable (4.4), and the value type.
    Map(Arc<Type>, Arc<Type>),
    Record(Arc<Fields>),
    Async(Arc<Type>),
    /// Positional parameter types and the result. Keyword parameters
    /// and variadicity are not part of the type (4.4).
    Fun(Arc<[Type]>, Arc<Type>),
    Var(Name),
    /// Two or more members in the order of 4.2. Only [`Type::union`]
    /// makes one.
    Union(Arc<[Type]>),
}

pub type Fields = BTreeMap<Name, Field>;

/// A field of a record type (spec 4.2).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Field {
    /// Written `name?: T`: the key may be absent.
    pub optional: bool,
    pub ty: Type,
}

impl Field {
    pub fn required(ty: Type) -> Field {
        Field {
            optional: false,
            ty,
        }
    }

    pub fn optional(ty: Type) -> Field {
        Field { optional: true, ty }
    }
}

/// The names of the fields whose key must be present.
pub fn required_names(fields: &Fields) -> BTreeSet<Name> {
    fields
        .iter()
        .filter(|(_, f)| !f.optional)
        .map(|(n, _)| n.clone())
        .collect()
}

/// The name a type variable is shown by. One renamed apart, or made by
/// inference, carries a part no source can write, and is shown without
/// it.
///
/// ```
/// assert_eq!(lask_syntax::types::var_display("T@3:1"), "T");
/// assert_eq!(lask_syntax::types::var_display("T%"), "T");
/// ```
pub fn var_display(name: &str) -> &str {
    name.split(['@', '%']).next().unwrap_or(name)
}

impl Type {
    pub fn array(element: Type) -> Type {
        Type::Array(Arc::new(element))
    }

    pub fn map(key: Type, value: Type) -> Type {
        Type::Map(Arc::new(key), Arc::new(value))
    }

    pub fn handle(result: Type) -> Type {
        Type::Async(Arc::new(result))
    }

    pub fn fun(params: impl Into<Arc<[Type]>>, result: Type) -> Type {
        Type::Fun(params.into(), Arc::new(result))
    }

    pub fn var(name: impl Into<Name>) -> Type {
        Type::Var(name.into())
    }

    pub fn record<N: Into<Name>>(fields: impl IntoIterator<Item = (N, Field)>) -> Type {
        Type::Record(Arc::new(
            fields.into_iter().map(|(n, f)| (n.into(), f)).collect(),
        ))
    }

    /// The union of some types, in the canonical form of 4.2: members
    /// of members are members, `Any` absorbs the rest, duplicates go,
    /// and a union of one is that one. Of none it is `Any`.
    pub fn union(types: impl IntoIterator<Item = Type>) -> Type {
        let mut flat: Vec<Type> = Vec::new();
        for t in types {
            for m in t.members() {
                if *m == Type::Any {
                    return Type::Any;
                }
                if !flat.contains(m) {
                    flat.push(m.clone());
                }
            }
        }
        match flat.len() {
            0 => Type::Any,
            1 => flat.remove(0),
            _ => {
                flat.sort_by_cached_key(|t| (t.rank(), t.to_string()));
                Type::Union(flat.into())
            }
        }
    }

    /// The order of the forms in 4.1, except that `Null` is last, so
    /// that `String | Null` reads as it was written.
    fn rank(&self) -> u8 {
        match self {
            Type::Any => 0,
            Type::Number => 1,
            Type::String => 2,
            Type::Bool => 3,
            Type::Environment | Type::Runnable => 4,
            Type::Array(_) => 5,
            Type::Map(..) => 6,
            Type::Record(_) => 7,
            Type::Async(_) => 8,
            Type::Fun(..) => 9,
            Type::Var(_) => 10,
            Type::Void => 11,
            Type::Union(_) => 12,
            Type::Null => 13,
        }
    }

    /// The members of a union, or the type itself.
    pub fn members(&self) -> &[Type] {
        match self {
            Type::Union(ts) => ts,
            t => std::slice::from_ref(t),
        }
    }

    /// The types directly inside this one.
    pub fn parts(&self) -> Vec<&Type> {
        match self {
            Type::Array(e) | Type::Async(e) => vec![e],
            Type::Map(k, v) => vec![k, v],
            Type::Record(fs) => fs.values().map(|f| &f.ty).collect(),
            Type::Fun(ps, r) => ps.iter().chain([&**r]).collect(),
            Type::Union(ts) => ts.iter().collect(),
            _ => Vec::new(),
        }
    }

    /// This type with each type directly inside it changed.
    pub fn map_parts(&self, mut f: impl FnMut(&Type) -> Type) -> Type {
        match self {
            Type::Array(e) => Type::array(f(e)),
            Type::Async(e) => Type::handle(f(e)),
            Type::Map(k, v) => {
                let k = f(k);
                Type::map(k, f(v))
            }
            Type::Record(fs) => Type::record(fs.iter().map(|(n, field)| {
                let ty = f(&field.ty);
                let optional = field.optional;
                (n.clone(), Field { optional, ty })
            })),
            Type::Fun(ps, r) => {
                let ps: Vec<Type> = ps.iter().map(&mut f).collect();
                Type::fun(ps, f(r))
            }
            // A change can make two members the same, or bring an `Any`
            // in, and the result has to stay canonical.
            Type::Union(ts) => Type::union(ts.iter().map(f).collect::<Vec<_>>()),
            t => t.clone(),
        }
    }

    /// Data types (4.2): what a union may have as a member, and what
    /// `cast` can check (15.8). A variable is one, as what it is
    /// instantiated to is checked in its turn.
    pub fn is_data(&self) -> bool {
        match self {
            Type::Void | Type::Fun(..) | Type::Async(_) => false,
            t => t.parts().into_iter().all(Type::is_data),
        }
    }

    /// Puts types in the place of variables.
    pub fn substitute(&self, types: &BTreeMap<Name, Type>) -> Type {
        match self {
            Type::Var(v) => types.get(v).unwrap_or(self).clone(),
            t => t.map_parts(|p| p.substitute(types)),
        }
    }

    /// Whether an expression of this type may stand where `other` is
    /// required (spec 4.4).
    pub fn conforms_to(&self, other: &Type) -> bool {
        self.conforms_under(&|_| None, other)
    }

    /// [`Type::conforms_to`] where type parameters are in scope: one
    /// with the type bound `upper` gives conforms to whatever its bound
    /// conforms to.
    pub fn conforms_under(&self, upper: &dyn Fn(&str) -> Option<Type>, other: &Type) -> bool {
        let go = |t: &Type, u: &Type| t.conforms_under(upper, u);
        if *other == Type::Any {
            return true;
        }
        if let Type::Union(ts) = self {
            return ts.iter().all(|t| go(t, other));
        }
        if self == other {
            return true;
        }
        if let Type::Union(us) = other
            && us.iter().any(|u| go(self, u))
        {
            return true;
        }
        if let Type::Var(v) = self
            && let Some(bound) = upper(v)
        {
            return go(&bound, other);
        }
        match (self, other) {
            (Type::Environment, Type::Runnable) => true,
            // No value ever changes (15.4), so a container may be read
            // at a wider element type.
            (Type::Array(a), Type::Array(b)) | (Type::Async(a), Type::Async(b)) => go(a, b),
            (Type::Map(ka, a), Type::Map(kb, b)) => ka == kb && go(a, b),
            (Type::Record(fa), Type::Record(fb)) => {
                fa.len() == fb.len()
                    && fa.iter().zip(fb.iter()).all(|((n, a), (m, b))| {
                        n == m && a.optional == b.optional && go(&a.ty, &b.ty)
                    })
            }
            // `Void` is no value, and stands only for itself.
            (Type::Fun(ps, r), Type::Fun(qs, s)) => {
                ps.len() == qs.len()
                    && ps.iter().zip(qs.iter()).all(|(p, q)| go(q, p))
                    && (r == s || (**r != Type::Void && **s != Type::Void && go(r, s)))
            }
            _ => false,
        }
    }

    /// Whether `==` can compare two values of this type (spec 6.2).
    pub fn is_comparable(&self) -> bool {
        self.comparable_with(&|_| false)
    }

    fn comparable_with(&self, var: &dyn Fn(&str) -> bool) -> bool {
        match self {
            Type::Var(v) => var(v),
            Type::Any | Type::Void | Type::Fun(..) | Type::Async(_) => false,
            Type::Map(_, e) => e.comparable_with(var),
            t => t.parts().into_iter().all(|p| p.comparable_with(var)),
        }
    }

    /// The types the language itself orders (spec 15.4). Any other is
    /// ordered by an instance (4.6).
    pub fn is_orderable(&self) -> bool {
        matches!(self, Type::Number | Type::String)
    }

    /// The types a map may be keyed by (spec 4.4).
    pub fn is_keyable(&self) -> bool {
        matches!(self, Type::Number | Type::String)
    }

    /// The types `#{...}` takes (spec 6.6).
    pub fn is_stringifiable(&self) -> bool {
        self.stringifiable_with(&|_| false)
    }

    fn stringifiable_with(&self, var: &dyn Fn(&str) -> bool) -> bool {
        match self {
            Type::String | Type::Number | Type::Bool | Type::Any => true,
            Type::Union(ts) => ts.iter().all(|t| t.stringifiable_with(var)),
            Type::Var(v) => var(v),
            _ => false,
        }
    }

    /// The type variables in this type, as often as they are there.
    pub fn vars(&self) -> Vec<Name> {
        match self {
            Type::Var(v) => vec![v.clone()],
            t => t.parts().into_iter().flat_map(Type::vars).collect(),
        }
    }

    /// Whether no type variable is in this type.
    pub fn is_ground(&self) -> bool {
        match self {
            Type::Var(_) => false,
            t => t.parts().into_iter().all(Type::is_ground),
        }
    }

    /// Whether `Void` is only the result of a function or of a handle,
    /// and unions are of data types (spec 4.2).
    pub fn is_well_formed(&self) -> bool {
        fn go(t: &Type, void: bool) -> bool {
            match t {
                Type::Void => void,
                Type::Async(e) => go(e, true),
                Type::Fun(ps, r) => ps.iter().all(|p| go(p, false)) && go(r, true),
                Type::Union(ts) => ts.iter().all(|t| t.is_data() && go(t, false)),
                t => t.parts().into_iter().all(|p| go(p, false)),
            }
        }
        go(self, true)
    }

    /// `Error` (spec appendix A).
    pub fn error() -> Type {
        Type::record([
            ("code", Field::required(Type::Number)),
            ("message", Field::required(Type::String)),
        ])
    }

    /// `CommandResult`.
    pub fn command_result() -> Type {
        Type::record([
            ("code", Field::required(Type::Number)),
            ("stdout", Field::required(Type::String)),
            ("stderr", Field::required(Type::String)),
        ])
    }

    /// `CommandOption`.
    pub fn command_option() -> Type {
        Type::record([
            ("names", Field::required(Type::array(Type::String))),
            ("value", Field::optional(Type::String)),
            ("values", Field::optional(Type::array(Type::String))),
            ("global", Field::optional(Type::Bool)),
            ("stops", Field::optional(Type::Bool)),
            ("prefix", Field::optional(Type::Bool)),
            ("description", Field::optional(Type::String)),
        ])
    }

    /// `CommandSpec`.
    pub fn command_spec() -> Type {
        Type::record([
            ("closed", Field::optional(Type::Bool)),
            ("style", Field::optional(Type::String)),
            (
                "options",
                Field::optional(Type::array(Type::command_option())),
            ),
            ("intermixed", Field::optional(Type::Bool)),
            ("stop_at_first_positional", Field::optional(Type::Bool)),
            ("subcommand_optional", Field::optional(Type::Bool)),
            ("abbreviations", Field::optional(Type::Bool)),
            ("description", Field::optional(Type::String)),
        ])
    }

    /// `CommandSchema`.
    pub fn command_schema() -> Type {
        Type::record([
            ("root", Field::required(Type::command_spec())),
            (
                "subcommands",
                Field::optional(Type::map(Type::String, Type::command_spec())),
            ),
        ])
    }
}

/// Writes items with a separator between them.
pub(crate) fn separated<T>(
    f: &mut fmt::Formatter<'_>,
    separator: &str,
    items: impl IntoIterator<Item = T>,
    mut write: impl FnMut(&mut fmt::Formatter<'_>, T) -> fmt::Result,
) -> fmt::Result {
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            f.write_str(separator)?;
        }
        write(f, item)?;
    }
    Ok(())
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Any => f.write_str("Any"),
            Type::Number => f.write_str("Number"),
            Type::String => f.write_str("String"),
            Type::Bool => f.write_str("Bool"),
            Type::Null => f.write_str("Null"),
            Type::Void => f.write_str("Void"),
            Type::Environment => f.write_str("Environment"),
            Type::Runnable => f.write_str("Runnable"),
            Type::Array(e) => write!(f, "Array<{e}>"),
            Type::Map(k, v) => write!(f, "Map<{k}, {v}>"),
            Type::Record(fs) => {
                f.write_str("Record<")?;
                separated(f, ", ", fs.iter(), |f, (name, field)| {
                    if is_lower_id(name) {
                        f.write_str(name)?;
                    } else {
                        write!(f, "\"{name}\"")?;
                    }
                    let mark = if field.optional { "?" } else { "" };
                    write!(f, "{mark}: {}", field.ty)
                })?;
                f.write_str(">")
            }
            Type::Async(e) => write!(f, "AsyncHandle<{e}>"),
            Type::Fun(ps, r) => {
                f.write_str("Function<")?;
                separated(f, ", ", ps.iter().chain([&**r]), |f, t| write!(f, "{t}"))?;
                f.write_str(">")
            }
            Type::Var(v) => f.write_str(var_display(v)),
            Type::Union(ts) => separated(f, " | ", ts.iter(), |f, t| write!(f, "{t}")),
        }
    }
}

/// Whether a field name can be written without quotes.
pub fn is_lower_id(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The named bounds (spec 4.2), a closed set of predicates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NamedBound {
    Comparable,
    Orderable,
    Stringifiable,
    Keyable,
}

impl NamedBound {
    pub const ALL: [NamedBound; 4] = [
        NamedBound::Comparable,
        NamedBound::Orderable,
        NamedBound::Stringifiable,
        NamedBound::Keyable,
    ];

    pub fn text(self) -> &'static str {
        match self {
            NamedBound::Comparable => "comparable",
            NamedBound::Orderable => "orderable",
            NamedBound::Stringifiable => "stringifiable",
            NamedBound::Keyable => "keyable",
        }
    }

    pub fn from_text(text: &str) -> Option<NamedBound> {
        NamedBound::ALL.into_iter().find(|b| b.text() == text)
    }

    /// Whether a type satisfies the predicate (spec 4.4). A type
    /// parameter does when the bound `bound_of` gives it entails it.
    pub fn admits(self, bound_of: &dyn Fn(&str) -> Option<Bound>, t: &Type) -> bool {
        let var = |v: &str| bound_of(v).is_some_and(|b| b.entails_named(self));
        match (self, t) {
            (_, Type::Var(v)) => var(v),
            (NamedBound::Comparable, t) => t.comparable_with(&var),
            (NamedBound::Orderable, t) => t.is_orderable(),
            (NamedBound::Stringifiable, t) => t.stringifiable_with(&var),
            (NamedBound::Keyable, t) => t.is_keyable(),
        }
    }
}

/// A class by the module that declares it and its name.
pub type ClassKey = (Name, Name);

/// The module the built-in class `orderable` is in, which no file is
/// (spec 4.6).
pub const BUILTIN_CLASS_MODULE: &str = "<builtin>";

pub fn orderable_key() -> ClassKey {
    (BUILTIN_CLASS_MODULE.into(), "orderable".into())
}

/// A class (spec 4.6) where it is a bound, with what it entails through
/// its superclasses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassRef {
    pub key: ClassKey,
    pub entails: Vec<NamedBound>,
    /// Not the class itself.
    pub supers: Vec<ClassKey>,
}

/// The bound of a type parameter (spec 4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bound {
    Named(NamedBound),
    /// A type an instantiation has to conform to.
    Type(Type),
    /// A class it has to have an instance of (4.6).
    Class(Arc<ClassRef>),
    /// `a + b`: every one of these, none of which is a type bound or an
    /// `All`.
    All(Arc<[Bound]>),
}

impl Bound {
    /// The bounds this one is made of.
    pub fn parts(&self) -> &[Bound] {
        match self {
            Bound::All(bs) => bs,
            b => std::slice::from_ref(b),
        }
    }

    /// Whether a type satisfies the bound (spec 4.4). A class needs the
    /// instances of the program, which the elaborator has: here only a
    /// type parameter whose own bound entails it satisfies it.
    pub fn admits(&self, bound_of: &dyn Fn(&str) -> Option<Bound>, t: &Type) -> bool {
        match self {
            Bound::Named(b) => b.admits(bound_of, t),
            Bound::Type(u) => {
                let upper = |v: &str| match bound_of(v) {
                    Some(Bound::Type(u)) => Some(u),
                    _ => None,
                };
                t.conforms_under(&upper, u)
            }
            Bound::Class(_) => match t {
                Type::Var(v) => bound_of(v).is_some_and(|b| b.entails(self)),
                _ => false,
            },
            Bound::All(bs) => bs.iter().all(|b| b.admits(bound_of, t)),
        }
    }

    /// Whether every type this bound admits satisfies a named one (spec
    /// 4.4). A type bound entails what it satisfies itself, except
    /// `Any`, to which every type conforms.
    pub fn entails_named(&self, named: NamedBound) -> bool {
        match self {
            Bound::Named(b) => {
                *b == named
                    || *b == NamedBound::Keyable
                    || (*b == NamedBound::Orderable && named == NamedBound::Comparable)
            }
            Bound::Type(Type::Any) => false,
            Bound::Type(t) => named.admits(&|_| None, t),
            Bound::Class(c) => c.entails.contains(&named),
            Bound::All(bs) => bs.iter().any(|b| b.entails_named(named)),
        }
    }

    /// Whether every type this bound admits satisfies the other (spec
    /// 4.4, 4.6).
    pub fn entails(&self, other: &Bound) -> bool {
        match (self, other) {
            (_, Bound::All(bs)) => bs.iter().all(|b| self.entails(b)),
            (Bound::All(bs), _) => bs.iter().any(|b| b.entails(other)),
            (_, Bound::Named(b)) => self.entails_named(*b),
            (Bound::Class(c), Bound::Class(d)) => c.key == d.key || c.supers.contains(&d.key),
            _ => self == other,
        }
    }
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Bound::Named(b) => f.write_str(b.text()),
            Bound::Type(t) => write!(f, "{t}"),
            Bound::Class(c) => f.write_str(&c.key.1),
            Bound::All(bs) => separated(f, " + ", bs.iter(), |f, b| write!(f, "{b}")),
        }
    }
}
