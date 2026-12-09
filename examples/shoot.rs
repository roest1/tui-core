//! Screenshots of a tui-core program, with no terminal and no display.
//!
//!     cargo run --example shoot -- OUT_DIR SCENE...
//!
//! Runs the program on a pty, types at it, and writes what a terminal would be
//! showing as `OUT_DIR/<name>.html`. A browser turns that into a PNG and has
//! the fonts, the emoji and the picture decoding this would otherwise need.
//!
//! A scene is one instruction a line:
//!
//!     size 140 40        columns and rows; before `run`
//!     run github         start a program, found on PATH
//!     wait Branches      until the screen shows this text
//!     gone fetching      until it does not
//!     keys jj<cr>        type; <cr> <esc> <tab> <space> are keys
//!     shot branches      settle, then write branches.html and branches.txt
//!
//! The program gets this process's environment, so whoever calls this decides
//! what `HOME` and `gh` are. A step that does not happen in time fails the
//! scene and prints the screen: a picture of the wrong thing is worse than
//! none.
//!
//! `branches.txt` is the same screen as plain text, which is what a test can
//! compare and a review can read as a diff. A program that shows the time
//! reads `SHOTS_NOW`, an epoch second, so the text is the same on every run.
//!
//! The program also gets `SHOTS_CALLS`, a file of this scene's own. A stand-in
//! for something on the network appends a line for each thing it is asked, and
//! `<scene>.calls` then lists, under each shot, what was asked for the first
//! time on the way to it. A repeat is left out, so a screen that asks again on
//! a timer cannot make two runs differ.
//!
//! Cells are measured with `tui_core::width`, so the picture shows the layout
//! the crate believes in. It is NOT evidence about a real terminal: a glyph
//! wezterm draws wider than `width` says looks fine here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use tui_core::width::char_width;

const DEADLINE: Duration = Duration::from_secs(15);
/// No output for this long is a screen that has finished drawing.
const SETTLED: Duration = Duration::from_millis(400);
/// The cell, in pixels, as the probe is told.
const CELL: (usize, usize) = (10, 22);
const PAD: usize = 12;

type Rgb = [u8; 3];
/// rose-pine's text and base: what dotfiles' wezterm.lua opens with.
const FG: Rgb = [0xe0, 0xde, 0xf4];
const BG: Rgb = [0x19, 0x17, 0x24];
/// wezterm's own sixteen, which that file leaves alone on purpose.
const ANSI: [Rgb; 16] = [
    [0x00, 0x00, 0x00],
    [0xcc, 0x55, 0x55],
    [0x55, 0xcc, 0x55],
    [0xcd, 0xcd, 0x55],
    [0x54, 0x55, 0xcb],
    [0xcc, 0x55, 0xcc],
    [0x7a, 0xca, 0xca],
    [0xcc, 0xcc, 0xcc],
    [0x55, 0x55, 0x55],
    [0xff, 0x55, 0x55],
    [0x55, 0xff, 0x55],
    [0xff, 0xff, 0x55],
    [0x55, 0x55, 0xff],
    [0xff, 0x55, 0xff],
    [0x55, 0xff, 0xff],
    [0xff, 0xff, 0xff],
];

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(out) = args.next() else {
        eprintln!("shoot OUT_DIR SCENE...");
        return ExitCode::from(2);
    };
    let scenes: Vec<String> = args.collect();
    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("{out}: {e}");
        return ExitCode::FAILURE;
    }
    let mut failed = false;
    for scene in &scenes {
        if let Err(why) = play(Path::new(scene), Path::new(&out)) {
            eprintln!("{scene}:{why}");
            failed = true;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// One scene, top to bottom. An error starts with the line it happened on.
fn play(scene: &Path, out: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(scene).map_err(|e| format!(" {e}"))?;
    let mut size = (140u16, 40u16);
    let mut term: Option<Term> = None;
    let stem = scene.file_stem().unwrap_or_default().to_string_lossy();
    let mut calls = Calls::new(out, &stem);
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let step = match (verb, &mut term) {
            ("size", None) => rest
                .split_once(' ')
                .and_then(|(c, r)| Some((c.parse().ok()?, r.trim().parse().ok()?)))
                .map(|s| size = s)
                .ok_or_else(|| "size wants columns and rows".to_string()),
            ("run", None) => Term::open(rest, size, &calls.log)
                .map(|t| term = Some(t))
                .map_err(|e| format!("could not run {rest}: {e}")),
            ("wait", Some(t)) => t.until(line, |s| s.contains(rest)),
            ("gone", Some(t)) => t.until(line, |s| !s.contains(rest)),
            ("keys", Some(t)) => t.keys(rest),
            ("shot", Some(t)) => t.settle().and_then(|()| {
                let path = out.join(format!("{rest}.html"));
                std::fs::write(&path, t.grid.html(rest)).map_err(|e| e.to_string())?;
                std::fs::write(path.with_extension("txt"), t.grid.text())
                    .map_err(|e| e.to_string())?;
                calls.shot(rest);
                println!("{}", path.display());
                Ok(())
            }),
            _ => Err(format!("cannot {line:?} here")),
        };
        step.map_err(|why| format!("{}: {why}", n + 1))?;
    }
    drop(term);
    calls.write(out, &stem).map_err(|e| format!(" {e}"))
}

/// What a scene's stand-ins were asked, shot by shot.
struct Calls {
    /// Where they write: `SHOTS_CALLS` in the program's environment.
    log: PathBuf,
    seen: BTreeSet<String>,
    /// `(shot, what was first asked on the way to it)`.
    shots: Vec<(String, BTreeSet<String>)>,
}

impl Calls {
    fn new(out: &Path, stem: &str) -> Self {
        let log = out.join(format!(".{stem}.asked"));
        let _ = std::fs::remove_file(&log);
        Self {
            log,
            seen: BTreeSet::new(),
            shots: Vec::new(),
        }
    }

    fn shot(&mut self, name: &str) {
        let asked = std::fs::read_to_string(&self.log).unwrap_or_default();
        let new: BTreeSet<String> = asked
            .lines()
            .filter(|l| !self.seen.contains(*l))
            .map(str::to_string)
            .collect();
        self.seen.extend(new.iter().cloned());
        self.shots.push((name.to_string(), new));
    }

    /// `<scene>.calls`, if anything logged at all: an app with no stand-in
    /// gets no file rather than an empty one.
    fn write(&self, out: &Path, stem: &str) -> io::Result<()> {
        let logged = self.log.exists();
        let _ = std::fs::remove_file(&self.log);
        if !logged {
            return Ok(());
        }
        let mut text = String::new();
        for (name, new) in &self.shots {
            let _ = writeln!(text, "# {name}");
            for line in new {
                let _ = writeln!(text, "{line}");
            }
        }
        std::fs::write(out.join(format!("{stem}.calls")), text)
    }
}

// ─── The program, on a pty ───────────────────────────────────────────────

struct Term {
    master: File,
    child: Child,
    grid: Grid,
}

impl Term {
    fn open(line: &str, (cols, rows): (u16, u16), calls: &Path) -> io::Result<Self> {
        let mut words = line.split_whitespace();
        let program = words
            .next()
            .ok_or_else(|| io::Error::other("no program named"))?;
        let (mut master, mut slave) = (0, 0);
        let mut size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: cols * CELL.0 as u16,
            ws_ypixel: rows * CELL.1 as u16,
        };
        // SAFETY: two valid out-pointers and a valid size; the name and the
        // termios are optional and omitted.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        if opened != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `master` was just opened and is owned by nothing else. The
        // flag keeps it out of the child, which must hold only the slave.
        let master = unsafe {
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            File::from_raw_fd(master)
        };
        let mut command = Command::new(program);
        command
            .args(words)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("SHOTS_CALLS", calls);
        // SAFETY: `login_tty` is setsid, an ioctl, dup2 and close, which is
        // all that may safely run between fork and exec.
        unsafe {
            command.pre_exec(move || match libc::login_tty(slave) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            });
        }
        let child = command.spawn();
        // SAFETY: the parent's copy, which the child no longer needs open.
        unsafe { libc::close(slave) };
        Ok(Self {
            master,
            child: child?,
            grid: Grid::new(rows.into(), cols.into()),
        })
    }

    fn keys(&mut self, keys: &str) -> Result<(), String> {
        let mut typed = keys.to_string();
        for (name, byte) in [
            ("<cr>", "\r"),
            ("<esc>", "\x1b"),
            ("<tab>", "\t"),
            ("<space>", " "),
        ] {
            typed = typed.replace(name, byte);
        }
        // One at a time, settling between: a key sent while the last one's
        // screen is still arriving acts on whichever of the two is up.
        for c in typed.chars() {
            self.settle()?;
            self.master
                .write_all(c.to_string().as_bytes())
                .map_err(|e| format!("could not type {c:?}: {e}"))?;
        }
        Ok(())
    }

    /// Read for up to `wait`, answering what is asked. False if nothing came.
    fn pump(&mut self, wait: Duration) -> Result<bool, String> {
        let mut fds = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialised pollfd, count 1.
        if unsafe { libc::poll(&mut fds, 1, wait.as_millis() as i32) } <= 0 {
            return Ok(false);
        }
        let mut chunk = [0u8; 65536];
        // A pty reports the child's exit as an error rather than as an end.
        let n = self.master.read(&mut chunk).unwrap_or(0);
        self.grid.feed(&chunk[..n]);
        let reply = std::mem::take(&mut self.grid.reply);
        self.master
            .write_all(reply.as_bytes())
            .map_err(|e| format!("could not answer: {e}"))?;
        Ok(n > 0)
    }

    fn until(&mut self, what: &str, ready: impl Fn(&str) -> bool) -> Result<(), String> {
        let start = Instant::now();
        while !ready(&self.grid.text()) {
            let came = self.pump(Duration::from_millis(50))?;
            let gone = !came && !matches!(self.child.try_wait(), Ok(None));
            if gone || start.elapsed() > DEADLINE {
                let why = if gone { "it exited" } else { "never happened" };
                return Err(format!("{what:?}: {why}. On screen:\n{}", self.grid.text()));
            }
        }
        Ok(())
    }

    fn settle(&mut self) -> Result<(), String> {
        let start = Instant::now();
        while self.pump(SETTLED)? {
            if start.elapsed() > DEADLINE {
                return Err("the screen never stopped drawing".into());
            }
        }
        match self.child.try_wait() {
            Ok(None) => Ok(()),
            _ => Err(format!("it exited. On screen:\n{}", self.grid.text())),
        }
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ─── The screen ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, Default, PartialEq)]
struct Style {
    fg: Option<Rgb>,
    bg: Option<Rgb>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    reverse: bool,
}

/// `text` is empty in the second cell of a wide character.
#[derive(Clone)]
struct Cell {
    text: String,
    style: Style,
}

enum State {
    Text,
    Escape,
    /// `ESC (` and friends: one more character, meaning nothing here.
    Charset,
    Csi(String),
    /// An OSC (`]`) or APC (`_`) string, to its terminator.
    Str(char, String),
    /// The same, having just read an `ESC` that may be the terminator's.
    StrEnd(char, String),
}

struct Placed {
    row: usize,
    col: usize,
    cols: usize,
    rows: usize,
}

struct Grid {
    cells: Vec<Vec<Cell>>,
    row: usize,
    col: usize,
    style: Style,
    state: State,
    /// The tail of a chunk that ended part-way through a character.
    partial: Vec<u8>,
    /// What a terminal would be saying back.
    reply: String,
    /// Kitty pictures, base64 as sent, and the one still arriving.
    sent: HashMap<u32, String>,
    arriving: u32,
    /// `(picture, placement)`, where it is.
    placed: BTreeMap<(u32, u32), Placed>,
}

impl Grid {
    fn new(rows: usize, cols: usize) -> Self {
        let blank = Cell {
            text: " ".into(),
            style: Style::default(),
        };
        Self {
            cells: vec![vec![blank; cols]; rows],
            row: 0,
            col: 0,
            style: Style::default(),
            state: State::Text,
            partial: Vec::new(),
            reply: String::new(),
            sent: HashMap::new(),
            arriving: 0,
            placed: BTreeMap::new(),
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.cells {
            let line: String = line.iter().map(|c| c.text.as_str()).collect();
            let _ = writeln!(out, "{}", line.trim_end());
        }
        out
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.partial.extend_from_slice(bytes);
        let pending = std::mem::take(&mut self.partial);
        let whole = match std::str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            Err(e) => e.valid_up_to(),
        };
        for c in String::from_utf8_lossy(&pending[..whole]).chars() {
            self.take(c);
        }
        let rest = &pending[whole..];
        if rest.len() < 4 {
            self.partial = rest.to_vec();
        }
    }

    fn take(&mut self, c: char) {
        match std::mem::replace(&mut self.state, State::Text) {
            State::Text => match c {
                '\x1b' => self.state = State::Escape,
                '\r' => self.col = 0,
                '\n' => self.row = (self.row + 1).min(self.cells.len() - 1),
                c if c.is_control() => {}
                c => self.put(c),
            },
            State::Escape => match c {
                '[' => self.state = State::Csi(String::new()),
                ']' | '_' => self.state = State::Str(c, String::new()),
                '(' | ')' => self.state = State::Charset,
                _ => {}
            },
            State::Charset => {}
            State::Csi(params) if ('\x40'..='\x7e').contains(&c) => self.csi(&params, c),
            State::Csi(mut params) => {
                params.push(c);
                self.state = State::Csi(params);
            }
            State::Str(kind, s) if c == '\x07' => self.string(kind, &s),
            State::Str(kind, s) if c == '\x1b' => self.state = State::StrEnd(kind, s),
            State::Str(kind, mut s) => {
                s.push(c);
                self.state = State::Str(kind, s);
            }
            State::StrEnd(kind, s) => {
                self.string(kind, &s);
                if c != '\\' {
                    self.state = State::Escape;
                    self.take(c);
                }
            }
        }
    }

    fn put(&mut self, c: char) {
        let wide = char_width(c);
        let Some(line) = self.cells.get_mut(self.row) else {
            return;
        };
        if wide == 0 {
            // Drawn on the character before it, which may be two cells back.
            let before = self.col.min(line.len());
            if let Some(cell) = line[..before].iter_mut().rfind(|c| !c.text.is_empty()) {
                cell.text.push(c);
            }
        } else if self.col + wide <= line.len() {
            for (i, cell) in line[self.col..self.col + wide].iter_mut().enumerate() {
                cell.text = if i == 0 { c.into() } else { String::new() };
                cell.style = self.style;
            }
        }
        self.col += wide;
    }

    fn csi(&mut self, params: &str, end: char) {
        let nums: Vec<usize> = params.split(';').map(|n| n.parse().unwrap_or(0)).collect();
        let nth = |i: usize| nums.get(i).copied().unwrap_or(0).max(1);
        match end {
            'H' => {
                self.row = nth(0) - 1;
                self.col = nth(1) - 1;
            }
            'A' => self.row = self.row.saturating_sub(nth(0)),
            'B' => self.row += nth(0),
            'C' => self.col += nth(0),
            'D' => self.col = self.col.saturating_sub(nth(0)),
            'G' => self.col = nth(0) - 1,
            'J' if params == "2" => {
                for line in &mut self.cells {
                    blank(line, self.style.bg);
                }
                // As wezterm does: the placements go and the data stays.
                self.placed.clear();
            }
            'K' if params.is_empty() || params == "0" => {
                let bg = self.style.bg;
                if let Some(rest) = self
                    .cells
                    .get_mut(self.row)
                    .and_then(|l| l.get_mut(self.col..))
                {
                    blank(rest, bg);
                }
            }
            'm' => self.sgr(params),
            't' if params == "16" => {
                let _ = write!(self.reply, "\x1b[6;{};{}t", CELL.1, CELL.0);
            }
            'c' if params.is_empty() => self.reply.push_str("\x1b[?65;4c"),
            _ => {}
        }
    }

    fn sgr(&mut self, params: &str) {
        let params = params.replace(':', ";");
        let mut it = params.split(';').map(|n| n.parse::<u16>().unwrap_or(0));
        let s = &mut self.style;
        while let Some(n) = it.next() {
            match n {
                0 => *s = Style::default(),
                1 => s.bold = true,
                2 => s.dim = true,
                3 => s.italic = true,
                4 => s.underline = true,
                7 => s.reverse = true,
                22 => (s.bold, s.dim) = (false, false),
                23 => s.italic = false,
                24 => s.underline = false,
                27 => s.reverse = false,
                30..=37 => s.fg = Some(ANSI[n as usize - 30]),
                90..=97 => s.fg = Some(ANSI[n as usize - 82]),
                40..=47 => s.bg = Some(ANSI[n as usize - 40]),
                100..=107 => s.bg = Some(ANSI[n as usize - 92]),
                39 => s.fg = None,
                49 => s.bg = None,
                38 | 48 => {
                    let mut next = || it.next().unwrap_or(0) as u8;
                    let color = match next() {
                        5 => indexed(next()),
                        2 => [next(), next(), next()],
                        _ => return,
                    };
                    *(if n == 38 { &mut s.fg } else { &mut s.bg }) = Some(color);
                }
                _ => {}
            }
        }
    }

    fn string(&mut self, kind: char, s: &str) {
        if kind == '_' {
            if let Some(body) = s.strip_prefix('G') {
                self.kitty(body);
            }
            return;
        }
        let Some(asked) = s.strip_suffix(";?") else {
            return;
        };
        let color = match asked {
            "10" => FG,
            "11" => BG,
            _ => match asked.strip_prefix("4;").and_then(|n| n.parse().ok()) {
                Some(n) => indexed(n),
                None => return,
            },
        };
        let [r, g, b] = color;
        let _ = write!(self.reply, "\x1b]{asked};rgb:{r:02x}/{g:02x}/{b:02x}\x1b\\");
    }

    /// The part of kitty's protocol `image` speaks.
    fn kitty(&mut self, body: &str) {
        let (head, data) = body.split_once(';').unwrap_or((body, ""));
        let keys: HashMap<&str, &str> = head.split(',').filter_map(|k| k.split_once('=')).collect();
        let num = |k: &str| keys.get(k).and_then(|v| v.parse::<u32>().ok());
        let id = num("i").unwrap_or(0);
        match keys.get("a").copied() {
            Some("q") => {
                let _ = write!(self.reply, "\x1b_Gi={id};OK\x1b\\");
            }
            Some("t") => {
                self.sent.insert(id, data.into());
                self.arriving = id;
            }
            // The rest of a picture that came in pieces.
            None => {
                if let Some(so_far) = self.sent.get_mut(&self.arriving) {
                    so_far.push_str(data);
                }
            }
            Some("p") => {
                let cells = |k| num(k).unwrap_or(1) as usize;
                self.placed.insert(
                    (id, num("p").unwrap_or(0)),
                    Placed {
                        row: self.row,
                        col: self.col,
                        cols: cells("c"),
                        rows: cells("r"),
                    },
                );
            }
            Some("d") => match (keys.get("d").copied(), num("p")) {
                (Some("i"), Some(p)) => {
                    self.placed.remove(&(id, p));
                }
                (Some("i" | "I"), _) => {
                    self.placed.retain(|(of, _), _| *of != id);
                    self.sent.remove(&id);
                }
                _ => self.placed.clear(),
            },
            _ => {}
        }
    }

    // ─── The picture ─────────────────────────────────────────────────────

    /// Every cell positioned by itself. A browser's idea of how wide a glyph
    /// is would otherwise move everything to the right of it.
    fn html(&self, name: &str) -> String {
        let (cw, ch) = CELL;
        let (w, h) = (self.cells[0].len() * cw, self.cells.len() * ch);
        let mut out = format!(
            "<!doctype html><meta charset=utf-8><title>{}</title>\
             <meta name=shot content=\"{} {}\"><style>\
             body{{margin:0;background:{bg}}}\
             #t{{position:relative;margin:{PAD}px;width:{w}px;height:{h}px;overflow:hidden;\
             color:{fg};font:16px/{ch}px '0xProto Nerd Font','JetBrainsMono Nerd Font',\
             'DejaVu Sans Mono','Symbols Nerd Font Mono','Noto Color Emoji',monospace;\
             font-variant-ligatures:none}}\
             #t *{{position:absolute;white-space:pre;height:{ch}px}}</style><div id=t>\n",
            escape(name),
            w + 2 * PAD,
            h + 2 * PAD,
            bg = hex(BG),
            fg = hex(FG),
        );
        // Under every glyph, as a terminal draws them: a glyph wider than its
        // cell would be cut off by the background of the next.
        let mut backgrounds = String::new();
        let mut glyphs = String::new();
        for (y, line) in self.cells.iter().enumerate() {
            for (x, cell) in line.iter().enumerate() {
                let (fg, bg) = colors(&cell.style);
                if cell.text.is_empty() {
                    continue;
                }
                let wide = 1 + usize::from(line.get(x + 1).is_some_and(|c| c.text.is_empty()));
                let mut css = format!("left:{}px;top:{}px;width:{}px", x * cw, y * ch, wide * cw);
                if let Some(bg) = bg {
                    let _ = writeln!(
                        backgrounds,
                        "<b style=\"{css};background:{}\"></b>",
                        hex(bg)
                    );
                }
                if cell.text == " " && !cell.style.underline {
                    continue;
                }
                // Rules are drawn to the cell's edges, as a terminal draws
                // them. A font's own stop short and a divider comes out dashed.
                let text = match rule(&cell.text, fg) {
                    Some(drawn) => {
                        let _ = write!(css, ";{drawn}");
                        ""
                    }
                    None => {
                        let _ = write!(css, ";color:{}", hex(fg));
                        for (on, rule) in [
                            (cell.style.bold, ";font-weight:bold"),
                            (cell.style.italic, ";font-style:italic"),
                            (cell.style.underline, ";text-decoration:underline"),
                        ] {
                            css.push_str(if on { rule } else { "" });
                        }
                        &cell.text
                    }
                };
                let _ = writeln!(
                    glyphs,
                    "<b style=\"font-weight:normal;{css}\">{}</b>",
                    escape(text)
                );
            }
        }
        out.push_str(&backgrounds);
        out.push_str(&glyphs);
        for ((id, _), at) in &self.placed {
            if let Some(data) = self.sent.get(id) {
                let _ = writeln!(
                    out,
                    "<img style=\"left:{}px;top:{}px;width:{}px;height:{}px\" \
                     src=\"data:image/png;base64,{data}\">",
                    at.col * cw,
                    at.row * ch,
                    at.cols * cw,
                    at.rows * ch
                );
            }
        }
        out.push_str("</div>\n");
        out
    }
}

fn blank(cells: &mut [Cell], bg: Option<Rgb>) {
    for cell in cells {
        cell.text = " ".into();
        cell.style = Style {
            bg,
            ..Style::default()
        };
    }
}

/// What a cell is drawn in, once reverse and dim have had their say.
fn colors(s: &Style) -> (Rgb, Option<Rgb>) {
    let (mut fg, mut bg) = (s.fg.unwrap_or(FG), s.bg);
    if s.reverse {
        (fg, bg) = (bg.unwrap_or(BG), Some(fg));
    }
    if s.dim {
        fg = fg.map(|v| (u16::from(v) * 6 / 10) as u8);
    }
    (fg, bg)
}

/// The box-drawing characters these programs use, as a background.
fn rule(text: &str, color: Rgb) -> Option<String> {
    let c = hex(color);
    let line = |size: &str| {
        Some(format!(
            "background:linear-gradient({c},{c}) center/{size} no-repeat"
        ))
    };
    match text {
        "\u{2500}" => line("100% 1px"),
        "\u{2501}" => line("100% 3px"),
        "\u{2502}" => line("1px 100%"),
        "\u{2503}" => line("3px 100%"),
        "\u{2588}" => line("100% 100%"),
        _ => None,
    }
}

fn indexed(n: u8) -> Rgb {
    match n {
        0..=15 => ANSI[n as usize],
        16..=231 => {
            let n = n - 16;
            [n / 36, n / 6 % 6, n % 6].map(|v| if v == 0 { 0 } else { 55 + v * 40 })
        }
        _ => [8 + (n - 232) * 10; 3],
    }
}

fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
