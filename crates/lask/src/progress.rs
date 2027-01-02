//! The progress of `lask sync` on standard error (spec 11.7), so that a
//! long pull does not look like a hang.
//!
//! On a terminal, what is being done is one line that is redrawn, and then
//! replaced by how it ended. Elsewhere there is a line when it starts and
//! when it ends, and one every half a minute between. With `--log-format
//! json` each is an event.

use std::io;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use lask_eval::events::timestamp;
use lask_syntax::json::Json;

use crate::common::{Common, integer, say, write};
use crate::table::seconds;

#[derive(Clone, Copy)]
enum Mode {
    /// The width of the terminal, and whether the marks are colored.
    Terminal(usize, bool),
    Lines,
    Json,
}

#[derive(Clone, Copy)]
pub struct Progress(Mode);

const ALIVE: Duration = Duration::from_secs(30);
const FRAME: Duration = Duration::from_millis(100);

impl Progress {
    pub fn new(common: &Common) -> Progress {
        let stderr = io::stderr();
        Progress(if common.log_json {
            Mode::Json
        } else if io::IsTerminal::is_terminal(&stderr) {
            let size = rustix::termios::tcgetwinsize(&stderr);
            let width = size.map_or(0, |size| size.ws_col.into());
            let width = if width > 20 { width } else { 80 };
            Mode::Terminal(width, common.colors(&stderr))
        } else {
            Mode::Lines
        })
    }

    /// A heading: `Modules`, `Images (10)`.
    pub fn section(self, title: &str) {
        match self.0 {
            Mode::Json => event([("event", "section"), ("title", title)].map(text)),
            _ => say(title),
        }
    }

    /// A line of its own, such as a warning.
    pub fn note(self, message: &str) {
        match self.0 {
            Mode::Json => event([("event", "note"), ("message", message)].map(text)),
            Mode::Lines => stamped(message),
            Mode::Terminal(..) => say(message),
        }
    }

    /// Begins something: what it is done to, its place among others like
    /// it, and what is done: `pulling`.
    pub fn start(
        self,
        kind: &'static str,
        place: Option<(usize, usize)>,
        label: &str,
        verb: &str,
    ) -> Item {
        let item = Arc::new(Doing {
            mode: self.0,
            kind,
            place,
            label: label.into(),
            verb: verb.into(),
            started: Instant::now(),
            detail: Mutex::default(),
        });
        match self.0 {
            Mode::Json => item.event(vec![text(("event", "start")), text(("verb", verb))]),
            Mode::Lines => stamped(&format!("{}{verb}", item.prefix())),
            Mode::Terminal(..) => {}
        }
        let period = match self.0 {
            Mode::Json => None,
            Mode::Lines => Some(ALIVE),
            Mode::Terminal(..) => Some(FRAME),
        };
        let ticking = period.map(|period| {
            let (stop, stopped) = channel::<()>();
            let item = item.clone();
            let thread = thread::spawn(move || {
                let mut frame = 0;
                if let Mode::Terminal(width, _) = item.mode {
                    item.draw(width, frame);
                }
                while stopped.recv_timeout(period) == Err(RecvTimeoutError::Timeout) {
                    frame += 1;
                    match item.mode {
                        Mode::Terminal(width, _) => item.draw(width, frame),
                        _ => stamped(&item.still()),
                    }
                }
            });
            (stop, thread)
        });
        Item {
            doing: item,
            ticking,
        }
    }
}

struct Doing {
    mode: Mode,
    kind: &'static str,
    place: Option<(usize, usize)>,
    label: String,
    verb: String,
    started: Instant,
    /// The latest that is known of it: `layers 4/9`.
    detail: Mutex<String>,
}

/// Something that is being done.
pub struct Item {
    doing: Arc<Doing>,
    ticking: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Item {
    pub fn update(&self, detail: &str) {
        let doing = &self.doing;
        let mut known = doing.detail.lock().unwrap_or_else(PoisonError::into_inner);
        let is_new = *known != *detail;
        *known = detail.into();
        if let (Mode::Json, true) = (doing.mode, is_new) {
            doing.event(vec![text(("event", "progress")), text(("detail", detail))]);
        }
    }

    /// Ends it, as done or failed, and gives how many seconds it took.
    pub fn finish(mut self, ok: bool, outcome: &str) -> f64 {
        if let Some((stop, thread)) = self.ticking.take() {
            drop(stop);
            let _ended = thread.join();
        }
        let doing = &self.doing;
        let took = doing.took();
        let shown = seconds(took);
        match doing.mode {
            Mode::Json => doing.event(vec![
                text(("event", "done")),
                ("ok", Json::Bool(ok)),
                text(("outcome", outcome)),
                ("seconds", number(took)),
            ]),
            Mode::Lines => stamped(&format!("{}{outcome} ({shown})", doing.prefix())),
            Mode::Terminal(width, color) => {
                let (code, mark) = if ok { (32, "✓") } else { (31, "✗") };
                let mark = match color {
                    true => format!("\x1b[{code}m{mark}\x1b[0m"),
                    false => mark.into(),
                };
                let line = fit(width, &format!("{}{outcome}  {shown}", doing.prefix()));
                redraw(&format!("{mark} {line}\n"));
            }
        }
        took
    }
}

impl Doing {
    fn took(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// `[4/10] node:20  `
    fn prefix(&self) -> String {
        let place = self
            .place
            .map_or(String::new(), |(i, n)| format!("[{i}/{n}] "));
        format!("{place}{}  ", self.label)
    }

    fn detail(&self) -> String {
        self.detail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn still(&self) -> String {
        let detail = match self.detail() {
            detail if detail.is_empty() => detail,
            detail => format!(", {detail}"),
        };
        let took = seconds(self.took());
        format!("{}still {} ({took}{detail})", self.prefix(), self.verb)
    }

    fn draw(&self, width: usize, frame: usize) {
        const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let detail = match self.detail() {
            detail if detail.is_empty() => detail,
            detail => format!("  {detail}"),
        };
        let took = seconds(self.took());
        let line = format!("{}{}{detail}  {took}", self.prefix(), self.verb);
        redraw(&format!("{} {}", SPINNER[frame % 10], fit(width, &line)));
    }

    fn event(&self, more: Vec<(&'static str, Json)>) {
        let mut fields = vec![text(("kind", self.kind)), text(("item", &self.label))];
        if let Some((index, total)) = self.place {
            fields.push(("index", integer(index as i64)));
            fields.push(("total", integer(total as i64)));
        }
        event(fields.into_iter().chain(more));
    }
}

fn text((key, value): (&'static str, &str)) -> (&'static str, Json) {
    (key, Json::string(value))
}

/// A time in JSON, to the millisecond.
pub fn number(seconds: f64) -> Json {
    let milliseconds = (seconds * 1000.0).round() as i64;
    Json::Number(lask_syntax::number::Number::new(milliseconds, -3))
}

/// Cuts a line to the terminal: one that wraps cannot be redrawn in place.
fn fit(width: usize, line: &str) -> String {
    if line.chars().count() <= width - 5 {
        return line.into();
    }
    let cut: String = line.chars().take(width - 6).collect();
    format!("{cut}…")
}

fn redraw(line: &str) {
    write(&mut io::stderr().lock(), &format!("\r\x1b[2K  {line}"));
}

fn stamped(line: &str) {
    say(&format!("{} {line}", timestamp(SystemTime::now())));
}

fn event(fields: impl IntoIterator<Item = (&'static str, Json)>) {
    let now = Json::string(timestamp(SystemTime::now()));
    let fields = [("timestamp", now)].into_iter().chain(fields);
    say(&Json::object(fields).to_string());
}
