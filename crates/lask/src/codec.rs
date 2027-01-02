//! The arguments of a function as a command line gives them (spec 11.2).

use std::collections::BTreeMap;

use lask_check::elaborate::StaticParams;
use lask_check::resolve::Key;
use lask_eval::cast::cast;
use lask_eval::json::{Problem, read_json};
use lask_eval::value::Value;
use lask_syntax::suggest::suggest;
use lask_syntax::text::{kebab_to_snake, snake_to_kebab};
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, Field, NamedBound, Type, orderable_key, var_display};

/// How the text of an argument is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decode {
    /// As it is.
    Text,
    Json,
    /// As JSON if it is JSON.
    Auto,
}

impl Decode {
    pub fn parse(name: &str) -> Option<Decode> {
        Some(match name {
            "text" => Decode::Text,
            "json" => Decode::Json,
            "auto" => Decode::Auto,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Argument {
    Positional(String),
    Keyword(Name, String),
    /// A keyword without a value, which gives a flag `true`.
    Flag(Name),
}

/// What is wrong with the arguments, and the names close to one that is not
/// known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub message: String,
    pub near: Vec<String>,
}

impl<S: Into<String>> From<S> for Refused {
    fn from(message: S) -> Refused {
        Refused {
            message: message.into(),
            near: vec![],
        }
    }
}

/// The values of the positional parameters, and those of the keyword ones
/// that were given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bindings {
    pub positional: Vec<Value>,
    pub keywords: Vec<(Name, Value)>,
}

/// Whether a keyword parameter of a type can be written without a value:
/// one that is `Bool`, or `Bool | Null`.
pub fn is_flag(ty: &Type) -> bool {
    *ty == Type::Bool || *ty == Type::union([Type::Bool, Type::Null])
}

/// How the command line writes a keyword parameter.
pub fn option_name(parameter: &str) -> String {
    format!("--{}", snake_to_kebab(parameter))
}

fn keyword_type<'p>(params: &'p StaticParams, name: &str) -> Option<&'p Type> {
    let found = params.keywords.iter().find(|(n, _)| **n == *name);
    found.map(|(_, t)| t)
}

/// Tells the keyword arguments of a command line from the positional ones:
/// `--name value`, `--name=value`, and `-c value` for a name of one letter.
/// `-1` is a number, since no name begins with a digit.
///
/// A flag takes the next word only when it is `true` or `false`. A name
/// that ends the line has no value either, and whether it needs one is left
/// to [`bind`].
pub fn split(params: &StaticParams, words: &[String]) -> Result<Vec<Argument>, String> {
    let mut out = Vec::new();
    let mut words = words.iter().peekable();
    while let Some(word) = words.next() {
        let body = match (word.strip_prefix("--"), word.strip_prefix('-')) {
            (Some(body), _) if !body.is_empty() => body,
            (None, Some(body))
                if body.chars().count() == 1 && !body.starts_with(|c: char| c.is_ascii_digit()) =>
            {
                body
            }
            _ => {
                out.push(Argument::Positional(word.clone()));
                continue;
            }
        };
        let (name, value) = match body.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (body, None),
        };
        if name.is_empty() {
            return Err(format!("malformed keyword argument: '{body}'"));
        }
        let name: Name = kebab_to_snake(name).into();
        let value = value.or_else(|| {
            let is_flag = keyword_type(params, &name).is_some_and(is_flag);
            let takes = |next: &&String| !is_flag || ["true", "false"].contains(&&***next);
            words.next_if(|next| takes(next)).cloned()
        });
        out.push(match value {
            Some(value) => Argument::Keyword(name, value),
            None => Argument::Flag(name),
        });
    }
    Ok(out)
}

/// The value that the text of an argument is. JSON that no value has, for a
/// number that is too large or a key given twice, is refused, and not read
/// as text.
pub fn decode(mode: Decode, raw: &str) -> Result<Value, String> {
    if mode == Decode::Text {
        return Ok(raw.into());
    }
    read_json(raw).or_else(|problem| match problem {
        Problem::NotJson(_) if mode == Decode::Auto => Ok(raw.into()),
        Problem::NotJson(_) => Err(format!("argument is not valid JSON: '{raw}'")),
        Problem::DuplicateKey(key) => Err(format!(
            "argument '{raw}' has an object with the key '{key}' more than once"
        )),
        Problem::BeyondNumber(n) => Err(format!(
            "argument '{raw}' has the number {n}, outside the range of Number (about 1.8e308)"
        )),
    })
}

/// Decodes an argument, and holds it to the type of its parameter as `cast`
/// does. What was read as JSON and does not fit is taken as text, if that
/// does: `true` given to a `String` is the word.
fn fitted(mode: Decode, what: &str, raw: &str, ty: &Type) -> Result<Value, String> {
    let value = decode(mode, raw)?;
    cast(ty, &value).or_else(|mismatch| {
        let as_text = (mode == Decode::Auto).then(|| cast(ty, &raw.into()).ok());
        as_text
            .flatten()
            .ok_or_else(|| format!("{what} '{raw}' does not fit the parameter type{mismatch}"))
    })
}

/// Gives the parameters of a function their arguments. The defaults of
/// those left out are evaluated at the call.
pub fn bind(params: &StaticParams, mode: Decode, args: &[Argument]) -> Result<Bindings, Refused> {
    let has_no_text = |ty: &Type| matches!(ty, Type::Environment | Type::Runnable);
    if params.positional.iter().any(|(_, t)| has_no_text(t)) {
        return Err(
            "functions with Environment or Runnable positional parameters cannot be \
                    called from the CLI"
                .into(),
        );
    }
    let given: Vec<&String> = (args.iter())
        .filter_map(|a| match a {
            Argument::Positional(raw) => Some(raw),
            _ => None,
        })
        .collect();
    let (wanted, got) = (params.positional.len(), given.len());
    if got < wanted {
        return Err(format!("missing positional arguments: expected {wanted}, got {got}").into());
    }
    if got > wanted && params.variadic.is_none() {
        return Err(format!("too many positional arguments: expected {wanted}, got {got}").into());
    }
    let mut bound = Bindings::default();
    let types = params
        .positional
        .iter()
        .chain(params.variadic.iter().cycle().take(got - wanted));
    for (raw, (_, ty)) in given.into_iter().zip(types) {
        bound.positional.push(fitted(mode, "argument", raw, ty)?);
    }
    for arg in args {
        let (name, raw) = match arg {
            Argument::Positional(_) => continue,
            Argument::Keyword(name, raw) => (name, Some(raw)),
            Argument::Flag(name) => (name, None),
        };
        let option = option_name(name);
        if bound.keywords.iter().any(|(n, _)| n == name) {
            return Err(format!("duplicate keyword argument: '{option}'").into());
        }
        let Some(ty) = keyword_type(params, name) else {
            let near = suggest(name, params.keywords.iter().map(|(n, _)| n));
            return Err(Refused {
                message: format!("unknown keyword argument: '{option}'"),
                near: near.iter().map(|n| option_name(n)).collect(),
            });
        };
        if has_no_text(ty) {
            return Err(format!(
                "keyword parameter '{option}' has type {ty} and cannot be set from the CLI"
            )
            .into());
        }
        let value = match raw {
            Some(raw) => fitted(mode, &format!("keyword argument '{option}'"), raw, ty)?,
            None if is_flag(ty) => true.into(),
            None => return Err(format!("keyword argument '{option}' needs a value").into()),
        };
        bound.keywords.push((name.clone(), value));
    }
    let given = |name: &&Name| !bound.keywords.iter().any(|(n, _)| n == *name);
    match params.required.iter().find(given) {
        Some(name) => Err(format!("missing keyword argument: '{}'", option_name(name)).into()),
        None => Ok(bound),
    }
}

/// The parameters of a generic function as a command line gives them their
/// values (spec 11.2): each type parameter at the widest type it admits,
/// since nothing says which type is meant. [`instantiation`] then holds
/// what was decoded to the bounds.
pub fn widened(
    type_vars: &[Name],
    bounds: &BTreeMap<Name, Bound>,
    params: &StaticParams,
) -> StaticParams {
    if type_vars.is_empty() {
        return params.clone();
    }
    let widest = |v: &Name| match bounds.get(v) {
        Some(Bound::Type(ty)) => ty.clone(),
        // One that inference made for a parameter without an annotation
        // (4.3) takes the text as it is written: every named bound admits
        // `String`, and a body that only interpolates or compares the value
        // does not say that it wants a number.
        Some(bound)
            if v.ends_with('%') && bound.parts().iter().all(|b| matches!(b, Bound::Named(_))) =>
        {
            Type::String
        }
        _ => Type::Any,
    };
    let types: BTreeMap<Name, Type> = (type_vars.iter()).map(|v| (v.clone(), widest(v))).collect();
    let at = |(name, ty): &(Name, Type)| (name.clone(), text_keyed(&ty.substitute(&types)));
    StaticParams {
        positional: params.positional.iter().map(at).collect(),
        variadic: params.variadic.as_ref().map(at),
        keywords: params.keywords.iter().map(at).collect(),
        required: params.required.clone(),
    }
}

/// A map keyed by a type parameter is read from a JSON object, whose keys
/// are text.
fn text_keyed(ty: &Type) -> Type {
    match ty {
        Type::Map(key, _) if **key == Type::Any => {
            let Type::Map(_, value) = ty.map_parts(text_keyed) else {
                return ty.clone();
            };
            Type::map(Type::String, (*value).clone())
        }
        Type::Map(..) | Type::Array(_) | Type::Record(_) | Type::Union(_) => {
            ty.map_parts(text_keyed)
        }
        _ => ty.clone(),
    }
}

/// The type that each type parameter has with the values the command line
/// gave, which have to agree on one that its bound admits (spec 11.2). Those
/// with a class bound (4.6) choose the specialization that is run.
///
/// The types of the instances are given, and those that an instance with
/// parameters gives one level deep.
pub fn instantiation(
    instances: &BTreeMap<Key, Vec<Type>>,
    bounds: &BTreeMap<Name, Bound>,
    params: &StaticParams,
    given: &Bindings,
) -> Result<Vec<(Name, Type)>, String> {
    let (fixed, extra) = given.positional.split_at(params.positional.len());
    let mut slots: Vec<(&Type, &Value)> = Vec::new();
    slots.extend(params.positional.iter().map(|(_, t)| t).zip(fixed));
    if let Some((_, ty)) = &params.variadic {
        slots.extend(extra.iter().map(|value| (ty, value)));
    }
    for (name, value) in &given.keywords {
        slots.extend(keyword_type(params, name).map(|ty| (ty, value)));
    }
    let types_of = |v: &Name| {
        let mut types = Vec::new();
        for (pattern, value) in &slots {
            evidence(v, pattern, value, &mut types);
        }
        types
    };
    let several = |v: &Name, types: &[Type], wanted: String| {
        let types: Vec<String> = types.iter().map(Type::to_string).collect();
        format!(
            "the arguments give {} more than one type ({}); it has to be one {wanted}",
            var_display(v),
            types.join(", "),
        )
    };
    for (v, bound) in bounds {
        for part in bound.parts() {
            let Bound::Named(named) = part else { continue };
            if *named == NamedBound::Orderable {
                continue;
            }
            match &types_of(v)[..] {
                [] => {}
                [ty] if named.admits(&|_| None, ty) => {}
                [ty] => {
                    return Err(format!(
                        "the arguments make {} {ty}, which is not {}",
                        var_display(v),
                        named.text()
                    ));
                }
                types => return Err(several(v, types, format!("{} type", named.text()))),
            }
        }
    }
    let selects =
        |b: &&Bound| matches!(b, Bound::Class(_)) || **b == Bound::Named(NamedBound::Orderable);
    let has = |key: &Key, ty: &Type| instances.get(key).is_some_and(|all| all.contains(ty));
    let satisfies = |ty: &Type, bound: &Bound| match bound {
        Bound::Class(class) => has(&class.key, ty),
        _ => ty.is_orderable() || has(&orderable_key(), ty),
    };
    let mut chosen = Vec::new();
    for (v, bound) in bounds {
        let parts: Vec<&Bound> = bound.parts().iter().filter(selects).collect();
        if parts.is_empty() {
            continue;
        }
        let name = var_display(v);
        match &types_of(v)[..] {
            [ty] => match parts.iter().find(|b| !satisfies(ty, b)) {
                None => chosen.push((v.clone(), ty.clone())),
                Some(Bound::Class(class)) => {
                    return Err(format!(
                        "the arguments make {name} {ty}, which has no instance of {} the command \
                         line can select",
                        class.key.1
                    ));
                }
                Some(bound) => {
                    return Err(format!(
                        "the arguments make {name} {ty}, which is not {bound} at a type the \
                         command line can select"
                    ));
                }
            },
            // Only a class needs the type: what is orderable asks for it
            // where the function orders by an instance.
            [] if parts.iter().all(|b| matches!(b, Bound::Named(_))) => {}
            [] => {
                return Err(format!(
                    "the arguments do not say what {name} is, and it has to be a type with {bound}"
                ));
            }
            types => return Err(several(v, types, format!("type that is {bound}"))),
        }
    }
    Ok(chosen)
}

/// Adds the types that a value gives a type parameter, where the type of
/// its parameter has it.
fn evidence(v: &Name, pattern: &Type, value: &Value, types: &mut Vec<Type>) {
    match (pattern, value) {
        (Type::Var(w), _) if w == v => {
            let ty = type_of(value);
            if !types.contains(&ty) {
                types.push(ty);
            }
        }
        (Type::Array(element), Value::Array(items)) => {
            for item in items.iter() {
                evidence(v, element, item, types);
            }
        }
        (Type::Map(key, element), Value::Map(map)) => {
            for k in map.keys() {
                evidence(v, key, &k.value(), types);
            }
            for item in map.values() {
                evidence(v, element, item, types);
            }
        }
        (Type::Record(fields), Value::Record(record)) => {
            for (name, field) in fields.iter() {
                if let Some(item) = record.get(name) {
                    evidence(v, &field.ty, item, types);
                }
            }
        }
        _ => {}
    }
}

/// The type that a literal of a value would have (spec 4.3). An array of
/// several types is an `Array<Any>`.
fn type_of(value: &Value) -> Type {
    fn common<'v>(values: impl Iterator<Item = &'v Value>) -> Type {
        let mut types = values.map(type_of);
        match types.next() {
            Some(first) if types.all(|t| t == first) => first,
            _ => Type::Any,
        }
    }
    match value {
        Value::Number(_) => Type::Number,
        Value::String(_) => Type::String,
        Value::Bool(_) => Type::Bool,
        Value::Null => Type::Null,
        Value::Array(items) => Type::array(common(items.iter())),
        Value::Map(map) => {
            let is_number = |k| matches!(k, &lask_eval::value::MapKey::Number(_));
            let by_number = !map.is_empty() && map.keys().all(is_number);
            let key = if by_number {
                Type::Number
            } else {
                Type::String
            };
            Type::map(key, common(map.values()))
        }
        Value::Record(record) => {
            let fields = record.iter();
            Type::record(fields.map(|(n, v)| (n.clone(), Field::required(type_of(v)))))
        }
        _ => Type::Any,
    }
}
