//! An example for every built-in, at least one for each way it can end.

use std::collections::BTreeSet;
use std::process::ExitCode;

use lask_check::builtins;
use lask_syntax::code::ErrorCode;
use lask_testing::table::Table;

mod common;

use common::{Mock, evaluate};

enum Ends {
    /// The value, as JSON.
    Is(&'static str),
    Fails(ErrorCode),
}

struct Example {
    builtin: &'static str,
    expression: &'static str,
    ends: Ends,
}

fn example(builtin: &'static str, expression: &'static str, ends: Ends) -> Example {
    Example {
        builtin,
        expression,
        ends,
    }
}

fn is(builtin: &'static str, expression: &'static str, value: &'static str) -> Example {
    example(builtin, expression, Ends::Is(value))
}

/// It is true: for a value that no text here can give.
fn holds(builtin: &'static str, expression: &'static str) -> Example {
    is(builtin, expression, "true")
}

fn fails(builtin: &'static str, expression: &'static str, code: ErrorCode) -> Example {
    example(builtin, expression, Ends::Fails(code))
}

/// The declarations an example may use.
const PRELUDE: &str = r#"m: Map<String, Number> = {b: 2, a: 1}
none: Array<Number> = []
no_strings: Array<String> = []
no_handles: Array<AsyncHandle<Number>> = []
unset = "LASK_IMPL_SPEC_SURELY_UNSET"
"#;

/// 1e303 as it is written.
const LONG_NUMBER: &str = "1000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";

fn examples() -> Vec<Example> {
    vec![
        // 15.2 numeric operations
        is("add", "add(1, 2)", "3"),
        holds("add", "add(-1.5, 0.5) == -1"),
        is("sub", "sub(1, 3)", "-2"),
        is("mul", "mul(-2, 3)", "-6"),
        is("div", "div(10, 4)", "2.5"),
        fails("div", "div(1, 0)", ErrorCode::RuntimeDivByZero),
        holds("add", "add(0.1, 0.2) == 0.1 + 0.2"),
        holds("mul", "mul(0.1, 3) == 0.1 * 3"),
        holds("div", "div(10, 3) == 10 / 3"),
        is("div", "div(10, 3)", "3.333333333333333333333333333333333"),
        fails(
            "mul",
            r#"mul(to_number("1e308"), 10)"#,
            ErrorCode::RuntimeValue,
        ),
        fails(
            "add",
            r#"add(to_number("1.7e308"), to_number("1e308"))"#,
            ErrorCode::RuntimeValue,
        ),
        fails(
            "sub",
            r#"sub(0, to_number("1.7e308")) - to_number("1e308")"#,
            ErrorCode::RuntimeValue,
        ),
        fails(
            "div",
            r#"div(to_number("1e308"), 0.1)"#,
            ErrorCode::RuntimeValue,
        ),
        fails(
            "sum",
            r#"sum([to_number("1e308"), to_number("1e308")])"#,
            ErrorCode::RuntimeValue,
        ),
        is(
            "mul",
            r#"mul(to_number("1e-200"), to_number("1e-200"))"#,
            "0",
        ),
        is("mul", r#"mul(to_number("1e300"), 1000)"#, LONG_NUMBER),
        is("mod", "mod(7, 3)", "1"),
        is("mod", "mod(7.5, 2)", "1.5"),
        fails("mod", "mod(1, 0)", ErrorCode::RuntimeDivByZero),
        is("mod", "mod(0 - 7, 3)", "2"),
        is("mod", "mod(7, 0 - 3)", "-2"),
        is("mod", "mod(12345678901234567891, 10)", "1"),
        is("mod", "mod(9007199254740993, 2)", "1"),
        is("mod", "mod(0.3, 0.1)", "0"),
        is(
            "mod",
            "mod(1000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000, 7)",
            "1",
        ),
        is("is_integer", "is_integer(3)", "true"),
        is("is_integer", "is_integer(3.0)", "true"),
        is("is_integer", "is_integer(0 - 2)", "true"),
        is("is_integer", "is_integer(2.5)", "false"),
        is(
            "is_integer",
            "is_integer(1000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000)",
            "true",
        ),
        is("is_integer", "is_integer(9007199254740993.5)", "false"),
        is("abs", "abs(-3.5)", "3.5"),
        is("abs", "abs(0)", "0"),
        is("floor", "floor(-1.5)", "-2"),
        is("floor", "floor(2)", "2"),
        is("ceil", "ceil(-1.5)", "-1"),
        is("ceil", "ceil(1.2)", "2"),
        is("round", "round(2.4)", "2"),
        is("round", "round(-2.6)", "-3"),
        is("min", "min(1, -1)", "-1"),
        is("max", "max(1, -1)", "1"),
        is("sum", "sum([1, 2, 3])", "6"),
        is("sum", "sum(none)", "0"),
        is("pow", "pow(2, 10)", "1024"),
        is("pow", "pow(0, 0)", "1"),
        is("pow", "pow(2, -1)", "0.5"),
        is("pow", "pow(4, 0.5)", "2"),
        is("pow", "pow(-2, 3)", "-8"),
        fails("pow", "pow(-8, 0.5)", ErrorCode::RuntimeValue),
        fails("pow", "pow(0, -1)", ErrorCode::RuntimeValue),
        is("sqrt", "sqrt(16)", "4"),
        is("round", "round(2.5)", "2"),
        is("round", "round(3.5)", "4"),
        is("round", "round(2.5000000000000001)", "3"),
        is("pow", "pow(1.1, 30)", "17.449402268886407318558803753801"),
        is("pow", "pow(9007199254740993, 1)", "9007199254740993"),
        is("pow", "pow(3, -1)", "0.3333333333333333333333333333333333"),
        is("pow", "pow(2, 0.5)", "1.414213562373095048801688724209698"),
        is("pow", "pow(16, 0.25)", "2"),
        is("pow", "pow(10, 0.3)", "1.995262314968879601352455396739536"),
        is("pow", "pow(0.5, 1100)", "0"),
        fails("pow", "pow(2, 1100)", ErrorCode::RuntimeValue),
        is("sqrt", "sqrt(0.0625)", "0.25"),
        is("sqrt", "sqrt(2)", "1.414213562373095048801688724209698"),
        holds("sqrt", "sqrt(2) == pow(2, 0.5)"),
        fails("sqrt", "sqrt(-1)", ErrorCode::RuntimeValue),
        is("clamp", "clamp(5, 1, 3)", "3"),
        is("clamp", "clamp(0, 1, 3)", "1"),
        is("clamp", "clamp(2, 1, 3)", "2"),
        fails("clamp", "clamp(2, 3, 1)", ErrorCode::RuntimeValue),
        // 15.3 string operations: code points, not bytes or graphemes
        is("length", r#"length("é👍")"#, "2"),
        is("length", r#"length("")"#, "0"),
        is("concat", r#"concat("a", "")"#, r#""a""#),
        is("concat", r#"concat("é", "👍")"#, r#""é👍""#),
        is("trim", r#"trim("\t a b \n")"#, r#""a b""#),
        is("to_lower", r#"to_lower("ÄbC")"#, r#""äbc""#),
        is("to_upper", r#"to_upper("äbc")"#, r#""ÄBC""#),
        is("split", r#"split("a,b,", ",")"#, r#"["a","b",""]"#),
        is("split", r#"split("abc", "")"#, r#"["a","b","c"]"#),
        is("split", r#"split("", "")"#, "[]"),
        is("split", r#"split("é👍", "")"#, r#"["é","👍"]"#),
        is("join", r#"join(["a", "b"], ", ")"#, r#""a, b""#),
        is("join", r#"join(no_strings, ",")"#, r#""""#),
        is("join", r#"join(["a", "b"], "")"#, r#""ab""#),
        is("replace", r#"replace("aaa", "a", "b")"#, r#""bbb""#),
        is("contains", r#"contains("abc", "bc")"#, "true"),
        is("contains", r#"contains("abc", "")"#, "true"),
        is("contains", r#"contains("", "a")"#, "false"),
        is("starts_with", r#"starts_with("abc", "ab")"#, "true"),
        is("starts_with", r#"starts_with("abc", "")"#, "true"),
        is("ends_with", r#"ends_with("abc", "bc")"#, "true"),
        is("ends_with", r#"ends_with("", "")"#, "true"),
        is("index_of", r#"index_of("héllo", "l")"#, "2"),
        is("index_of", r#"index_of("👍a", "a")"#, "1"),
        is("index_of", r#"index_of("abc", "")"#, "0"),
        is("index_of", r#"index_of("abc", "x")"#, "-1"),
        is("substring", r#"substring("héllo", 1, 3)"#, r#""él""#),
        is("substring", r#"substring("héllo", -3, 2)"#, r#""hé""#),
        is("substring", r#"substring("abc", 2, 1)"#, r#""""#),
        is("substring", r#"substring("abc", 1, 99)"#, r#""bc""#),
        is("substring", r#"substring("abc", 0.9, 2.9)"#, r#""ab""#),
        is("substring", r#"substring("👍a", 0, 1)"#, r#""👍""#),
        is("pad_start", r#"pad_start("5", 3, "0")"#, r#""005""#),
        is("pad_start", r#"pad_start("5", 4, "ab")"#, r#""aba5""#),
        is("pad_start", r#"pad_start("é", 3, "👍")"#, r#""👍👍é""#),
        is("pad_start", r#"pad_start("abc", 2, "x")"#, r#""abc""#),
        is("pad_start", r#"pad_start("a", 3, "")"#, r#""a""#),
        is("pad_end", r#"pad_end("a", 4, "xy")"#, r#""axyx""#),
        is("pad_end", r#"pad_end("abc", -1, "x")"#, r#""abc""#),
        is("repeat", r#"repeat("ab", 2)"#, r#""abab""#),
        is("repeat", r#"repeat("ab", 2.7)"#, r#""abab""#),
        is("repeat", r#"repeat("ab", -1)"#, r#""""#),
        is("repeat", r#"repeat("", 5)"#, r#""""#),
        is("lines", r#"lines("a\r\nb\n")"#, r#"["a","b"]"#),
        is("lines", r#"lines("a\n\nb")"#, r#"["a","","b"]"#),
        is("lines", r#"lines("")"#, "[]"),
        is("lines", r#"lines("\n")"#, r#"[""]"#),
        is("to_string", "to_string(3.0)", r#""3""#),
        is("to_string", "to_string(-0.5)", r#""-0.5""#),
        is("to_string", "to_string(true)", r#""true""#),
        is("to_string", r#"to_string("s")"#, r#""s""#),
        fails(
            "to_string",
            r#"to_string(from_json("null"))"#,
            ErrorCode::RuntimeValue,
        ),
        fails(
            "to_string",
            r#"to_string(from_json("[1]"))"#,
            ErrorCode::RuntimeValue,
        ),
        is("to_number", r#"to_number(" 1.5e2 ")"#, "150"),
        is("to_number", r#"to_number("-0")"#, "0"),
        fails("to_number", r#"to_number("")"#, ErrorCode::IoDataDecode),
        fails("to_number", r#"to_number("01")"#, ErrorCode::IoDataDecode),
        fails("to_number", r#"to_number("+1")"#, ErrorCode::IoDataDecode),
        fails("to_number", r#"to_number(".5")"#, ErrorCode::IoDataDecode),
        fails("to_number", r#"to_number("1.")"#, ErrorCode::IoDataDecode),
        fails("to_number", r#"to_number("0x10")"#, ErrorCode::IoDataDecode),
        fails("to_number", r#"to_number("NaN")"#, ErrorCode::IoDataDecode),
        fails(
            "to_number",
            r#"to_number("1e1000000000")"#,
            ErrorCode::IoDataDecode,
        ),
        fails(
            "to_number",
            r#"to_number("-1e309")"#,
            ErrorCode::IoDataDecode,
        ),
        is("to_number", r#"to_number("1e-1000000000")"#, "0"),
        is("regex_test", r#"regex_test("a1", '\d')"#, "true"),
        is("regex_test", r#"regex_test("a1", "[[:digit:]]")"#, "true"),
        is("regex_test", r#"regex_test("abc", "^b")"#, "false"),
        fails(
            "regex_test",
            r#"regex_test("a", "(")"#,
            ErrorCode::RuntimeRegex,
        ),
        is("regex_test", r#"regex_test("1\nx", "^[0-9]+$")"#, "true"),
        is(
            "regex_full_test",
            r#"regex_full_test("v1.2", 'v\d+\.\d+')"#,
            "true",
        ),
        is(
            "regex_full_test",
            r#"regex_full_test("v1.2-x", 'v\d+\.\d+')"#,
            "false",
        ),
        is(
            "regex_full_test",
            r#"regex_full_test("1\nx", "^[0-9]+$")"#,
            "false",
        ),
        is(
            "regex_full_test",
            r#"regex_full_test("ab", "a|ab")"#,
            "true",
        ),
        is("regex_full_test", r#"regex_full_test("", "a*")"#, "true"),
        fails(
            "regex_full_test",
            r#"regex_full_test("a", "(")"#,
            ErrorCode::RuntimeRegex,
        ),
        is("regex_match", r#"regex_match("ab", "a|ab")"#, r#"["ab"]"#),
        is("regex_match", r#"regex_match("x", "(a)?x")"#, r#"["x",""]"#),
        is(
            "regex_match",
            r#"regex_match("abc", "(x)|(b)")"#,
            r#"["b","","b"]"#,
        ),
        is("regex_match", r#"regex_match("abc", "z")"#, "[]"),
        is(
            "regex_replace",
            r#"regex_replace("abc", "(b)", "[$1$$]")"#,
            r#""a[b$]c""#,
        ),
        is(
            "regex_replace",
            r##"regex_replace("a1b22", '\d+', "#")"##,
            r#""a#b#""#,
        ),
        is(
            "regex_replace",
            r#"regex_replace("abc", "x*", "-")"#,
            r#""-a-b-c-""#,
        ),
        // 15.4 arrays, maps and records
        is("map", r"map([1, 2], \(x: Number) -> x * 2)", "[2,4]"),
        is("map", r"map(none, \(x: Number) -> x * 2)", "[]"),
        is(
            "filter",
            r"filter([1, 2, 3], \(x: Number) -> x > 1)",
            "[2,3]",
        ),
        is(
            "reduce",
            r#"reduce(["a", "b"], "", \(acc: String, x: String) -> concat(acc, x))"#,
            r#""ab""#,
        ),
        is(
            "reduce",
            r"reduce(none, 7, \(acc: Number, x: Number) -> acc + x)",
            "7",
        ),
        is(
            "for_each",
            r"for_each([1], \(x: Number) -> x)",
            r#"{"$type":"Void"}"#,
        ),
        is("append", "append([1], 2)", "[1,2]"),
        is("append", "append(none, 2)", "[2]"),
        is("concat_array", "concat_array([1], [2, 3])", "[1,2,3]"),
        is("get", r#"get(m, "a")"#, "1"),
        fails("get", r#"get(m, "z")"#, ErrorCode::RuntimeAccess),
        is("has_key", r#"has_key(m, "a")"#, "true"),
        is("has_key", r#"has_key(m, "")"#, "false"),
        is("keys", "keys(m)", r#"["a","b"]"#),
        is("values", "values(m)", "[1,2]"),
        is("size", "size([1, 2])", "2"),
        is("size", "size(none)", "0"),
        is("is_empty", "is_empty(none)", "true"),
        is("is_empty", "is_empty([0])", "false"),
        is("first", "first([1, 2])", "1"),
        fails("first", "first(none)", ErrorCode::RuntimeAccess),
        is("last", "last([1, 2])", "2"),
        fails("last", "last(none)", ErrorCode::RuntimeAccess),
        is("slice", "slice([1, 2, 3], 1, 2)", "[2]"),
        is("slice", "slice([1, 2, 3], -1, 10)", "[1,2,3]"),
        is("slice", "slice([1, 2, 3], 2, 1)", "[]"),
        is("take", "take([1, 2], 5)", "[1,2]"),
        is("take", "take([1, 2], -1)", "[]"),
        is("drop", "drop([1, 2], -1)", "[1,2]"),
        is("drop", "drop([1, 2], 5)", "[]"),
        is("reverse", "reverse([1, 2, 3])", "[3,2,1]"),
        is("reverse", "reverse(none)", "[]"),
        is("sort", "sort([3, -1, 2])", "[-1,2,3]"),
        is(
            "sort",
            r#"sort(["b", "a", "B", "é"])"#,
            r#"["B","a","b","é"]"#,
        ),
        is("sort", "sort(none)", "[]"),
        is(
            "sort_by",
            r#"map(sort_by([{n: 2, k: "a"}, {n: 1, k: "b"}, {n: 2, k: "c"}], \(r: Record<n: Number, k: String>) -> r.n), \(r: Record<n: Number, k: String>) -> r.k)"#,
            r#"["b","a","c"]"#,
        ),
        is(
            "compare",
            r#"[compare(1, 2), compare("b", "a"), compare(3, 3)]"#,
            "[-1,1,0]",
        ),
        is("contains_array", "contains_array([[1], [2]], [2])", "true"),
        is("contains_array", "contains_array(none, 1)", "false"),
        is("index_of_array", "index_of_array([1, 2, 1], 1)", "0"),
        is("index_of_array", "index_of_array([1, 2], 3)", "-1"),
        is("find", r"find([1, 0], \(x: Number) -> 1 / x > 0)", "1"),
        is("find", r"find([1, 2], \(x: Number) -> x > 5)", "null"),
        is(
            "find_index",
            r"find_index([5, 6], \(x: Number) -> x > 5)",
            "1",
        ),
        is(
            "find_index",
            r"find_index([1, 2], \(x: Number) -> x > 5)",
            "-1",
        ),
        is("every", r"every(none, \(x: Number) -> false)", "true"),
        is(
            "every",
            r"every([1, 0], \(x: Number) -> 1 / x < 0)",
            "false",
        ),
        is("any", r"any(none, \(x: Number) -> true)", "false"),
        is("any", r"any([1, 0], \(x: Number) -> 1 / x > 0)", "true"),
        is("flatten", "flatten([[1], [2, 3]])", "[1,2,3]"),
        is("flatten", "flatten([[[1]]])", "[[1]]"),
        is(
            "flat_map",
            r"flat_map([1, 2], \(x: Number) -> [x, x])",
            "[1,1,2,2]",
        ),
        is(
            "zip",
            r#"zip([1, 2, 3], ["a"])"#,
            r#"[{"first":1,"second":"a"}]"#,
        ),
        is("zip", "zip(none, [1])", "[]"),
        is("unique", "unique([1, 1, 2, 1])", "[1,2]"),
        is("unique", "unique([[1], [1]])", "[[1]]"),
        is("range", "range(-2, 1)", "[-2,-1,0]"),
        is("range", "range(3, 1)", "[]"),
        fails("range", "range(0.5, 2)", ErrorCode::RuntimeValue),
        is(
            "enumerate",
            r#"enumerate(["a"])"#,
            r#"[{"index":0,"value":"a"}]"#,
        ),
        is("set", r#"set(m, "a", 9)"#, r#"{"a":9,"b":2}"#),
        is("set", r#"set(m, "c", 3)"#, r#"{"a":1,"b":2,"c":3}"#),
        holds(
            "set",
            r#"do {
  n = set(m, "a", 9)
  get(m, "a") == 1
}"#,
        ),
        is("remove", r#"remove(m, "a")"#, r#"{"b":2}"#),
        is("remove", r#"remove(m, "z")"#, r#"{"a":1,"b":2}"#),
        is("merge", r#"merge(m, set(m, "a", 5))"#, r#"{"a":5,"b":2}"#),
        is("get_or", r#"get_or(m, "z", 0)"#, "0"),
        is("get_or", r#"get_or(m, "a", 0)"#, "1"),
        is(
            "entries",
            "entries(m)",
            r#"[{"key":"a","value":1},{"key":"b","value":2}]"#,
        ),
        is(
            "from_entries",
            r#"from_entries([{key: "a", value: 1}, {key: "a", value: 2}])"#,
            r#"{"a":2}"#,
        ),
        holds("from_entries", "from_entries(entries(m)) == m"),
        is(
            "map_values",
            r"map_values(m, \(v: Number) -> v * 10)",
            r#"{"a":10,"b":20}"#,
        ),
        // 15.5 command execution (a mock runner: no process is started)
        is("run", r#"run(#local, "echo hi").stdout"#, r#""hi\n""#),
        is("run", r#"run(#local, "boom").code"#, "7"),
        fails(
            "run",
            r#"run(#local, "unreachable")"#,
            ErrorCode::IoEnvResolve,
        ),
        holds("runnable", "runnable(#local) == #local"),
        is(
            "runnable",
            r#"to_json(runnable(#alpine:3.20, memory = "1g"))"#,
            r#""{\"$type\":\"Runnable\",\"kind\":\"docker\",\"params\":{\"image\":\"alpine:3.20\",\"memory\":\"1g\"}}""#,
        ),
        is("shell_quote", r#"shell_quote("it's")"#, r#""'it'\\''s'""#),
        is("shell_quote", r#"shell_quote("")"#, r#""''""#),
        is(
            "with_container",
            r#"with_container(#local, \(s) -> run(s, "echo a").stdout)"#,
            r#""a\n""#,
        ),
        // 15.6 parallel and asynchronous helpers
        is("spawn", r"await spawn(\() -> 1)", "1"),
        is("all", r"all([spawn(\() -> 1), spawn(\() -> 2)])", "[1,2]"),
        is("all", "all(no_handles)", "[]"),
        is("race", r"race([spawn(\() -> 1)])", "1"),
        fails("race", "race(no_handles)", ErrorCode::RuntimeValue),
        // 15.7 error handling, retrying and waiting
        is(
            "recover",
            r#"recover(\(): Number -> fail(error(2, "x")), \(e: Error) -> e.code)"#,
            "2",
        ),
        is("recover", r"recover(\() -> 1, \(e: Error) -> 0)", "1"),
        is(
            "fail",
            r#"try { fail(error(5, "boom")) } catch (e) { e.message }"#,
            r#""boom""#,
        ),
        is("error", r#"error(1, "m")"#, r#"{"code":1,"message":"m"}"#),
        is("retry", r"retry([0, 0], \() -> 1)", "1"),
        is(
            "retry",
            r#"try { retry([0], \(): Number -> fail(error(3, "x"))) } catch (e) { e.code }"#,
            "3",
        ),
        fails("retry", r"retry([-1], \() -> 1)", ErrorCode::RuntimeValue),
        is(
            "retry_if",
            r#"try { retry_if([0, 0], \(e: Error) -> false, \(): Number -> fail(error(4, "y"))) } catch (e) { e.code }"#,
            "4",
        ),
        is(
            "until",
            r"until([0], \(v: Number) -> v == 1, \() -> 1)",
            "1",
        ),
        fails(
            "until",
            r"until([0], \(v: Number) -> v == 2, \() -> 1)",
            ErrorCode::RuntimeUntilExhausted,
        ),
        is("timeout", r"timeout(5, \() -> 2)", "2"),
        fails("timeout", r"timeout(0, \() -> 1)", ErrorCode::RuntimeValue),
        fails(
            "timeout",
            r#"timeout(0.05, \() -> run(#local, "hang"))"#,
            ErrorCode::RuntimeTimeout,
        ),
        is("backoff_fixed", "backoff_fixed(2, 3)", "[2,2,2]"),
        is("backoff_fixed", "backoff_fixed(2, 0)", "[]"),
        fails(
            "backoff_fixed",
            "backoff_fixed(-1, 1)",
            ErrorCode::RuntimeValue,
        ),
        fails(
            "backoff_fixed",
            "backoff_fixed(1, 1.5)",
            ErrorCode::RuntimeValue,
        ),
        is("backoff_linear", "backoff_linear(1, 2, 3)", "[1,3,5]"),
        is(
            "backoff_exponential",
            "backoff_exponential(1, 2, 4)",
            "[1,2,4,8]",
        ),
        fails(
            "backoff_exponential",
            "backoff_exponential(1, 10, 400)",
            ErrorCode::RuntimeValue,
        ),
        // 15.8 serialization and type migration
        is(
            "to_json",
            "to_json({b: 1, a: [true, null]})",
            r#""{\"a\":[true,null],\"b\":1}""#,
        ),
        is("to_json", r#"to_json("é\u{1}\"")"#, r#""\"é\\u0001\\\"\"""#),
        is("from_json", r#"from_json(" 1 ")"#, "1"),
        is("to_json", "to_json(1.5 - 0.5)", r#""1""#),
        is("encode", r#"encode(1.5 - 0.5, "yaml")"#, r#""1\n""#),
        fails("from_json", r#"from_json("")"#, ErrorCode::IoDataDecode),
        fails(
            "from_json",
            r#"from_json("{\"a\": [1e1000000000]}")"#,
            ErrorCode::IoDataDecode,
        ),
        fails(
            "decode",
            r#"decode("a: 1e400", "yaml")"#,
            ErrorCode::IoDataDecode,
        ),
        fails(
            "decode",
            r#"decode("a = inf", "toml")"#,
            ErrorCode::IoDataDecode,
        ),
        is("decode", r#"decode("a = 0.1", "toml")"#, r#"{"a":0.1}"#),
        is("encode", r#"encode({a: 1}, "json")"#, r#""{\"a\":1}""#),
        is(
            "encode",
            r#"encode({b: [1, true], a: null}, "yaml")"#,
            r#""a: null\nb:\n- 1\n- true\n""#,
        ),
        is("encode", r#"encode({a: 1}, "toml")"#, r#""a = 1\n""#),
        is(
            "encode",
            r#"encode({a: "x y"}, "dotenv")"#,
            r#""a='x y'\n""#,
        ),
        fails("encode", r#"encode(1, "toml")"#, ErrorCode::RuntimeValue),
        fails(
            "encode",
            r#"encode({a: 1}, "dotenv")"#,
            ErrorCode::RuntimeValue,
        ),
        fails(
            "encode",
            r#"encode([{a: "1"}, {b: "2"}], "csv")"#,
            ErrorCode::RuntimeValue,
        ),
        fails(
            "encode",
            r#"encode({a: 1}, "xml")"#,
            ErrorCode::IoDataDecode,
        ),
        is(
            "decode",
            r#"decode("a,b\n1,2\n", "csv")"#,
            r#"[{"a":"1","b":"2"}]"#,
        ),
        is(
            "decode",
            r#"decode("x = 1\nd = 1979-05-27\n", "toml")"#,
            r#"{"d":"1979-05-27","x":1}"#,
        ),
        is(
            "decode",
            r#"decode("- 1\n- yes\n- null\n", "yaml")"#,
            "[1,true,null]",
        ),
        is(
            "decode",
            r#"decode("A=b=c\n# x\nB='z'\n", "dotenv")"#,
            r#"{"A":"b=c","B":"z"}"#,
        ),
        fails("decode", r#"decode("{", "json")"#, ErrorCode::IoDataDecode),
        fails("decode", r#"decode("{}", "xml")"#, ErrorCode::IoDataDecode),
        holds(
            "cast",
            r#"do {
  r: Map<String, Number> = cast(from_json("{\"a\": 1}"))
  get(r, "a") == 1
}"#,
        ),
        fails(
            "cast",
            r#"do {
  n: Number = cast(from_json("\"s\""))
  n
}"#,
            ErrorCode::RuntimeCast,
        ),
        is("base64_encode", r#"base64_encode("é")"#, r#""w6k=""#),
        is("base64_encode", r#"base64_encode("")"#, r#""""#),
        is("base64_decode", r#"base64_decode("aGk=")"#, r#""hi""#),
        is("base64_decode", r#"base64_decode("aGk")"#, r#""hi""#),
        is("base64_decode", r#"base64_decode("Pz8-")"#, r#""??>""#),
        fails(
            "base64_decode",
            r#"base64_decode("!!!")"#,
            ErrorCode::IoDataDecode,
        ),
        fails(
            "base64_decode",
            r#"base64_decode("/w==")"#,
            ErrorCode::IoDataDecode,
        ),
        is(
            "sha256",
            r#"sha256("abc")"#,
            r#""ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad""#,
        ),
        is(
            "sha256",
            r#"sha256("")"#,
            r#""e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855""#,
        ),
        is(
            "md5",
            r#"md5("abc")"#,
            r#""900150983cd24fb0d6963f7d28e17f72""#,
        ),
        is("md5", r#"md5("")"#, r#""d41d8cd98f00b204e9800998ecf8427e""#),
        // 15.9 environment access and secret marking
        holds("get_env", r#"length(get_env("PATH")) > 0"#),
        fails("get_env", "get_env(unset)", ErrorCode::RuntimeAccess),
        is("find_env", "find_env(unset)", "null"),
        holds("find_env", r#"find_env("PATH") == get_env("PATH")"#),
        is("has_env", "has_env(unset)", "false"),
        is("has_env", r#"has_env("PATH")"#, "true"),
        is(
            "get_env_or",
            r#"get_env_or(unset, "fallback")"#,
            r#""fallback""#,
        ),
        holds("get_env_or", r#"get_env_or("PATH", "") == get_env("PATH")"#),
        is(
            "mark_secret",
            r#"mark_secret("impl-spec-value")"#,
            r#""impl-spec-value""#,
        ),
        is("mark_secret", "mark_secret(null)", "null"),
        // 15.10 path operations: lexical and POSIX
        is("path_join", r#"path_join(["a", "/b", "c"])"#, r#""/b/c""#),
        is("path_join", r#"path_join(["a", "", "b"])"#, r#""a/b""#),
        is("path_join", "path_join(no_strings)", r#""""#),
        is("path_join", r#"path_join(["a/", "./b", ".."])"#, r#""a""#),
        is("dirname", r#"dirname("a/b/c")"#, r#""a/b""#),
        is("dirname", r#"dirname("abc")"#, r#"".""#),
        is("dirname", r#"dirname("/a")"#, r#""/""#),
        is("dirname", r#"dirname("a/")"#, r#"".""#),
        is("dirname", r#"dirname("/")"#, r#""/""#),
        is("dirname", r#"dirname("//")"#, r#""/""#),
        is("basename", r#"basename("a/b/c.txt")"#, r#""c.txt""#),
        is("basename", r#"basename("a/b/")"#, r#""b""#),
        is("basename", r#"basename("/")"#, r#""/""#),
        is("extname", r#"extname("a/b/c.tar.gz")"#, r#"".gz""#),
        is("extname", r#"extname(".env")"#, r#""""#),
        is("extname", r#"extname("a.b/c")"#, r#""""#),
        is("extname", r#"extname("a/.b.c")"#, r#"".c""#),
        is("extname", r#"extname("a.")"#, r#"".""#),
        is("extname", r#"extname("a/..")"#, r#""""#),
        is(
            "normalize_path",
            r#"normalize_path("/../a/./b//c/..")"#,
            r#""/a/b""#,
        ),
        is("normalize_path", r#"normalize_path("../a/..")"#, r#""..""#),
        is("normalize_path", r#"normalize_path("a/../..")"#, r#""..""#),
        is("normalize_path", r#"normalize_path("./a")"#, r#""a""#),
        is("normalize_path", r#"normalize_path("/..")"#, r#""/""#),
        is("is_absolute_path", r#"is_absolute_path("/a")"#, "true"),
        is("is_absolute_path", r#"is_absolute_path("a")"#, "false"),
        is("is_absolute_path", r#"is_absolute_path("")"#, "false"),
        // 15.11 filesystem (a mock: "greeting.txt" is the one file there is)
        is(
            "read_file",
            r#"read_file("greeting.txt", #local)"#,
            r#""hello\n""#,
        ),
        fails(
            "read_file",
            r#"read_file("missing.txt", #local)"#,
            ErrorCode::IoFs,
        ),
        is(
            "write_file",
            r#"write_file("out.txt", "x", #local)"#,
            r#"{"$type":"Void"}"#,
        ),
        is(
            "file_exists",
            r#"file_exists("greeting.txt", #local)"#,
            "true",
        ),
        is(
            "file_exists",
            r#"file_exists("missing.txt", #local)"#,
            "false",
        ),
        is(
            "remove_file",
            r#"remove_file("out.txt", #local)"#,
            r#"{"$type":"Void"}"#,
        ),
        is(
            "make_dir",
            r#"make_dir("d", #local)"#,
            r#"{"$type":"Void"}"#,
        ),
        is(
            "list_dir",
            r#"list_dir(".", #local)"#,
            r#"["a.txt","b.txt"]"#,
        ),
        is(
            "glob",
            r#"glob("src/*.lask", #local)"#,
            r#"["src/main.lask"]"#,
        ),
        // 15.12 diagnostic output
        is("log", r#"log("x")"#, r#"{"$type":"Void"}"#),
        // 15.13 nondeterministic functions
        holds(
            "uuid",
            r#"regex_test(uuid(), "^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")"#,
        ),
        holds("uuid", "uuid() != uuid()"),
        holds(
            "random_string",
            r#"regex_test(random_string(16), "^[0-9a-z]{16}$")"#,
        ),
        is("random_string", "random_string(0)", r#""""#),
        fails(
            "random_string",
            "random_string(-1)",
            ErrorCode::RuntimeValue,
        ),
        fails(
            "random_string",
            "random_string(1.5)",
            ErrorCode::RuntimeValue,
        ),
        holds(
            "backoff_jitter",
            r"every(zip(backoff_jitter([1, 2, 0]), [1, 2, 0]), \(p) -> p.first >= 0 && p.first <= p.second)",
        ),
        is("backoff_jitter", "backoff_jitter(none)", "[]"),
        fails(
            "backoff_jitter",
            "backoff_jitter([-1])",
            ErrorCode::RuntimeValue,
        ),
    ]
}

/// The built-in functions: all but `stdin`, which is a value.
fn functions() -> impl Iterator<Item = &'static str> {
    let all = builtins::all().keys().copied();
    all.filter(|b| *b != builtins::STDIN)
}

/// The names an expression mentions.
fn names(expression: &str) -> BTreeSet<&str> {
    let words = expression.split(|c: char| !c.is_alphanumeric() && c != '_');
    words.filter(|w| !w.is_empty()).collect()
}

fn check(example: &Example) {
    let src = format!("{PRELUDE}example() = {}\n", example.expression);
    let found = evaluate(&Mock::simple(), &src, "example");
    match example.ends {
        Ends::Is(value) => assert_eq!(found.unwrap(), value),
        Ends::Fails(code) => assert_eq!(found.unwrap_err().code, Some(code)),
    }
}

fn main() -> ExitCode {
    let mut table = Table::new();
    table.test("has an example for every built-in", || {
        let covered: BTreeSet<&str> = examples().iter().map(|e| e.builtin).collect();
        let missing = functions().filter(|b| !covered.contains(b));
        assert_eq!(missing.collect::<Vec<_>>(), [""; 0]);
    });
    table.test("names only built-ins", || {
        for example in examples() {
            let known = builtins::scheme(example.builtin).is_some();
            assert!(known, "{}", example.builtin);
        }
    });
    table.test("lists the same built-ins as the signatures do", || {
        assert!(functions().all(|b| builtins::scheme(b).is_some()));
    });
    table.test("calls the built-in each example is for", || {
        for example in examples() {
            let mentioned = names(example.expression).contains(example.builtin);
            assert!(mentioned, "{}", example.expression);
        }
    });
    for example in examples() {
        let expression = example.expression.replace('\n', " ");
        let name = format!("{}: {expression}", example.builtin);
        table.test(name, move || check(&example));
    }
    table.run()
}
