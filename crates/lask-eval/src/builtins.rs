//! The built-in library (spec chapter 15).

use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use lask_check::regex::Regex;
use lask_check::shell::{Escape, RAW, shell_quote};
use lask_syntax::code::ErrorCode;
use lask_syntax::number::Number;
use sha2::{Digest, Sha256};

use crate::eval::{Evaluator, entry_of, in_range};
use crate::events::{hex, random_bytes};
use crate::format;
use crate::host::FileOp;
use crate::path;
use crate::started::Site;
use crate::task::{Evaluated, Handle, Stop};
use crate::text::strip;
use crate::value::{Failure, Map, Value};

fn domain(message: impl Into<Arc<str>>) -> Stop {
    Failure::domain(message).into()
}

fn access(message: impl Into<Arc<str>>) -> Stop {
    Failure::runtime(ErrorCode::RuntimeAccess, message).into()
}

fn undecoded(message: impl Into<Arc<str>>) -> Stop {
    Failure::io(ErrorCode::IoDataDecode, message).into()
}

fn text(s: impl Into<Value>) -> Evaluated {
    Ok(s.into())
}

fn count(n: usize) -> Value {
    Value::int(n as i64)
}

/// The size of what a built-in is about to make, when its arguments say
/// it and the size of its inputs does not.
pub fn size_from_arguments(name: &str, arguments: &[Value]) -> i64 {
    let size = match (name, arguments) {
        ("range", [Value::Number(a), Value::Number(b)]) => b.to_f64() - a.to_f64(),
        ("repeat", [Value::String(s), Value::Number(n)]) => n.to_f64() * s.chars().count() as f64,
        ("pad_start" | "pad_end", [Value::String(_), Value::Number(width), Value::String(_)]) => {
            width.to_f64()
        }
        _ => 0.0,
    };
    // The cast clamps, and takes NaN to 0.
    size.ceil().max(0.0) as i64
}

/// Call a built-in, or one of those only the elaborator can name, whose
/// name starts with `%`. The checker has seen to the types of the
/// arguments.
pub fn call(cx: &Evaluator, name: &str, arguments: &[Value]) -> Evaluated {
    use Value::{Array, Env, Number as Num, String as Str};
    match (name, arguments) {
        // 15.2, numbers.
        ("add", [Num(a), Num(b)]) => Ok(in_range("add", a + b)?.into()),
        ("sub", [Num(a), Num(b)]) => Ok(in_range("sub", a - b)?.into()),
        ("mul", [Num(a), Num(b)]) => Ok(in_range("mul", a * b)?.into()),
        ("div", [Num(_), Num(b)]) if b.is_zero() => {
            Err(Failure::runtime(ErrorCode::RuntimeDivByZero, "division by zero").into())
        }
        ("div", [Num(a), Num(b)]) => Ok(in_range("div", a.quotient(b))?.into()),
        ("mod", [Num(_), Num(b)]) if b.is_zero() => {
            Err(Failure::runtime(ErrorCode::RuntimeDivByZero, "modulo by zero").into())
        }
        ("mod", [Num(a), Num(b)]) => Ok(a.remainder(b).into()),
        ("is_integer", [Num(a)]) => Ok(a.is_integer().into()),
        ("abs", [Num(a)]) => Ok(a.abs().into()),
        ("floor", [Num(a)]) => Ok(Number::new(a.floor(), 0).into()),
        ("ceil", [Num(a)]) => Ok(Number::new(a.ceiling(), 0).into()),
        ("round", [Num(a)]) => Ok(Number::new(a.round_half_even(), 0).into()),
        ("min", [Num(a), Num(b)]) => Ok(a.min(b).clone().into()),
        ("max", [Num(a), Num(b)]) => Ok(a.max(b).clone().into()),
        // One at a time, so that a sum past the range fails before its
        // digits grow without bound.
        ("sum", [Array(items)]) => {
            let mut sum = Number::zero();
            for n in items.iter().filter_map(Value::as_number) {
                sum = in_range("sum", &sum + n)?;
            }
            Ok(sum.into())
        }
        ("pow", [Num(a), Num(b)]) => {
            let power = a.power(b).map_err(domain)?;
            Ok(in_range("pow", power)?.into())
        }
        ("sqrt", [Num(a)]) if a.is_negative() => Err(domain("sqrt of a negative number")),
        ("sqrt", [Num(a)]) => Ok(a.square_root().into()),
        ("clamp", [Num(_), Num(low), Num(high)]) if low > high => {
            Err(domain("clamp was given a low bound above its high bound"))
        }
        ("clamp", [Num(n), Num(low), Num(high)]) => Ok(n.min(high).max(low).clone().into()),

        // 15.3, strings.
        ("length", [Str(s)]) => Ok(count(s.chars().count())),
        ("concat", [Str(a), Str(b)]) => text([&**a, &**b].concat()),
        ("trim", [Str(s)]) => text(strip(s)),
        ("to_lower", [Str(s)]) => {
            // Letter by letter: a final sigma is as any other.
            text(s.chars().flat_map(char::to_lowercase).collect::<String>())
        }
        ("to_upper", [Str(s)]) => text(s.to_uppercase()),
        ("split", [Str(s), Str(separator)]) if separator.is_empty() => {
            let mut buffer = [0; 4];
            let chars = s.chars().map(|c| Value::from(&*c.encode_utf8(&mut buffer)));
            Ok(chars.collect::<Vec<_>>().into())
        }
        ("split", [Str(s), Str(separator)]) => Ok(Value::strings(s.split(&**separator))),
        ("join", [Array(items), Str(separator)]) => {
            let parts: Vec<&str> = items.iter().filter_map(|v| Some(&**v.as_text()?)).collect();
            text(parts.join(separator))
        }
        ("replace", [Str(s), Str(from), _]) if from.is_empty() => text(s.clone()),
        ("replace", [Str(s), Str(from), Str(to)]) => text(s.replace(&**from, to)),
        ("contains", [Str(s), Str(part)]) => Ok(s.contains(&**part).into()),
        ("starts_with", [Str(s), Str(part)]) => Ok(s.starts_with(&**part).into()),
        ("ends_with", [Str(s), Str(part)]) => Ok(s.ends_with(&**part).into()),
        // Absence is a value: the language has no option type.
        ("index_of", [Str(s), Str(part)]) => Ok(match s.find(&**part) {
            Some(at) => count(s[..at].chars().count()),
            None => Value::int(-1),
        }),
        ("substring", [Str(s), Num(from), Num(to)]) => {
            let length = s.chars().count();
            let (from, to) = (index(from, length), index(to, length));
            let taken = s.chars().skip(from).take(to.saturating_sub(from));
            text(taken.collect::<String>())
        }
        ("pad_start", [Str(s), Num(width), Str(fill)]) => {
            text([padding(s, width, fill).as_str(), s].concat())
        }
        ("pad_end", [Str(s), Num(width), Str(fill)]) => {
            text([s, padding(s, width, fill).as_str()].concat())
        }
        ("repeat", [Str(s), Num(n)]) => text(s.repeat(index(n, usize::MAX))),
        ("lines", [Str(s)]) => {
            let mut lines: Vec<&str> = s.split('\n').collect();
            if lines.last() == Some(&"") {
                lines.pop();
            }
            Ok(Value::strings(
                lines.iter().map(|line| line.trim_end_matches('\r')),
            ))
        }
        ("to_string", [value @ (Str(_) | Num(_) | Value::Bool(_))]) => text(value.interpolated()),
        ("to_string", [other]) => Err(domain(format!(
            "to_string cannot render {}; use to_json for structured values",
            other.type_name()
        ))),
        ("to_number", [Str(s)]) => match lask_syntax::json::Json::parse(strip(s)) {
            Ok(lask_syntax::json::Json::Number(n)) => match n.fit() {
                Some(n) => Ok(n.into()),
                None => Err(undecoded(format!(
                    "'{s}' is outside the range of Number (about 1.8e308)"
                ))),
            },
            _ => Err(undecoded(format!("not a number: '{s}'"))),
        },
        ("regex_test", [Str(s), Str(pattern)]) => Ok(regex(pattern)?.is_match(s).into()),
        ("regex_full_test", [Str(s), Str(pattern)]) => Ok(regex(pattern)?.is_full_match(s).into()),
        ("regex_match", [Str(s), Str(pattern)]) => Ok(Value::strings(regex(pattern)?.groups(s))),
        ("regex_replace", [Str(s), Str(pattern), Str(to)]) => {
            text(regex(pattern)?.replace_all(s, to))
        }

        // 15.4, arrays, maps and records.
        ("map", [Array(items), f]) => Ok(each(cx, items, f)?.into()),
        ("filter", [Array(items), f]) => {
            let mut kept = Vec::new();
            for item in items.iter() {
                if is_true(cx, f, item)? {
                    kept.push(item.clone());
                }
            }
            Ok(kept.into())
        }
        ("reduce", [Array(items), initial, f]) => {
            items.iter().try_fold(initial.clone(), |so_far, item| {
                cx.apply(f, vec![so_far, item.clone()])
            })
        }
        ("for_each", [Array(items), f]) => {
            for item in items.iter() {
                cx.apply(f, vec![item.clone()])?;
            }
            Ok(Value::Void)
        }
        ("append", [Array(items), item]) => {
            Ok(Array(items.iter().chain([item]).cloned().collect()))
        }
        ("concat_array", [Array(a), Array(b)]) => Ok([&**a, &**b].concat().into()),
        ("get", [Value::Map(map), key]) => entry_of(map, key),
        ("has_key", [Value::Map(map), key]) => Ok(find(map, key).is_some().into()),
        ("keys", [Value::Map(map)]) => Ok(map.keys().map(|k| k.value()).collect::<Vec<_>>().into()),
        ("values", [Value::Map(map)]) => Ok(map.values().cloned().collect::<Vec<_>>().into()),
        ("size", [Array(items)]) => Ok(count(items.len())),
        ("is_empty", [Array(items)]) => Ok(items.is_empty().into()),
        ("first" | "last", [Array(items)]) => {
            let item = if name == "first" {
                items.first()
            } else {
                items.last()
            };
            item.cloned()
                .ok_or_else(|| access(format!("{name} on an empty array")))
        }
        ("slice", [Array(items), Num(from), Num(to)]) => Ok(slice(
            items,
            index(from, items.len()),
            index(to, items.len()),
        )),
        ("take", [Array(items), Num(n)]) => Ok(slice(items, 0, index(n, items.len()))),
        ("drop", [Array(items), Num(n)]) => Ok(slice(items, index(n, items.len()), items.len())),
        ("reverse", [Array(items)]) => Ok(Array(items.iter().rev().cloned().collect())),
        // The sorts keep equal elements in their order (spec 15.4).
        ("sort", [Array(items)]) => {
            let mut sorted = items.to_vec();
            sorted.sort_by(compare);
            Ok(sorted.into())
        }
        ("sort_by", [Array(items), f]) => {
            let mut keyed = with_keys(cx, items, f)?;
            keyed.sort_by(|(a, _), (b, _)| compare(a, b));
            Ok(without_keys(keyed))
        }
        // At a type ordered by its instance (spec 4.6), by its `compare`.
        ("%sort_with", [Array(items), comparing]) => {
            let no_later = |a: &Value, b: &Value| comes_no_later(cx, comparing, a, b);
            Ok(merge_sort(items.to_vec(), &no_later)?.into())
        }
        ("%sort_by_with", [Array(items), f, comparing]) => {
            let no_later =
                |a: &(Value, Value), b: &(Value, Value)| comes_no_later(cx, comparing, &a.0, &b.0);
            let keyed = with_keys(cx, items, f)?;
            Ok(without_keys(merge_sort(keyed, &no_later)?))
        }
        ("compare", [a, b]) => Ok(Value::int(match compare(a, b) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        })),
        ("contains_array", [Array(items), item]) => Ok(items.contains(item).into()),
        ("index_of_array", [Array(items), item]) => {
            Ok(place(items.iter().position(|other| other == item)))
        }
        ("find", [Array(items), f]) => {
            let at = first_where(cx, items, f, true)?;
            Ok(at.map_or(Value::Null, |i| items[i].clone()))
        }
        ("find_index", [Array(items), f]) => Ok(place(first_where(cx, items, f, true)?)),
        ("every", [Array(items), f]) => Ok(first_where(cx, items, f, false)?.is_none().into()),
        ("any", [Array(items), f]) => Ok(first_where(cx, items, f, true)?.is_some().into()),
        ("flatten", [Array(items)]) => Ok(flat(items)),
        ("flat_map", [Array(items), f]) => Ok(flat(&each(cx, items, f)?)),
        ("zip", [Array(a), Array(b)]) => {
            let pairs = a.iter().zip(b.iter());
            let pairs =
                pairs.map(|(a, b)| Value::record([("first", a.clone()), ("second", b.clone())]));
            Ok(pairs.collect::<Vec<_>>().into())
        }
        ("unique", [Array(items)]) => {
            let mut kept: Vec<Value> = Vec::new();
            for item in items.iter() {
                if !kept.contains(item) {
                    kept.push(item.clone());
                }
            }
            Ok(kept.into())
        }
        ("range", [Num(from), Num(to)]) => {
            let (Some(from), Some(to)) = (from.to_bigint(), to.to_bigint()) else {
                return Err(domain("range takes integer bounds"));
            };
            let mut items = Vec::new();
            let mut at = from;
            while at < to {
                items.push(Value::from(Number::new(at.clone(), 0)));
                at += 1;
            }
            Ok(items.into())
        }
        ("enumerate", [Array(items)]) => {
            let items = items.iter().enumerate();
            let items = items
                .map(|(i, item)| Value::record([("index", count(i)), ("value", item.clone())]));
            Ok(items.collect::<Vec<_>>().into())
        }
        ("set", [Value::Map(map), key, value]) => {
            let mut map = map.as_ref().clone();
            map.extend(key.key().map(|key| (key, value.clone())));
            Ok(map.into())
        }
        ("remove", [Value::Map(map), key]) => {
            let mut map = map.as_ref().clone();
            if let Some(key) = key.key() {
                map.remove(&key);
            }
            Ok(map.into())
        }
        // The second wins where both have a key (spec 15.4).
        ("merge", [Value::Map(a), Value::Map(b)]) => {
            let mut map = a.as_ref().clone();
            map.extend(b.iter().map(|(k, v)| (k.clone(), v.clone())));
            Ok(map.into())
        }
        ("get_or", [Value::Map(map), key, otherwise]) => {
            Ok(find(map, key).unwrap_or(otherwise).clone())
        }
        ("entries", [Value::Map(map)]) => {
            let entries = map
                .iter()
                .map(|(k, v)| Value::record([("key", k.value()), ("value", v.clone())]));
            Ok(entries.collect::<Vec<_>>().into())
        }
        ("from_entries", [Array(items)]) => {
            let entry = |item: &Value| match item {
                Value::Record(r) => Some((r.get("key")?.key()?, r.get("value")?.clone())),
                _ => None,
            };
            Ok(items.iter().filter_map(entry).collect::<Map>().into())
        }
        ("map_values", [Value::Map(map), f]) => {
            let entries = map
                .iter()
                .map(|(k, v)| Ok((k.clone(), cx.apply(f, vec![v.clone()])?)));
            Ok(entries.collect::<Evaluated<Map>>()?.into())
        }

        // 15.5, commands. As a value, `runnable` takes no run options
        // (spec 7.5).
        ("runnable", [Env(env)]) => Ok(Env(env.clone())),
        ("run", [Env(env), Str(command)]) => {
            let ended = cx.run.host.run(cx.using(), env, command)?;
            Ok(Value::record([
                ("code", Value::int(ended.code.into())),
                ("stdout", ended.stdout.into()),
                ("stderr", ended.stderr.into()),
            ]))
        }
        ("shell_quote", [Str(s)]) => text(shell_quote(s)),
        ("with_container", [Env(env), body]) => {
            let mut body = |session| cx.apply(body, vec![Value::from(session)]);
            cx.run.host.with_session(cx.using(), env, &mut body)
        }
        // A hole of a command marked to go in as it is (spec 6.6), and
        // the escaping of every other.
        (RAW, [Str(s)]) => text(s.clone()),
        (name, [Str(s)]) if let Some(escape) = Escape::of_builtin(name) => text(escape.apply(s)),

        // 15.6, computations side by side.
        ("spawn", [f]) => Ok(Value::Async(spawn(cx, f))),
        ("await", [Value::Async(handle)]) => {
            cx.run.started.consumed(handle);
            cx.task.result(handle)
        }
        ("all", [Array(items)]) => all(cx, &consumed(cx, items)),
        ("race", [Array(items)]) => {
            let handles = consumed(cx, items);
            if handles.is_empty() {
                return Err(domain("race on an empty array"));
            }
            let (_, result) = cx.task.first_of(&handles)?;
            cancel_all(cx, &handles)?;
            result
        }

        // 15.7, failures.
        ("recover", [body, handler]) => match cx.apply(body, vec![]) {
            Err(stop) => cx.apply(handler, vec![stop.caught()?.error]),
            value => value,
        },
        ("fail", [error]) => Err(Failure::new(None, error.clone()).into()),
        ("%ensure", [body, clean_up]) => ensure(cx, body, clean_up),
        // A command that failed (spec 6.6).
        ("%commandFail", [error]) => {
            Err(Failure::new(Some(ErrorCode::RuntimeCommandNonzero), error.clone()).into())
        }
        ("error", [Num(code), Str(message)]) => Ok(Value::error(code.clone(), message.clone())),
        ("retry", [Array(delays), body]) => retry(cx, delays_of(name, delays)?, None, body),
        ("retry_if", [Array(delays), when, body]) => {
            retry(cx, delays_of(name, delays)?, Some(when), body)
        }
        ("until", [Array(delays), done, body]) => until(cx, delays_of(name, delays)?, done, body),
        ("timeout", [Num(seconds), body]) => {
            if !is_finite(seconds) || !seconds.is_positive() {
                return Err(domain(format!(
                    "timeout takes a positive number of seconds, not {}",
                    seconds.fixed()
                )));
            }
            // What it started is cancelled with it, so none is left to
            // report as never awaited (spec 6.3).
            let cancelled = |handles: Vec<Handle>| {
                handles.iter().for_each(|h| cx.run.started.consumed(h));
            };
            let result = cx
                .task
                .timeout(duration(seconds), cancelled, || cx.apply(body, vec![]))?;
            result.ok_or_else(|| {
                waited_out(
                    ErrorCode::RuntimeTimeout,
                    format!("timed out after {}s", seconds.fixed()),
                )
            })
        }
        ("backoff_fixed", [Num(delay), Num(n)]) => {
            let n = attempts(name, n)?;
            let delay = non_negative(name, "delay", delay)?;
            representable(name, std::iter::repeat_n(delay, n))
        }
        ("backoff_linear", [Num(delay), Num(step), Num(n)]) => {
            let n = attempts(name, n)?;
            let delay = non_negative(name, "initial delay", delay)?;
            let step = non_negative(name, "step", step)?;
            representable(name, (0..n).map(|i| delay + step * i as f64))
        }
        ("backoff_exponential", [Num(delay), Num(factor), Num(n)]) => {
            let n = attempts(name, n)?;
            let delay = non_negative(name, "initial delay", delay)?;
            let factor = non_negative(name, "factor", factor)?;
            // Each is the one before times the factor. A power of the
            // factor on its own may overflow where the delay does not.
            let delays = std::iter::successors(Some(delay), |d| Some(d * factor));
            representable(name, delays.take(n))
        }

        // 15.8, data.
        ("to_json", [value]) => text(format::encode("json", value)?),
        ("from_json", [Str(s)]) => Ok(format::decode("json", s)?),
        ("encode", [value, Str(format)]) => text(format::encode(format, value)?),
        ("decode", [Str(s), Str(format)]) => Ok(format::decode(format, s)?),
        ("base64_encode", [Str(s)]) => text(base64::engine::general_purpose::STANDARD.encode(&**s)),
        ("base64_decode", [Str(s)]) => match from_base64(s) {
            None => Err(undecoded(format!("invalid base64: '{s}'"))),
            Some(bytes) => match String::from_utf8(bytes) {
                Ok(s) => text(s),
                Err(_) => Err(undecoded("base64 does not decode to valid UTF-8")),
            },
        },
        ("sha256", [Str(s)]) => text(hex(&Sha256::digest(s.as_bytes()))),
        ("md5", [Str(s)]) => text(hex(&md5::Md5::digest(s.as_bytes()))),

        // 15.9, the environment of the process. A value is a secret when
        // it is marked as one (spec 6.10, 12.8), or was named by a
        // reference (9.8), which the host sees to.
        ("get_env", [Str(name)]) => match read_env(cx, name)? {
            Some(value) => text(value),
            None => Err(access(format!("environment variable is not set: '{name}'"))),
        },
        ("find_env", [Str(name)]) => Ok(read_env(cx, name)?.map_or(Value::Null, Value::from)),
        ("has_env", [Str(name)]) => Ok(cx.run.host.has_env(name).into()),
        ("get_env_or", [Str(name), otherwise]) => {
            Ok(read_env(cx, name)?.map_or_else(|| otherwise.clone(), Value::from))
        }
        // What a `!!` binding is turned into (spec 6.10).
        ("mark_secret", [Str(s)]) => {
            cx.run.secrets.register(s);
            text(s.clone())
        }
        ("mark_secret", [Value::Null]) => Ok(Value::Null),

        // 15.10, paths.
        ("path_join", [Array(items)]) => text(path::join(items.iter().filter_map(Value::as_text))),
        ("dirname", [Str(s)]) => text(path::dirname(s)),
        ("basename", [Str(s)]) => text(path::basename(s)),
        ("extname", [Str(s)]) => text(path::extname(s)),
        ("normalize_path", [Str(s)]) => text(path::normalize(s)),
        ("is_absolute_path", [Str(s)]) => Ok(path::is_absolute(s).into()),

        // 15.11, files. The environment is always given, as it is to
        // `run`: a program reads and writes none it did not name.
        ("read_file", [Str(p), Env(env)]) => cx.run.host.file(cx.using(), env, FileOp::Read(p)),
        ("write_file", [Str(p), Str(s), Env(env)]) => {
            cx.run.host.file(cx.using(), env, FileOp::Write(p, s))
        }
        ("file_exists", [Str(p), Env(env)]) => cx.run.host.file(cx.using(), env, FileOp::Exists(p)),
        ("remove_file", [Str(p), Env(env)]) => cx.run.host.file(cx.using(), env, FileOp::Remove(p)),
        ("make_dir", [Str(p), Env(env)]) => cx.run.host.file(cx.using(), env, FileOp::MakeDir(p)),
        ("list_dir", [Str(p), Env(env)]) => cx.run.host.file(cx.using(), env, FileOp::ListDir(p)),
        ("glob", [Str(p), Env(env)]) => cx.run.host.file(cx.using(), env, FileOp::Glob(p)),

        // 15.12. Masked here, so that no log can keep a copy that is not.
        ("log", [Str(s)]) => {
            cx.log(&cx.run.secrets.mask(s));
            Ok(Value::Void)
        }

        // 15.13, chance.
        ("uuid", []) => text(uuid()),
        ("random_string", [Num(n)]) => match n.to_bigint() {
            Some(_) if !n.is_negative() => text(random_string(index(n, usize::MAX))),
            _ => Err(domain("random_string takes a non-negative integer length")),
        },
        ("backoff_jitter", [Array(delays)]) => {
            let mut jittered = Vec::new();
            for delay in delays.iter() {
                let Num(delay) = delay else {
                    return Err(domain("backoff_jitter takes an array of numbers"));
                };
                let delay = non_negative(name, "delay", delay)?;
                // 53 bits, as many as a double holds.
                let part = (u64::from_ne_bytes(random_bytes()) >> 11) as f64 / (1_u64 << 53) as f64;
                jittered.push(delay * part);
            }
            representable(name, jittered.into_iter())
        }
        _ => Err(Failure::runtime(
            ErrorCode::RuntimeCast,
            format!(
                "invalid builtin call: '{name}' with {} arguments",
                arguments.len()
            ),
        )
        .into()),
    }
}

/// An index or a length, cut to a whole number and kept within 0 and a
/// limit, so that taking a part never fails (spec 15.3, 15.4).
fn index(n: &Number, limit: usize) -> usize {
    if n.is_negative() {
        return 0;
    }
    let whole = Number::new(n.truncate(), 0);
    whole.to_usize().map_or(limit, |n| n.min(limit))
}

fn place(at: Option<usize>) -> Value {
    at.map_or(Value::int(-1), count)
}

fn slice(items: &[Value], from: usize, to: usize) -> Value {
    Value::Array(items.get(from..to).unwrap_or_default().into())
}

fn padding(s: &str, width: &Number, fill: &str) -> String {
    let missing = index(width, usize::MAX).saturating_sub(s.chars().count());
    fill.chars().cycle().take(missing).collect()
}

fn regex(pattern: &str) -> Result<Regex, Failure> {
    Regex::new(pattern).map_err(|why| Failure::runtime(ErrorCode::RuntimeRegex, why))
}

fn find<'a>(map: &'a Map, key: &Value) -> Option<&'a Value> {
    map.get(&key.key()?)
}

/// The order of `sort` (spec 15.4), which the checker allows only of
/// numbers and strings.
fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.cmp(b),
        (Value::String(a), Value::String(b)) => a.cmp(b),
        _ => Ordering::Equal,
    }
}

fn each(cx: &Evaluator, items: &[Value], f: &Value) -> Evaluated<Vec<Value>> {
    items
        .iter()
        .map(|item| cx.apply(f, vec![item.clone()]))
        .collect()
}

fn is_true(cx: &Evaluator, f: &Value, item: &Value) -> Evaluated<bool> {
    let result = cx.apply(f, vec![item.clone()])?;
    Ok(matches!(result, Value::Bool(true)))
}

/// The place of the first item for which a predicate is `wanted`.
fn first_where(
    cx: &Evaluator,
    items: &[Value],
    f: &Value,
    wanted: bool,
) -> Evaluated<Option<usize>> {
    for (i, item) in items.iter().enumerate() {
        if is_true(cx, f, item)? == wanted {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

fn flat(items: &[Value]) -> Value {
    let inner = items.iter().filter_map(Value::as_array);
    inner.flatten().cloned().collect::<Vec<_>>().into()
}

fn with_keys(cx: &Evaluator, items: &[Value], f: &Value) -> Evaluated<Vec<(Value, Value)>> {
    let keys = each(cx, items, f)?;
    Ok(keys.into_iter().zip(items.iter().cloned()).collect())
}

fn without_keys(keyed: Vec<(Value, Value)>) -> Value {
    let items = keyed.into_iter().map(|(_, item)| item);
    items.collect::<Vec<_>>().into()
}

fn comes_no_later(cx: &Evaluator, comparing: &Value, a: &Value, b: &Value) -> Evaluated<bool> {
    let order = cx.apply(comparing, vec![a.clone(), b.clone()])?;
    Ok(order.as_number().is_none_or(|n| !n.is_positive()))
}

/// Sort by a comparison that may fail, which the sorts of the standard
/// library do not take.
fn merge_sort<T>(
    mut items: Vec<T>,
    no_later: &dyn Fn(&T, &T) -> Evaluated<bool>,
) -> Evaluated<Vec<T>> {
    if items.len() < 2 {
        return Ok(items);
    }
    let right = items.split_off(items.len() / 2);
    let mut left = VecDeque::from(merge_sort(items, no_later)?);
    let mut right = VecDeque::from(merge_sort(right, no_later)?);
    let mut merged = Vec::with_capacity(left.len() + right.len());
    while let (Some(a), Some(b)) = (left.front(), right.front()) {
        let next = if no_later(a, b)? {
            left.pop_front()
        } else {
            right.pop_front()
        };
        merged.extend(next);
    }
    merged.extend(left);
    merged.extend(right);
    Ok(merged)
}

/// Start a computation. It runs in a scope of its own, so that when it is
/// abandoned, what it started with `async` is cancelled with it, and none
/// is left running (spec 15.6, 8.7). What it started runs on when it ends
/// in any other way.
fn spawn(cx: &Evaluator, f: &Value) -> Handle {
    let site = Site::of(f);
    let f = f.clone();
    let code = cx.detached();
    let handle = cx.task.spawn(move |task| {
        let cx = code.attached(task);
        task.in_scope(|scope| {
            let result = cx.apply(&f, vec![]);
            if let Err(Stop::Abandoned(_)) = &result {
                for member in task.cancel_scope(scope)? {
                    cx.run.started.consumed(&member);
                }
            }
            result
        })
    });
    cx.run.started.add(site, &handle);
    handle
}

/// The handles in an array, all of them consumed by what was given it,
/// even if it fails before it gets to some.
fn consumed(cx: &Evaluator, items: &[Value]) -> Vec<Handle> {
    let handles = items.iter().filter_map(|item| match item {
        Value::Async(handle) => Some(handle.clone()),
        _ => None,
    });
    let handles: Vec<Handle> = handles.collect();
    handles.iter().for_each(|h| cx.run.started.consumed(h));
    handles
}

fn cancel_all(cx: &Evaluator, handles: &[Handle]) -> Evaluated<()> {
    handles.iter().try_for_each(|h| cx.task.cancel(h))
}

/// Wait for all, in the order they end, so that a failure is seen as soon
/// as it happens. The others are then cancelled, which stops the commands
/// they run (spec 15.6, 8.7).
fn all(cx: &Evaluator, handles: &[Handle]) -> Evaluated {
    let mut results: BTreeMap<usize, Value> = BTreeMap::new();
    let mut pending: Vec<(usize, Handle)> = handles.iter().cloned().enumerate().collect();
    while !pending.is_empty() {
        let waited: Vec<Handle> = pending.iter().map(|(_, h)| h.clone()).collect();
        let (i, result) = cx.task.first_of(&waited)?;
        let (place, _) = pending.remove(i);
        match result {
            Ok(value) => results.insert(place, value),
            Err(stop) => {
                cancel_all(cx, handles)?;
                return Err(stop);
            }
        };
    }
    Ok(results.into_values().collect::<Vec<_>>().into())
}

/// `try B finally F` (spec 6.9, 8.10): F runs once, whether B succeeds,
/// fails, or is abandoned.
fn ensure(cx: &Evaluator, body: &Value, clean_up: &Value) -> Evaluated {
    let result = cx.apply(body, vec![]);
    let cleaned = cx.apply(clean_up, vec![]);
    match (&result, cleaned) {
        // What abandoned the body still decides the outcome, so a failure
        // of the clean-up is only logged.
        (Err(Stop::Abandoned(_)), Err(Stop::Failed(failure))) => {
            let code = failure.code.map_or("E-RUNTIME", |c| c.text());
            let line = format!(
                "a finally block run after its body was abandoned failed with {code}: {}",
                failure.message()
            );
            cx.log(&cx.run.secrets.mask(&line));
        }
        // A failure of its own takes the place of the body's.
        (_, cleaned) => {
            cleaned?;
        }
    }
    result
}

fn is_finite(n: &Number) -> bool {
    n.to_f64().is_finite()
}

/// A wait, of at least a microsecond, so that a tiny one is still a wait.
fn duration(seconds: &Number) -> Duration {
    let time = Duration::try_from_secs_f64(seconds.to_f64()).unwrap_or(Duration::MAX);
    time.max(Duration::from_micros(1))
}

fn sleep(cx: &Evaluator, seconds: &Number) -> Evaluated<()> {
    if seconds.is_positive() {
        cx.task.sleep(duration(seconds))?;
    }
    Ok(())
}

/// A failure of waiting too long, of code 124 (spec 15.7).
fn waited_out(code: ErrorCode, message: String) -> Stop {
    Failure::new(Some(code), Value::error(Number::new(124, 0), message)).into()
}

fn non_negative(function: &str, what: &str, n: &Number) -> Evaluated<f64> {
    if is_finite(n) && !n.is_negative() {
        return Ok(n.to_f64());
    }
    Err(domain(format!(
        "{function} takes a finite, non-negative {what}, not {}",
        n.fixed()
    )))
}

/// A count of attempts, bounded (spec 15.7) so that no strategy is longer
/// than can be made in reasonable time.
fn attempts(function: &str, n: &Number) -> Evaluated<usize> {
    const MOST: usize = 1_000_000;
    if !n.is_integer() || n.is_negative() {
        return Err(domain(format!(
            "{function} takes a count that is a non-negative integer, not {}",
            n.fixed()
        )));
    }
    match n.to_usize() {
        Some(n) if n <= MOST => Ok(n),
        _ => Err(domain(format!(
            "{function} takes a count of at most {MOST}, not {}",
            n.fixed()
        ))),
    }
}

/// The delays of a strategy. One that grows past what a double holds is
/// refused rather than written as the largest.
fn representable(function: &str, delays: impl Iterator<Item = f64>) -> Evaluated {
    let delays = delays.map(|d| Number::from_f64(d).map(Value::from));
    let delays: Option<Vec<Value>> = delays.collect();
    delays.map(Value::from).ok_or_else(|| {
        domain(format!(
            "{function} grows beyond a representable delay; cap it with a smaller count"
        ))
    })
}

/// The delays before each further attempt, all of them checked before the
/// first: whether a strategy is refused does not depend on how the
/// attempts go.
fn delays_of(function: &str, delays: &[Value]) -> Evaluated<Vec<Number>> {
    let check = |delay: &Value| match delay {
        Value::Number(d) if is_finite(d) && !d.is_negative() => Ok(d.clone()),
        Value::Number(d) => Err(domain(format!(
            "{function} takes delays that are finite and non-negative, not {}",
            d.fixed()
        ))),
        _ => Err(domain(format!("{function} takes an array of numbers"))),
    };
    delays.iter().map(check).collect()
}

fn retry(cx: &Evaluator, delays: Vec<Number>, when: Option<&Value>, body: &Value) -> Evaluated {
    for (i, delay) in delays.iter().enumerate() {
        let stop = match cx.apply(body, vec![]) {
            Ok(value) => return Ok(value),
            Err(stop) => stop,
        };
        let failure = stop.caught()?;
        if let Some(when) = when
            && !is_true(cx, when, &failure.error)?
        {
            return Err(failure.into());
        }
        let code = match &failure.error {
            Value::Record(fields) => fields.get("code").and_then(Value::as_number),
            _ => None,
        };
        cx.log(&format!(
            "retry: attempt {} of {} failed with code {}; retrying in {}s",
            i + 1,
            delays.len() + 1,
            code.map_or("?".into(), Number::fixed),
            delay.fixed()
        ));
        sleep(cx, delay)?;
    }
    // The last failure is as it was, its code and so the exit code too.
    cx.apply(body, vec![])
}

fn until(cx: &Evaluator, delays: Vec<Number>, done: &Value, body: &Value) -> Evaluated {
    let total = delays.len() + 1;
    let mut delays = delays.iter();
    for check in 1.. {
        let value = cx.apply(body, vec![])?;
        if is_true(cx, done, &value)? {
            return Ok(value);
        }
        let Some(delay) = delays.next() else {
            let last = crate::events::summary(&value).to_string();
            return Err(waited_out(
                ErrorCode::RuntimeUntilExhausted,
                format!(
                    "condition not met after {total} checks; last value: {}",
                    cx.run.secrets.mask(&last)
                ),
            ));
        };
        cx.log(&format!(
            "until: check {check} of {total} not met; checking again in {}s",
            delay.fixed()
        ));
        sleep(cx, delay)?;
    }
    unreachable!("the delays end")
}

/// Base64 in either alphabet, with or without its padding (spec 15.8).
fn from_base64(s: &str) -> Option<Vec<u8>> {
    let standard = |c| match c {
        '-' => '+',
        '_' => '/',
        c => c,
    };
    let mut s: String = strip(s).chars().map(standard).collect();
    while !s.len().is_multiple_of(4) {
        s.push('=');
    }
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

fn read_env(cx: &Evaluator, name: &str) -> Result<Option<String>, Failure> {
    cx.run.host.read_env(&cx.run.secrets, name)
}

/// A random UUID, of version 4.
fn uuid() -> String {
    let mut bytes = random_bytes::<16>();
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let digits = hex(&bytes);
    [
        &digits[..8],
        &digits[8..12],
        &digits[12..16],
        &digits[16..20],
        &digits[20..],
    ]
    .join("-")
}

fn random_string(length: usize) -> String {
    const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    // Past the last multiple of 36, a byte would favour the first few.
    const USABLE: u8 = 252;
    let mut out = String::new();
    while out.len() < length {
        let bytes = random_bytes::<64>();
        let usable = bytes.iter().filter(|b| **b < USABLE);
        let chars = usable.map(|b| char::from(ALPHABET[usize::from(*b) % ALPHABET.len()]));
        out.extend(chars.take(length - out.len()));
    }
    out
}
