//! Achievements, kept on this PC: a notice in the top right corner with a
//! short chime when the title unlocks one, and a page of them on a key (F4
//! by default) with the count and percentage.
//!
//! Offline there is no service to take them, but before each progress
//! update for `achievements.xboxlive.com` the title asks for that request's
//! token (`XUserGetTokenAndSignatureAsync`, `modules::xuser`), which hands
//! the layer the request's method, URL and body. When the request is that
//! update, the numeric id and percentage of each achievement in the body are
//! kept, the highest per id. Nothing is sent anywhere, no account is used,
//! the token request still fails exactly as before, and the title's saves
//! are never opened: a save loaded with achievements already earned is
//! credited when the title reports them again.
//!
//! Written by Kindeeer (github.com/Kindeeer) for VODKA and the Local
//! Achievements mod. Copyright (C) 2026 Kindeeer, GPL-3.0-or-later.
//!
//! Reading the update body is from larpcity/larp #3313 (zorde23); the
//! notice, the page and the chime follow larpcity/larp #4686 (Lucy,
//! Amzi-01), drawn here with VODKA's own overlay panels.
//!
//! Files, all beside the title's `settings.ini` (`<data>/<TITLE ID>/`):
//! - `achievements.txt`: the progress, a line per achievement,
//!   `<id> <percent> <unlocked at>` (Unix seconds, 0 when not known), after
//!   a `#` comment. Rewritten whole (written beside, then renamed over) only
//!   when a percentage goes up. Files of #3313's two columns are read too.
//! - `achievements.ini`: the settings: how many achievements the title has
//!   (`total`, for the "12/55 (22%)" count; 0 shows the count alone), the
//!   language (`en`, `pl`, `de`, `fr`, ...), the notice, its sound, and the page's key.
//!   Written with its defaults when there is none.
//! - `achievements-names.txt`: names of the user's own, `<id>=<name>`, shown
//!   in place of the numbers. VODKA ships no names, descriptions or icons.
//! - `achievement.wav`: played in place of the built-in chime, if present.
//!
//! A host may keep them all in one file instead (`store`), as the mod does:
//! its pictures and sounds are its own, and nothing else is looked for.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use welcome::Welcome;

mod checklist;
mod checklist_page;
mod guide;
mod host;
pub mod keys;
mod map;
mod map_page;
mod pack;
mod paint;
mod store;
mod welcome;

pub use checklist::{Counts, Missions, Single, Wanted, counts_gone, counts_read};
pub use guide::{Arrow, guide_now, guide_picture, guiding};
use host::host;
pub use host::{Here, Host, Image, LastInput, Painter, SLIDE_GONE, set_host};
pub use map::{map_focused, map_moves};
pub use pack::{PACK_FILE, open_pack};
pub use store::{kept_file, move_file_in, move_in};

/// A program with the achievements built in (VODKA) creates a named event
/// of this name and its process id (`Local\\LocalAchievementsHost-1234`),
/// so that the Local Achievements mod, loaded beside it, stands aside: a
/// notice shows once.
pub const BUILT_IN_EVENT: &str = "Local\\LocalAchievementsHost-";

/// That event's name for this process.
pub fn built_in_event_name() -> Vec<u16> {
    format!("{BUILT_IN_EVENT}{}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect()
}

/// The progress file's name, beside `settings.ini`.
pub(crate) const FILE: &str = "achievements.txt";
/// The settings' file.
pub(crate) const CONFIG_FILE: &str = "achievements.ini";
/// The user's own names.
pub(crate) const NAMES_FILE: &str = "achievements-names.txt";
/// The user's own sound.
pub(crate) const SOUND_FILE: &str = "achievement.wav";
/// The user's own sound for the last achievement (all of them unlocked).
pub(crate) const PLATINUM_SOUND_FILE: &str = "achievement-platinum.wav";

/// The largest body read; the title's updates are under 200 bytes.
pub const MAX_BODY: usize = 64 << 10;

/// The most achievements kept; a title has tens of them.
const MAX_IDS: usize = 1024;

/// The deepest JSON nesting read; the update body has three levels.
const MAX_DEPTH: usize = 16;

const HEADER: &str = "# VODKA achievement progress, kept on this PC only: <id>\\t<percent>\\t<unlocked at, Unix seconds>\n";

// ------------------------------------------------------------ the request

/// Whether a URL is the achievements progress update,
/// `https://achievements.xboxlive.com/users/<user>/achievements/<scid>/update`:
/// the scheme and host in any case, an optional `:443`, the path exactly,
/// no query or fragment.
pub fn is_endpoint(url: &str) -> bool {
    let Some(rest) = url
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("https://"))
        .and_then(|_| url.get(8..))
    else {
        return false;
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    if !host.eq_ignore_ascii_case("achievements.xboxlive.com") || path.contains(['?', '#']) {
        return false;
    }
    let parts: Vec<&str> = path.split('/').collect();
    matches!(
        parts.as_slice(),
        ["", "users", user, "achievements", scid, "update"] if !user.is_empty() && !scid.is_empty()
    )
}

/// Whether a token request is the achievements progress update: `POST` to
/// [`is_endpoint`].
pub fn is_update(method: &str, url: &str) -> bool {
    method == "POST" && is_endpoint(url)
}

/// A JSON value, as much of it as the update body needs.
#[derive(Debug)]
enum Json {
    Null,
    Bool,
    /// The value, and whether it was written as a whole number.
    Num(f64, bool),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// An object's first value for `key`.
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Strict JSON (RFC 8259) of a whole text; None for anything malformed,
/// trailing, or nested deeper than [`MAX_DEPTH`].
fn parse_json(text: &str) -> Option<Json> {
    let mut p = Parser {
        b: text.as_bytes(),
        i: 0,
    };
    let value = p.value(0)?;
    p.space();
    (p.i == p.b.len()).then_some(value)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn eat(&mut self, word: &[u8]) -> Option<()> {
        let end = self.i.checked_add(word.len())?;
        (self.b.get(self.i..end)? == word).then(|| self.i = end)
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.space();
        match self.peek()? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Json::Str),
            b't' => self.eat(b"true").map(|()| Json::Bool),
            b'f' => self.eat(b"false").map(|()| Json::Bool),
            b'n' => self.eat(b"null").map(|()| Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn object(&mut self, depth: usize) -> Option<Json> {
        self.i += 1;
        let mut fields = Vec::new();
        self.space();
        if self.peek()? == b'}' {
            self.i += 1;
            return Some(Json::Obj(fields));
        }
        loop {
            self.space();
            let key = self.string()?;
            self.space();
            self.eat(b":")?;
            fields.push((key, self.value(depth + 1)?));
            self.space();
            match self.peek()? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(Json::Obj(fields));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<Json> {
        self.i += 1;
        let mut items = Vec::new();
        self.space();
        if self.peek()? == b']' {
            self.i += 1;
            return Some(Json::Arr(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.space();
            match self.peek()? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(Json::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let start = self.i;
            while !matches!(self.peek()?, b'"' | b'\\' | 0..0x20) {
                self.i += 1;
            }
            // The input is a `str` and the stop bytes are ASCII.
            out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
            match self.peek()? {
                b'"' => {
                    self.i += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.i += 1;
                    let c = match self.peek()? {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            self.i += 1;
                            let unit = self.hex4()?;
                            self.i -= 1;
                            char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}')
                        }
                        _ => return None,
                    };
                    self.i += 1;
                    out.push(c);
                }
                _ => return None,
            }
        }
    }

    /// Four hex digits; a lone surrogate half is kept as U+FFFD by the caller.
    fn hex4(&mut self) -> Option<u16> {
        let digits = std::str::from_utf8(self.b.get(self.i..self.i.checked_add(4)?)?).ok()?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u16::from_str_radix(digits, 16).ok()
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.i;
        let digits = |p: &mut Self| {
            let from = p.i;
            while matches!(p.peek(), Some(b'0'..=b'9')) {
                p.i += 1;
            }
            p.i > from
        };
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        if self.peek() == Some(b'0') {
            self.i += 1;
        } else if !digits(self) {
            return None;
        }
        let mut whole = true;
        if self.peek() == Some(b'.') {
            self.i += 1;
            whole = false;
            if !digits(self) {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            whole = false;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(self) {
                return None;
            }
        }
        let text = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        Some(Json::Num(text.parse().ok()?, whole))
    }
}

/// An achievement id: a whole number from 0 to `u32::MAX`, or a string of
/// only its digits (`"12"`).
fn id_of(value: &Json) -> Option<u32> {
    match value {
        Json::Str(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
        Json::Num(n, true) if *n >= 0.0 && *n <= f64::from(u32::MAX) => Some(*n as u32),
        _ => None,
    }
}

/// A percentage, 0 to 100 (more is 100, a fraction is dropped): a number
/// that is not negative, or a string of only digits.
fn percent_of(value: &Json) -> Option<u8> {
    let n = match value {
        Json::Num(n, _) => *n,
        Json::Str(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok()?,
        _ => return None,
    };
    (n.is_finite() && n >= 0.0).then(|| n.min(100.0) as u8)
}

/// What one update reports: the percentage by id.
pub(crate) type Update = BTreeMap<u32, u8>;

/// The progress in an update body,
/// `{"action":"progressUpdate",...,"achievements":[{"id":"3","percentComplete":100}]}`.
/// None for a body that is too large, not UTF-8, not strict JSON, or has no
/// top-level `achievements` array. An item without a valid id and
/// percentage is skipped; the same id twice keeps the higher percentage.
pub(crate) fn parse_update(body: &[u8]) -> Option<Update> {
    if body.len() > MAX_BODY {
        return None;
    }
    // A C string's terminator, when the size counts it.
    let body = body.strip_suffix(b"\0").unwrap_or(body);
    let json = parse_json(std::str::from_utf8(body).ok()?)?;
    let Json::Arr(items) = json.get("achievements")? else {
        return None;
    };
    let mut out = Update::new();
    for item in items {
        let (Some(id), Some(percent)) = (
            item.get("id").and_then(id_of),
            item.get("percentComplete").and_then(percent_of),
        ) else {
            continue;
        };
        if out.len() >= MAX_IDS && !out.contains_key(&id) {
            continue;
        }
        let at = out.entry(id).or_insert(percent);
        *at = (*at).max(percent);
    }
    Some(out)
}

// ------------------------------------------------------------ the progress

/// One achievement's progress.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Got {
    /// 0 to 100; 100 is unlocked.
    pub(crate) percent: u8,
    /// When it was unlocked here (Unix seconds); 0 when not unlocked or not
    /// known.
    pub(crate) when: u64,
}

impl Got {
    fn unlocked(self) -> bool {
        self.percent >= 100
    }
}

/// Progress by id.
pub(crate) type Progress = BTreeMap<u32, Got>;

/// What a raise did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Raised {
    /// It went up, below 100.
    Progress(u32, u8),
    /// It reached 100.
    Unlocked(u32),
}

/// Keeps the higher percentage for `id`, its unlock time `now` when it
/// reaches 100; what changed. A new id past [`MAX_IDS`] is not kept.
fn raise(kept: &mut Progress, id: u32, percent: u8, now: u64) -> Option<Raised> {
    let percent = percent.min(100);
    if percent <= kept.get(&id).map_or(0, |g| g.percent) {
        return None;
    }
    if !kept.contains_key(&id) && kept.len() >= MAX_IDS {
        return None;
    }
    let at = kept.entry(id).or_default();
    at.percent = percent;
    if percent >= 100 {
        at.when = now;
        Some(Raised::Unlocked(id))
    } else {
        Some(Raised::Progress(id, percent))
    }
}

/// Merges `update` into `kept`; what went up, in id order.
pub(crate) fn merge(kept: &mut Progress, update: &Update, now: u64) -> Vec<Raised> {
    update
        .iter()
        .filter_map(|(&id, &percent)| raise(kept, id, percent, now))
        .collect()
}

/// A progress file's text and how many lines were not understood: lines of
/// `<id> <percent> [<unlocked at>]` (any spaces or tabs), `#` comments and
/// blank lines skipped. None when it has lines and none of them is valid,
/// so that such a file is never written over.
pub(crate) fn parse_file(text: &str) -> Option<(Progress, usize)> {
    let mut out = Progress::new();
    let (mut lines, mut skipped) = (0, 0);
    for line in text.trim_start_matches('\u{FEFF}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        lines += 1;
        let mut f = line.split_whitespace();
        let (Some(id), Some(percent)) = (
            f.next().and_then(|t| t.parse::<u32>().ok()),
            f.next().and_then(|t| t.parse::<u32>().ok()),
        ) else {
            skipped += 1;
            continue;
        };
        let when = match f.next() {
            None => Some(0),
            Some(t) => t.parse::<u64>().ok(),
        };
        let (Some(when), None) = (when, f.next()) else {
            skipped += 1;
            continue;
        };
        if out.len() >= MAX_IDS && !out.contains_key(&id) {
            continue;
        }
        let percent = percent.min(100) as u8;
        let at = out.entry(id).or_default();
        if percent >= at.percent {
            *at = Got {
                percent,
                when: if percent >= 100 { when } else { 0 },
            };
        }
    }
    (lines == 0 || !out.is_empty()).then_some((out, skipped))
}

/// The file's text for `progress`.
pub(crate) fn format_file(progress: &Progress) -> String {
    let mut out = String::from(HEADER);
    for (id, got) in progress {
        out.push_str(&format!("{id}\t{}\t{}\n", got.percent, got.when));
    }
    out
}

/// A text file's text: UTF-16 by its byte order mark, else UTF-8 (a byte
/// order mark dropped, anything not UTF-8 replaced).
fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], le: bool| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|p| {
                if le {
                    u16::from_le_bytes([p[0], p[1]])
                } else {
                    u16::from_be_bytes([p[0], p[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The progress kept as `name`: missing is empty. An error for what cannot
/// be read or has no valid line.
pub(crate) fn read_kept(name: &str) -> std::io::Result<Progress> {
    progress_in(store::read(name), name)
}

fn progress_in(read: std::io::Result<Vec<u8>>, name: &str) -> std::io::Result<Progress> {
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Progress::new()),
        Err(e) => return Err(e),
    };
    let (progress, skipped) = parse_file(&decode(&bytes))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no valid line"))?;
    if skipped > 0 {
        tracing::warn!(
            name,
            skipped,
            "achievements: lines not understood, dropped at the next write"
        );
    }
    Ok(progress)
}

/// Writes `text` to `path` whole: to a file beside it, then renamed over
/// it, so that a crash while writing leaves the old file.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let written = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written
}

/// Keeps `progress` as `name`.
pub(crate) fn write_kept(name: &str, progress: &Progress) -> std::io::Result<()> {
    store::write(name, &format_file(progress))
}

/// The copies of the progress kept beside it: `achievements.backup-<date>.txt`.
const BACKUP_PREFIX: &str = "achievements.backup-";
/// How many copies are kept (the oldest go).
const BACKUPS_KEPT: usize = 10;

/// The copies of the progress, oldest first.
fn backups() -> Vec<String> {
    let mut found = store::names(BACKUP_PREFIX);
    found.retain(|name| backup_time(name).is_some());
    found
}

/// When a copy was made, from its name (`...backup-20261211-105100.txt`),
/// as a Unix time read as UTC.
fn backup_time(name: &str) -> Option<u64> {
    let stamp = name.strip_prefix(BACKUP_PREFIX)?.strip_suffix(".txt")?;
    let (date, time) = stamp.split_once('-')?;
    if date.len() != 8 || time.len() != 6 {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let days = days_from_civil(n(&date[..4])?, n(&date[4..6])?, n(&date[6..])?);
    let secs = n(&time[..2])? * 3600 + n(&time[2..4])? * 60 + n(&time[4..])?;
    u64::try_from(days * 86_400 + secs).ok()
}

/// A copy of the progress as it is now, named by the local time; the
/// oldest beyond `BACKUPS_KEPT` are removed. Its name, if written.
fn back_up() -> Option<String> {
    let progress = progress();
    let local = now() as i64 + local_offset();
    let (y, m, d) = civil_from_days(local.div_euclid(86_400));
    let t = local.rem_euclid(86_400);
    let named = |second: i64| {
        format!(
            "{BACKUP_PREFIX}{y:04}{m:02}{d:02}-{:02}{:02}{second:02}.txt",
            t / 3600,
            t / 60 % 60,
        )
    };
    let mut name = named(t % 60);
    // Two in one second: the later one a second on.
    if backups().contains(&name) {
        name = named((t % 60 + 1).min(59));
    }
    if let Err(e) = write_kept(&name, &progress) {
        tracing::warn!(name, "achievements: no copy made: {e}");
        return None;
    }
    let all = backups();
    for old in all.iter().take(all.len().saturating_sub(BACKUPS_KEPT)) {
        store::remove(old);
    }
    tracing::info!(name, "achievements: progress copied");
    Some(name)
}

/// A copy at the start, when the progress differs from the newest copy.
#[cfg_attr(test, allow(dead_code))]
fn back_up_if_changed(progress: &Progress) {
    if progress.is_empty() {
        return;
    }
    let newest = backups().last().and_then(|p| read_kept(p).ok());
    if newest.as_ref() != Some(progress) {
        back_up();
    }
}

/// The newest copy in place of the progress (which is copied first);
/// whether it was.
fn restore_newest() -> bool {
    let Some(newest) = backups().last().cloned() else {
        return false;
    };
    let Ok(restored) = read_kept(&newest) else {
        return false;
    };
    if progress() != restored && back_up().is_none() {
        return false;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = write_kept(FILE, &restored) {
        tracing::warn!("achievements: the copy not restored: {e}");
        return false;
    }
    state.kept = Some(restored);
    state.frozen = false;
    tracing::info!(from = newest, "achievements: progress restored");
    true
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The folder the files live in, as a file there named `name`; None while
/// the title's data folder is not known (an empty path would put the file
/// in the current directory).
fn path_of(name: &str) -> Option<PathBuf> {
    host().file(name)
}

/// What this run knows.
struct State {
    /// The file's progress and what the title reported since; None until the
    /// file is read.
    kept: Option<Progress>,
    /// The file could not be read: it is never written this run.
    frozen: bool,
    /// A raise is not on disk yet (the last write failed).
    unsaved: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    kept: None,
    frozen: false,
    unsaved: false,
});

/// Reads the file into `state` the first time.
fn loaded(state: &mut State) -> &mut Progress {
    if state.kept.is_none() {
        let read = read_kept(FILE).unwrap_or_else(|e| {
            state.frozen = true;
            tracing::warn!("achievements: could not read, progress kept for this run only: {e}");
            Progress::new()
        });
        // A copy as the run starts, if the progress changed since the last.
        #[cfg(not(test))]
        if !state.frozen {
            let copy = read.clone();
            std::thread::spawn(move || back_up_if_changed(&copy));
        }
        state.kept = Some(read);
    }
    state.kept.get_or_insert_with(Progress::new)
}

/// A copy of what is known.
fn progress() -> Progress {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    loaded(&mut state).clone()
}

/// An achievements progress update's body ([`is_update`] already checked):
/// its progress is merged and, when something went up, written; an unlock
/// shows a notice.
pub fn noted_update(body: &[u8]) {
    let Some(update) = parse_update(body) else {
        tracing::debug!(
            body_size = body.len(),
            "achievements: update body not understood"
        );
        return;
    };
    checklist::follow(config());
    if update.is_empty() {
        return;
    }
    tracing::info!(?update, "achievements: the title reported progress");
    let raised = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *state;
        let raised = merge(loaded(state), &update, now());
        if !state.frozen && (state.unsaved || !raised.is_empty()) {
            state.unsaved = false;
            if let Err(e) = write_kept(FILE, state.kept.as_ref().unwrap_or(&Progress::new())) {
                state.unsaved = true;
                tracing::warn!("achievements: could not write, will try again: {e}");
            }
        }
        raised
    };
    for r in raised {
        match r {
            Raised::Unlocked(id) => tracing::info!(id, "achievement unlocked"),
            Raised::Progress(id, percent) => tracing::info!(id, percent, "achievement progress"),
        }
        send(r);
    }
}

// ------------------------------------------------------------ the settings

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    En,
    Pl,
    De,
    Fr,
    It,
    Es,
    Pt,
    Ru,
    Ja,
    Ko,
    ZhHans,
    ZhHant,
    Tr,
    Ar,
}

impl Lang {
    pub(crate) const ALL: [Lang; 14] = [
        Lang::En,
        Lang::Pl,
        Lang::De,
        Lang::Fr,
        Lang::It,
        Lang::Es,
        Lang::Pt,
        Lang::Ru,
        Lang::Ja,
        Lang::Ko,
        Lang::ZhHans,
        Lang::ZhHant,
        Lang::Tr,
        Lang::Ar,
    ];

    /// Its name in `achievements.ini` and in its names' file.
    pub(crate) fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Pl => "pl",
            Lang::De => "de",
            Lang::Fr => "fr",
            Lang::It => "it",
            Lang::Es => "es",
            Lang::Pt => "pt",
            Lang::Ru => "ru",
            Lang::Ja => "ja",
            Lang::Ko => "ko",
            Lang::ZhHans => "zh-hans",
            Lang::ZhHant => "zh-hant",
            Lang::Tr => "tr",
            Lang::Ar => "ar",
        }
    }
}

/// The game's language, as the game is told it: VODKA's language setting
/// (`LARP_GAME_LANGUAGE`) or else the Windows user's; English for one this
/// has no words for.
pub(crate) fn game_lang() -> Lang {
    host()
        .game_language()
        .map_or_else(windows_lang, |locale| lang_of(&locale))
}

/// The Windows user's language; English for one this has no words for.
fn windows_lang() -> Lang {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    // SAFETY: a buffer of its stated length.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    lang_of(&String::from_utf16_lossy(&buf[..(len.max(1) as usize - 1)]))
}

/// A language's own name for itself.
fn native_name(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "English",
        Lang::Pl => "Polski",
        Lang::De => "Deutsch",
        Lang::Fr => "Français",
        Lang::It => "Italiano",
        Lang::Es => "Español",
        Lang::Pt => "Português",
        Lang::Ru => "Русский",
        Lang::Ja => "日本語",
        Lang::Ko => "한국어",
        Lang::ZhHans => "简体中文",
        Lang::ZhHant => "繁體中文",
        Lang::Tr => "Türkçe",
        Lang::Ar => "العربية",
    }
}

/// The language for a locale name ("pl-PL"), else English.
fn lang_of(locale: &str) -> Lang {
    lang_named(locale).unwrap_or(Lang::En)
}

/// The language a code ("de", "zh-hant") or a locale name ("pt-BR",
/// "zh-TW", "zh-Hant-HK") names, if this has words for it.
fn lang_named(name: &str) -> Option<Lang> {
    let name = name.trim().to_ascii_lowercase().replace('_', "-");
    let mut parts = name.split('-');
    match parts.next()? {
        "zh" => Some(if parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo")) {
            Lang::ZhHant
        } else {
            Lang::ZhHans
        }),
        first => Lang::ALL.into_iter().find(|l| l.code() == first),
    }
}

/// Where the language comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LangFrom {
    /// The game's, as VODKA tells it (else Windows').
    Game,
    Windows,
    /// The settings name one.
    Chosen,
}

/// Which sounds a notice plays: the built-in chime, or one console's or
/// store's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoundStyle {
    Chime,
    Xbox,
    Ps4,
    Ps5,
    Steam,
    SteamDeck,
}

impl SoundStyle {
    pub(crate) const ALL: [SoundStyle; 6] = [
        SoundStyle::Chime,
        SoundStyle::Xbox,
        SoundStyle::Ps4,
        SoundStyle::Ps5,
        SoundStyle::Steam,
        SoundStyle::SteamDeck,
    ];

    /// As the settings' file names it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            SoundStyle::Chime => "chime",
            SoundStyle::Xbox => "xbox",
            SoundStyle::Ps4 => "ps4",
            SoundStyle::Ps5 => "ps5",
            SoundStyle::Steam => "steam",
            SoundStyle::SteamDeck => "steam2",
        }
    }

    /// As the settings show it (the chime's in the page's language).
    pub(crate) fn label(self, lang: Lang) -> &'static str {
        match self {
            SoundStyle::Chime => checklist::word(lang, "@sound_chime"),
            SoundStyle::Xbox => "Xbox style",
            SoundStyle::Ps4 => "PS4 style",
            SoundStyle::Ps5 => "PS5 style",
            SoundStyle::Steam => "Steam style",
            SoundStyle::SteamDeck => "Steam style 2",
        }
    }

    fn named(name: &str) -> Option<SoundStyle> {
        let name = name.trim().to_ascii_lowercase();
        SoundStyle::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// Which of a style's sounds an unlock plays: by its points, as consoles
/// do (under 20, 20 to 39, 40 and more), and the last one's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Normal,
    Rare,
    Mythic,
    Platinum,
}

impl Tone {
    pub(crate) fn of(points: Option<u32>, platinum: bool) -> Tone {
        match points.unwrap_or(0) {
            _ if platinum => Tone::Platinum,
            40.. => Tone::Mythic,
            20.. => Tone::Rare,
            _ => Tone::Normal,
        }
    }
}

/// What on the pad shows the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PadOpen {
    Off,
    /// The pad's own button (Xbox, PS).
    Guide,
    /// Buttons held together (`pad_buttons`' bits).
    Combo(u32),
}

/// A pad's buttons, as `pad_buttons` takes them: XInput's, with the
/// triggers held down as bits 16 and 17.
pub const PAD_UP: u32 = 0x1;
pub const PAD_DOWN: u32 = 0x2;
pub const PAD_LEFT: u32 = 0x4;
pub const PAD_RIGHT: u32 = 0x8;
pub const PAD_GUIDE: u32 = 0x400;
pub const PAD_LT: u32 = 1 << 16;
pub const PAD_RT: u32 = 1 << 17;

/// The pad's buttons by bit: their names in the settings' file (Xbox's,
/// then what else is understood, PlayStation's among them), and the names
/// PlayStation's pads give them.
/// (In the order they are written and shown: "LB+RB+Down".)
const PAD_NAMES: [(u32, &[&str], &str); 16] = [
    (0x100, &["LB", "L1"], "L1"),
    (0x200, &["RB", "R1"], "R1"),
    (PAD_LT, &["LT", "L2"], "L2"),
    (PAD_RT, &["RT", "R2"], "R2"),
    (0x1000, &["A", "Cross"], "Cross"),
    (0x2000, &["B", "Circle"], "Circle"),
    (0x4000, &["X", "Square"], "Square"),
    (0x8000, &["Y", "Triangle"], "Triangle"),
    (PAD_UP, &["Up", "DpadUp"], "Up"),
    (PAD_DOWN, &["Down", "DpadDown"], "Down"),
    (PAD_LEFT, &["Left", "DpadLeft"], "Left"),
    (PAD_RIGHT, &["Right", "DpadRight"], "Right"),
    (0x40, &["LS", "L3"], "L3"),
    (0x80, &["RS", "R3"], "R3"),
    (0x10, &["Start", "Menu", "Options"], "Options"),
    (0x20, &["Back", "View", "Share", "Create"], "Create"),
];

/// Buttons held together, as written: "LB+RB+Down"; two at least.
fn parse_combo(value: &str) -> Option<u32> {
    let mut bits = 0;
    for part in value.split('+') {
        let part = part.trim();
        let (bit, _, _) = PAD_NAMES
            .iter()
            .find(|(_, names, _)| names.iter().any(|n| n.eq_ignore_ascii_case(part)))?;
        bits |= bit;
    }
    (bits.count_ones() >= 2).then_some(bits)
}

/// Buttons held together, as the settings' file has them: "LB+RB+Down".
fn combo_text(bits: u32) -> String {
    PAD_NAMES
        .iter()
        .filter(|(bit, _, _)| bits & bit != 0)
        .map(|(_, names, _)| names[0])
        .collect::<Vec<_>>()
        .join("+")
}

/// The settings (`achievements.ini`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    /// How many achievements the title has; 0: not known, the count shows
    /// alone.
    pub(crate) total: u32,
    pub(crate) lang: Lang,
    /// Where `lang` comes from.
    pub(crate) lang_from: LangFrom,
    /// Whether an unlock shows a notice, and plays its sound.
    pub(crate) popup: bool,
    pub(crate) sound: bool,
    /// Which sounds.
    pub(crate) sound_style: SoundStyle,
    /// The sound's volume, in percent (10 to 100).
    pub(crate) volume: u8,
    /// How long a notice stays.
    pub(crate) seconds: u32,
    /// Where notices show (`Host::set_toast_anchor`).
    pub(crate) position: u8,
    /// The notices' and the page's accent.
    pub(crate) accent: paint::Rgb,
    /// How a notice looks.
    pub(crate) theme: NoticeTheme,
    /// The theme file whose colours are used (its notices are `theme`'s).
    pub(crate) custom_theme: Option<String>,
    /// The style of one's own is chosen (`custom_*`); `theme` is then its
    /// layout.
    pub(crate) custom: bool,
    pub(crate) custom_layout: NoticeTheme,
    pub(crate) custom_accent: paint::Rgb,
    /// By `BACKGROUNDS`.
    pub(crate) custom_background: u8,
    /// 0 none, 1 see-through, 2 a glow around the notice.
    pub(crate) custom_effect: u8,
    /// The list in the style's colours too.
    pub(crate) custom_list: bool,
    /// The page's size, in percent of its own.
    pub(crate) list_scale: u8,
    /// Where the page shows: 0 in the middle, 1 at the left, 2 at the right.
    pub(crate) list_side: u8,
    /// How opaque the page is, in percent.
    pub(crate) list_opacity: u8,
    /// The page's key (a virtual key); None: no key.
    pub(crate) key: Option<u8>,
    /// Held with it: `MOD_CTRL`, `MOD_SHIFT`, `MOD_ALT`.
    pub(crate) key_mods: u8,
    /// What on the pad shows the page.
    pub(crate) pad_open: PadOpen,
    /// On the page, the key that shows the hidden achievements.
    pub(crate) reveal_key: Option<u8>,
    /// Where the checklist takes its counts from.
    pub(crate) checklist: checklist::Source,
    /// Whether the checklist keeps a mission's name back until the one
    /// before is ticked.
    pub(crate) veil: bool,
    /// Whether the game stands still, and what is behind the page is
    /// blurred, while it shows.
    pub(crate) pause: bool,
    /// The play recorder (`rejestrator`); None: on in a test version.
    pub(crate) recorder: Option<bool>,
    /// Whether the welcome window shows at the next start.
    pub(crate) tutorial: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            total: 0,
            lang: game_lang(),
            lang_from: LangFrom::Game,
            popup: true,
            sound: true,
            sound_style: SoundStyle::Chime,
            volume: 100,
            seconds: 6,
            position: host().default_position(),
            accent: DEFAULT_ACCENT,
            theme: NoticeTheme::Own,
            custom_theme: None,
            custom: false,
            custom_layout: NoticeTheme::Own,
            custom_accent: DEFAULT_ACCENT,
            custom_background: 0,
            custom_effect: 0,
            custom_list: true,
            list_scale: 100,
            list_side: 0,
            list_opacity: 100,
            key: Some(host().default_key()),
            key_mods: 0,
            pad_open: PadOpen::Guide,
            reveal_key: None,
            checklist: checklist::Source::Auto,
            veil: true,
            pause: true,
            recorder: None,
            tutorial: true,
        }
    }
}

/// The lines of the settings' text that name the user's own files.
const CONFIG_FILES: &str = "\
; Progress is in achievements.txt; your own names for them go in achievements-names.txt.
";
const CONFIG_SOUND: &str = "\
; A notice when one unlocks, with a sound
; (achievement.wav beside this file if there is one, else a short chime).
";

const CONFIG_TEXT: &str = "\
; VODKA achievements: kept on this PC only. Nothing is sent anywhere and no account is used.
; Progress is in achievements.txt; your own names for them go in achievements-names.txt.

; How many achievements the game has, for the \"12/55 (22%)\" count (0: as many as
; VODKA's built-in list for the game has, if it has one; else the count alone).
total = 0
; The notices' and the page's language: auto (the game's, as VODKA sets it),
; windows, or one of en, pl, de, fr, it, es, pt, ru, ja, ko, zh-hans, zh-hant
; and tr.
language = auto
; A notice when one unlocks, with a sound
; (achievement.wav beside this file if there is one, else a short chime).
popup = on
sound = on
; Which sounds: chime (the built-in one), xbox, ps4, ps5, steam or steam2.
; Xbox's go by the points (under 20, 20 to 39, 40 and more); PS5 has its
; own for the last one.
sound_style = chime
; The sound's volume in percent, 10 to 100.
volume = 100
; Seconds a notice stays.
popup_seconds = 6
; Where notices show: top-right, bottom-right, top-left, bottom-left, top
; or bottom.
popup_position = top-right
; The notices' and the page's accent colour.
accent = #6BBF3A
; How a notice looks: own, xbox (a round badge in a pill), playstation (a cup by
; the points' grade), minimal (two lines by a bar) or glass (a progress ring).
popup_theme = own
; The custom style (popup_theme = custom), as the gear's editor sets it: the
; notices' layout (own, xbox, playstation, minimal or glass), the accent, the
; background (graphite, black, navy, plum, forest or wine), the effect (none,
; see-through or glow) and whether the list takes its colours.
custom_layout = own
custom_accent = #6BBF3A
custom_background = graphite
custom_effect = none
custom_list = on
; The list: its size in percent (70 to 130), where it shows (middle, left or
; right) and how opaque it is (50 to 100 percent).
list_scale = 100
list_side = middle
list_opacity = 100
; The key that shows the page (F1-F12, a letter or digit, ...; off: none).
key = F4
; What on the pad shows the page too: on (its own button, Xbox or PS), off, or
; 2-3 buttons held together, such as LB+RB+Down (or L1+R1+Down). Windows opens the
; Game Bar on the Xbox button unless that is turned off in the Game Bar's settings.
; The page's gear changes this, the key, the notices' place and their sound.
pad_button = on
; On the page, a key that shows or hides the hidden achievements (off: none;
; a letter or digit types into the search instead).
reveal_key = off
; Where the 100% checklist takes its counts from: auto (the running game, each
; time the list is opened), button (only when asked) or manual (only your ticks).
checklist = auto
; Whether the checklist hides a mission's name until the one before is ticked (no
; spoilers): on or off.
hide_missions = on
; Whether the game stands still, blurred, while the list shows: on or off.
pause_game = on
; Whether the welcome window (the tutorial) shows at the next start; it turns itself
; off once closed, and the last row of the page's gear shows it again: on or off.
tutorial = on
";

/// The settings' file as first written, for the program around them (its
/// name, its key).
fn config_text() -> String {
    let host = host();
    let text = if host.one_file().is_some() {
        // (Nothing of the user's beside it to speak of.)
        CONFIG_TEXT
            .replace(CONFIG_FILES, "")
            .replace(CONFIG_SOUND, "; A notice when one unlocks, with a sound.\n")
    } else {
        CONFIG_TEXT.to_owned()
    };
    text.replace(
        "; VODKA achievements:",
        &format!("; {} achievements:", host.name()),
    )
    .replace(
        "key = F4",
        &format!("key = {}", host.key_name(host.default_key())),
    )
    .replace(
        "popup_position = top-right",
        &format!(
            "popup_position = {}",
            POSITION_NAMES[usize::from(host.default_position().min(5))]
        ),
    )
}

/// A percentage from `low` to `high` ("80" or "80%").
fn percent(value: &str, low: u8, high: u8) -> Option<u8> {
    value
        .trim_end_matches('%')
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|v| (low..=high).contains(v))
}

fn switch(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "yes" => Some(true),
        "off" | "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// A key setting: a key's name, or `off`.
/// The modifiers a page's key can be held with.
pub const MOD_CTRL: u8 = 1;
pub const MOD_SHIFT: u8 = 2;
pub const MOD_ALT: u8 = 4;
const MOD_NAMES: [(u8, &str); 3] = [(MOD_CTRL, "Ctrl"), (MOD_SHIFT, "Shift"), (MOD_ALT, "Alt")];

/// A key setting: a key's name, with the modifiers held with it
/// ("Ctrl+Shift+A"), or `off`.
fn key_setting(value: &str) -> Option<(Option<u8>, u8)> {
    if value.eq_ignore_ascii_case("off") || value.eq_ignore_ascii_case("none") {
        return Some((None, 0));
    }
    let mut parts: Vec<&str> = value.split('+').map(str::trim).collect();
    let key = parts.pop()?;
    let mut mods = 0;
    for part in parts {
        mods |= match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CTRL,
            "shift" => MOD_SHIFT,
            "alt" => MOD_ALT,
            _ => return None,
        };
    }
    host().key(key).map(|k| (Some(k), mods))
}

/// A key with its modifiers, as written: "Ctrl+Shift+A".
fn key_text(key: u8, mods: u8) -> String {
    MOD_NAMES
        .iter()
        .filter(|(bit, _)| mods & bit != 0)
        .map(|(_, name)| (*name).to_owned())
        .chain([host().key_name(key)])
        .collect::<Vec<_>>()
        .join("+")
}

/// The settings in `text`, defaults for what is missing; and the lines not
/// understood.
pub(crate) fn parse_config(text: &str) -> (Config, Vec<String>) {
    let mut c = Config::default();
    let mut bad = Vec::new();
    for line in text.trim_start_matches('\u{FEFF}').lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with([';', '#', '[']) {
            continue;
        }
        let Some((key, value)) = t.split_once('=') else {
            bad.push(t.to_owned());
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        // `#` starts a colour here, so only `;` starts a comment.
        let value = value.split(';').next().unwrap_or("").trim();
        let ok = match key.as_str() {
            "total" => value.parse().map(|v| c.total = v).is_ok(),
            "language" | "lang" => match value.to_ascii_lowercase().as_str() {
                "auto" | "game" => Some((game_lang(), LangFrom::Game)),
                "windows" => Some((windows_lang(), LangFrom::Windows)),
                named => lang_named(named).map(|l| (l, LangFrom::Chosen)),
            }
            .map(|(l, from)| {
                c.lang = l;
                c.lang_from = from;
            })
            .is_some(),
            "popup" => switch(value).map(|v| c.popup = v).is_some(),
            "sound" => switch(value).map(|v| c.sound = v).is_some(),
            "sound_style" => SoundStyle::named(value)
                .map(|v| c.sound_style = v)
                .is_some(),
            "volume" => value
                .trim_end_matches('%')
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|v| (1..=100).contains(v))
                .map(|v| c.volume = v)
                .is_some(),
            "popup_seconds" => value
                .parse::<u32>()
                .ok()
                .filter(|v| (1..=60).contains(v))
                .map(|v| c.seconds = v)
                .is_some(),
            "popup_position" => match value.to_ascii_lowercase().as_str() {
                "top-right" => Some(0),
                "top" | "top-center" | "center" => Some(1),
                "bottom" => Some(2),
                "bottom-right" => Some(3),
                "top-left" => Some(4),
                "bottom-left" => Some(5),
                _ => None,
            }
            .map(|p| c.position = p)
            .is_some(),
            "accent" => hex_colour(value).map(|v| c.accent = v).is_some(),
            "popup_theme" | "theme" if value.eq_ignore_ascii_case("custom") => {
                c.custom = true;
                c.custom_theme = None;
                true
            }
            "custom_layout" => NoticeTheme::parse(value)
                .map(|t| c.custom_layout = t)
                .is_some(),
            "custom_accent" => hex_colour(value).map(|v| c.custom_accent = v).is_some(),
            "custom_background" => BACKGROUNDS
                .iter()
                .position(|(name, _)| name.eq_ignore_ascii_case(value))
                .map(|i| c.custom_background = i as u8)
                .is_some(),
            "custom_effect" => EFFECT_NAMES
                .iter()
                .position(|name| name.eq_ignore_ascii_case(value))
                .map(|i| c.custom_effect = i as u8)
                .is_some(),
            "custom_list" => switch(value).map(|v| c.custom_list = v).is_some(),
            "popup_theme" | "theme" => match NoticeTheme::parse(value) {
                Some(t) => {
                    c.theme = t;
                    c.custom = false;
                    c.custom_theme = None;
                    true
                }
                None => theme_file(value)
                    .map(|(base, _)| {
                        c.theme = base;
                        c.custom = false;
                        c.custom_theme = Some(value.to_owned());
                    })
                    .is_some(),
            },
            "list_scale" => percent(value, 70, 130).map(|v| c.list_scale = v).is_some(),
            "list_opacity" => percent(value, 50, 100)
                .map(|v| c.list_opacity = v)
                .is_some(),
            "checklist" => checklist::Source::parse(value)
                .map(|v| c.checklist = v)
                .is_some(),
            "hide_missions" => switch(value).map(|v| c.veil = v).is_some(),
            "pause_game" => switch(value).map(|v| c.pause = v).is_some(),
            "tutorial" => switch(value).map(|v| c.tutorial = v).is_some(),
            "rejestrator" => switch(value).map(|v| c.recorder = Some(v)).is_some(),
            "list_side" => match value.to_ascii_lowercase().as_str() {
                "middle" | "center" | "centre" => Some(0),
                "left" => Some(1),
                "right" => Some(2),
                _ => None,
            }
            .map(|v| c.list_side = v)
            .is_some(),
            "key" => key_setting(value)
                .map(|(k, mods)| {
                    c.key = k;
                    c.key_mods = mods;
                })
                .is_some(),
            "pad_button" => match switch(value) {
                Some(true) => Some(PadOpen::Guide),
                Some(false) => Some(PadOpen::Off),
                None => parse_combo(value).map(PadOpen::Combo),
            }
            .map(|v| c.pad_open = v)
            .is_some(),
            "reveal_key" => key_setting(value)
                .filter(|(_, mods)| *mods == 0)
                .map(|(k, _)| c.reveal_key = k)
                .is_some(),
            _ => false,
        };
        if !ok {
            bad.push(t.to_owned());
        }
    }
    if c.custom {
        c.theme = c.custom_layout;
    }
    (c, bad)
}

const NAMES_TEXT: &str = "\
# Your own names for the achievements, shown in place of their numbers.
# One per line: <number>=<name> | <description> | <points> | /<goal> | secret
# Only the name is needed. \"secret\" keeps one folded among the hidden
# achievements on the page until it unlocks; \"/100\" shows its progress as a
# count (59/100) worked out from the percentage the game reports. For example:
# 12=My first one | Do the first thing. | 10
# 13=Collector | Find 100 things. | 20 | /100
# achievements-names-en.txt or achievements-names-pl.txt, if there, is read in
# its place for that language. Pictures: achievements-icons\\<number>.png.
# For some games VODKA has the names built in (no pictures); a number named
# here replaces its built-in name. This file is yours and is only read.
";

/// The settings as they are now: as read (`read_config`), or as the
/// page's gear changed them since.
static CHANGED: std::sync::atomic::AtomicPtr<Config> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn config() -> &'static Config {
    let changed = CHANGED.load(Ordering::Acquire);
    if changed.is_null() {
        return read_config();
    }
    // SAFETY: set only from a leaked box (`change_config`), never freed.
    unsafe { &*changed }
}

/// The settings with `change` made, kept and written to the settings'
/// file (`name = value`). A few changes a session: each new one is kept
/// for good, as the read one is, so a reference to one stays good.
fn change_config(change: impl FnOnce(&mut Config), name: &str, value: &str) {
    let mut c = config().clone();
    change(&mut c);
    host().set_toast_anchor(c.position);
    CHANGED.store(Box::into_raw(Box::new(c)), Ordering::Release);
    let text = store::read(CONFIG_FILE)
        .map(|bytes| decode(&bytes))
        .unwrap_or_else(|_| config_text());
    if let Err(e) = store::write(CONFIG_FILE, &with_setting(&text, name, value)) {
        tracing::warn!("achievements: settings not written: {e}");
    }
}

/// The settings as first written, with the values `old` has.
fn settings_of(old: &str) -> String {
    let set = old.lines().filter_map(|l| {
        let l = l.trim();
        let (name, value) = l.split_once('=')?;
        (!l.starts_with([';', '#'])).then_some((name.trim(), value.trim()))
    });
    set.fold(config_text(), |text, (name, value)| {
        with_setting(&text, name, value)
    })
}

/// `text` with the setting `name` set to `value`: its line replaced,
/// comments and the rest kept; added at the end when missing.
fn with_setting(text: &str, name: &str, value: &str) -> String {
    let text = text.trim_start_matches('\u{FEFF}');
    let ends = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let line = format!("{name} = {value}");
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|l| {
            let t = l.trim();
            let named = !t.starts_with([';', '#'])
                && t.split_once('=')
                    .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(name));
            if named && !found {
                found = true;
                line.clone()
            } else {
                l.to_owned()
            }
        })
        .collect();
    if !found {
        out.push(line);
    }
    out.join(ends) + ends
}

/// The settings, read once (the file and the names' file are written with
/// their defaults when missing).
/// The themes' folder with its example, when there is no folder yet.
fn write_theme_example() {
    let Some(dir) = path_of(THEMES_DIR) else {
        return;
    };
    if dir.exists() || std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = write_whole(&dir.join("example-dusk.ini"), THEME_EXAMPLE);
}

fn read_config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(|| {
        if host().one_file().is_none() && path_of(CONFIG_FILE).is_none() {
            return Config::default();
        }
        let text = match store::read(CONFIG_FILE) {
            Ok(bytes) => decode(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Err(e) = store::write(CONFIG_FILE, &config_text()) {
                    tracing::warn!(
                        "achievements: settings not written ({e}), the defaults are used"
                    );
                }
                if let Some(names) = path_of(NAMES_FILE)
                    && !names.exists()
                {
                    let _ = write_whole(&names, NAMES_TEXT);
                }
                write_theme_example();
                config_text()
            }
            Err(e) => {
                tracing::warn!("achievements: settings not read ({e}), the defaults are used");
                String::new()
            }
        };
        let (mut config, bad) = parse_config(&text);
        if config.total == 0 {
            config.total = built_in_names(host().title_id(), Lang::En)
                .map_or(0, |list| parse_names(list).len() as u32);
        }
        for line in bad {
            tracing::warn!(line, "achievements: setting not understood, ignored");
        }
        tracing::info!(?config, "achievements: settings");
        host().set_toast_anchor(config.position);
        config
    })
}

/// One achievement as the user named it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) detail: String,
    pub(crate) points: Option<u32>,
    /// Folded among the hidden achievements until it unlocks.
    pub(crate) secret: bool,
    /// How many it takes, to show its progress as a count.
    pub(crate) goal: Option<u32>,
}

/// The user's names: `<id>=<name> | <description> | <points> | secret`
/// lines (`#` and `;` comments); only the name is needed.
pub(crate) fn parse_names(text: &str) -> BTreeMap<u32, Entry> {
    text.trim_start_matches('\u{FEFF}')
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            if t.starts_with(['#', ';']) {
                return None;
            }
            let (id, rest) = t.split_once('=')?;
            let id = id.trim().parse().ok()?;
            let mut fields = rest.split('|').map(str::trim);
            let mut e = Entry {
                name: fields.next().unwrap_or("").to_owned(),
                detail: fields.next().unwrap_or("").to_owned(),
                ..Entry::default()
            };
            for f in fields {
                if let Some(goal) = f.strip_prefix('/').and_then(|g| g.trim().parse().ok()) {
                    e.goal = Some(goal).filter(|&g| g > 0);
                } else if let Ok(points) = f.parse() {
                    e.points = Some(points);
                } else if matches!(
                    f.to_lowercase().as_str(),
                    "secret" | "hidden" | "ukryte" | "ukryty" | "tajne"
                ) {
                    e.secret = true;
                }
            }
            (!e.name.is_empty() || !e.detail.is_empty()).then_some((id, e))
        })
        .collect()
}

/// The names' file for a language: `achievements-names-en.txt`.
fn names_file_for(lang: Lang) -> String {
    NAMES_FILE.replace(".txt", &format!("-{}.txt", lang.code()))
}

/// VODKA's own lists of some titles' achievements (names, descriptions and
/// points as publicly listed; no pictures), by title id and language.
const BUILT_IN: &[(u32, Lang, &str)] = &[
    (
        0x7952_987A,
        Lang::En,
        include_str!("titles/7952987A-en.txt"),
    ),
    (
        0x7952_987A,
        Lang::Pl,
        include_str!("titles/7952987A-pl.txt"),
    ),
    (
        0x7952_987A,
        Lang::De,
        include_str!("titles/7952987A-de.txt"),
    ),
    (
        0x7952_987A,
        Lang::Fr,
        include_str!("titles/7952987A-fr.txt"),
    ),
    (
        0x7952_987A,
        Lang::It,
        include_str!("titles/7952987A-it.txt"),
    ),
    (
        0x7952_987A,
        Lang::Es,
        include_str!("titles/7952987A-es.txt"),
    ),
    (
        0x7952_987A,
        Lang::Pt,
        include_str!("titles/7952987A-pt.txt"),
    ),
    (
        0x7952_987A,
        Lang::Ru,
        include_str!("titles/7952987A-ru.txt"),
    ),
    (
        0x7952_987A,
        Lang::Ja,
        include_str!("titles/7952987A-ja.txt"),
    ),
    (
        0x7952_987A,
        Lang::Ar,
        include_str!("titles/7952987A-ar.txt"),
    ),
];

/// The built-in list of `title`'s achievements in `lang` (else in
/// English), if VODKA has one.
fn built_in_names(title: u32, lang: Lang) -> Option<&'static str> {
    let of = |l: Lang| {
        BUILT_IN
            .iter()
            .find(|(id, at, _)| *id == title && *at == l)
            .map(|(.., list)| *list)
    };
    of(lang).or_else(|| of(Lang::En))
}

/// The names, read each time (the file is small, and may be edited while
/// playing): the built-in list if there is one, each number the user named
/// in the language's own file (else `achievements-names.txt`) in place of
/// its built-in one.
fn names() -> BTreeMap<u32, Entry> {
    let lang = config().lang;
    let mut names = built_in_names(host().title_id(), lang)
        .map(parse_names)
        .unwrap_or_default();
    let own = [names_file_for(lang), NAMES_FILE.to_owned()]
        .iter()
        .filter_map(|name| path_of(name))
        .find_map(|p| std::fs::read(p).ok())
        .map(|b| parse_names(&decode(&b)))
        .unwrap_or_default();
    names.extend(own);
    names
}

// ------------------------------------------------------------ the words

struct Words {
    unlocked: &'static str,
    page: &'static str,
    unlocked_on: &'static str,
    unlocked_section: &'static str,
    locked_section: &'static str,
    hidden_section: &'static str,
    hidden_count: &'static str,
    hidden_detail: &'static str,
    masked_name: &'static str,
    masked_detail: &'static str,
    expand: &'static str,
    show: &'static str,
    collapse: &'static str,
    conceal: &'static str,
    pad: &'static str,
    see_all: &'static str,
    choose: &'static str,
    page_jump: &'static str,
    /// The triggers' (a section up or down).
    section_jump: &'static str,
    close: &'static str,
    points: &'static str,
    kept: &'static str,
    nothing: &'static str,
    filters: [&'static str; 3],
    find: &'static str,
    type_key: &'static str,
    space: &'static str,
    done: &'static str,
    platinum: &'static str,
    /// A trophy's grades, by `Grade`.
    grades: [&'static str; 4],
    search: &'static str,
    search_pad: &'static str,
    /// Beside the caret of a clicked, empty search box.
    type_hint: &'static str,
    cursor: &'static str,
    symbols: &'static str,
    accents: &'static str,
    caps: &'static str,
    backspace: &'static str,
    clear: &'static str,
    no_match: &'static str,
    /// Around the searched text after `no_match`.
    quote: [&'static str; 2],
    months: [&'static str; 12],
    /// The gear's page.
    settings: &'static str,
    set_key: &'static str,
    set_key_detail: &'static str,
    set_pad: &'static str,
    set_position: &'static str,
    set_position_detail: &'static str,
    set_sound: &'static str,
    set_sound_detail: &'static str,
    set_lang: &'static str,
    set_lang_detail: &'static str,
    /// The language as the game has it.
    lang_game: &'static str,
    /// The style of one's own, its editor's heading and the button to it.
    custom: &'static str,
    custom_title: &'static str,
    edit: &'static str,
    set_layout: &'static str,
    set_layout_detail: &'static str,
    set_accent: &'static str,
    set_accent_detail: &'static str,
    set_background: &'static str,
    set_background_detail: &'static str,
    set_effect: &'static str,
    set_effect_detail: &'static str,
    /// By `Config::custom_effect`.
    effects: [&'static str; 3],
    set_list_look: &'static str,
    set_list_look_detail: &'static str,
    yes: &'static str,
    no: &'static str,
    /// The Key and Pad rows' button that puts their default back.
    default: &'static str,
    set_backup: &'static str,
    set_backup_detail: &'static str,
    set_restore: &'static str,
    set_restore_detail: &'static str,
    backup_none: &'static str,
    backed_up: &'static str,
    press_again: &'static str,
    restored: &'static str,
    copies: &'static str,
    set_seconds: &'static str,
    set_seconds_detail: &'static str,
    /// After a number of seconds: " s".
    secs: &'static str,
    set_theme: &'static str,
    set_theme_detail: &'static str,
    /// By `NoticeTheme::ALL`.
    themes: [&'static str; 5],
    off: &'static str,
    /// By `Config::position`.
    positions: [&'static str; 6],
    press_key: &'static str,
    hold_pad: &'static str,
    pad_cancel: &'static str,
    key_taken: &'static str,
    change: &'static str,
    back: &'static str,
    cancel: &'static str,
}

const EN: Words = Words {
    unlocked: "Achievement unlocked!",
    page: "Achievements",
    unlocked_on: "Unlocked",
    unlocked_section: "UNLOCKED ACHIEVEMENTS",
    locked_section: "LOCKED ACHIEVEMENTS",
    hidden_section: "HIDDEN ACHIEVEMENTS",
    hidden_count: "Hidden achievements:",
    hidden_detail: "Details for these achievements will be revealed once unlocked.",
    masked_name: "Hidden achievement",
    masked_detail: "Spoiler: choose it to reveal just this one.",
    expand: "expand",
    show: "reveal",
    collapse: "collapse",
    conceal: "hide",
    pad: "pad button",
    see_all: "see them all",
    choose: "select",
    section_jump: "section",
    page_jump: "scroll",
    close: "close",
    points: "pts",
    kept: "Kept on this PC only. No account, no network.",
    nothing: "Nothing unlocked yet.",
    filters: ["All", "Unlocked", "Locked"],
    find: "search",
    type_key: "type",
    space: "Space",
    done: "Done",
    platinum: "Platinum! Every achievement unlocked",
    grades: ["Bronze", "Silver", "Gold", "Platinum"],
    search: "Search: start typing",
    search_pad: "Search",
    type_hint: "type on your keyboard",
    cursor: "Cursor",
    symbols: "Symbols",
    accents: "Accents",
    caps: "Caps",
    backspace: "Backspace",
    clear: "clear",
    no_match: "Nothing matches",
    quote: ["“", "”"],
    months: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    settings: "Settings",
    set_key: "Open with a key",
    set_key_detail: "Shows and hides this list",
    set_pad: "Open with the pad",
    set_position: "Where notices show",
    set_position_detail: "The unlock notices' place on the screen",
    set_sound: "Volume",
    set_sound_detail: "How loud the sound is, or off",
    set_lang: "Language",
    set_lang_detail: "Of the list and the notices",
    lang_game: "Game",
    custom: "Custom",
    custom_title: "Custom style",
    edit: "Edit",
    set_layout: "Notice layout",
    set_layout_detail: "Its shape and what goes where",
    set_accent: "Accent colour",
    set_accent_detail: "Bars, outlines and highlights",
    set_background: "Background",
    set_background_detail: "The colours under the notices and the list",
    set_effect: "Effect",
    set_effect_detail: "See-through, or a glow around the notice",
    effects: ["None", "See-through", "Glow"],
    set_list_look: "The list in these colours",
    set_list_look_detail: "The achievements list in this style too",
    yes: "Yes",
    no: "No",
    default: "Default",
    set_backup: "Back up progress",
    set_backup_detail: "A copy of the progress now; one is also made at start when it changed",
    set_restore: "Restore the last copy",
    set_restore_detail: "The progress now is copied first",
    backup_none: "No copy yet",
    backed_up: "Copy made",
    press_again: "Press again to restore",
    restored: "Restored",
    copies: "Copies:",
    set_seconds: "How long notices stay",
    set_seconds_detail: "Seconds a notice stays on the screen",
    secs: " s",
    set_theme: "Notice style",
    set_theme_detail: "How the unlock notices look",
    themes: [
        "Original",
        "Xbox style",
        "PlayStation style",
        "Minimal",
        "Glass",
    ],
    off: "Off",
    positions: [
        "Top right",
        "Top, middle",
        "Bottom, middle",
        "Bottom right",
        "Top left",
        "Bottom left",
    ],
    press_key: "Press a key, or Ctrl / Shift / Alt with a key...",
    hold_pad: "Hold 2-3 buttons for a second...",
    pad_cancel: "One button alone cancels",
    key_taken: "Letters, digits and the list's own keys need Ctrl, Shift or Alt with them",
    change: "change",
    back: "back",
    cancel: "cancel",
};

const PL: Words = Words {
    unlocked: "Osiągnięcie odblokowane!",
    page: "Osiągnięcia",
    unlocked_on: "Odblokowano:",
    unlocked_section: "ODBLOKOWANE OSIĄGNIĘCIA",
    locked_section: "NIEODBLOKOWANE OSIĄGNIĘCIA",
    hidden_section: "UKRYTE OSIĄGNIĘCIA",
    hidden_count: "Ukryte osiągnięcia:",
    hidden_detail: "Szczegóły tych osiągnięć zostaną podane po ich odblokowaniu.",
    masked_name: "Ukryte osiągnięcie",
    masked_detail: "Spoiler: wybierz, aby odkryć tylko to jedno.",
    expand: "rozwiń",
    show: "odkryj",
    collapse: "zwiń",
    conceal: "ukryj",
    pad: "przycisk pada",
    see_all: "lista osiągnięć",
    choose: "wybór",
    section_jump: "sekcja",
    page_jump: "przewiń",
    close: "zamknij",
    points: "pkt",
    kept: "Zapisane tylko na tym PC. Bez konta i sieci.",
    nothing: "Nic jeszcze nie odblokowano.",
    filters: ["Wszystkie", "Zdobyte", "Niezdobyte"],
    find: "szukaj",
    type_key: "wpisz",
    space: "Spacja",
    done: "Gotowe",
    platinum: "Platyna! Wszystkie osiągnięcia zdobyte",
    grades: ["Brąz", "Srebro", "Złoto", "Platyna"],
    search: "Szukaj: zacznij pisać",
    search_pad: "Szukaj",
    type_hint: "pisz na klawiaturze",
    cursor: "Kursor",
    symbols: "Symbole",
    accents: "Akcenty",
    caps: "Caps",
    backspace: "Usuń",
    clear: "wyczyść",
    no_match: "Nic nie pasuje do",
    quote: ["„", "”"],
    months: [
        "sty", "lut", "mar", "kwi", "maj", "cze", "lip", "sie", "wrz", "paź", "lis", "gru",
    ],
    settings: "Ustawienia",
    set_key: "Otwieranie klawiszem",
    set_key_detail: "Pokazuje i chowa tę listę",
    set_pad: "Otwieranie padem",
    set_position: "Miejsce powiadomień",
    set_position_detail: "Gdzie na ekranie pokazują się powiadomienia",
    set_sound: "Głośność",
    set_sound_detail: "Jak głośny jest dźwięk, albo wyłączony",
    set_lang: "Język",
    set_lang_detail: "Listy i powiadomień",
    lang_game: "Gra",
    custom: "Własny",
    custom_title: "Własny styl",
    edit: "Edytuj",
    set_layout: "Układ powiadomienia",
    set_layout_detail: "Kształt i ułożenie elementów",
    set_accent: "Kolor akcentu",
    set_accent_detail: "Paski, obwódki i wyróżnienia",
    set_background: "Tło",
    set_background_detail: "Kolory pod powiadomieniami i listą",
    set_effect: "Efekt",
    set_effect_detail: "Przezroczystość albo poświata wokół powiadomienia",
    effects: ["Brak", "Przezroczystość", "Poświata"],
    set_list_look: "Lista w tych kolorach",
    set_list_look_detail: "Lista osiągnięć też w tym stylu",
    yes: "Tak",
    no: "Nie",
    default: "Domyślny",
    set_backup: "Kopia postępu",
    set_backup_detail: "Kopiuje postęp teraz; sama robi się też przy starcie, gdy postęp się zmienił",
    set_restore: "Przywróć ostatnią kopię",
    set_restore_detail: "Obecny postęp najpierw trafia do kopii",
    backup_none: "Brak kopii",
    backed_up: "Kopia zrobiona",
    press_again: "Naciśnij jeszcze raz, aby przywrócić",
    restored: "Przywrócono",
    copies: "Kopie:",
    set_seconds: "Czas powiadomień",
    set_seconds_detail: "Ile sekund powiadomienie zostaje na ekranie",
    secs: " s",
    set_theme: "Wygląd powiadomień",
    set_theme_detail: "Jak wyglądają powiadomienia o odblokowaniu",
    themes: [
        "Oryginalny",
        "Styl Xbox",
        "Styl PlayStation",
        "Minimalny",
        "Szkło",
    ],
    off: "Wyłączone",
    positions: [
        "Prawy górny róg",
        "Góra, środek",
        "Dół, środek",
        "Prawy dolny róg",
        "Lewy górny róg",
        "Lewy dolny róg",
    ],
    press_key: "Naciśnij klawisz albo Ctrl / Shift / Alt z klawiszem...",
    hold_pad: "Przytrzymaj 2-3 przyciski przez sekundę...",
    pad_cancel: "Jeden przycisk anuluje",
    key_taken: "Litery, cyfry i klawisze listy tylko z Ctrl, Shift albo Alt",
    change: "zmień",
    back: "wróć",
    cancel: "anuluj",
};

const DE: Words = Words {
    unlocked: "Erfolg freigeschaltet!",
    page: "Erfolge",
    unlocked_on: "Freigeschaltet:",
    unlocked_section: "FREIGESCHALTETE ERFOLGE",
    locked_section: "GESPERRTE ERFOLGE",
    hidden_section: "VERSTECKTE ERFOLGE",
    hidden_count: "Versteckte Erfolge:",
    hidden_detail: "Details zu diesen Erfolgen werden nach dem Freischalten angezeigt.",
    masked_name: "Versteckter Erfolg",
    masked_detail: "Spoiler: auswählen, um nur diesen aufzudecken.",
    expand: "ausklappen",
    show: "aufdecken",
    collapse: "einklappen",
    conceal: "verbergen",
    pad: "Pad-Taste",
    see_all: "alle ansehen",
    choose: "auswählen",
    section_jump: "Abschnitt",
    page_jump: "blättern",
    close: "schließen",
    points: "Pkt.",
    kept: "Nur auf diesem PC gespeichert. Kein Konto, kein Netz.",
    nothing: "Noch nichts freigeschaltet.",
    filters: ["Alle", "Freigeschaltet", "Gesperrt"],
    find: "suchen",
    type_key: "tippen",
    space: "Leertaste",
    done: "Fertig",
    platinum: "Platin! Alle Erfolge freigeschaltet",
    search: "Suche: einfach lostippen",
    search_pad: "Suche",
    type_hint: "auf der Tastatur tippen",
    cursor: "Cursor",
    symbols: "Symbole",
    accents: "Akzente",
    caps: "Groß",
    backspace: "Löschen",
    clear: "leeren",
    no_match: "Keine Treffer für",
    quote: ["„", "“"],
    months: [
        "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sep.", "Okt.", "Nov.",
        "Dez.",
    ],
    settings: "Einstellungen",
    set_key: "Mit einer Taste öffnen",
    set_key_detail: "Zeigt und verbirgt diese Liste",
    set_pad: "Mit dem Pad öffnen",
    set_position: "Ort der Meldungen",
    set_position_detail: "Wo die Meldungen auf dem Bildschirm erscheinen",
    set_sound: "Lautstärke",
    set_sound_detail: "Wie laut der Ton ist, oder aus",
    set_lang: "Sprache",
    set_lang_detail: "Der Liste und der Meldungen",
    lang_game: "Spiel",
    custom: "Eigener",
    custom_title: "Eigener Stil",
    edit: "Bearbeiten",
    set_layout: "Aufbau der Meldung",
    set_layout_detail: "Form und Anordnung",
    set_accent: "Akzentfarbe",
    set_accent_detail: "Balken, Rahmen und Hervorhebungen",
    set_background: "Hintergrund",
    set_background_detail: "Die Farben unter Meldungen und Liste",
    set_effect: "Effekt",
    set_effect_detail: "Durchscheinend oder ein Leuchten um die Meldung",
    effects: ["Keiner", "Durchscheinend", "Leuchten"],
    set_list_look: "Die Liste in diesen Farben",
    set_list_look_detail: "Auch die Erfolgsliste in diesem Stil",
    yes: "Ja",
    no: "Nein",
    default: "Standard",
    set_backup: "Fortschritt sichern",
    set_backup_detail: "Kopiert den Fortschritt jetzt (auch bei jedem Start)",
    set_restore: "Letzte Kopie wiederherstellen",
    set_restore_detail: "Der jetzige Fortschritt wird vorher gesichert",
    backup_none: "Noch keine Kopie",
    backed_up: "Kopie erstellt",
    press_again: "Zum Wiederherstellen erneut drücken",
    restored: "Wiederhergestellt",
    copies: "Kopien:",
    set_seconds: "Anzeigedauer",
    set_seconds_detail: "Wie viele Sekunden eine Meldung bleibt",
    secs: " s",
    set_theme: "Stil der Meldungen",
    set_theme_detail: "Wie die Meldungen aussehen",
    themes: [
        "Original",
        "Xbox-Stil",
        "PlayStation-Stil",
        "Minimal",
        "Glas",
    ],
    off: "Aus",
    positions: [
        "Oben rechts",
        "Oben, Mitte",
        "Unten, Mitte",
        "Unten rechts",
        "Oben links",
        "Unten links",
    ],
    press_key: "Taste drücken, auch mit Ctrl / Shift / Alt...",
    hold_pad: "2-3 Tasten eine Sekunde halten...",
    pad_cancel: "Eine einzelne Taste bricht ab",
    key_taken: "Buchstaben, Ziffern und die Tasten der Liste nur mit Ctrl, Shift oder Alt",
    change: "ändern",
    back: "zurück",
    cancel: "abbrechen",
    grades: ["Bronze", "Silber", "Gold", "Platin"],
};

const FR: Words = Words {
    unlocked: "Succès déverrouillé !",
    page: "Succès",
    unlocked_on: "Déverrouillé le",
    unlocked_section: "SUCCÈS DÉVERROUILLÉS",
    locked_section: "SUCCÈS VERROUILLÉS",
    hidden_section: "SUCCÈS SECRETS",
    hidden_count: "Succès secrets :",
    hidden_detail: "Les détails de ces succès seront révélés une fois déverrouillés.",
    masked_name: "Succès secret",
    masked_detail: "Spoiler : sélectionnez-le pour ne révéler que celui-ci.",
    expand: "déplier",
    show: "révéler",
    collapse: "replier",
    conceal: "masquer",
    pad: "bouton de la manette",
    see_all: "tout voir",
    choose: "choisir",
    section_jump: "section",
    page_jump: "défiler",
    close: "fermer",
    points: "pts",
    kept: "Gardé sur ce PC uniquement. Sans compte ni réseau.",
    nothing: "Rien de déverrouillé pour l'instant.",
    filters: ["Tous", "Déverrouillés", "Verrouillés"],
    find: "rechercher",
    type_key: "saisir",
    space: "Espace",
    done: "OK",
    platinum: "Platine ! Tous les succès déverrouillés",
    search: "Recherche : tapez pour chercher",
    search_pad: "Rechercher",
    type_hint: "tapez au clavier",
    cursor: "Curseur",
    symbols: "Symboles",
    accents: "Accents",
    caps: "Maj",
    backspace: "Effacer",
    clear: "vider",
    no_match: "Aucun résultat pour",
    quote: ["« ", " »"],
    months: [
        "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.",
        "déc.",
    ],
    settings: "Paramètres",
    set_key: "Ouvrir avec une touche",
    set_key_detail: "Affiche et masque cette liste",
    set_pad: "Ouvrir avec la manette",
    set_position: "Position des notifications",
    set_position_detail: "L'endroit de l'écran où elles apparaissent",
    set_sound: "Volume",
    set_sound_detail: "Le volume du son, ou coupé",
    set_lang: "Langue",
    set_lang_detail: "De la liste et des notifications",
    lang_game: "Jeu",
    custom: "Personnalisé",
    custom_title: "Style personnalisé",
    edit: "Modifier",
    set_layout: "Disposition",
    set_layout_detail: "La forme et la place des éléments",
    set_accent: "Couleur d'accent",
    set_accent_detail: "Barres, contours et surlignages",
    set_background: "Fond",
    set_background_detail: "Les couleurs sous les notifications et la liste",
    set_effect: "Effet",
    set_effect_detail: "Transparence ou halo autour de la notification",
    effects: ["Aucun", "Transparent", "Halo"],
    set_list_look: "La liste dans ces couleurs",
    set_list_look_detail: "La liste des succès dans ce style aussi",
    yes: "Oui",
    no: "Non",
    default: "Par défaut",
    set_backup: "Sauvegarder la progression",
    set_backup_detail: "Copie la progression maintenant (aussi à chaque démarrage)",
    set_restore: "Restaurer la dernière copie",
    set_restore_detail: "La progression actuelle est d'abord copiée",
    backup_none: "Aucune copie",
    backed_up: "Copie faite",
    press_again: "Appuyez encore pour restaurer",
    restored: "Restauré",
    copies: "Copies :",
    set_seconds: "Durée des notifications",
    set_seconds_detail: "Combien de secondes une notification reste affichée",
    secs: " s",
    set_theme: "Style des notifications",
    set_theme_detail: "L'apparence des notifications",
    themes: [
        "Original",
        "Style Xbox",
        "Style PlayStation",
        "Minimal",
        "Verre",
    ],
    off: "Désactivé",
    positions: [
        "En haut à droite",
        "En haut, au centre",
        "En bas, au centre",
        "En bas à droite",
        "En haut à gauche",
        "En bas à gauche",
    ],
    press_key: "Appuyez sur une touche, seule ou avec Ctrl / Shift / Alt...",
    hold_pad: "Maintenez 2-3 boutons une seconde...",
    pad_cancel: "Un seul bouton annule",
    key_taken: "Lettres, chiffres et touches de la liste seulement avec Ctrl, Shift ou Alt",
    change: "modifier",
    back: "retour",
    cancel: "annuler",
    grades: ["Bronze", "Argent", "Or", "Platine"],
};

const IT: Words = Words {
    unlocked: "Obiettivo sbloccato!",
    page: "Obiettivi",
    unlocked_on: "Sbloccato il",
    unlocked_section: "OBIETTIVI SBLOCCATI",
    locked_section: "OBIETTIVI BLOCCATI",
    hidden_section: "OBIETTIVI NASCOSTI",
    hidden_count: "Obiettivi nascosti:",
    hidden_detail: "I dettagli di questi obiettivi saranno svelati una volta sbloccati.",
    masked_name: "Obiettivo nascosto",
    masked_detail: "Spoiler: selezionalo per svelare solo questo.",
    expand: "espandi",
    show: "svela",
    collapse: "comprimi",
    conceal: "nascondi",
    pad: "tasto del pad",
    see_all: "vedili tutti",
    choose: "seleziona",
    section_jump: "sezione",
    page_jump: "scorri",
    close: "chiudi",
    points: "pt",
    kept: "Salvato solo su questo PC. Nessun account, nessuna rete.",
    nothing: "Ancora nulla di sbloccato.",
    filters: ["Tutti", "Sbloccati", "Bloccati"],
    find: "cerca",
    type_key: "scrivi",
    space: "Spazio",
    done: "Fatto",
    platinum: "Platino! Tutti gli obiettivi sbloccati",
    search: "Cerca: inizia a scrivere",
    search_pad: "Cerca",
    type_hint: "scrivi con la tastiera",
    cursor: "Cursore",
    symbols: "Simboli",
    accents: "Accenti",
    caps: "Maiusc",
    backspace: "Cancella",
    clear: "svuota",
    no_match: "Nessun risultato per",
    quote: ["«", "»"],
    months: [
        "gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic",
    ],
    settings: "Impostazioni",
    set_key: "Apri con un tasto",
    set_key_detail: "Mostra e nasconde questa lista",
    set_pad: "Apri con il pad",
    set_position: "Posizione delle notifiche",
    set_position_detail: "Dove compaiono sullo schermo le notifiche",
    set_sound: "Volume",
    set_sound_detail: "Quanto è forte il suono, o spento",
    set_lang: "Lingua",
    set_lang_detail: "Della lista e delle notifiche",
    lang_game: "Gioco",
    custom: "Personalizzato",
    custom_title: "Stile personalizzato",
    edit: "Modifica",
    set_layout: "Disposizione",
    set_layout_detail: "Forma e posizione degli elementi",
    set_accent: "Colore di accento",
    set_accent_detail: "Barre, bordi ed evidenziazioni",
    set_background: "Sfondo",
    set_background_detail: "I colori sotto notifiche e lista",
    set_effect: "Effetto",
    set_effect_detail: "Trasparenza o alone attorno alla notifica",
    effects: ["Nessuno", "Trasparente", "Alone"],
    set_list_look: "La lista in questi colori",
    set_list_look_detail: "Anche la lista degli obiettivi in questo stile",
    yes: "Sì",
    no: "No",
    default: "Predefinito",
    set_backup: "Copia dei progressi",
    set_backup_detail: "Copia ora i progressi (anche a ogni avvio)",
    set_restore: "Ripristina l'ultima copia",
    set_restore_detail: "I progressi attuali vengono prima copiati",
    backup_none: "Nessuna copia",
    backed_up: "Copia fatta",
    press_again: "Premi di nuovo per ripristinare",
    restored: "Ripristinato",
    copies: "Copie:",
    set_seconds: "Durata delle notifiche",
    set_seconds_detail: "Quanti secondi resta sullo schermo una notifica",
    secs: " s",
    set_theme: "Stile delle notifiche",
    set_theme_detail: "L'aspetto delle notifiche",
    themes: [
        "Originale",
        "Stile Xbox",
        "Stile PlayStation",
        "Minimale",
        "Vetro",
    ],
    off: "Disattivato",
    positions: [
        "In alto a destra",
        "In alto, al centro",
        "In basso, al centro",
        "In basso a destra",
        "In alto a sinistra",
        "In basso a sinistra",
    ],
    press_key: "Premi un tasto, anche con Ctrl / Shift / Alt...",
    hold_pad: "Tieni premuti 2-3 tasti per un secondo...",
    pad_cancel: "Un solo tasto annulla",
    key_taken: "Lettere, cifre e i tasti della lista solo con Ctrl, Shift o Alt",
    change: "cambia",
    back: "indietro",
    cancel: "annulla",
    grades: ["Bronzo", "Argento", "Oro", "Platino"],
};

const ES: Words = Words {
    unlocked: "¡Logro desbloqueado!",
    page: "Logros",
    unlocked_on: "Desbloqueado el",
    unlocked_section: "LOGROS DESBLOQUEADOS",
    locked_section: "LOGROS BLOQUEADOS",
    hidden_section: "LOGROS OCULTOS",
    hidden_count: "Logros ocultos:",
    hidden_detail: "Los detalles de estos logros se mostrarán al desbloquearlos.",
    masked_name: "Logro oculto",
    masked_detail: "Spoiler: selecciónalo para revelar solo este.",
    expand: "desplegar",
    show: "revelar",
    collapse: "plegar",
    conceal: "ocultar",
    pad: "botón del mando",
    see_all: "verlos todos",
    choose: "elegir",
    section_jump: "sección",
    page_jump: "desplazar",
    close: "cerrar",
    points: "pts",
    kept: "Guardado solo en este PC. Sin cuenta ni red.",
    nothing: "Aún no hay nada desbloqueado.",
    filters: ["Todos", "Desbloqueados", "Bloqueados"],
    find: "buscar",
    type_key: "escribir",
    space: "Espacio",
    done: "Listo",
    platinum: "¡Platino! Todos los logros desbloqueados",
    search: "Buscar: empieza a escribir",
    search_pad: "Buscar",
    type_hint: "escribe con el teclado",
    cursor: "Cursor",
    symbols: "Símbolos",
    accents: "Acentos",
    caps: "Mayús",
    backspace: "Borrar",
    clear: "vaciar",
    no_match: "Nada coincide con",
    quote: ["«", "»"],
    months: [
        "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic",
    ],
    settings: "Ajustes",
    set_key: "Abrir con una tecla",
    set_key_detail: "Muestra y oculta esta lista",
    set_pad: "Abrir con el mando",
    set_position: "Posición de los avisos",
    set_position_detail: "Dónde aparecen los avisos en la pantalla",
    set_sound: "Volumen",
    set_sound_detail: "Lo fuerte que suena, o apagado",
    set_lang: "Idioma",
    set_lang_detail: "De la lista y los avisos",
    lang_game: "Juego",
    custom: "Personalizado",
    custom_title: "Estilo personalizado",
    edit: "Editar",
    set_layout: "Diseño del aviso",
    set_layout_detail: "Su forma y el lugar de cada cosa",
    set_accent: "Color de acento",
    set_accent_detail: "Barras, bordes y resaltados",
    set_background: "Fondo",
    set_background_detail: "Los colores bajo los avisos y la lista",
    set_effect: "Efecto",
    set_effect_detail: "Transparencia o un brillo alrededor del aviso",
    effects: ["Ninguno", "Transparente", "Brillo"],
    set_list_look: "La lista en estos colores",
    set_list_look_detail: "La lista de logros también en este estilo",
    yes: "Sí",
    no: "No",
    default: "Predeterminado",
    set_backup: "Copia del progreso",
    set_backup_detail: "Copia el progreso ahora (también en cada inicio)",
    set_restore: "Restaurar la última copia",
    set_restore_detail: "El progreso actual se copia antes",
    backup_none: "Sin copias",
    backed_up: "Copia hecha",
    press_again: "Pulsa otra vez para restaurar",
    restored: "Restaurado",
    copies: "Copias:",
    set_seconds: "Duración de los avisos",
    set_seconds_detail: "Cuántos segundos se queda un aviso en pantalla",
    secs: " s",
    set_theme: "Estilo de los avisos",
    set_theme_detail: "Cómo se ven los avisos",
    themes: [
        "Original",
        "Estilo Xbox",
        "Estilo PlayStation",
        "Mínimo",
        "Cristal",
    ],
    off: "Desactivado",
    positions: [
        "Arriba a la derecha",
        "Arriba, centro",
        "Abajo, centro",
        "Abajo a la derecha",
        "Arriba a la izquierda",
        "Abajo a la izquierda",
    ],
    press_key: "Pulsa una tecla, sola o con Ctrl / Shift / Alt...",
    hold_pad: "Mantén 2-3 botones un segundo...",
    pad_cancel: "Un solo botón cancela",
    key_taken: "Letras, números y las teclas de la lista solo con Ctrl, Shift o Alt",
    change: "cambiar",
    back: "volver",
    cancel: "cancelar",
    grades: ["Bronce", "Plata", "Oro", "Platino"],
};

const PT: Words = Words {
    unlocked: "Conquista desbloqueada!",
    page: "Conquistas",
    unlocked_on: "Desbloqueada em",
    unlocked_section: "CONQUISTAS DESBLOQUEADAS",
    locked_section: "CONQUISTAS BLOQUEADAS",
    hidden_section: "CONQUISTAS OCULTAS",
    hidden_count: "Conquistas ocultas:",
    hidden_detail: "Os detalhes destas conquistas serão revelados quando forem desbloqueadas.",
    masked_name: "Conquista oculta",
    masked_detail: "Spoiler: selecione para revelar só esta.",
    expand: "expandir",
    show: "revelar",
    collapse: "recolher",
    conceal: "ocultar",
    pad: "botão do controle",
    see_all: "ver todas",
    choose: "selecionar",
    section_jump: "seção",
    page_jump: "rolar",
    close: "fechar",
    points: "pts",
    kept: "Salvo só neste PC. Sem conta, sem rede.",
    nothing: "Nada desbloqueado ainda.",
    filters: ["Todas", "Desbloqueadas", "Bloqueadas"],
    find: "buscar",
    type_key: "digitar",
    space: "Espaço",
    done: "Pronto",
    platinum: "Platina! Todas as conquistas desbloqueadas",
    search: "Buscar: comece a digitar",
    search_pad: "Buscar",
    type_hint: "digite no teclado",
    cursor: "Cursor",
    symbols: "Símbolos",
    accents: "Acentos",
    caps: "Maiúsc",
    backspace: "Apagar",
    clear: "limpar",
    no_match: "Nada corresponde a",
    quote: ["“", "”"],
    months: [
        "jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez",
    ],
    settings: "Configurações",
    set_key: "Abrir com uma tecla",
    set_key_detail: "Mostra e esconde esta lista",
    set_pad: "Abrir com o controle",
    set_position: "Posição dos avisos",
    set_position_detail: "Onde os avisos aparecem na tela",
    set_sound: "Volume",
    set_sound_detail: "A altura do som, ou desligado",
    set_lang: "Idioma",
    set_lang_detail: "Da lista e dos avisos",
    lang_game: "Jogo",
    custom: "Personalizado",
    custom_title: "Estilo personalizado",
    edit: "Editar",
    set_layout: "Layout do aviso",
    set_layout_detail: "A forma e o lugar de cada coisa",
    set_accent: "Cor de destaque",
    set_accent_detail: "Barras, contornos e realces",
    set_background: "Fundo",
    set_background_detail: "As cores sob os avisos e a lista",
    set_effect: "Efeito",
    set_effect_detail: "Transparência ou brilho ao redor do aviso",
    effects: ["Nenhum", "Transparente", "Brilho"],
    set_list_look: "A lista nestas cores",
    set_list_look_detail: "A lista de conquistas também neste estilo",
    yes: "Sim",
    no: "Não",
    default: "Padrão",
    set_backup: "Backup do progresso",
    set_backup_detail: "Copia o progresso agora (também a cada início)",
    set_restore: "Restaurar a última cópia",
    set_restore_detail: "O progresso atual é copiado antes",
    backup_none: "Nenhuma cópia",
    backed_up: "Cópia feita",
    press_again: "Pressione de novo para restaurar",
    restored: "Restaurado",
    copies: "Cópias:",
    set_seconds: "Duração dos avisos",
    set_seconds_detail: "Quantos segundos um aviso fica na tela",
    secs: " s",
    set_theme: "Estilo dos avisos",
    set_theme_detail: "Como os avisos aparecem",
    themes: [
        "Original",
        "Estilo Xbox",
        "Estilo PlayStation",
        "Mínimo",
        "Vidro",
    ],
    off: "Desligado",
    positions: [
        "Canto superior direito",
        "Topo, centro",
        "Base, centro",
        "Canto inferior direito",
        "Canto superior esquerdo",
        "Canto inferior esquerdo",
    ],
    press_key: "Pressione uma tecla, sozinha ou com Ctrl / Shift / Alt...",
    hold_pad: "Segure 2-3 botões por um segundo...",
    pad_cancel: "Um botão sozinho cancela",
    key_taken: "Letras, números e as teclas da lista só com Ctrl, Shift ou Alt",
    change: "mudar",
    back: "voltar",
    cancel: "cancelar",
    grades: ["Bronze", "Prata", "Ouro", "Platina"],
};

const RU: Words = Words {
    unlocked: "Достижение получено!",
    page: "Достижения",
    unlocked_on: "Получено:",
    unlocked_section: "ПОЛУЧЕННЫЕ ДОСТИЖЕНИЯ",
    locked_section: "НЕПОЛУЧЕННЫЕ ДОСТИЖЕНИЯ",
    hidden_section: "СКРЫТЫЕ ДОСТИЖЕНИЯ",
    hidden_count: "Скрытые достижения:",
    hidden_detail: "Подробности этих достижений откроются после их получения.",
    masked_name: "Скрытое достижение",
    masked_detail: "Спойлер: выберите, чтобы открыть только это.",
    expand: "развернуть",
    show: "открыть",
    collapse: "свернуть",
    conceal: "скрыть",
    pad: "кнопка геймпада",
    see_all: "все достижения",
    choose: "выбрать",
    section_jump: "раздел",
    page_jump: "листать",
    close: "закрыть",
    points: "очк.",
    kept: "Хранится только на этом ПК. Без аккаунта и сети.",
    nothing: "Пока ничего не получено.",
    filters: ["Все", "Полученные", "Неполученные"],
    find: "поиск",
    type_key: "ввод",
    space: "Пробел",
    done: "Готово",
    platinum: "Платина! Все достижения получены",
    search: "Поиск: начните печатать",
    search_pad: "Поиск",
    type_hint: "печатайте на клавиатуре",
    cursor: "Курсор",
    symbols: "Символы",
    accents: "Диакритика",
    caps: "Caps",
    backspace: "Стереть",
    clear: "очистить",
    no_match: "Ничего не найдено:",
    quote: ["«", "»"],
    months: [
        "янв", "фев", "мар", "апр", "мая", "июн", "июл", "авг", "сен", "окт", "ноя", "дек",
    ],
    settings: "Настройки",
    set_key: "Открывать клавишей",
    set_key_detail: "Показывает и скрывает этот список",
    set_pad: "Открывать геймпадом",
    set_position: "Место уведомлений",
    set_position_detail: "Где на экране появляются уведомления",
    set_sound: "Громкость",
    set_sound_detail: "Насколько громко, или без звука",
    set_lang: "Язык",
    set_lang_detail: "Списка и уведомлений",
    lang_game: "Игра",
    custom: "Свой",
    custom_title: "Свой стиль",
    edit: "Изменить",
    set_layout: "Вид уведомления",
    set_layout_detail: "Форма и расположение элементов",
    set_accent: "Акцентный цвет",
    set_accent_detail: "Полосы, обводки и выделения",
    set_background: "Фон",
    set_background_detail: "Цвета под уведомлениями и списком",
    set_effect: "Эффект",
    set_effect_detail: "Прозрачность или свечение вокруг уведомления",
    effects: ["Нет", "Прозрачность", "Свечение"],
    set_list_look: "Список в этих цветах",
    set_list_look_detail: "Список достижений тоже в этом стиле",
    yes: "Да",
    no: "Нет",
    default: "По умолчанию",
    set_backup: "Копия прогресса",
    set_backup_detail: "Копирует прогресс сейчас (и при каждом запуске)",
    set_restore: "Восстановить последнюю копию",
    set_restore_detail: "Текущий прогресс сначала копируется",
    backup_none: "Копий нет",
    backed_up: "Копия сделана",
    press_again: "Нажмите ещё раз для восстановления",
    restored: "Восстановлено",
    copies: "Копий:",
    set_seconds: "Длительность уведомлений",
    set_seconds_detail: "Сколько секунд уведомление остаётся на экране",
    secs: " с",
    set_theme: "Вид уведомлений",
    set_theme_detail: "Как выглядят уведомления",
    themes: [
        "Оригинальный",
        "В стиле Xbox",
        "В стиле PlayStation",
        "Минимальный",
        "Стекло",
    ],
    off: "Выкл.",
    positions: [
        "Справа сверху",
        "Сверху, по центру",
        "Снизу, по центру",
        "Справа снизу",
        "Слева сверху",
        "Слева снизу",
    ],
    press_key: "Нажмите клавишу, можно с Ctrl / Shift / Alt...",
    hold_pad: "Удерживайте 2-3 кнопки секунду...",
    pad_cancel: "Одна кнопка отменяет",
    key_taken: "Буквы, цифры и клавиши списка: только с Ctrl, Shift или Alt",
    change: "изменить",
    back: "назад",
    cancel: "отмена",
    grades: ["Бронза", "Серебро", "Золото", "Платина"],
};

/// Months in the CJK languages' dates, which `when_text` writes as numbers.
const MONTHS_CJK: [&str; 12] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
];

const JA: Words = Words {
    unlocked: "実績を解除しました！",
    page: "実績",
    unlocked_on: "解除日時:",
    unlocked_section: "解除済みの実績",
    locked_section: "未解除の実績",
    hidden_section: "隠し実績",
    hidden_count: "隠し実績:",
    hidden_detail: "これらの実績の詳細は解除後に表示されます。",
    masked_name: "隠し実績",
    masked_detail: "ネタバレ注意: 選ぶとこの実績だけ表示します。",
    expand: "展開",
    show: "表示",
    collapse: "折りたたむ",
    conceal: "隠す",
    pad: "パッドのボタン",
    see_all: "すべて見る",
    choose: "選択",
    section_jump: "セクション",
    page_jump: "スクロール",
    close: "閉じる",
    points: "pt",
    kept: "このPCにのみ保存。アカウントもネットワークも使いません。",
    nothing: "まだ何も解除されていません。",
    filters: ["すべて", "解除済み", "未解除"],
    find: "検索",
    type_key: "入力",
    space: "スペース",
    done: "完了",
    platinum: "プラチナ！すべての実績を解除",
    search: "検索: 入力を始めてください",
    search_pad: "検索",
    type_hint: "キーボードで入力",
    cursor: "カーソル",
    symbols: "記号",
    accents: "アクセント",
    caps: "大文字",
    backspace: "削除",
    clear: "クリア",
    no_match: "一致なし:",
    quote: ["「", "」"],
    months: MONTHS_CJK,
    settings: "設定",
    set_key: "キーで開く",
    set_key_detail: "このリストを表示・非表示にします",
    set_pad: "パッドで開く",
    set_position: "通知の位置",
    set_position_detail: "解除通知を画面のどこに出すか",
    set_sound: "音量",
    set_sound_detail: "音の大きさ、またはオフ",
    set_lang: "言語",
    set_lang_detail: "リストと通知の言語",
    lang_game: "ゲーム",
    custom: "カスタム",
    custom_title: "カスタムスタイル",
    edit: "編集",
    set_layout: "通知のレイアウト",
    set_layout_detail: "形と配置",
    set_accent: "アクセントカラー",
    set_accent_detail: "バー、縁取り、ハイライト",
    set_background: "背景",
    set_background_detail: "通知とリストの下の色",
    set_effect: "エフェクト",
    set_effect_detail: "半透明、または通知の周りの光",
    effects: ["なし", "半透明", "光彩"],
    set_list_look: "リストもこの色で",
    set_list_look_detail: "実績リストもこのスタイルに",
    yes: "はい",
    no: "いいえ",
    default: "デフォルト",
    set_backup: "進行状況のバックアップ",
    set_backup_detail: "進行状況を今コピー (起動時にも)",
    set_restore: "最新のコピーを復元",
    set_restore_detail: "現在の進行状況は先にコピーされます",
    backup_none: "コピーなし",
    backed_up: "コピーしました",
    press_again: "もう一度押すと復元します",
    restored: "復元しました",
    copies: "コピー:",
    set_seconds: "通知の表示時間",
    set_seconds_detail: "通知が画面に残る秒数",
    secs: "秒",
    set_theme: "通知のスタイル",
    set_theme_detail: "解除通知の見た目",
    themes: [
        "オリジナル",
        "Xbox風",
        "PlayStation風",
        "ミニマル",
        "ガラス",
    ],
    off: "オフ",
    positions: ["右上", "上・中央", "下・中央", "右下", "左上", "左下"],
    press_key: "キーを押してください (Ctrl / Shift / Alt との組み合わせも可)...",
    hold_pad: "2〜3 個のボタンを1秒長押し...",
    pad_cancel: "ボタン1つだけでキャンセル",
    key_taken: "文字・数字・リストのキーは Ctrl / Shift / Alt と組み合わせてください",
    change: "変更",
    back: "戻る",
    cancel: "キャンセル",
    grades: ["ブロンズ", "シルバー", "ゴールド", "プラチナ"],
};

const KO: Words = Words {
    unlocked: "도전 과제 달성!",
    page: "도전 과제",
    unlocked_on: "달성:",
    unlocked_section: "달성한 도전 과제",
    locked_section: "잠긴 도전 과제",
    hidden_section: "숨겨진 도전 과제",
    hidden_count: "숨겨진 도전 과제:",
    hidden_detail: "이 도전 과제의 자세한 내용은 달성하면 공개됩니다.",
    masked_name: "숨겨진 도전 과제",
    masked_detail: "스포일러: 선택하면 이것만 공개합니다.",
    expand: "펼치기",
    show: "공개",
    collapse: "접기",
    conceal: "숨기기",
    pad: "패드 버튼",
    see_all: "모두 보기",
    choose: "선택",
    section_jump: "섹션",
    page_jump: "스크롤",
    close: "닫기",
    points: "점",
    kept: "이 PC에만 저장됨. 계정도 네트워크도 쓰지 않습니다.",
    nothing: "아직 달성한 도전 과제가 없습니다.",
    filters: ["전체", "달성", "잠김"],
    find: "검색",
    type_key: "입력",
    space: "스페이스",
    done: "완료",
    platinum: "플래티넘! 모든 도전 과제 달성",
    search: "검색: 입력을 시작하세요",
    search_pad: "검색",
    type_hint: "키보드로 입력하세요",
    cursor: "커서",
    symbols: "기호",
    accents: "악센트",
    caps: "대문자",
    backspace: "지우기",
    clear: "비우기",
    no_match: "일치하는 항목 없음:",
    quote: ["“", "”"],
    months: MONTHS_CJK,
    settings: "설정",
    set_key: "키로 열기",
    set_key_detail: "이 목록을 보이거나 숨깁니다",
    set_pad: "패드로 열기",
    set_position: "알림 위치",
    set_position_detail: "달성 알림이 화면에 나타나는 곳",
    set_sound: "음량",
    set_sound_detail: "소리의 크기 또는 끔",
    set_lang: "언어",
    set_lang_detail: "목록과 알림의 언어",
    lang_game: "게임",
    custom: "사용자 지정",
    custom_title: "사용자 지정 스타일",
    edit: "편집",
    set_layout: "알림 레이아웃",
    set_layout_detail: "모양과 배치",
    set_accent: "강조 색상",
    set_accent_detail: "막대, 테두리, 강조 표시",
    set_background: "배경",
    set_background_detail: "알림과 목록 아래의 색",
    set_effect: "효과",
    set_effect_detail: "반투명 또는 알림 주위의 빛",
    effects: ["없음", "반투명", "빛"],
    set_list_look: "목록도 이 색으로",
    set_list_look_detail: "도전 과제 목록도 이 스타일로",
    yes: "예",
    no: "아니요",
    default: "기본값",
    set_backup: "진행 상황 백업",
    set_backup_detail: "진행 상황을 지금 복사 (시작할 때마다도)",
    set_restore: "마지막 사본 복원",
    set_restore_detail: "현재 진행 상황을 먼저 복사합니다",
    backup_none: "사본 없음",
    backed_up: "사본을 만들었습니다",
    press_again: "복원하려면 한 번 더 누르세요",
    restored: "복원됨",
    copies: "사본:",
    set_seconds: "알림 표시 시간",
    set_seconds_detail: "알림이 화면에 머무는 시간(초)",
    secs: "초",
    set_theme: "알림 스타일",
    set_theme_detail: "달성 알림의 모양",
    themes: [
        "오리지널",
        "Xbox 스타일",
        "PlayStation 스타일",
        "미니멀",
        "유리",
    ],
    off: "끔",
    positions: [
        "오른쪽 위",
        "위, 가운데",
        "아래, 가운데",
        "오른쪽 아래",
        "왼쪽 위",
        "왼쪽 아래",
    ],
    press_key: "키를 누르세요 (Ctrl / Shift / Alt 조합 가능)...",
    hold_pad: "2~3개 버튼을 1초간 누르세요...",
    pad_cancel: "버튼 하나만 누르면 취소",
    key_taken: "문자, 숫자, 목록 키는 Ctrl, Shift, Alt와 함께 눌러야 합니다",
    change: "변경",
    back: "뒤로",
    cancel: "취소",
    grades: ["브론즈", "실버", "골드", "플래티넘"],
};

const ZH_HANS: Words = Words {
    unlocked: "成就已解锁！",
    page: "成就",
    unlocked_on: "解锁于",
    unlocked_section: "已解锁成就",
    locked_section: "未解锁成就",
    hidden_section: "隐藏成就",
    hidden_count: "隐藏成就：",
    hidden_detail: "这些成就的详情将在解锁后显示。",
    masked_name: "隐藏成就",
    masked_detail: "剧透：选择后只揭示这一项。",
    expand: "展开",
    show: "揭示",
    collapse: "收起",
    conceal: "隐藏",
    pad: "手柄按钮",
    see_all: "查看全部",
    choose: "选择",
    section_jump: "分区",
    page_jump: "滚动",
    close: "关闭",
    points: "分",
    kept: "仅保存在此电脑上。无账户，无网络。",
    nothing: "尚未解锁任何成就。",
    filters: ["全部", "已解锁", "未解锁"],
    find: "搜索",
    type_key: "输入",
    space: "空格",
    done: "完成",
    platinum: "白金！所有成就均已解锁",
    search: "搜索：直接开始输入",
    search_pad: "搜索",
    type_hint: "用键盘输入",
    cursor: "光标",
    symbols: "符号",
    accents: "重音",
    caps: "大写",
    backspace: "退格",
    clear: "清空",
    no_match: "没有匹配项：",
    quote: ["“", "”"],
    months: MONTHS_CJK,
    settings: "设置",
    set_key: "用按键打开",
    set_key_detail: "显示或隐藏此列表",
    set_pad: "用手柄打开",
    set_position: "通知位置",
    set_position_detail: "解锁通知在屏幕上的位置",
    set_sound: "音量",
    set_sound_detail: "声音大小，或关闭",
    set_lang: "语言",
    set_lang_detail: "列表和通知的语言",
    lang_game: "游戏",
    custom: "自定义",
    custom_title: "自定义样式",
    edit: "编辑",
    set_layout: "通知布局",
    set_layout_detail: "形状与排列",
    set_accent: "强调色",
    set_accent_detail: "进度条、描边和高亮",
    set_background: "背景",
    set_background_detail: "通知和列表下方的颜色",
    set_effect: "效果",
    set_effect_detail: "半透明，或通知周围的光晕",
    effects: ["无", "半透明", "光晕"],
    set_list_look: "列表也用这些颜色",
    set_list_look_detail: "成就列表也使用此样式",
    yes: "是",
    no: "否",
    default: "默认",
    set_backup: "备份进度",
    set_backup_detail: "立即复制进度（每次启动时也会）",
    set_restore: "恢复最近的副本",
    set_restore_detail: "会先复制当前进度",
    backup_none: "暂无副本",
    backed_up: "已创建副本",
    press_again: "再按一次以恢复",
    restored: "已恢复",
    copies: "副本：",
    set_seconds: "通知显示时长",
    set_seconds_detail: "通知在屏幕上停留的秒数",
    secs: " 秒",
    set_theme: "通知样式",
    set_theme_detail: "解锁通知的外观",
    themes: ["原版", "Xbox 风格", "PlayStation 风格", "简约", "玻璃"],
    off: "关",
    positions: ["右上", "顶部居中", "底部居中", "右下", "左上", "左下"],
    press_key: "请按一个键（可配合 Ctrl / Shift / Alt）...",
    hold_pad: "按住 2-3 个按钮一秒...",
    pad_cancel: "只按一个按钮即取消",
    key_taken: "字母、数字和列表自身的按键须配合 Ctrl、Shift 或 Alt",
    change: "更改",
    back: "返回",
    cancel: "取消",
    grades: ["铜", "银", "金", "白金"],
};

const ZH_HANT: Words = Words {
    unlocked: "成就已解鎖！",
    page: "成就",
    unlocked_on: "解鎖於",
    unlocked_section: "已解鎖成就",
    locked_section: "未解鎖成就",
    hidden_section: "隱藏成就",
    hidden_count: "隱藏成就：",
    hidden_detail: "這些成就的詳細資訊將在解鎖後顯示。",
    masked_name: "隱藏成就",
    masked_detail: "劇透：選擇後只揭露這一項。",
    expand: "展開",
    show: "揭露",
    collapse: "收合",
    conceal: "隱藏",
    pad: "控制器按鈕",
    see_all: "查看全部",
    choose: "選擇",
    section_jump: "分區",
    page_jump: "捲動",
    close: "關閉",
    points: "分",
    kept: "僅儲存在這台電腦上。無帳號，無網路。",
    nothing: "尚未解鎖任何成就。",
    filters: ["全部", "已解鎖", "未解鎖"],
    find: "搜尋",
    type_key: "輸入",
    space: "空白鍵",
    done: "完成",
    platinum: "白金！所有成就皆已解鎖",
    search: "搜尋：直接開始輸入",
    search_pad: "搜尋",
    type_hint: "用鍵盤輸入",
    cursor: "游標",
    symbols: "符號",
    accents: "重音",
    caps: "大寫",
    backspace: "退格",
    clear: "清除",
    no_match: "沒有符合項目：",
    quote: ["「", "」"],
    months: MONTHS_CJK,
    settings: "設定",
    set_key: "用按鍵開啟",
    set_key_detail: "顯示或隱藏此清單",
    set_pad: "用控制器開啟",
    set_position: "通知位置",
    set_position_detail: "解鎖通知在畫面上的位置",
    set_sound: "音量",
    set_sound_detail: "聲音大小，或關閉",
    set_lang: "語言",
    set_lang_detail: "清單與通知的語言",
    lang_game: "遊戲",
    custom: "自訂",
    custom_title: "自訂樣式",
    edit: "編輯",
    set_layout: "通知版面",
    set_layout_detail: "形狀與排列",
    set_accent: "強調色",
    set_accent_detail: "進度條、描邊與醒目提示",
    set_background: "背景",
    set_background_detail: "通知與清單下方的顏色",
    set_effect: "效果",
    set_effect_detail: "半透明，或通知周圍的光暈",
    effects: ["無", "半透明", "光暈"],
    set_list_look: "清單也用這些顏色",
    set_list_look_detail: "成就清單也使用此樣式",
    yes: "是",
    no: "否",
    default: "預設",
    set_backup: "備份進度",
    set_backup_detail: "立即複製進度（每次啟動時也會）",
    set_restore: "還原最近的副本",
    set_restore_detail: "會先複製目前進度",
    backup_none: "尚無副本",
    backed_up: "已建立副本",
    press_again: "再按一次以還原",
    restored: "已還原",
    copies: "副本：",
    set_seconds: "通知顯示時間",
    set_seconds_detail: "通知在畫面上停留的秒數",
    secs: " 秒",
    set_theme: "通知樣式",
    set_theme_detail: "解鎖通知的外觀",
    themes: ["原版", "Xbox 風格", "PlayStation 風格", "簡約", "玻璃"],
    off: "關",
    positions: ["右上", "頂部置中", "底部置中", "右下", "左上", "左下"],
    press_key: "請按一個鍵（可搭配 Ctrl / Shift / Alt）...",
    hold_pad: "按住 2-3 個按鈕一秒...",
    pad_cancel: "只按一個按鈕即取消",
    key_taken: "字母、數字與清單本身的按鍵須搭配 Ctrl、Shift 或 Alt",
    change: "變更",
    back: "返回",
    cancel: "取消",
    grades: ["銅", "銀", "金", "白金"],
};

const TR: Words = Words {
    unlocked: "Başarım açıldı!",
    page: "Başarımlar",
    unlocked_on: "Açıldı:",
    unlocked_section: "AÇILAN BAŞARIMLAR",
    locked_section: "KİLİTLİ BAŞARIMLAR",
    hidden_section: "GİZLİ BAŞARIMLAR",
    hidden_count: "Gizli başarımlar:",
    hidden_detail: "Bu başarımların ayrıntıları açıldıklarında gösterilecek.",
    masked_name: "Gizli başarım",
    masked_detail: "Spoiler: yalnızca bunu göstermek için seç.",
    expand: "genişlet",
    show: "göster",
    collapse: "daralt",
    conceal: "gizle",
    pad: "kumanda tuşu",
    see_all: "hepsini gör",
    choose: "seç",
    section_jump: "bölüm",
    page_jump: "kaydır",
    close: "kapat",
    points: "puan",
    kept: "Yalnızca bu bilgisayarda tutulur. Hesap yok, ağ yok.",
    nothing: "Henüz açılan bir başarım yok.",
    filters: ["Tümü", "Açılan", "Kilitli"],
    find: "ara",
    type_key: "yaz",
    space: "Boşluk",
    done: "Tamam",
    platinum: "Platin! Tüm başarımlar açıldı",
    search: "Ara: yazmaya başla",
    search_pad: "Ara",
    type_hint: "klavyeden yaz",
    cursor: "İmleç",
    symbols: "Simgeler",
    accents: "Aksanlar",
    caps: "Büyük",
    backspace: "Sil",
    clear: "temizle",
    no_match: "Eşleşme yok:",
    quote: ["“", "”"],
    months: [
        "Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara",
    ],
    settings: "Ayarlar",
    set_key: "Tuşla aç",
    set_key_detail: "Bu listeyi gösterir ve gizler",
    set_pad: "Kumandayla aç",
    set_position: "Bildirim konumu",
    set_position_detail: "Bildirimlerin ekrandaki yeri",
    set_sound: "Ses düzeyi",
    set_sound_detail: "Sesin ne kadar yüksek olduğu ya da kapalı",
    set_lang: "Dil",
    set_lang_detail: "Liste ve bildirimlerin dili",
    lang_game: "Oyun",
    custom: "Özel",
    custom_title: "Özel stil",
    edit: "Düzenle",
    set_layout: "Bildirim düzeni",
    set_layout_detail: "Biçimi ve öğelerin yeri",
    set_accent: "Vurgu rengi",
    set_accent_detail: "Çubuklar, kenarlar ve vurgular",
    set_background: "Arka plan",
    set_background_detail: "Bildirimlerin ve listenin altındaki renkler",
    set_effect: "Efekt",
    set_effect_detail: "Saydamlık ya da bildirimin çevresinde parıltı",
    effects: ["Yok", "Saydam", "Parıltı"],
    set_list_look: "Liste de bu renklerde",
    set_list_look_detail: "Başarım listesi de bu stilde",
    yes: "Evet",
    no: "Hayır",
    default: "Varsayılan",
    set_backup: "İlerlemeyi yedekle",
    set_backup_detail: "İlerlemeyi şimdi kopyalar (her açılışta da)",
    set_restore: "Son kopyayı geri yükle",
    set_restore_detail: "Mevcut ilerleme önce kopyalanır",
    backup_none: "Henüz kopya yok",
    backed_up: "Kopya alındı",
    press_again: "Geri yüklemek için tekrar bas",
    restored: "Geri yüklendi",
    copies: "Kopyalar:",
    set_seconds: "Bildirim süresi",
    set_seconds_detail: "Bildirimin ekranda kaldığı saniye",
    secs: " sn",
    set_theme: "Bildirim stili",
    set_theme_detail: "Bildirimlerin görünümü",
    themes: ["Orijinal", "Xbox tarzı", "PlayStation tarzı", "Sade", "Cam"],
    off: "Kapalı",
    positions: [
        "Sağ üst",
        "Üst, orta",
        "Alt, orta",
        "Sağ alt",
        "Sol üst",
        "Sol alt",
    ],
    press_key: "Bir tuşa bas, istersen Ctrl / Shift / Alt ile...",
    hold_pad: "2-3 tuşu bir saniye basılı tut...",
    pad_cancel: "Tek tuş iptal eder",
    key_taken: "Harfler, rakamlar ve listenin tuşları yalnızca Ctrl, Shift veya Alt ile",
    change: "değiştir",
    back: "geri",
    cancel: "iptal",
    grades: ["Bronz", "Gümüş", "Altın", "Platin"],
};

const AR: Words = Words {
    unlocked: "تم فتح إنجاز!",
    page: "الإنجازات",
    unlocked_on: "تم الفتح",
    unlocked_section: "الإنجازات المفتوحة",
    locked_section: "الإنجازات المقفلة",
    hidden_section: "الإنجازات المخفية",
    hidden_count: "الإنجازات المخفية:",
    hidden_detail: "ستظهر تفاصيل هذه الإنجازات بمجرد فتحها.",
    masked_name: "إنجاز مخفي",
    masked_detail: "تنبيه حرق: اختره لإظهار هذا الإنجاز فقط.",
    expand: "توسيع",
    show: "إظهار",
    collapse: "طي",
    conceal: "إخفاء",
    pad: "زر يد التحكم",
    see_all: "عرض الكل",
    choose: "اختيار",
    section_jump: "القسم",
    page_jump: "تمرير",
    close: "إغلاق",
    points: "نقطة",
    kept: "محفوظ على هذا الجهاز فقط. بدون حساب، بدون إنترنت.",
    nothing: "لم يُفتح أي إنجاز بعد.",
    filters: ["الكل", "المفتوحة", "المقفلة"],
    find: "بحث",
    type_key: "كتابة",
    space: "مسافة",
    done: "تم",
    platinum: "بلاتينيوم! تم فتح جميع الإنجازات",
    grades: ["برونزي", "فضي", "ذهبي", "بلاتينيوم"],
    search: "بحث: ابدأ الكتابة",
    search_pad: "بحث",
    type_hint: "اكتب على لوحة المفاتيح",
    cursor: "المؤشر",
    symbols: "الرموز",
    accents: "التشكيل",
    caps: "أحرف كبيرة",
    backspace: "حذف",
    clear: "مسح",
    no_match: "لا توجد نتائج مطابقة",
    quote: ["«", "»"],
    months: [
        "يناير", "فبراير", "مارس", "أبريل", "مايو", "يونيو", "يوليو", "أغسطس", "سبتمبر", "أكتوبر",
        "نوفمبر", "ديسمبر",
    ],
    settings: "الإعدادات",
    set_key: "الفتح بمفتاح",
    set_key_detail: "يُظهر ويُخفي هذه القائمة",
    set_pad: "الفتح بيد التحكم",
    set_position: "مكان ظهور الإشعارات",
    set_position_detail: "موقع إشعارات فتح الإنجازات على الشاشة",
    set_sound: "مستوى الصوت",
    set_sound_detail: "ارتفاع الصوت، أو إيقافه",
    set_lang: "اللغة",
    set_lang_detail: "لغة القائمة والإشعارات",
    lang_game: "اللعبة",
    custom: "مخصص",
    custom_title: "نمط مخصص",
    edit: "تعديل",
    set_layout: "تخطيط الإشعار",
    set_layout_detail: "شكله ومكان كل عنصر",
    set_accent: "لون التمييز",
    set_accent_detail: "الأشرطة والإطارات والتمييز",
    set_background: "الخلفية",
    set_background_detail: "الألوان أسفل الإشعارات والقائمة",
    set_effect: "التأثير",
    set_effect_detail: "شفافية، أو توهج حول الإشعار",
    effects: ["بدون", "شفاف", "توهج"],
    set_list_look: "القائمة بهذه الألوان",
    set_list_look_detail: "تطبيق هذا النمط على قائمة الإنجازات أيضاً",
    yes: "نعم",
    no: "لا",
    default: "الافتراضي",
    set_backup: "نسخ التقدم احتياطياً",
    set_backup_detail: "نسخة من التقدم الحالي؛ كما تُنشأ نسخة عند البدء إذا تغير",
    set_restore: "استعادة آخر نسخة",
    set_restore_detail: "يُنسخ التقدم الحالي احتياطياً أولاً",
    backup_none: "لا توجد نسخة بعد",
    backed_up: "تم إنشاء النسخة",
    press_again: "اضغط مجدداً للاستعادة",
    restored: "تمت الاستعادة",
    copies: "النسخ:",
    set_seconds: "مدة بقاء الإشعارات",
    set_seconds_detail: "عدد الثواني التي يبقى فيها الإشعار على الشاشة",
    secs: " ث",
    set_theme: "نمط الإشعارات",
    set_theme_detail: "مظهر إشعارات فتح الإنجازات",
    themes: [
        "الأصلي",
        "نمط Xbox",
        "نمط PlayStation",
        "مبسط",
        "زجاجي",
    ],
    off: "إيقاف",
    positions: [
        "أعلى اليمين",
        "أعلى الوسط",
        "أسفل الوسط",
        "أسفل اليمين",
        "أعلى اليسار",
        "أسفل اليسار",
    ],
    press_key: "اضغط مفتاحاً، أو Ctrl / Shift / Alt مع مفتاح...",
    hold_pad: "اضغط باستمرار على 2-3 أزرار لثانية...",
    pad_cancel: "زر واحد فقط للإلغاء",
    key_taken: "الأحرف والأرقام ومفاتيح القائمة تتطلب Ctrl أو Shift أو Alt معها",
    change: "تغيير",
    back: "رجوع",
    cancel: "إلغاء",
};

fn words(lang: Lang) -> &'static Words {
    match lang {
        Lang::En => &EN,
        Lang::Pl => &PL,
        Lang::De => &DE,
        Lang::Fr => &FR,
        Lang::It => &IT,
        Lang::Es => &ES,
        Lang::Pt => &PT,
        Lang::Ru => &RU,
        Lang::Ja => &JA,
        Lang::Ko => &KO,
        Lang::ZhHans => &ZH_HANS,
        Lang::ZhHant => &ZH_HANT,
        Lang::Tr => &TR,
        Lang::Ar => &AR,
    }
}

/// The Polish word for `n` achievements.
fn achievements_pl(n: usize) -> &'static str {
    if n == 1 {
        "osiągnięcie"
    } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
        "osiągnięcia"
    } else {
        "osiągnięć"
    }
}

/// The Russian word for `n` achievements.
fn achievements_ru(n: usize) -> &'static str {
    if n % 10 == 1 && n % 100 != 11 {
        "достижение"
    } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
        "достижения"
    } else {
        "достижений"
    }
}

/// "N achievements credited!", a notice's heading.
fn credited(lang: Lang, n: usize) -> String {
    match lang {
        Lang::En => format!("{n} achievements credited!"),
        Lang::Pl => format!("Zaliczono {n} {}!", achievements_pl(n)),
        Lang::De => format!("{n} Erfolge gutgeschrieben!"),
        Lang::Fr => format!("{n} succès validés !"),
        Lang::It => format!("{n} obiettivi accreditati!"),
        Lang::Es => format!("¡{n} logros acreditados!"),
        Lang::Pt => format!("{n} conquistas creditadas!"),
        Lang::Ru => format!("Засчитано {n} {}!", achievements_ru(n)),
        Lang::Ja => format!("{n}件の実績を獲得しました！"),
        Lang::Ko => format!("도전 과제 {n}개 달성!"),
        Lang::ZhHans => format!("已获得 {n} 项成就！"),
        Lang::ZhHant => format!("已獲得 {n} 項成就！"),
        Lang::Tr => format!("{n} başarım kazanıldı!"),
        Lang::Ar => match n {
            1 => "تم احتساب إنجاز واحد!".to_owned(),
            2 => "تم احتساب إنجازين!".to_owned(),
            3..=10 => format!("تم احتساب {n} إنجازات!"),
            _ => format!("تم احتساب {n} إنجازاً!"),
        },
    }
}

/// "N more without a name", the card for those the user has not named.
fn unnamed_rest(lang: Lang, n: usize) -> String {
    match lang {
        Lang::En => format!("{n} more locked, not named"),
        Lang::Pl => format!("Pozostałe zablokowane bez nazwy: {n}"),
        Lang::De => format!("Weitere {n} gesperrt, ohne Namen"),
        Lang::Fr => format!("{n} autres verrouillés, sans nom"),
        Lang::It => format!("Altri {n} bloccati, senza nome"),
        Lang::Es => format!("{n} más bloqueados, sin nombre"),
        Lang::Pt => format!("Mais {n} bloqueadas, sem nome"),
        Lang::Ru => format!("Ещё заблокировано без названия: {n}"),
        Lang::Ja => format!("名前のない未解除の実績: あと{n}件"),
        Lang::Ko => format!("이름 없는 잠긴 도전 과제 {n}개 더"),
        Lang::ZhHans => format!("另有 {n} 项未解锁，无名称"),
        Lang::ZhHant => format!("另有 {n} 項未解鎖，無名稱"),
        Lang::Tr => format!("{n} kilitli başarım daha, adsız"),
        Lang::Ar => format!("{n} مقفلة إضافية، بدون اسم"),
    }
}

/// The count: "12/55 (22%)", or "12" with no total. The percentage is
/// rounded, but never 100 before all are unlocked.
pub(crate) fn count_text(done: usize, total: u32) -> String {
    if total == 0 {
        return format!("{done}");
    }
    format!("{done}/{total} ({}%)", percent_of_total(done, total))
}

fn percent_of_total(done: usize, total: u32) -> usize {
    let (done, total) = (done.min(total as usize), (total as usize).max(1));
    let percent = (done * 200 + total) / (2 * total);
    if done < total {
        percent.min(99)
    } else {
        percent
    }
}

/// The days since 1970-01-01 of a civil date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day since 1970-01-01 (Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The local time's offset from UTC now, in seconds.
fn local_offset() -> i64 {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let secs = |t: &SYSTEMTIME| {
        days_from_civil(i64::from(t.wYear), i64::from(t.wMonth), i64::from(t.wDay)) * 86_400
            + i64::from(t.wHour) * 3600
            + i64::from(t.wMinute) * 60
            + i64::from(t.wSecond)
    };
    // SAFETY: plain out-parameters.
    let (local, utc) = unsafe {
        let mut local = std::mem::zeroed::<SYSTEMTIME>();
        let mut utc = std::mem::zeroed::<SYSTEMTIME>();
        GetLocalTime(&mut local);
        GetSystemTime(&mut utc);
        (local, utc)
    };
    // To the quarter hour, so that a second ticking between the calls is lost.
    ((secs(&local) - secs(&utc)) as f64 / 900.0).round() as i64 * 900
}

/// A Unix time as a date and time at `offset` seconds from UTC, as Steam
/// writes it: "11 gru 2026, 10:51".
fn when_text(secs: u64, offset: i64, lang: Lang) -> String {
    let local = secs as i64 + offset;
    let (y, m, d) = civil_from_days(local.div_euclid(86_400));
    let minutes = local.rem_euclid(86_400) / 60;
    let month = words(lang).months[(m - 1) as usize];
    let (hh, mm) = (minutes / 60, minutes % 60);
    match lang {
        Lang::Ja | Lang::ZhHans | Lang::ZhHant => format!("{y}年{m}月{d}日 {hh:02}:{mm:02}"),
        Lang::Ko => format!("{y}년 {m}월 {d}일 {hh:02}:{mm:02}"),
        Lang::De => format!("{d}. {month} {y}, {hh:02}:{mm:02}"),
        _ => format!("{d} {month} {y}, {hh:02}:{mm:02}"),
    }
}

/// Progress as a count of `goal` worked out from the percentage
/// ("59/100"; "~148/250" where a percent is more than one), or the
/// percentage.
fn progress_text(percent: u8, goal: Option<u32>) -> String {
    match goal {
        Some(goal) => {
            let count = (u32::from(percent) * goal + 50) / 100;
            if goal > 100 {
                format!("~{count}/{goal}")
            } else {
                format!("{count}/{goal}")
            }
        }
        None => format!("{percent}%"),
    }
}

/// What opens the page, for the hints: "F4 / pad button".
fn opener(config: &Config) -> String {
    let w = words(config.lang);
    let key = config.key.map(|k| key_text(k, config.key_mods));
    let pad = match config.pad_open {
        PadOpen::Off => None,
        PadOpen::Guide => Some(w.pad.to_owned()),
        PadOpen::Combo(bits) => Some(combo_text(bits)),
    };
    match (key, pad) {
        (Some(k), Some(p)) => format!("{k} / {p}"),
        (Some(k), None) => k,
        (None, Some(p)) => p,
        (None, None) => String::new(),
    }
}

// ------------------------------------------------------------ the look

/// A look's colours, for the page and the notices: the theme's
/// (`NoticeTheme::palette`), or a theme file's (`themes\\<name>.ini`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Palette {
    pill: paint::Rgb,
    pill_edge: paint::Rgb,
    badge: paint::Rgb,
    white: paint::Rgb,
    muted: paint::Rgb,
    subtle: paint::Rgb,
    page: paint::Rgb,
    card: paint::Rgb,
    card_done: paint::Rgb,
    tile: paint::Rgb,
    track: paint::Rgb,
    name_locked: paint::Rgb,
    /// In place of the default accent (an accent set in the settings
    /// stays).
    accent: Option<paint::Rgb>,
}

impl Palette {
    /// A colour by its name in a theme file.
    fn named(&mut self, name: &str) -> Option<&mut paint::Rgb> {
        Some(match name {
            "pill" => &mut self.pill,
            "pill_edge" => &mut self.pill_edge,
            "badge" => &mut self.badge,
            "text" => &mut self.white,
            "muted" => &mut self.muted,
            "subtle" => &mut self.subtle,
            "page" | "background" => &mut self.page,
            "card" => &mut self.card,
            "card_done" => &mut self.card_done,
            "tile" => &mut self.tile,
            "track" => &mut self.track,
            "name_locked" => &mut self.name_locked,
            _ => return None,
        })
    }
}

const OWN_LOOK: Palette = Palette {
    pill: [0x24, 0x24, 0x28],
    pill_edge: [0x3c, 0x3c, 0x42],
    badge: [0x32, 0x32, 0x37],
    white: [0xf4, 0xf4, 0xf6],
    muted: [0xa8, 0xa8, 0xb0],
    subtle: [0x72, 0x72, 0x7a],
    page: [0x15, 0x15, 0x18],
    card: [0x20, 0x20, 0x24],
    card_done: [0x27, 0x29, 0x2c],
    tile: [0x2e, 0x2e, 0x33],
    track: [0x38, 0x38, 0x3e],
    name_locked: [0xdc, 0xdc, 0xe0],
    accent: None,
};

/// Graphite, near black.
const XBOX_LOOK: Palette = Palette {
    pill: [0x22, 0x22, 0x22],
    pill_edge: [0x3a, 0x3a, 0x3a],
    badge: [0x30, 0x30, 0x30],
    white: [0xf5, 0xf5, 0xf5],
    muted: [0xa6, 0xa6, 0xa6],
    subtle: [0x70, 0x70, 0x70],
    page: [0x10, 0x10, 0x10],
    card: [0x1d, 0x1d, 0x1d],
    card_done: [0x22, 0x26, 0x22],
    tile: [0x2a, 0x2a, 0x2a],
    track: [0x35, 0x35, 0x35],
    name_locked: [0xdc, 0xdc, 0xdc],
    accent: None,
};

/// Midnight blue, a blue accent.
const PLAYSTATION_LOOK: Palette = Palette {
    pill: [0x16, 0x22, 0x3c],
    pill_edge: [0x2c, 0x3d, 0x62],
    badge: [0x22, 0x31, 0x52],
    white: [0xf2, 0xf5, 0xfb],
    muted: [0xa6, 0xb3, 0xcd],
    subtle: [0x6a, 0x78, 0x96],
    page: [0x0b, 0x12, 0x24],
    card: [0x13, 0x1d, 0x35],
    card_done: [0x17, 0x25, 0x43],
    tile: [0x1d, 0x2a, 0x48],
    track: [0x27, 0x36, 0x59],
    name_locked: [0xd8, 0xdf, 0xec],
    accent: Some([0x3f, 0x8c, 0xff]),
};

/// Flat and dark, a white accent.
const MINIMAL_LOOK: Palette = Palette {
    pill: [0x1a, 0x1a, 0x1a],
    pill_edge: [0x30, 0x30, 0x30],
    badge: [0x26, 0x26, 0x26],
    white: [0xee, 0xee, 0xee],
    muted: [0x9c, 0x9c, 0x9c],
    subtle: [0x66, 0x66, 0x66],
    page: [0x0d, 0x0d, 0x0d],
    card: [0x15, 0x15, 0x15],
    card_done: [0x19, 0x19, 0x19],
    tile: [0x1f, 0x1f, 0x1f],
    track: [0x2b, 0x2b, 0x2b],
    name_locked: [0xd4, 0xd4, 0xd4],
    accent: Some([0xe6, 0xe6, 0xe6]),
};

/// Cool and blue-grey, as if under glass.
const GLASS_LOOK: Palette = Palette {
    pill: [0x20, 0x28, 0x2e],
    pill_edge: [0x3a, 0x46, 0x50],
    badge: [0x2c, 0x36, 0x3e],
    white: [0xf4, 0xf8, 0xfa],
    muted: [0xa6, 0xb4, 0xbe],
    subtle: [0x6e, 0x7c, 0x88],
    page: [0x12, 0x17, 0x1b],
    card: [0x1c, 0x23, 0x29],
    card_done: [0x20, 0x2b, 0x2e],
    tile: [0x27, 0x30, 0x37],
    track: [0x33, 0x3e, 0x47],
    name_locked: [0xdc, 0xe4, 0xea],
    accent: None,
};

/// The accent the settings start with.
const DEFAULT_ACCENT: paint::Rgb = [0x6b, 0xbf, 0x3a];

thread_local! {
    /// The look being painted (`use_look`).
    static LOOK: std::cell::Cell<Palette> = const { std::cell::Cell::new(OWN_LOOK) };
}

/// The colours of what is being painted.
fn pal() -> Palette {
    LOOK.with(std::cell::Cell::get)
}

/// Paints in `config`'s look from now on (on this thread).
fn use_look(config: &Config) {
    LOOK.with(|l| l.set(look_of(config)));
}

/// `config`'s look: the custom style's, its theme file's, else its theme's.
fn look_of(config: &Config) -> Palette {
    if config.custom {
        let (_, base) =
            BACKGROUNDS[usize::from(config.custom_background).min(BACKGROUNDS.len() - 1)];
        return Palette {
            accent: Some(config.custom_accent),
            ..base
        };
    }
    config
        .custom_theme
        .as_deref()
        .and_then(theme_file)
        .map_or_else(|| config.theme.palette(), |(_, look)| look)
}

/// The list's look: the notices', unless the custom style keeps the list
/// as it is.
fn list_look_of(config: &Config) -> Palette {
    if config.custom && !config.custom_list {
        OWN_LOOK
    } else {
        look_of(config)
    }
}

/// Paints the list in `config`'s look from now on (on this thread).
fn use_list_look(config: &Config) {
    LOOK.with(|l| l.set(list_look_of(config)));
}

/// The custom style's backgrounds, by name in `achievements.ini`.
const BACKGROUNDS: [(&str, Palette); 6] = [
    ("graphite", OWN_LOOK),
    ("black", MINIMAL_LOOK),
    ("navy", PLAYSTATION_LOOK),
    (
        "plum",
        Palette {
            pill: [0x2a, 0x1c, 0x30],
            pill_edge: [0x48, 0x34, 0x52],
            badge: [0x38, 0x27, 0x40],
            white: [0xf8, 0xf2, 0xfb],
            muted: [0xbc, 0xaa, 0xc6],
            subtle: [0x80, 0x6c, 0x8c],
            page: [0x17, 0x0f, 0x1b],
            card: [0x23, 0x18, 0x29],
            card_done: [0x2a, 0x1d, 0x31],
            tile: [0x31, 0x23, 0x39],
            track: [0x3d, 0x2d, 0x47],
            name_locked: [0xe6, 0xdc, 0xec],
            accent: None,
        },
    ),
    (
        "forest",
        Palette {
            pill: [0x1a, 0x28, 0x20],
            pill_edge: [0x30, 0x46, 0x38],
            badge: [0x24, 0x36, 0x2b],
            white: [0xf2, 0xf8, 0xf3],
            muted: [0xa8, 0xbe, 0xae],
            subtle: [0x6c, 0x84, 0x72],
            page: [0x0d, 0x16, 0x10],
            card: [0x16, 0x22, 0x1a],
            card_done: [0x1a, 0x2a, 0x1f],
            tile: [0x20, 0x30, 0x25],
            track: [0x2a, 0x3d, 0x30],
            name_locked: [0xdc, 0xe8, 0xdf],
            accent: None,
        },
    ),
    (
        "wine",
        Palette {
            pill: [0x30, 0x18, 0x1c],
            pill_edge: [0x52, 0x2e, 0x34],
            badge: [0x40, 0x22, 0x28],
            white: [0xfb, 0xf2, 0xf3],
            muted: [0xc8, 0xa8, 0xad],
            subtle: [0x8c, 0x6a, 0x70],
            page: [0x1b, 0x0c, 0x0f],
            card: [0x29, 0x15, 0x19],
            card_done: [0x31, 0x19, 0x1e],
            tile: [0x39, 0x1f, 0x24],
            track: [0x47, 0x29, 0x2f],
            name_locked: [0xec, 0xdc, 0xde],
            accent: None,
        },
    ),
];

/// The custom style's accents to step through (any `#rrggbb` in the
/// settings works too).
const ACCENT_CHOICES: [paint::Rgb; 10] = [
    [0x6b, 0xbf, 0x3a],
    [0x3f, 0x8c, 0xff],
    [0x2e, 0xc4, 0xc4],
    [0x9b, 0x6b, 0xff],
    [0xff, 0x5c, 0xa8],
    [0xf0, 0x4c, 0x3e],
    [0xff, 0x8a, 0x2a],
    [0xf5, 0xc5, 0x18],
    [0xc6, 0xd8, 0xee],
    [0xe6, 0xe6, 0xe6],
];

/// The custom style's effects, by `Config::custom_effect`.
const EFFECT_NAMES: [&str; 3] = ["none", "see-through", "glow"];

/// How opaque a notice is, 0 to 255 (the custom style's see-through).
pub fn notice_alpha() -> u8 {
    let c = config();
    if c.custom && c.custom_effect == 1 {
        210
    } else {
        255
    }
}

/// The accent: the look's, unless the settings set one.
fn accent_of(config: &Config) -> paint::Rgb {
    if config.accent == DEFAULT_ACCENT {
        pal().accent.unwrap_or(config.accent)
    } else {
        config.accent
    }
}

/// The folder of the theme files, beside the settings.
const THEMES_DIR: &str = "themes";

/// A colour as a theme file or the settings write it: `#rrggbb`.
fn hex_colour(value: &str) -> Option<paint::Rgb> {
    let hex = value.trim().trim_start_matches('#');
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
        .map(paint::rgb)
}

/// A theme file's text: its notice's style (`base`, else Own) and its
/// look, the base's colours with the file's in their place.
fn parse_theme(text: &str) -> (NoticeTheme, Palette) {
    let lines: Vec<(String, &str)> = text
        .trim_start_matches('\u{FEFF}')
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.is_empty() || l.starts_with([';', '#', '[']) {
                return None;
            }
            let (k, v) = l.split_once('=')?;
            Some((
                k.trim().to_ascii_lowercase(),
                v.split(';').next().unwrap_or("").trim(),
            ))
        })
        .collect();
    let base = lines
        .iter()
        .find(|(k, _)| k == "base")
        .and_then(|(_, v)| NoticeTheme::parse(v))
        .unwrap_or(NoticeTheme::Own);
    let mut look = base.palette();
    for (key, value) in &lines {
        let Some(rgb) = hex_colour(value) else {
            continue;
        };
        if key == "accent" {
            look.accent = Some(rgb);
        } else if let Some(slot) = look.named(key) {
            *slot = rgb;
        }
    }
    (base, look)
}

/// The theme file `name` (`themes\\<name>.ini`), read, if there is one.
fn theme_file(name: &str) -> Option<(NoticeTheme, Palette)> {
    let path = path_of(&format!("{THEMES_DIR}\\{name}.ini"))?;
    let bytes = std::fs::read(path).ok()?;
    Some(parse_theme(&decode(&bytes)))
}

/// The theme files' names, in order.
fn theme_files() -> Vec<String> {
    let Some(dir) = path_of(THEMES_DIR) else {
        return Vec::new();
    };
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let ini = path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("ini"));
            ini.then(|| path.file_stem()?.to_str().map(str::to_owned))
                .flatten()
        })
        .filter(|n| NoticeTheme::parse(n).is_none())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// A theme file to start from, written once beside the settings.
const THEME_EXAMPLE: &str = "\
; A look of your own for Local Achievements: copy this file to a new name
; in this folder, change the colours, and pick it in the game's settings
; (the gear, Notice style). Changes show the next time the list or a
; notice is painted. Colours are #rrggbb; a line left out keeps the base's.
; base: the notices' style and the colours to start from:
; own, xbox, playstation, minimal or glass.
base = playstation
accent = #ff7a45
page = #1a1020
card = #261a2e
card_done = #2e2036
tile = #33243c
track = #402e4a
text = #fbf4ff
muted = #c0aecb
subtle = #84718f
name_locked = #e8dcef
pill = #241a2c
pill_edge = #46345a
badge = #33243c
";

/// The scale of a picture for an output `h` high: 1 at 1080 rows.
fn scale(h: u32) -> f32 {
    (h as f32 / 1080.0).max(0.6)
}

/// The mask of a rectangle with corners rounded by `r`, `w` x `h`.
fn rounded_mask(w: u32, h: u32, r: f32) -> Vec<bool> {
    let (fw, fh) = (w as f32, h as f32);
    let mut mask = vec![true; (w * h) as usize];
    // Only the corners have anything out of it.
    let bow = r.ceil().max(0.0) as u32;
    let near = |at: u32, end: u32| at < bow || at + bow >= end;
    for y in (0..h).filter(|&y| near(y, h)) {
        for x in (0..w).filter(|&x| near(x, w)) {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            mask[(y * w + x) as usize] =
                paint::rounded_distance(0.0, 0.0, fw, fh, r, px, py) <= 0.0;
        }
    }
    mask
}

// ------------------------------------------------------------ the notice

/// What a notice is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Notice {
    One(u32),
    Many(usize),
}

/// What a notice shows, gathered when it is made.
#[derive(Clone)]
struct NoticeData {
    notice: Notice,
    config: Config,
    done: usize,
    entry: Option<Entry>,
    /// The achievement's picture, from the icons' folder.
    icon: Option<Arc<paint::Icon>>,
    /// The last one: every achievement is unlocked now.
    platinum: bool,
}

/// The platinum notice's colour.
const PLATINUM: paint::Rgb = [0xc6, 0xd8, 0xee];

/// The notice, as a console's: a dark card with the achievement's picture
/// (or a trophy), a caption with the count, the achievement's name, and
/// its points beside a bar of how many are unlocked.
/// How round the notice's corners are, at 1080 rows.
const NOTICE_RADIUS: f32 = 24.0;

/// How a notice looks (`popup_theme`). Each is the mod's own drawing; the
/// console-like ones only follow the general layout of such pop-ups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeTheme {
    /// A tile, a caption with the count, the name, the points and a bar.
    Own,
    /// A dark pill with a round badge at its left, a small caption and
    /// "points – name" under it.
    Xbox,
    /// A compact dark banner with a cup coloured by the points' grade
    /// (bronze, silver, gold; platinum for the last one).
    PlayStation,
    /// Two lines of text beside a thin accent bar.
    Minimal,
    /// A tinted card with a sheen, and a ring of how many are unlocked
    /// around a round badge.
    Glass,
}

impl NoticeTheme {
    const ALL: [NoticeTheme; 5] = [
        NoticeTheme::Own,
        NoticeTheme::Xbox,
        NoticeTheme::PlayStation,
        NoticeTheme::Minimal,
        NoticeTheme::Glass,
    ];

    /// Its name in `achievements.ini`.
    fn name(self) -> &'static str {
        match self {
            NoticeTheme::Own => "own",
            NoticeTheme::Xbox => "xbox",
            NoticeTheme::PlayStation => "playstation",
            NoticeTheme::Minimal => "minimal",
            NoticeTheme::Glass => "glass",
        }
    }

    fn parse(value: &str) -> Option<NoticeTheme> {
        Some(match value.to_ascii_lowercase().as_str() {
            "own" | "default" => NoticeTheme::Own,
            "xbox" => NoticeTheme::Xbox,
            "playstation" | "ps" => NoticeTheme::PlayStation,
            "minimal" => NoticeTheme::Minimal,
            "glass" => NoticeTheme::Glass,
            _ => return None,
        })
    }

    /// A short name, for the previews' files.
    #[cfg(test)]
    fn short(self) -> &'static str {
        match self {
            NoticeTheme::Own => "own",
            NoticeTheme::Xbox => "xbox",
            NoticeTheme::PlayStation => "ps",
            NoticeTheme::Minimal => "minimal",
            NoticeTheme::Glass => "glass",
        }
    }

    /// The colours of its notices and of the page.
    fn palette(self) -> Palette {
        match self {
            NoticeTheme::Own => OWN_LOOK,
            NoticeTheme::Xbox => XBOX_LOOK,
            NoticeTheme::PlayStation => PLAYSTATION_LOOK,
            NoticeTheme::Minimal => MINIMAL_LOOK,
            NoticeTheme::Glass => GLASS_LOOK,
        }
    }

    /// A notice's height and how round its corners are, at scale `k`.
    fn shape(self, k: f32) -> (f32, f32) {
        let px = |v: f32| (v * k).round();
        match self {
            NoticeTheme::Own => (px(100.0), NOTICE_RADIUS * k),
            NoticeTheme::Xbox => (px(88.0), px(88.0) / 2.0),
            NoticeTheme::PlayStation => (px(90.0), 10.0 * k),
            NoticeTheme::Minimal => (px(72.0), 14.0 * k),
            NoticeTheme::Glass => (px(100.0), 28.0 * k),
        }
    }
}

/// A trophy's grade, by its points (the platinum: the last one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grade {
    Bronze,
    Silver,
    Gold,
    Platinum,
}

impl Grade {
    fn of(points: Option<u32>, platinum: bool) -> Grade {
        match points.unwrap_or(0) {
            _ if platinum => Grade::Platinum,
            75.. => Grade::Gold,
            25.. => Grade::Silver,
            _ => Grade::Bronze,
        }
    }

    fn colour(self) -> paint::Rgb {
        match self {
            Grade::Bronze => [0xcd, 0x8c, 0x5c],
            Grade::Silver => [0xbc, 0xc0, 0xc8],
            Grade::Gold => [0xe8, 0xc2, 0x52],
            Grade::Platinum => [0x9e, 0xc8, 0xf4],
        }
    }
}

/// What a notice says, whatever its look.
struct NoticeText {
    caption: String,
    name: String,
    points: Option<u32>,
    /// The points if there are some (not 0), for the looks that leave out
    /// "0 pts".
    some_points: Option<u32>,
    /// "12/55 (22%)".
    count: String,
}

fn notice_text(n: &NoticeData) -> NoticeText {
    let w = words(n.config.lang);
    let (caption, name, points) = match &n.notice {
        Notice::One(id) => {
            let entry = n.entry.clone().unwrap_or_default();
            let name = if entry.name.is_empty() {
                format!("#{id}")
            } else {
                entry.name
            };
            (w.unlocked.to_owned(), name, entry.points)
        }
        Notice::Many(count) => (
            credited(n.config.lang, *count),
            format!("{}: {}", opener(&n.config), w.see_all),
            None,
        ),
    };
    NoticeText {
        caption: if n.platinum {
            w.platinum.to_owned()
        } else {
            caption
        },
        name,
        points,
        some_points: points.filter(|&p| p > 0),
        count: count_text(n.done, n.config.total),
    }
}

/// The part of all achievements unlocked (0 with no total).
fn notice_part(n: &NoticeData) -> f32 {
    if n.config.total == 0 {
        return 0.0;
    }
    n.done.min(n.config.total as usize) as f32 / n.config.total as f32
}

/// A notice's card, `width` x `height`: `body` inside a thin `edge`.
fn notice_card(
    width: f32,
    height: f32,
    radius: f32,
    k: f32,
    edge: paint::Rgb,
    body: paint::Rgb,
) -> Option<paint::Canvas> {
    let mut c = paint::Canvas::new(width as u32, height as u32)?;
    c.fill(edge);
    c.rounded(
        1.5 * k,
        1.5 * k,
        width - 1.5 * k,
        height - 1.5 * k,
        radius - 1.5 * k,
        body,
    );
    Some(c)
}

/// Where text in `f` starts so that its capitals' middle is at `cy`.
fn caps_top(cy: f32, f: paint::Font) -> f32 {
    cy - 0.548 * f.1 as f32
}

/// Where text in `f` starts so that its small letters' middle is at `cy`.
pub(crate) fn small_top(cy: f32, f: paint::Font) -> f32 {
    cy - 0.623 * f.1 as f32
}

/// A round badge of radius `r` at `(cx, cy)`: the achievement's picture,
/// else on `fill` a count (several at once) or a trophy in `mark`.
#[allow(clippy::too_many_arguments)]
fn round_badge(
    c: &mut paint::Canvas,
    (cx, cy): (f32, f32),
    r: f32,
    icon: Option<&paint::Icon>,
    many: Option<usize>,
    fill: paint::Rgb,
    mark: paint::Rgb,
) {
    if let (Some(icon), None) = (icon, many) {
        c.icon(cx - r, cy - r, 2.0 * r, r, icon, false);
        return;
    }
    c.disc(cx, cy, r, fill);
    match many {
        Some(count) => {
            let t = format!("+{count}");
            let mut f = paint::font(r * 0.95, 700);
            while c.width(&t, f) > r * 1.5 && f.1 > 8 {
                f.1 -= 1;
            }
            let tw = c.width(&t, f);
            c.text(cx - tw / 2.0, caps_top(cy, f), &t, f, mark);
        }
        None => c.trophy(cx, cy, r * 1.05, mark, fill),
    }
}

/// An arc `t` thick of radius `r` round `(cx, cy)`, from the top clockwise
/// over `part` of the circle, with round ends.
fn arc(c: &mut paint::Canvas, (cx, cy): (f32, f32), r: f32, t: f32, part: f32, rgb: paint::Rgb) {
    use std::f32::consts::TAU;
    let part = part.clamp(0.0, 1.0);
    if part <= 0.0 {
        return;
    }
    let end = part * TAU;
    let ends = [0.0, end].map(|a: f32| (cx + r * a.sin(), cy - r * a.cos()));
    c.shape(
        (cx - r - t, cy - r - t, cx + r + t, cy + r + t),
        rgb,
        |x, y| {
            let (dx, dy) = (x - cx, y - cy);
            if part >= 1.0 || dx.atan2(-dy).rem_euclid(TAU) <= end {
                ((dx * dx + dy * dy).sqrt() - r).abs() - t / 2.0
            } else {
                ends.iter()
                    .map(|&(px, py)| ((x - px).powi(2) + (y - py).powi(2)).sqrt() - t / 2.0)
                    .fold(f32::MAX, f32::min)
            }
        },
    );
}

fn paint_notice(n: &NoticeData, _w: u32, h: u32) -> Option<Image> {
    let (c, radius) = notice_canvas(n, scale(h))?;
    let (cw, ch) = (c.w, c.h);
    Some(Image {
        width: cw,
        height: ch,
        pixels: c.finish(),
        mask: Some(rounded_mask(cw, ch, radius)),
    })
}

/// A notice at scale `k`, and how round its corners are.
fn notice_canvas(n: &NoticeData, k: f32) -> Option<(paint::Canvas, f32)> {
    use_look(&n.config);
    let (height, radius) = n.config.theme.shape(k);
    let c = match n.config.theme {
        NoticeTheme::Own => notice_own(n, k, height, radius),
        NoticeTheme::Xbox => notice_xbox(n, k, height, radius),
        NoticeTheme::PlayStation => notice_playstation(n, k, height, radius),
        NoticeTheme::Minimal => notice_minimal(n, k, height, radius),
        NoticeTheme::Glass => notice_glass(n, k, height, radius),
    }?;
    let mut c = c;
    if n.config.custom && n.config.custom_effect == 2 {
        c.outline(radius, 2.5 * k, accent_of(&n.config));
    }
    Some((c, radius))
}

/// The mod's own notice.
fn notice_own(n: &NoticeData, k: f32, height: f32, radius: f32) -> Option<paint::Canvas> {
    let w = words(n.config.lang);
    let pad = 12.0 * k;
    let tile = height - 2.0 * pad;
    let caption_f = paint::font(16.0 * k, 400);
    let name_f = paint::font(23.0 * k, 600);
    let small_f = paint::font(15.0 * k, 600);
    let accent = if n.platinum {
        PLATINUM
    } else {
        accent_of(&n.config)
    };
    let NoticeText {
        caption,
        name,
        points,
        count,
        ..
    } = notice_text(n);
    let points_text = points.map(|p| format!("{p} {}", w.points));
    // Measured on a scratch canvas: the card is as wide as its text.
    let text_x = pad + tile + 16.0 * k;
    let width = {
        let mut m = paint::Canvas::new(8, 8)?;
        let head = 24.0 * k + m.width(&caption, caption_f) + 30.0 * k + m.width(&count, small_f);
        let body = m.width(&name, name_f);
        (text_x + head.max(body) + 22.0 * k)
            .clamp(460.0 * k, 820.0 * k)
            .round()
    };
    let mut c = notice_card(width, height, radius, k, pal().pill_edge, pal().pill)?;
    match &n.icon {
        Some(icon) => c.icon(pad, pad, tile, 14.0 * k, icon, false),
        None => {
            c.rounded(pad, pad, pad + tile, pad + tile, 14.0 * k, pal().badge);
            c.trophy(
                pad + tile / 2.0,
                pad + tile / 2.0,
                tile * 0.6,
                accent,
                pal().badge,
            );
        }
    }
    let right = width - 20.0 * k;
    // The caption, after a small trophy in the accent colour.
    c.trophy(
        text_x + 9.0 * k,
        pad + 11.0 * k,
        19.0 * k,
        accent,
        pal().pill,
    );
    c.text(text_x + 24.0 * k, pad, &caption, caption_f, pal().muted);
    c.text_right(right, pad + 1.0 * k, &count, small_f, pal().muted);
    let name = c.fitted(&name, name_f, right - text_x);
    c.text(text_x, pad + 22.0 * k, &name, name_f, pal().white);
    // The points, then how many are unlocked as a bar.
    let line_y = pad + tile - 10.0 * k;
    let mut x = text_x;
    if let Some(t) = &points_text {
        c.disc(x + 8.0 * k, line_y, 8.0 * k, accent);
        c.star(x + 8.0 * k, line_y, 5.0 * k, pal().pill);
        x += 22.0 * k;
        c.text(x, line_y - 10.0 * k, t, small_f, pal().white);
        x += c.width(t, small_f) + 16.0 * k;
    }
    if n.config.total > 0 && right - x > 60.0 * k {
        let t = 5.0 * k;
        c.rounded(
            x,
            line_y - t / 2.0,
            right,
            line_y + t / 2.0,
            t / 2.0,
            pal().track,
        );
        let fill = ((right - x) * notice_part(n)).max(t);
        c.rounded(
            x,
            line_y - t / 2.0,
            x + fill,
            line_y + t / 2.0,
            t / 2.0,
            accent,
        );
    }
    Some(c)
}

/// Like a console's achievement pop-up: a dark pill, a round badge at its
/// left, a small caption and "points – name".
fn notice_xbox(n: &NoticeData, k: f32, height: f32, radius: f32) -> Option<paint::Canvas> {
    const BODY: paint::Rgb = [0x1a, 0x1a, 0x1d];
    const EDGE: paint::Rgb = [0x36, 0x36, 0x3c];
    let w = words(n.config.lang);
    let accent = if n.platinum {
        PLATINUM
    } else {
        accent_of(&n.config)
    };
    let t = notice_text(n);
    let pad = 10.0 * k;
    let r = height / 2.0 - pad;
    let cy = height / 2.0;
    let text_x = pad + 2.0 * r + 16.0 * k;
    let caption_f = paint::font(15.0 * k, 400);
    let lead_f = paint::font(22.0 * k, 700);
    let name_f = paint::font(22.0 * k, 600);
    let lead = t.some_points.map(|p| format!("{p} {}", w.points));
    let dash = " – ";
    let mut m = paint::Canvas::new(8, 8)?;
    let lead_w = lead
        .as_ref()
        .map_or(0.0, |l| m.width(l, lead_f) + m.width(dash, name_f));
    let body = lead_w + m.width(&t.name, name_f);
    let width = (text_x + m.width(&t.caption, caption_f).max(body) + radius * 0.8)
        .clamp(400.0 * k, 780.0 * k)
        .round();
    let mut c = notice_card(width, height, radius, k, EDGE, BODY)?;
    let many = match n.notice {
        Notice::Many(count) => Some(count),
        Notice::One(_) => None,
    };
    round_badge(
        &mut c,
        (pad + r, cy),
        r,
        n.icon.as_deref(),
        many,
        accent,
        BODY,
    );
    // A picture gets a thin ring in the accent (platinum's for the last).
    if n.icon.is_some() && many.is_none() {
        c.ring(pad + r, cy, r - 1.5 * k, 3.0 * k, accent);
    }
    let right = width - radius * 0.8;
    c.text(
        text_x,
        small_top(cy - 13.0 * k, caption_f),
        &t.caption,
        caption_f,
        pal().muted,
    );
    let name_top = caps_top(cy + 11.0 * k, name_f);
    let mut x = text_x;
    if let Some(l) = &lead {
        c.text(x, name_top, l, lead_f, accent);
        x += c.width(l, lead_f);
        c.text(x, name_top, dash, name_f, pal().muted);
        x += c.width(dash, name_f);
    }
    let name = c.fitted(&t.name, name_f, right - x);
    c.text(x, name_top, &name, name_f, pal().white);
    Some(c)
}

/// Like a console's trophy pop-up: a compact dark banner, the picture (or
/// a cup coloured by the grade), the caption after a small cup, the name,
/// and the grade with the points and the count.
fn notice_playstation(n: &NoticeData, k: f32, height: f32, radius: f32) -> Option<paint::Canvas> {
    const BODY: paint::Rgb = [0x1c, 0x1e, 0x24];
    const EDGE: paint::Rgb = [0x31, 0x34, 0x3c];
    const TILE_BG: paint::Rgb = [0x28, 0x2b, 0x33];
    let w = words(n.config.lang);
    let t = notice_text(n);
    let grade = Grade::of(t.points, n.platinum);
    let many = matches!(n.notice, Notice::Many(_));
    let pad = 10.0 * k;
    let tile = height - 2.0 * pad;
    let text_x = pad + tile + 15.0 * k;
    let caption_f = paint::font(15.0 * k, 400);
    let name_f = paint::font(21.0 * k, 600);
    let small_f = paint::font(14.0 * k, 600);
    let detail = match (many, t.some_points) {
        (true, _) => None,
        (false, Some(p)) => Some(format!("{} · {p} {}", w.grades[grade as usize], w.points)),
        (false, None) => Some(w.grades[grade as usize].to_owned()),
    };
    let mut m = paint::Canvas::new(8, 8)?;
    let foot = detail
        .as_ref()
        .map_or(0.0, |d| m.width(d, small_f) + 24.0 * k)
        + m.width(&t.count, small_f);
    let head = 22.0 * k + m.width(&t.caption, caption_f);
    let width = (text_x + head.max(foot).max(m.width(&t.name, name_f)) + 18.0 * k)
        .clamp(420.0 * k, 780.0 * k)
        .round();
    let mut c = notice_card(width, height, radius, k, EDGE, BODY)?;
    let (tx, ty) = (pad + tile / 2.0, pad + tile / 2.0);
    match (&n.icon, many) {
        (Some(icon), false) => c.icon(pad, pad, tile, 6.0 * k, icon, false),
        _ => {
            let fill = paint::mix(TILE_BG, grade.colour(), 0.12);
            c.rounded(pad, pad, pad + tile, pad + tile, 6.0 * k, fill);
            if many {
                // Three cups: bronze, silver and, in front, gold.
                let s = tile * 0.34;
                for (dx, g) in [(-0.27, Grade::Bronze), (0.27, Grade::Silver)] {
                    c.trophy(tx + tile * dx, ty + tile * 0.08, s, g.colour(), fill);
                }
                c.trophy(
                    tx,
                    ty - tile * 0.04,
                    tile * 0.46,
                    Grade::Gold.colour(),
                    fill,
                );
            } else {
                c.trophy(tx, ty, tile * 0.58, grade.colour(), fill);
            }
        }
    }
    let right = width - 18.0 * k;
    // The caption, after a small cup in the grade's colour.
    let cap_y = pad + 11.0 * k;
    let cup = if many { Grade::Gold } else { grade };
    c.trophy(text_x + 7.0 * k, cap_y, 15.0 * k, cup.colour(), BODY);
    c.text(
        text_x + 20.0 * k,
        small_top(cap_y, caption_f),
        &t.caption,
        caption_f,
        pal().muted,
    );
    let name = c.fitted(&t.name, name_f, right - text_x);
    c.text(
        text_x,
        caps_top(height / 2.0 + 1.0 * k, name_f),
        &name,
        name_f,
        pal().white,
    );
    let foot_top = small_top(height - pad - 10.0 * k, small_f);
    match &detail {
        Some(d) => {
            c.text(text_x, foot_top, d, small_f, grade.colour());
            c.text_right(right, foot_top, &t.count, small_f, pal().subtle);
        }
        None => c.text(text_x, foot_top, &t.count, small_f, pal().subtle),
    }
    Some(c)
}

/// Two lines of text beside a thin accent bar: the caption with the count,
/// the name with the points.
fn notice_minimal(n: &NoticeData, k: f32, height: f32, radius: f32) -> Option<paint::Canvas> {
    const BODY: paint::Rgb = [0x17, 0x17, 0x1a];
    const EDGE: paint::Rgb = [0x2c, 0x2c, 0x31];
    let w = words(n.config.lang);
    let accent = if n.platinum {
        PLATINUM
    } else {
        accent_of(&n.config)
    };
    let t = notice_text(n);
    let caption_f = paint::font(14.0 * k, 400);
    let name_f = paint::font(20.0 * k, 600);
    let points_f = paint::font(15.0 * k, 600);
    let points = t.some_points.map(|p| format!("{p} {}", w.points));
    let text_x = 30.0 * k;
    let gap = 24.0 * k;
    let mut m = paint::Canvas::new(8, 8)?;
    let head = m.width(&t.caption, caption_f) + gap + m.width(&t.count, caption_f);
    let body =
        m.width(&t.name, name_f) + points.as_ref().map_or(0.0, |p| gap + m.width(p, points_f));
    let width = (text_x + head.max(body) + 20.0 * k)
        .clamp(360.0 * k, 720.0 * k)
        .round();
    let mut c = notice_card(width, height, radius, k, EDGE, BODY)?;
    c.rounded(
        14.0 * k,
        16.0 * k,
        17.5 * k,
        height - 16.0 * k,
        1.75 * k,
        accent,
    );
    let right = width - 20.0 * k;
    let (top_y, name_y) = (height / 2.0 - 12.0 * k, height / 2.0 + 10.0 * k);
    c.text(
        text_x,
        small_top(top_y, caption_f),
        &t.caption,
        caption_f,
        pal().muted,
    );
    c.text_right(
        right,
        small_top(top_y, caption_f),
        &t.count,
        caption_f,
        pal().subtle,
    );
    let mut room = right - text_x;
    if let Some(p) = &points {
        c.text_right(right, caps_top(name_y, points_f), p, points_f, accent);
        room -= c.width(p, points_f) + gap;
    }
    let name = c.fitted(&t.name, name_f, room);
    c.text(text_x, caps_top(name_y, name_f), &name, name_f, pal().white);
    Some(c)
}

/// A card tinted by the accent from its left, with a sheen over its top
/// half and a light rim; a ring of how many are unlocked around a round
/// badge; the caption, the name, and the points with the count.
fn notice_glass(n: &NoticeData, k: f32, height: f32, radius: f32) -> Option<paint::Canvas> {
    const BASE: paint::Rgb = [0x14, 0x16, 0x1c];
    let w = words(n.config.lang);
    let accent = if n.platinum {
        PLATINUM
    } else {
        accent_of(&n.config)
    };
    let t = notice_text(n);
    let pad = 14.0 * k;
    let r = height / 2.0 - pad;
    let cy = height / 2.0;
    let text_x = pad + 2.0 * r + 18.0 * k;
    let caption_f = paint::font(15.0 * k, 400);
    let name_f = paint::font(23.0 * k, 600);
    let small_f = paint::font(15.0 * k, 600);
    let foot = match t.some_points {
        Some(p) => format!("{p} {}  ·  {}", w.points, t.count),
        None => t.count.clone(),
    };
    let mut m = paint::Canvas::new(8, 8)?;
    let widest = m
        .width(&t.caption, caption_f)
        .max(m.width(&t.name, name_f))
        .max(18.0 * k + m.width(&foot, small_f));
    let width = (text_x + widest + 26.0 * k)
        .clamp(440.0 * k, 800.0 * k)
        .round();
    let mut c = paint::Canvas::new(width as u32, height as u32)?;
    // The tint, strongest at the left; a sheen fading down from the top.
    for y in 0..height as u32 {
        let sheen = 0.09 * (1.0 - y as f32 / (height * 0.6)).max(0.0).powi(2);
        for x in 0..width as u32 {
            let f = 1.0 - x as f32 / width;
            let col = paint::mix(paint::mix(BASE, accent, 0.26 * f * f), pal().white, sheen);
            c.rect(x as f32, y as f32, x as f32 + 1.0, y as f32 + 1.0, col);
        }
    }
    // The rim: a light band just inside the edge.
    let rim = paint::mix(paint::mix(BASE, accent, 0.2), pal().white, 0.32);
    let band = 1.5 * k;
    c.shape((0.0, 0.0, width, height), rim, |x, y| {
        let d = paint::rounded_distance(0.0, 0.0, width, height, radius, x, y);
        (d + band / 2.0).abs() - band / 2.0
    });
    // The badge, and around it the ring of how many are unlocked.
    let centre = (pad + r, cy);
    let ring_t = 4.0 * k;
    c.ring(
        centre.0,
        centre.1,
        r - ring_t / 2.0,
        ring_t,
        paint::mix(BASE, pal().white, 0.16),
    );
    arc(
        &mut c,
        centre,
        r - ring_t / 2.0,
        ring_t,
        notice_part(n),
        accent,
    );
    let many = match n.notice {
        Notice::Many(count) => Some(count),
        Notice::One(_) => None,
    };
    let inner = paint::mix(BASE, accent, 0.28);
    round_badge(
        &mut c,
        centre,
        r - ring_t - 4.0 * k,
        n.icon.as_deref(),
        many,
        inner,
        paint::mix(accent, pal().white, 0.25),
    );
    let right = width - 26.0 * k;
    c.text(
        text_x,
        small_top(cy - 25.0 * k, caption_f),
        &t.caption,
        caption_f,
        [0xc4, 0xc8, 0xd0],
    );
    let name = c.fitted(&t.name, name_f, right - text_x);
    c.text(
        text_x,
        caps_top(cy - 2.0 * k, name_f),
        &name,
        name_f,
        pal().white,
    );
    let foot_y = cy + 25.0 * k;
    c.disc(text_x + 7.0 * k, foot_y, 7.0 * k, accent);
    c.star(text_x + 7.0 * k, foot_y, 4.5 * k, BASE);
    let foot = c.fitted(&foot, small_f, right - text_x - 18.0 * k);
    c.text(
        text_x + 18.0 * k,
        small_top(foot_y, small_f),
        &foot,
        small_f,
        [0xd8, 0xdc, 0xe2],
    );
    Some(c)
}

/// The pixels near a card's edge (corners rounded by `r`), for a light to
/// run along: each one's index, its place along the edge (0 to 1,
/// clockwise from the top left corner's end) and how near the edge it is
/// (1 at it, 0 `glow` in).
fn edge_pixels(w: u32, h: u32, r: f32, glow: f32) -> Vec<(usize, f32, f32)> {
    use std::f32::consts::{FRAC_PI_2, PI};
    let (fw, fh) = (w as f32, h as f32);
    let (a, b, q) = (fw - 2.0 * r, fh - 2.0 * r, FRAC_PI_2 * r);
    let around = 2.0 * a + 2.0 * b + 4.0 * q;
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let inside = -paint::rounded_distance(0.0, 0.0, fw, fh, r, px, py);
            if !(0.0..glow).contains(&inside) {
                continue;
            }
            let along = if px < r || px > fw - r {
                if py < r || py > fh - r {
                    // A corner: by its angle.
                    let (cx, cy) = (px.clamp(r, fw - r), py.clamp(r, fh - r));
                    let t = (py - cy).atan2(px - cx);
                    match (px > cx, py > cy) {
                        (true, false) => a + (t + FRAC_PI_2) * r,
                        (true, true) => a + q + b + t * r,
                        (false, true) => 2.0 * a + 2.0 * q + b + (t - FRAC_PI_2) * r,
                        (false, false) => 2.0 * a + 3.0 * q + 2.0 * b + (t + PI) * r,
                    }
                } else if px > fw - r {
                    a + q + (py - r)
                } else {
                    2.0 * a + 3.0 * q + b + (fh - r - py)
                }
            } else {
                // The long edges (or, in the middle, the nearest of them).
                let edges = [(py, 0), (fh - py, 1), (px, 2), (fw - px, 3)];
                match edges
                    .iter()
                    .min_by(|x, y| x.0.total_cmp(&y.0))
                    .map_or(0, |e| e.1)
                {
                    0 => px - r,
                    1 => a + 2.0 * q + b + (fw - r - px),
                    2 => 2.0 * a + 3.0 * q + b + (fh - r - py),
                    _ => a + q + (py - r),
                }
            };
            out.push((
                (y * w + x) as usize,
                (along / around).rem_euclid(1.0),
                1.0 - inside / glow,
            ));
        }
    }
    out
}

/// `pixels` with lights running along the edge (as an LED strip): `heads`
/// of them, evenly spaced, the first at `phase` (0 to 1), each with a
/// fading tail behind it.
fn with_light(pixels: &mut [paint::Rgb], edge: &[(usize, f32, f32)], phase: f32, heads: u32) {
    const TAIL: f32 = 0.3;
    for &(i, along, near) in edge {
        let mut light = 0f32;
        for n in 0..heads {
            let head = phase + n as f32 / heads as f32;
            let behind = (head - along).rem_euclid(1.0);
            if behind < TAIL {
                light = light.max((1.0 - behind / TAIL).powi(2));
            }
        }
        let a = light * near.powf(1.6) * 0.95;
        if a > 0.0 {
            let p = &mut pixels[i];
            for c in p.iter_mut() {
                *c = (f32::from(*c) + (255.0 - f32::from(*c)) * a).round() as u8;
            }
        }
    }
}

// ------------------------------------------------------------ the page

/// The page's parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Unlocked,
    Locked,
    Hidden,
}

/// How the hidden achievements show: folded into one card, or listed under
/// it, each masked until it is revealed on its own (its spoiler).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Hidden {
    Folded,
    /// Listed, with the ids of those revealed.
    Listed(BTreeSet<u32>),
}

/// What choosing a card does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    /// The folded card lists the hidden ones, masked.
    Expand,
    /// The card over the listed ones folds them again.
    Collapse,
    /// A masked one shows its name and description.
    Reveal(u32),
    /// A revealed one is masked again.
    Conceal(u32),
    /// The checklist's counts are read from the running game.
    Read,
    /// The checklist's line is gone into: the right column.
    Enter,
    /// A mission's name is shown before its turn.
    Unveil,
    /// Something shows on the map, or no more.
    Show(bool),
    /// Something on the checklist is ticked, or its tick taken back.
    Tick(checklist::Tick),
}

/// One line of the page.
#[derive(Debug, Clone, PartialEq)]
enum Item {
    /// A part's heading, with how many are in it.
    Heading(Section, usize),
    /// An achievement: its id, progress and the user's entry.
    One {
        id: u32,
        got: Got,
        entry: Option<Entry>,
    },
    /// The hidden ones' card: how many, and whether they are listed under it.
    Fold(usize, bool),
    /// A hidden one, masked (its progress kept for its bar).
    Masked { id: u32, got: Got },
    /// Those not named and not started.
    Unnamed(usize),
    /// Nothing unlocked yet.
    Nothing,
    /// Nothing matches the search.
    NoMatch,
    /// The checklist's row that reads the counts from the running game.
    Reading(checklist::Reading),
    /// The heading over the checklist's parts, which unfolds them all (when
    /// one is folded) or folds them.
    Unfold(bool),
    /// One of the checklist's parts, folded or with its lines under it: how
    /// many of them are done of how many, and how far it is in all.
    Part {
        part: checklist::Part,
        done: usize,
        n: usize,
        far: f32,
        open: bool,
    },
    /// A line of the checklist.
    Goal(checklist::Goal),
    /// In the right column: the line's number, one more or one less.
    Count(checklist::Goal),
    /// A row about the map: a layer, a heat map, a place.
    Map(map::Row),
    /// A box for each of them, as many ticked as there are.
    Dots { have: u32, need: u32, all: u32 },
    /// A heading over steps, which folds them or ticks them all.
    Head(checklist::Head),
    /// Under one that folds: ticks them all.
    Every(checklist::Head),
    /// A single mission, place or task.
    Step(checklist::Shown),
}

/// The gap under a card, at 1080 rows.
const GAP: f32 = 6.0;

impl Item {
    /// How tall its line is at 1080 rows, the gap under it included.
    fn height(&self) -> f32 {
        match self {
            Item::Heading(..) => 46.0,
            Item::Map(row) => row.height(),
            Item::Reading(_) | Item::Part { .. } => 64.0,
            Item::Unfold(_) => 40.0,
            Item::Goal(_) => 44.0,
            Item::Count(_) => 70.0,
            Item::Dots { all, .. } => {
                all.div_ceil(checklist_page::DOTS) as f32 * checklist_page::DOT + 2.0 * GAP
            }
            Item::Head(_) | Item::Step(_) => 48.0,
            Item::Every(_) => 38.0,
            _ => 90.0,
        }
    }

    fn selectable(&self) -> bool {
        !matches!(self, Item::Heading(..) | Item::Dots { .. })
    }

    /// Which card it is, whatever it shows: to find it again when the list
    /// is made anew.
    fn ident(&self) -> Option<String> {
        Some(match self {
            Item::One { id, .. } | Item::Masked { id, .. } => format!("one {id}"),
            Item::Reading(_) => "reading".into(),
            Item::Unfold(_) => "unfold".into(),
            Item::Part { part, .. } => format!("part {part:?}"),
            Item::Goal(goal) => format!("line {}", goal.line.key),
            Item::Count(goal) => format!("count {}", goal.line.key),
            Item::Head(head) => format!("head {}", head.title),
            Item::Every(head) => format!("every {}", head.title),
            Item::Step(step) => format!("step {}", step.place_key()),
            _ => return None,
        })
    }

    /// What choosing it does.
    fn action(&self) -> Option<Action> {
        match self {
            Item::Fold(_, false) => Some(Action::Expand),
            Item::Fold(_, true) => Some(Action::Collapse),
            Item::Masked { id, .. } => Some(Action::Reveal(*id)),
            Item::One { id, entry, got }
                if !got.unlocked() && entry.as_ref().is_some_and(|e| e.secret) =>
            {
                Some(Action::Conceal(*id))
            }
            Item::Reading(reading) if *reading != checklist::Reading::Busy => Some(Action::Read),
            Item::Part { open: true, .. } => Some(Action::Collapse),
            Item::Part { .. } => Some(Action::Expand),
            Item::Unfold(true) => Some(Action::Expand),
            Item::Unfold(false) => Some(Action::Collapse),
            Item::Goal(_) => Some(Action::Enter),
            Item::Map(row) => Some(match (row, row.unfolded()) {
                (_, Some(true)) => Action::Collapse,
                (_, Some(false)) => Action::Expand,
                (map::Row::Whole { on, .. }, _) => Action::Show(*on),
                (map::Row::Counted, _) => Action::Show(true),
                (map::Row::HideDone(on), _) => Action::Show(*on),
                (map::Row::Place { .. } | map::Row::Species { switch: false, .. }, _) => {
                    let can = match row {
                        map::Row::Place { place, .. } => map::can_tick_now(*place),
                        map::Row::Species { species, .. } => map::can_tick_met(*species),
                        _ => None,
                    };
                    return can.map(|on| {
                        Action::Tick(if on {
                            checklist::Tick::Need
                        } else {
                            checklist::Tick::Off
                        })
                    });
                }
                (
                    map::Row::Layer { on, .. }
                    | map::Row::Species {
                        on, switch: true, ..
                    },
                    _,
                ) => Action::Show(!on),
                _ => Action::Enter,
            }),
            Item::Count(goal) => goal.tick().map(Action::Tick),
            Item::Head(checklist::Head { open: Some(o), .. }) => {
                Some(if *o { Action::Collapse } else { Action::Expand })
            }
            Item::Head(head) | Item::Every(head) => head.tick().map(Action::Tick),
            Item::Step(step) if step.veiled => Some(Action::Unveil),
            Item::Step(step) => step.tick().map(Action::Tick),
            _ => None,
        }
    }
}

/// The page's lines, as on Steam: the unlocked ones (newest first), the
/// locked ones (those in progress first, the furthest first; then the
/// named ones; then how many more), and the hidden ones (`secret` in the
/// names' file), folded, masked or shown.
fn items(
    got: &Progress,
    config: &Config,
    names: &BTreeMap<u32, Entry>,
    hidden_as: &Hidden,
) -> Vec<Item> {
    let secret = |id: u32| names.get(&id).is_some_and(|e| e.secret);
    let one = |id: u32, got: Got| Item::One {
        id,
        got,
        entry: names.get(&id).cloned(),
    };
    let mut done: Vec<(u32, Got)> = got
        .iter()
        .filter(|(_, g)| g.unlocked())
        .map(|(&id, &g)| (id, g))
        .collect();
    done.sort_by_key(|&(id, g)| (std::cmp::Reverse(g.when), id));
    let mut going: Vec<(u32, Got)> = got
        .iter()
        .filter(|&(&id, g)| g.percent > 0 && !g.unlocked() && !secret(id))
        .map(|(&id, &g)| (id, g))
        .collect();
    going.sort_by_key(|&(id, g)| (std::cmp::Reverse(g.percent), id));
    let untouched: Vec<u32> = names
        .keys()
        .copied()
        .filter(|&id| !secret(id) && got.get(&id).is_none_or(|g| g.percent == 0))
        .collect();
    let hidden: Vec<u32> = names
        .keys()
        .copied()
        .filter(|&id| secret(id) && got.get(&id).is_none_or(|g| !g.unlocked()))
        .collect();
    let known = got
        .iter()
        .filter(|(_, g)| g.percent > 0)
        .map(|(id, _)| id)
        .chain(names.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let rest = (config.total as usize).saturating_sub(known);

    let mut out = vec![Item::Heading(Section::Unlocked, done.len())];
    if done.is_empty() {
        out.push(Item::Nothing);
    }
    out.extend(done.iter().map(|&(id, g)| one(id, g)));
    let locked = going.len() + untouched.len() + rest;
    if locked > 0 {
        out.push(Item::Heading(Section::Locked, locked));
        out.extend(going.iter().map(|&(id, g)| one(id, g)));
        out.extend(untouched.iter().map(|&id| one(id, Got::default())));
        if rest > 0 {
            out.push(Item::Unnamed(rest));
        }
    }
    if !hidden.is_empty() {
        out.push(Item::Heading(Section::Hidden, hidden.len()));
        let got_of = |id: &u32| got.get(id).copied().unwrap_or_default();
        match hidden_as {
            Hidden::Folded => out.push(Item::Fold(hidden.len(), false)),
            Hidden::Listed(shown) => {
                out.push(Item::Fold(hidden.len(), true));
                out.extend(hidden.iter().map(|&id| {
                    if shown.contains(&id) {
                        one(id, got_of(&id))
                    } else {
                        Item::Masked {
                            id,
                            got: got_of(&id),
                        }
                    }
                }));
            }
        }
    }
    out
}

/// Which achievements the page lists, or that it shows the checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Unlocked,
    Locked,
    Checklist,
    Map,
}

impl Filter {
    const ALL: [Filter; 5] = [
        Filter::All,
        Filter::Unlocked,
        Filter::Locked,
        Filter::Checklist,
        Filter::Map,
    ];

    fn next(self) -> Filter {
        match self {
            Filter::All => Filter::Unlocked,
            Filter::Unlocked => Filter::Locked,
            Filter::Locked => Filter::Checklist,
            Filter::Checklist => Filter::Map,
            Filter::Map => Filter::All,
        }
    }

    fn prev(self) -> Filter {
        self.next().next().next().next()
    }

    fn keeps(self, section: Section) -> bool {
        match self {
            Filter::All => true,
            Filter::Unlocked => section == Section::Unlocked,
            Filter::Locked => section != Section::Unlocked,
            Filter::Checklist | Filter::Map => false,
        }
    }
}

/// Text as it is matched: lower case, letters without their marks.
fn folded(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'ą' | 'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'ć' | 'ç' => 'c',
            'ę' | 'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'ı' => 'i',
            'ł' => 'l',
            'ń' | 'ñ' => 'n',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
            'ś' | 'ş' => 's',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' => 'z',
            'ğ' => 'g',
            'ё' => 'е',
            c => c,
        })
        .filter(|c| *c != '\u{307}')
        .collect()
}

/// The unfolded heading (a set of cards, a chapter, a part) that what is
/// chosen on the checklist lies under: where Back goes first, folding it.
fn heading_back(items: &[Item], selected: usize, filter: Filter) -> Option<usize> {
    if filter != Filter::Checklist {
        return None;
    }
    // Whether it is a heading, and whether it is unfolded.
    let heading = |item: &Item| match item {
        Item::Head(head) => Some(head.open == Some(true)),
        Item::Map(row) => row.unfolded(),
        Item::Part { open, .. } => Some(*open),
        _ => None,
    };
    if heading(items.get(selected)?).is_some() {
        return None;
    }
    let up = (0..selected)
        .rev()
        .find_map(|i| Some((i, heading(&items[i])?)));
    match up {
        Some((at, true)) => Some(at),
        _ => None,
    }
}

/// `items` narrowed to the parts `filter` keeps and, with a `query`, to the
/// achievements whose name or description has it (a hidden one not shown
/// has neither); each heading counts what is left under it.
fn narrowed(items: Vec<Item>, filter: Filter, query: &str) -> Vec<Item> {
    let query = folded(query.trim());
    if filter == Filter::All && query.is_empty() {
        return items;
    }
    let mut out: Vec<Item> = Vec::new();
    let mut keep = true;
    for item in items {
        match item {
            Item::Heading(section, n) => {
                keep = filter.keeps(section);
                if keep {
                    out.push(Item::Heading(section, if query.is_empty() { n } else { 0 }));
                }
            }
            _ if !keep => {}
            _ if query.is_empty() => out.push(item),
            Item::One { ref entry, .. } => {
                let hit = entry.as_ref().is_some_and(|e| {
                    folded(&e.name).contains(&query) || folded(&e.detail).contains(&query)
                });
                if hit {
                    if let Some(Item::Heading(_, n)) = out
                        .iter_mut()
                        .rev()
                        .find(|i| matches!(i, Item::Heading(..)))
                    {
                        *n += 1;
                    }
                    out.push(item);
                }
            }
            // Folds, masks and counts have no text to match.
            _ => {}
        }
    }
    // A heading with nothing under it goes.
    let mut kept: Vec<Item> = Vec::with_capacity(out.len());
    for (i, item) in out.iter().enumerate() {
        let empty = matches!(item, Item::Heading(..))
            && out
                .get(i + 1)
                .is_none_or(|next| matches!(next, Item::Heading(..)));
        if !empty {
            kept.push(item.clone());
        }
    }
    if kept.is_empty() {
        kept.push(Item::NoMatch);
    }
    kept
}

/// The page's room around its list.
const PAD: f32 = 32.0;

/// Where the page's parts are, at 1080 rows (see [`scale`]).
struct Layout {
    bw: f32,
    bh: f32,
    /// The list's top and height, and each line's top in the list.
    top: f32,
    view: f32,
    ys: Vec<f32>,
    total: f32,
}

/// Which list of the page: the achievements', or the checklist's lines or
/// what is in the one chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    List,
    Left,
    Right,
    /// The map's list.
    Layers,
}

/// Where what is in `line` of the checklist is listed: in the right column,
/// or, with a map there, in the left one's place once it is gone into.
fn inner_place(line: &str) -> Place {
    if map::has(line) {
        Place::Left
    } else {
        Place::Right
    }
}

/// Where the map is on a page `(bw, bh)` large, if what `filter` shows has
/// one.
fn map_rect(filter: Filter, line: &str, (bw, bh): (f32, f32)) -> Option<map_page::Rect> {
    match filter {
        Filter::Map => Some(map_page::tab_rect(bw, bh)),
        Filter::Checklist if map::has(line) => {
            let (_, (x0, x1)) = checklist_page::spans(bw);
            Some((x0, checklist_page::TOP, x1, bh - 62.0))
        }
        _ => None,
    }
}

/// Lines of the page, the one chosen and how far they are scrolled.
#[derive(Debug, Clone, Default)]
struct Column {
    items: Vec<Item>,
    selected: usize,
    scroll: f32,
}

/// The layout for an output `size` (at 1080 rows).
fn layout(items: &[Item], (wk, hk): (f32, f32), place: Place) -> Layout {
    let bw = 1240f32.min(wk - 40.0).max(600.0);
    let bh = 1010f32.min(hk - 70.0).max(400.0);
    let top = match place {
        Place::List | Place::Layers => 196.0,
        _ => checklist_page::TOP,
    };
    let mut ys = Vec::with_capacity(items.len());
    let mut y = 0.0;
    for item in items {
        ys.push(y);
        y += item.height();
    }
    Layout {
        bw,
        bh,
        top,
        view: bh - 62.0 - top,
        ys,
        total: y,
    }
}

/// How far from its list a scroll bar is, and how wide.
const BAR_GAP: f32 = 8.0;
const BAR_WIDE: f32 = 7.0;

/// The scroll bar held with the mouse: whether it is the other column's, and
/// how far into its thumb.
static BAR: Mutex<Option<(bool, f32)>> = Mutex::new(None);

/// Paints the scroll bar of a list at `x` on the page (at 1080 rows).
fn scroll_bar(c: &mut paint::Canvas, l: &Layout, x: f32, scroll: f32, k: f32) {
    let Some((at, long)) = l.thumb(scroll) else {
        return;
    };
    let (x, x1, r) = (x * k, (x + BAR_WIDE) * k, BAR_WIDE / 2.0 * k);
    let (top, bottom) = (l.top * k, (l.top + l.view) * k);
    c.rounded(x, top, x1, bottom, r, pal().track);
    c.rounded(x, at * k, x1, (at + long) * k, r, pal().muted);
}

impl Layout {
    /// The scroll bar's thumb: its top on the page and how long it is; None
    /// when all of the list shows.
    fn thumb(&self, scroll: f32) -> Option<(f32, f32)> {
        let max = self.max_scroll();
        (max > 0.0).then(|| {
            let long = (self.view * self.view / (self.total - GAP)).max(34.0);
            let part = (scroll / max).clamp(0.0, 1.0);
            (self.top + (self.view - long) * part, long)
        })
    }

    /// How far the list is scrolled with the thumb's top at `top`.
    fn scrolled(&self, top: f32) -> f32 {
        let long = self.thumb(0.0).map_or(0.0, |t| t.1);
        let part = (top - self.top) / (self.view - long).max(1.0);
        part.clamp(0.0, 1.0) * self.max_scroll()
    }

    fn max_scroll(&self) -> f32 {
        (self.total - GAP - self.view).max(0.0)
    }

    /// The selectable line at `y` in the (scrolled) list.
    fn hit(&self, items: &[Item], y: f32) -> Option<usize> {
        self.ys
            .iter()
            .zip(items)
            .position(|(&top, item)| item.selectable() && y >= top && y < top + item.height() - GAP)
    }
}

/// The page's state: shown or not, its lines, the one chosen, how far it
/// is scrolled, how the hidden ones show, and what was last used.
struct Board {
    open: bool,
    items: Vec<Item>,
    selected: usize,
    scroll: f32,
    /// The checklist's other column, the one not gone into.
    other: Column,
    /// The right column is gone into: `items` are its, else the left's.
    deep: bool,
    /// The checklist's line the right column shows.
    line: &'static str,
    hidden: Hidden,
    filter: Filter,
    /// What was typed to look for.
    search: String,
    /// The search box was clicked: it shows a caret and takes the keys.
    focus: bool,
    /// All of the search is selected (Ctrl+A): a backspace or a delete
    /// clears it, a character replaces it.
    all: bool,
    /// The on-screen keyboard, when it shows.
    keyboard: Option<Osk>,
    /// Where the on-screen keyboard types in the search, in characters
    /// (past the end: at the end).
    cursor: usize,
    /// What was pressed last, and when.
    pressed: Option<(Press, std::time::Instant)>,
    device: Device,
    /// The actions held at the last poll, and when a held move repeats.
    held: u32,
    repeat_at: Option<std::time::Instant>,
    /// Since when a move is held.
    held_since: Option<std::time::Instant>,
    /// The output's size at 1080 rows, as last painted.
    size: (f32, f32),
    /// The gear's page, when it shows in place of the list.
    settings: Option<Settings>,
    /// The welcome window, when it shows in place of the page (`settings`
    /// then waits for a key or the pad for it).
    welcome: Option<Welcome>,
}

static BOARD: Mutex<Board> = Mutex::new(Board {
    open: false,
    items: Vec::new(),
    selected: 0,
    scroll: 0.0,
    other: Column {
        items: Vec::new(),
        selected: 0,
        scroll: 0.0,
    },
    deep: false,
    line: "story",
    hidden: Hidden::Folded,
    filter: Filter::All,
    search: String::new(),
    focus: false,
    all: false,
    keyboard: None,
    cursor: 0,
    pressed: None,
    device: Device::Keys,
    held: 0,
    repeat_at: None,
    held_since: None,
    size: (1920.0, 1080.0),
    settings: None,
    welcome: None,
});

fn board() -> std::sync::MutexGuard<'static, Board> {
    BOARD.lock().unwrap_or_else(|e| e.into_inner())
}

impl Board {
    /// The lines again, from the progress and the names as they are now.
    fn refresh(&mut self) {
        if self.filter == Filter::Checklist {
            let left = checklist::items(config(), &self.search);
            let (_, right) = checklist::steps(config(), &self.search, self.line);
            (self.items, self.other.items) = if self.deep {
                (right, left)
            } else {
                (left, right)
            };
            map::relist(self.filter, self.line);
            return;
        }
        if self.filter == Filter::Map {
            self.items = map::rows(&self.search, config().lang);
            map::relist(self.filter, "");
            return;
        }
        self.items = narrowed(
            items(&progress(), config(), &names(), &self.hidden),
            self.filter,
            &self.search,
        );
    }

    fn place(&self) -> Place {
        match (self.filter, self.deep) {
            // (The gear's page has all of the list's room.)
            _ if self.settings.is_some() => Place::List,
            (Filter::Checklist, false) => Place::Left,
            (Filter::Checklist, true) => inner_place(self.line),
            (Filter::Map, _) => Place::Layers,
            _ => Place::List,
        }
    }

    /// Where the map is on the page, if there is one.
    fn map_rect(&self) -> Option<map_page::Rect> {
        let l = layout(&[], self.size, Place::Right);
        map_rect(self.filter, self.line, (l.bw, l.bh))
    }

    /// The map knows how large it is.
    fn size_map(&self) {
        if let Some((x0, y0, x1, y1)) = self.map_rect() {
            map::sized((x1 - x0, y1 - y0));
        }
    }

    /// The map goes to what is chosen in the checklist's right column.
    fn follow(&mut self) {
        if self.filter == Filter::Checklist && self.deep && !map_focused() {
            self.size_map();
            if map::follow(self.items.get(self.selected), false) {
                self.refresh();
                map::show_met();
            }
        }
    }

    /// Into the map, if there is one.
    fn enter_map(&mut self) -> bool {
        // (The weapons have pictures there, and no map.)
        let there =
            self.map_rect().is_some() && (self.filter == Filter::Map || self.line != map::WEAPONS);
        if there {
            map::focus(true, true);
        }
        there
    }

    fn layout(&self) -> Layout {
        layout(&self.items, self.size, self.place())
    }

    /// The lists that show: whether it is the other column's, its layout, and
    /// where its scroll bar is.
    fn bars(&self) -> Vec<(bool, Layout, f32)> {
        let l = self.layout();
        let (left, right) = checklist_page::spans(l.bw);
        let place = self.place();
        let end = match place {
            Place::List => l.bw - PAD,
            Place::Left | Place::Layers => left.1,
            Place::Right => right.1,
        };
        let mut out = vec![(false, l, end + BAR_GAP)];
        if self.filter == Filter::Checklist && inner_place(self.line) == Place::Right {
            let (place, end) = if self.deep {
                (Place::Left, left.1)
            } else {
                (Place::Right, right.1)
            };
            let l = layout(&self.other.items, self.size, place);
            out.push((true, l, end + BAR_GAP));
        }
        out
    }

    /// Goes to the checklist's other column.
    fn cross(&mut self) {
        std::mem::swap(&mut self.items, &mut self.other.items);
        std::mem::swap(&mut self.selected, &mut self.other.selected);
        std::mem::swap(&mut self.scroll, &mut self.other.scroll);
        self.deep = !self.deep;
    }

    /// Into what is in the checklist's line chosen.
    fn go_in(&mut self) {
        self.cross();
        self.settle(true);
    }

    /// Back by one level on the checklist: from what is under an unfolded
    /// heading (a set of cards, a chapter, a part) to that heading, folded.
    /// False when it is not under one.
    fn back_one(&mut self) -> bool {
        let Some(at) = heading_back(&self.items, self.selected, self.filter) else {
            return false;
        };
        let was = self.selected;
        self.selected = at;
        if !self.choose() {
            self.selected = was;
            return false;
        }
        true
    }

    /// Back to the checklist's left column, if not on it.
    fn surface(&mut self) -> bool {
        let deep = self.deep;
        if deep {
            self.cross();
            if map::follow(None, true) {
                self.refresh();
            }
            map::show_line(false);
        }
        deep
    }

    /// The right column shows the checklist's line chosen on the left, from
    /// where it goes on.
    fn show_line(&mut self) {
        let Some(Item::Goal(goal)) = self.items.get(self.selected) else {
            return;
        };
        if self.deep || goal.line.key == self.line {
            return;
        }
        self.line = goal.line.key;
        map::follow(None, true);
        self.other.items = checklist::steps(config(), &self.search, self.line).1;
        self.go_on();
        map::relist(self.filter, self.line);
        self.size_map();
        map::show_line(true);
    }

    /// The right column (not gone into) from its first step not done.
    fn go_on(&mut self) {
        self.cross();
        let items = &self.items;
        let first = |of: fn(&checklist::Shown) -> bool| {
            items
                .iter()
                .position(|i| matches!(i, Item::Step(s) if of(s)))
        };
        let place = || {
            let to_do = |i: &Item| matches!(i, Item::Map(row) if row.to_do());
            items.iter().position(to_do)
        };
        let head = || {
            let to_do = |i: &Item| matches!(i, Item::Head(h) if h.done < h.n());
            items.iter().position(to_do)
        };
        self.selected = first(|s| s.next)
            .or_else(|| first(|s| !s.had.done()))
            .or_else(head)
            .filter(|_| !matches!(items.first(), Some(Item::Count(_))))
            .or_else(place)
            .unwrap_or(0);
        let l = self.layout();
        // With some of those before it in sight.
        let y = l.ys.get(self.selected).copied().unwrap_or(0.0);
        self.scroll = (y - l.view / 3.0).clamp(0.0, l.max_scroll());
        self.settle(true);
        self.cross();
    }

    /// Keeps the choice on a card and in the list, and, with `follow`,
    /// scrolls to it.
    fn settle(&mut self, follow: bool) {
        let items = &self.items;
        if !items.get(self.selected).is_some_and(Item::selectable) {
            let from = self.selected.min(items.len().saturating_sub(1));
            self.selected = (from..items.len())
                .find(|&i| items[i].selectable())
                .or_else(|| (0..items.len()).rev().find(|&i| items[i].selectable()))
                .unwrap_or(0);
        }
        let l = self.layout();
        if follow && let Some(&y) = l.ys.get(self.selected) {
            // A part's first card brings its heading along.
            let first = match self.selected.checked_sub(1) {
                Some(above) if !items[above].selectable() => l.ys[above],
                _ => y,
            };
            let bottom = y + items[self.selected].height() - GAP;
            if first < self.scroll {
                self.scroll = first;
            }
            if bottom > self.scroll + l.view {
                self.scroll = bottom - l.view;
            }
        }
        self.scroll = self.scroll.clamp(0.0, l.max_scroll());
        self.show_line();
        if self.filter == Filter::Checklist {
            // The other column may be shorter than it was.
            let place = if self.deep {
                Place::Left
            } else {
                inner_place(self.line)
            };
            let o = &mut self.other;
            let l = layout(&o.items, self.size, place);
            o.selected = o.selected.min(o.items.len().saturating_sub(1));
            o.scroll = o.scroll.clamp(0.0, l.max_scroll());
        }
    }

    /// Chooses the next card down or up; false at the end.
    fn step(&mut self, down: bool) -> bool {
        let items = &self.items;
        let next = if down {
            (self.selected + 1..items.len()).find(|&i| items[i].selectable())
        } else {
            (0..self.selected).rev().find(|&i| items[i].selectable())
        };
        next.map(|i| self.selected = i).is_some()
    }

    /// Chooses the first card of the next section, or of this one (of the
    /// one before, when on its first card already).
    fn section(&mut self, down: bool) {
        let items = &self.items;
        // The checklist's parts are chosen themselves.
        if matches!(self.filter, Filter::Checklist | Filter::Map) {
            let part = |&i: &usize| match &items[i] {
                Item::Part { .. } | Item::Head(_) => true,
                Item::Map(row) => row.unfolded().is_some(),
                _ => false,
            };
            let next = if down {
                (self.selected + 1..items.len())
                    .find(part)
                    .or_else(|| items.len().checked_sub(1))
            } else {
                (0..self.selected).rev().find(part).or(Some(0))
            };
            self.selected = next.unwrap_or(0);
            return;
        }
        let first_after = |h: usize| (h + 1..items.len()).find(|&i| items[i].selectable());
        let heads: Vec<usize> = (0..items.len())
            .filter(|&i| !items[i].selectable())
            .collect();
        let at = self.selected;
        let next = if down {
            heads
                .iter()
                .filter(|&&h| h > at)
                .find_map(|&h| first_after(h))
                .or_else(|| (0..items.len()).rev().find(|&i| items[i].selectable()))
        } else {
            let mine = heads.iter().rev().find(|&&h| h < at).copied();
            match mine {
                Some(h) if first_after(h) != Some(at) => first_after(h),
                Some(h) => heads
                    .iter()
                    .rev()
                    .filter(|&&e| e < h)
                    .find_map(|&e| first_after(e))
                    .or(Some(at)),
                None => (0..items.len()).find(|&i| items[i].selectable()),
            }
        };
        if let Some(i) = next {
            self.selected = i;
        }
    }

    /// Chooses the card about a list's height down or up.
    fn page(&mut self, down: bool) {
        let l = self.layout();
        let start = l.ys.get(self.selected).copied().unwrap_or(0.0);
        // A whole page: as far as the list shows, less one card.
        let card = self.items.get(self.selected).map_or(0.0, Item::height);
        while self.step(down) {
            if (l.ys[self.selected] - start).abs() >= l.view - card {
                break;
            }
        }
    }

    /// Shows the hidden ones as `hidden`; the choice goes to them.
    fn hide_as(&mut self, hidden: Hidden) {
        let listed = hidden != Hidden::Folded;
        self.hidden = hidden;
        self.refresh();
        if let Some(h) = self
            .items
            .iter()
            .position(|i| matches!(i, Item::Heading(Section::Hidden, _)))
        {
            self.selected = h + 1;
            // Listed: their heading goes to the top, so that they show.
            if listed {
                self.scroll = self.layout().ys[h];
            }
        }
        self.settle(true);
    }

    /// Shows what was unfolded under the chosen card, as much as fits with
    /// the card itself.
    fn show_unfolded(&mut self) {
        let before = self.items.len();
        self.refresh();
        self.settle(true);
        let l = self.layout();
        if self.items.len() > before
            && let Some(&top) = l.ys.get(self.selected)
        {
            let last = self.selected + self.items.len() - before;
            let bottom = l.ys[last] + self.items[last].height() - GAP;
            self.scroll = self.scroll.max((bottom - l.view).min(top));
            self.settle(true);
        }
    }

    /// Does what choosing the chosen card does, if anything.
    fn choose(&mut self) -> bool {
        if let Some(Item::Map(row)) = self.items.get(self.selected) {
            match map::choose(row) {
                map::Did::Nothing => return false,
                map::Did::Changed => self.refresh(),
                map::Did::Folded => self.show_unfolded(),
                map::Did::Entered => {
                    self.refresh();
                    self.enter_map();
                }
            }
            return true;
        }
        match self.items.get(self.selected).and_then(Item::action) {
            Some(Action::Expand | Action::Collapse) if self.filter == Filter::Checklist => {
                match &self.items[self.selected] {
                    // (What a search finds stays shown.)
                    Item::Part { part, .. } if self.search.trim().is_empty() => {
                        checklist::fold(*part);
                        self.show_unfolded();
                    }
                    // (Under a search only those of a line found by its
                    // name fold.)
                    Item::Head(head) => {
                        checklist::head_folded(head);
                        self.show_unfolded();
                    }
                    Item::Unfold(open) => {
                        checklist::fold_all(*open);
                        self.refresh();
                        self.settle(true);
                    }
                    _ => return false,
                }
            }
            Some(Action::Enter) => self.go_in(),
            Some(Action::Show(_)) => return false,
            Some(Action::Unveil) => {
                if let Some(Item::Step(step)) = self.items.get(self.selected) {
                    checklist::unveil(step);
                }
                self.refresh();
            }
            Some(Action::Expand) => self.hide_as(Hidden::Listed(BTreeSet::new())),
            Some(Action::Collapse) => self.hide_as(Hidden::Folded),
            Some(Action::Reveal(id) | Action::Conceal(id)) => {
                if let Hidden::Listed(shown) = &mut self.hidden
                    && !shown.insert(id)
                {
                    shown.remove(&id);
                }
                // The card stays where it was, and chosen.
                self.refresh();
                self.settle(true);
            }
            Some(Action::Read) => {
                checklist::read(config(), true);
                self.refresh();
            }
            Some(Action::Tick(tick)) => {
                match self.items.get(self.selected) {
                    Some(Item::Count(goal)) => checklist::ticked(goal, tick),
                    Some(Item::Head(head) | Item::Every(head)) => {
                        checklist::head_ticked(head, tick);
                    }
                    Some(Item::Step(step)) => checklist::step_ticked(step, tick),
                    _ => {}
                }
                self.refresh();
            }
            None => return false,
        }
        true
    }

    /// The chosen line of the checklist has one more, or one less; false
    /// when there is none or it cannot.
    fn count(&mut self, more: bool) -> bool {
        let done = match self.items.get(self.selected) {
            Some(Item::Count(goal)) => checklist::stepped(goal, more),
            _ => false,
        };
        if done {
            self.refresh();
        }
        done
    }

    /// Left or right on the checklist: between its columns, its parts folded
    /// or unfolded, and one less or one more of the number chosen; `again`
    /// when it repeats, held. False when it did nothing.
    fn sideways(&mut self, more: bool, again: bool) -> bool {
        if self.filter == Filter::Map {
            return match self.items.get(self.selected) {
                Some(Item::Map(row)) if row.unfolded() == Some(!more) => self.choose(),
                Some(Item::Map(_)) if !more => {
                    // To the heading it is under.
                    let head = |&i: &usize| matches!(&self.items[i], Item::Map(r) if r.unfolded().is_some());
                    let up = (0..self.selected).rev().find(head);
                    up.map(|i| self.selected = i).is_some()
                }
                _ => more && !again && self.enter_map(),
            };
        }
        if self.filter != Filter::Checklist {
            return false;
        }
        if self.deep {
            // What folds does first.
            let open = match self.items.get(self.selected) {
                Some(Item::Head(head)) => head.open,
                Some(Item::Map(row)) => row.unfolded(),
                _ => None,
            };
            if open == Some(!more) {
                return self.choose();
            }
            return self.count(more)
                || !again
                    && if more {
                        self.enter_map()
                    } else {
                        self.surface()
                    };
        }
        match self.items.get(self.selected) {
            Some(Item::Goal(_)) if more => self.go_in(),
            Some(Item::Goal(_)) => {
                let part = |&i: &usize| matches!(self.items[i], Item::Part { .. });
                self.selected = (0..self.selected).rev().find(part).unwrap_or(0);
            }
            Some(Item::Part { open, .. }) if *open != more => return self.choose(),
            _ => return false,
        }
        true
    }

    /// Lists what `filter` keeps, or the search as it is now, from the top.
    fn narrow(&mut self, filter: Filter) {
        if matches!(filter, Filter::Checklist | Filter::Map) && self.filter != filter {
            checklist::read(config(), false);
        }
        self.filter = filter;
        GEAR_FOCUS.store(false, Ordering::Relaxed);
        map::leave();
        map::relist(filter, self.line);
        map::follow(None, true);
        self.deep = false;
        self.refresh();
        self.selected = 0;
        self.scroll = 0.0;
        if filter == Filter::Checklist {
            // The line shown last, or the first one the search found.
            let goals = |key: Option<&str>| {
                self.items.iter().position(
                    |i| matches!(i, Item::Goal(g) if key.is_none_or(|key| g.line.key == key)),
                )
            };
            let line = goals(Some(self.line));
            let searched = !self.search.trim().is_empty();
            self.selected = line
                .or_else(|| goals(None).filter(|_| searched))
                .unwrap_or(0);
            self.show_line();
            self.go_on();
            map::relist(filter, self.line);
            self.size_map();
            map::show_line(true);
        }
        if filter == Filter::Map {
            map::arrive();
        }
        self.settle(true);
    }

    fn close(&mut self) {
        self.open = false;
        OPEN.store(false, Ordering::Release);
        welcome::closed(self);
        self.settings = None;
        GEAR_FOCUS.store(false, Ordering::Relaxed);
        CAPTURING.store(false, Ordering::Relaxed);
        map::leave();
        *LAST.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *PAGE.lock().unwrap_or_else(PoisonError::into_inner) = None;
        map_page::let_go();
        host().hide_board();
    }
}

/// What the page shows, gathered when it changes.
#[derive(Clone)]
struct BoardData {
    items: Vec<Item>,
    got: Progress,
    config: Config,
    names: BTreeMap<u32, Entry>,
    selected: usize,
    scroll: f32,
    filter: Filter,
    search: String,
    /// The search box was clicked (see `Board::focus`).
    focus: bool,
    /// All of the search is selected (see `Board::all`).
    all: bool,
    keyboard: Option<Osk>,
    cursor: usize,
    /// The gear's page, when it shows.
    settings: Option<Settings>,
    /// The welcome window, when it shows.
    welcome: Option<Welcome>,
    /// The d-pad is on the gear: no card shows chosen.
    on_gear: bool,
    /// How far the checklist is, when it is what shows.
    whole: Option<checklist::Whole>,
    /// The map's places found, of how many, when its tab shows.
    found: Option<(u32, u32)>,
    /// The map's tab shows without the map's pack (told in the header).
    no_pack: bool,
    /// The map is gone into.
    on_map: bool,
    /// The search's button shows the photo of the place chosen in the list.
    photo: bool,
    /// A large photo of several shows: the sides turn it.
    turns: bool,
    /// Where the player is is known.
    here: bool,
    /// What shows pressed.
    pressed: Option<Press>,
    device: Device,
    /// The checklist's other column, whether the right one is gone into, and
    /// the line it is of (see `Board`).
    other: Column,
    deep: bool,
    line: Option<checklist::Goal>,
    icons: BTreeMap<u32, std::sync::Arc<paint::Icon>>,
    offset: i64,
}

impl BoardData {
    fn place(&self) -> Place {
        match (self.whole.is_some(), self.deep) {
            _ if self.settings.is_some() => Place::List,
            (true, false) => Place::Left,
            (true, true) => inner_place(self.line.as_ref().map_or("", |l| l.line.key)),
            _ if self.found.is_some() => Place::Layers,
            _ => Place::List,
        }
    }

    /// Where the map is, on the page for an output of `size` units.
    fn map_rect(&self, size: (f32, f32)) -> Option<map_page::Rect> {
        if self.settings.is_some() || self.keyboard.is_some() {
            return None;
        }
        let l = layout(&[], size, Place::Right);
        let line = self.line.as_ref().map_or("", |l| l.line.key);
        map_rect(self.filter, line, (l.bw, l.bh))
    }
}

/// What was last used, for the button prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Device {
    Keys,
    Xbox,
    PlayStation,
}

fn device_now() -> Device {
    match host().last_input() {
        Some(LastInput::Pad) => Device::Xbox,
        Some(LastInput::PlayStationPad) => Device::PlayStation,
        _ => Device::Keys,
    }
}

/// A button prompt (drawn here, in no pad maker's own artwork).
#[derive(Debug, Clone, PartialEq)]
enum Glyph {
    /// A face button with its letter in its colour (Xbox's A, B).
    Face(char, paint::Rgb),
    /// PlayStation's cross, circle, triangle and square.
    Cross,
    Circle,
    Triangle,
    Square,
    /// A shoulder button (LB, R1, ...).
    Shoulder(&'static str),
    /// The d-pad (PlayStation's with `true`).
    Dpad(bool),
    /// A key.
    Key(String),
    /// The mouse.
    Mouse,
}

const GLYPH_DARK: paint::Rgb = [0x3a, 0x3a, 0x40];

/// The game's own pictures of its buttons, as read so far.
static PICTURES: Mutex<Vec<((bool, u32), Arc<larp_formats::gfx::Picture>)>> =
    Mutex::new(Vec::new());

/// The game's own picture for `g` (the one its prompts show, as VODKA draws
/// them for a PlayStation pad), once the game has loaded its button
/// pictures; `None` for keys and the mouse, which it has none of.
fn game_picture(g: &Glyph) -> Option<Arc<larp_formats::gfx::Picture>> {
    let (playstation, number) = match g {
        Glyph::Face('A', _) => (false, 30),
        Glyph::Face('B', _) => (false, 31),
        Glyph::Cross => (true, 30),
        Glyph::Circle => (true, 31),
        Glyph::Face('X', _) => (false, 32),
        Glyph::Face('Y', _) => (false, 33),
        Glyph::Square => (true, 32),
        Glyph::Triangle => (true, 33),
        Glyph::Shoulder("LT") => (false, 35),
        Glyph::Shoulder("RT") => (false, 37),
        Glyph::Shoulder("L2") => (true, 35),
        Glyph::Shoulder("R2") => (true, 37),
        Glyph::Shoulder("LB") => (false, 34),
        Glyph::Shoulder("RB") => (false, 36),
        Glyph::Shoulder("L1") => (true, 34),
        Glyph::Shoulder("R1") => (true, 36),
        Glyph::Dpad(playstation) => (*playstation, 10),
        Glyph::Shoulder("LS") => (false, 16),
        Glyph::Shoulder("L3") => (true, 16),
        Glyph::Shoulder("MENU") => (false, 38),
        // (PlayStation's Options is drawn here: the redrawn picture has the
        // button under its three lines.)
        _ => return None,
    };
    let mut known = PICTURES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, picture)) = known.iter().find(|(key, _)| *key == (playstation, number)) {
        return Some(picture.clone());
    }
    let picture = Arc::new(host().button_picture(playstation, number)?);
    known.push(((playstation, number), picture.clone()));
    Some(picture)
}

/// Draws `glyph` with its middle at height `cy` from `x`; its width.
fn glyph(c: &mut paint::Canvas, g: &Glyph, x: f32, cy: f32, k: f32) -> f32 {
    let r = 13.0 * k;
    if let Some(picture) = game_picture(g) {
        let w = c.picture(&picture, x, cy, 2.0 * r);
        if w > 0.0 {
            return w;
        }
    }
    match g {
        // PlayStation's Options: three lines, as its prompts show it.
        Glyph::Shoulder("OPTIONS") => {
            c.disc(x + r, cy, r, GLYPH_DARK);
            let (half, t) = (6.5 * k, 2.2 * k);
            for dy in [-5.0, 0.0, 5.0] {
                let y = cy + dy * k;
                c.rounded(
                    x + r - half,
                    y - t / 2.0,
                    x + r + half,
                    y + t / 2.0,
                    t / 2.0,
                    pal().white,
                );
            }
            2.0 * r
        }
        Glyph::Face(letter, rgb) => {
            c.disc(x + r, cy, r, GLYPH_DARK);
            let f = paint::font(17.0 * k, 700);
            let s = letter.to_string();
            let w = c.width(&s, f);
            c.text(x + r - w / 2.0, cy - 12.5 * k, &s, f, *rgb);
            2.0 * r
        }
        Glyph::Cross => {
            c.disc(x + r, cy, r, GLYPH_DARK);
            let (d, t) = (5.5 * k, 2.6 * k);
            let blue = [0x7c, 0xb2, 0xe8];
            c.line((x + r - d, cy - d), (x + r + d, cy + d), t, blue);
            c.line((x + r - d, cy + d), (x + r + d, cy - d), t, blue);
            2.0 * r
        }
        Glyph::Circle => {
            c.disc(x + r, cy, r, GLYPH_DARK);
            c.ring(x + r, cy, 6.0 * k, 2.6 * k, [0xff, 0x6b, 0x6b]);
            2.0 * r
        }
        Glyph::Square => {
            c.disc(x + r, cy, r, GLYPH_DARK);
            let pink = [0xe8, 0x8c, 0xd0];
            let d = 5.5 * k;
            let corners = [
                (x + r - d, cy - d),
                (x + r + d, cy - d),
                (x + r + d, cy + d),
                (x + r - d, cy + d),
            ];
            for i in 0..4 {
                c.line(corners[i], corners[(i + 1) % 4], 2.4 * k, pink);
            }
            2.0 * r
        }
        Glyph::Triangle => {
            c.disc(x + r, cy, r, GLYPH_DARK);
            let green = [0x4f, 0xd1, 0xa5];
            let (top, left, right) = (
                (x + r, cy - 6.5 * k),
                (x + r - 6.5 * k, cy + 5.0 * k),
                (x + r + 6.5 * k, cy + 5.0 * k),
            );
            c.line(top, left, 2.4 * k, green);
            c.line(left, right, 2.4 * k, green);
            c.line(right, top, 2.4 * k, green);
            2.0 * r
        }
        Glyph::Shoulder(name) => {
            let f = paint::font(13.0 * k, 700);
            let w = c.width(name, f) + 16.0 * k;
            c.rounded(x, cy - 11.0 * k, x + w, cy + 11.0 * k, 6.0 * k, GLYPH_DARK);
            c.text(x + 8.0 * k, cy - 9.5 * k, name, f, pal().white);
            w
        }
        Glyph::Dpad(_) => {
            let (a, t) = (12.0 * k, 4.2 * k);
            c.disc(x + r, cy, r, GLYPH_DARK);
            let light = [0xd0, 0xd0, 0xd6];
            c.rounded(
                x + r - t,
                cy - a + 3.0 * k,
                x + r + t,
                cy + a - 3.0 * k,
                1.5 * k,
                light,
            );
            c.rounded(
                x + r - a + 3.0 * k,
                cy - t,
                x + r + a - 3.0 * k,
                cy + t,
                1.5 * k,
                light,
            );
            2.0 * r
        }
        Glyph::Key(name) => {
            // As VODKA draws key caps into the game's prompts: a white cap,
            // black lettering.
            let f = paint::font(13.0 * k, 700);
            let w = (c.width(name, f) + 14.0 * k).max(26.0 * k);
            c.rounded(x, cy - 13.0 * k, x + w, cy + 13.0 * k, 4.5 * k, pal().white);
            let tw = c.width(name, f);
            c.text(x + (w - tw) / 2.0, cy - 9.5 * k, name, f, [0, 0, 0]);
            w
        }
        Glyph::Mouse => {
            let (w, h) = (17.0 * k, 25.0 * k);
            c.rounded(x, cy - h / 2.0, x + w, cy + h / 2.0, w / 2.0, pal().white);
            c.line(
                (x + w / 2.0, cy - h / 2.0 + 3.5 * k),
                (x + w / 2.0, cy - 3.0 * k),
                1.8 * k,
                [0, 0, 0],
            );
            c.line(
                (x + 1.0 * k, cy - 3.0 * k),
                (x + w - 1.0 * k, cy - 3.0 * k),
                1.4 * k,
                [0, 0, 0],
            );
            w
        }
    }
}

/// Glyphs, then `label`, from `x`; where the next starts.
fn prompt(
    c: &mut paint::Canvas,
    glyphs: &[Glyph],
    label: &str,
    x: f32,
    cy: f32,
    k: f32,
    rgb: paint::Rgb,
) -> f32 {
    pressed_prompt(c, glyphs, label, x, cy, k, rgb, &[])
}

/// A prompt whose glyphs at `pressed` (indices) are shown pressed: smaller,
/// on a light, with the label lit.
#[allow(clippy::too_many_arguments)]
fn pressed_prompt(
    c: &mut paint::Canvas,
    glyphs: &[Glyph],
    label: &str,
    x: f32,
    cy: f32,
    k: f32,
    rgb: paint::Rgb,
    pressed: &[usize],
) -> f32 {
    let mut x = x;
    for (i, g) in glyphs.iter().enumerate() {
        x += pressed_glyph(c, g, x, cy, k, pressed.contains(&i)) + 5.0 * k;
    }
    let f = paint::font(17.0 * k, 400);
    let rgb = if pressed.is_empty() { rgb } else { pal().white };
    // The small letters' middle at the glyphs' middle; Chinese, Japanese and
    // Korean fill the whole line, a little higher up.
    let tall = label.chars().any(|ch| ch >= '\u{2e80}');
    let up = if tall { 12.7 } else { 14.0 };
    c.text(x + 3.0 * k, cy - up * k, label, f, rgb);
    x + 3.0 * k + c.width(label, f)
}

/// `glyph`, or pressed: the same room, a light behind it and the glyph
/// pushed in (smaller).
fn pressed_glyph(c: &mut paint::Canvas, g: &Glyph, x: f32, cy: f32, k: f32, pressed: bool) -> f32 {
    if !pressed {
        return glyph(c, g, x, cy, k);
    }
    let w = match paint::Canvas::new(1, 1) {
        Some(mut scratch) => glyph(&mut scratch, g, -1000.0, -1000.0, k),
        None => 26.0 * k,
    };
    let r = 13.0 * k;
    let halo = 4.0 * k;
    c.rounded(
        x - halo,
        cy - r - halo,
        x + w + halo,
        cy + r + halo,
        r + halo,
        PRESS_LIGHT,
    );
    let small = 0.82;
    let inner = match paint::Canvas::new(1, 1) {
        Some(mut scratch) => glyph(&mut scratch, g, -1000.0, -1000.0, k * small),
        None => w * small,
    };
    glyph(c, g, x + (w - inner) / 2.0, cy, k * small);
    w
}

/// How wide `prompt` would draw.
fn prompt_width(c: &mut paint::Canvas, glyphs: &[Glyph], label: &str, k: f32) -> f32 {
    let mut scratch = match paint::Canvas::new(1, 1) {
        Some(s) => s,
        None => return 0.0,
    };
    let mut x = 0.0;
    for g in glyphs {
        x += glyph(&mut scratch, g, -1000.0, -1000.0, k) + 5.0 * k;
    }
    x + 3.0 * k + c.width(label, paint::font(17.0 * k, 400))
}

/// The light behind a pressed prompt.
const PRESS_LIGHT: paint::Rgb = [0x5c, 0x5c, 0x66];

/// What was just pressed on the page, shown pressed for a moment (as the
/// game's own prompts do).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    Confirm,
    Back,
    Search,
    PageUp,
    PageDown,
    FilterBack,
    Filter,
    /// The gear's button (X, the square).
    Gear,
    /// The d-pad or the arrow keys, each way.
    Up,
    Down,
    Left,
    Right,
    /// A key of the on-screen keyboard: its first cell's row and column.
    Key(usize, usize),
}

/// How long a press shows.
const PRESS_SHOWN: Duration = Duration::from_millis(170);

/// Shows `press` pressed, and the page again once it is let go.
fn press(b: &mut Board, press: Press) {
    let at = std::time::Instant::now();
    b.pressed = Some((press, at));
    std::thread::spawn(move || {
        std::thread::sleep(PRESS_SHOWN + Duration::from_millis(15));
        let still = {
            let b = board();
            b.open && b.pressed.is_some_and(|(_, when)| when == at)
        };
        if still {
            show_board();
        }
    });
}

/// The glyphs of the page's prompts, for what was last used.
struct Prompts {
    /// The gear's page (a pad's; a mouse clicks the gear).
    menu: Vec<Glyph>,
    choose: Vec<Glyph>,
    confirm: Vec<Glyph>,
    page: Vec<Glyph>,
    back: Vec<Glyph>,
    /// The filters before and after (or the next one).
    filter: Vec<Glyph>,
    /// The search's on-screen keyboard (a pad's only), and on it: the
    /// space (the same button), erasing, the cursor left and right, the
    /// symbols, the accents, capitals and done.
    search: Vec<Glyph>,
    erase: Vec<Glyph>,
    cursor: [Vec<Glyph>; 2],
    symbols: Vec<Glyph>,
    accents: Vec<Glyph>,
    caps: Vec<Glyph>,
    done: Vec<Glyph>,
}

fn glyphs(device: Device, config: &Config) -> Prompts {
    match device {
        Device::Xbox => Prompts {
            menu: vec![Glyph::Face('X', [0x3c, 0x8c, 0xf0])],
            choose: vec![Glyph::Dpad(false)],
            confirm: vec![Glyph::Face('A', [0x6c, 0xc2, 0x3a])],
            page: vec![Glyph::Shoulder("LT"), Glyph::Shoulder("RT")],
            back: vec![Glyph::Face('B', [0xf0, 0x4c, 0x3e])],
            filter: vec![Glyph::Shoulder("LB"), Glyph::Shoulder("RB")],
            search: vec![Glyph::Face('Y', [0xf5, 0xc5, 0x18])],
            erase: vec![Glyph::Face('X', [0x3c, 0x8c, 0xf0])],
            cursor: [vec![Glyph::Shoulder("LB")], vec![Glyph::Shoulder("RB")]],
            symbols: vec![Glyph::Shoulder("LT")],
            accents: vec![Glyph::Shoulder("RT")],
            caps: vec![Glyph::Shoulder("LS")],
            done: vec![Glyph::Shoulder("MENU")],
        },
        Device::PlayStation => Prompts {
            menu: vec![Glyph::Square],
            choose: vec![Glyph::Dpad(true)],
            confirm: vec![Glyph::Cross],
            page: vec![Glyph::Shoulder("L2"), Glyph::Shoulder("R2")],
            back: vec![Glyph::Circle],
            filter: vec![Glyph::Shoulder("L1"), Glyph::Shoulder("R1")],
            search: vec![Glyph::Triangle],
            erase: vec![Glyph::Square],
            cursor: [vec![Glyph::Shoulder("L1")], vec![Glyph::Shoulder("R1")]],
            symbols: vec![Glyph::Shoulder("L2")],
            accents: vec![Glyph::Shoulder("R2")],
            caps: vec![Glyph::Shoulder("L3")],
            done: vec![Glyph::Shoulder("OPTIONS")],
        },
        Device::Keys => {
            let mut back = vec![Glyph::Key("Esc".into())];
            if let Some(key) = config.key {
                back.push(Glyph::Key(key_text(key, config.key_mods)));
            }
            Prompts {
                menu: Vec::new(),
                choose: vec![Glyph::Key("↑".into()), Glyph::Key("↓".into()), Glyph::Mouse],
                confirm: vec![Glyph::Key("Enter".into()), Glyph::Mouse],
                page: vec![Glyph::Key("PgUp".into()), Glyph::Key("PgDn".into())],
                back,
                filter: vec![Glyph::Key("Tab".into())],
                search: Vec::new(),
                erase: vec![Glyph::Key("⌫".into())],
                cursor: [vec![Glyph::Key("←".into())], vec![Glyph::Key("→".into())]],
                symbols: Vec::new(),
                accents: Vec::new(),
                caps: Vec::new(),
                done: vec![Glyph::Key("Enter".into())],
            }
        }
    }
}

/// What an action is called in the prompts.
fn action_word(lang: Lang, action: Action) -> &'static str {
    let words = words(lang);
    match action {
        Action::Expand => words.expand,
        Action::Collapse => words.collapse,
        Action::Reveal(_) => words.show,
        Action::Conceal(_) => words.conceal,
        Action::Read => checklist::word(lang, "@load"),
        Action::Enter => checklist::word(lang, "@enter"),
        Action::Show(true) => checklist::word(lang, "@show"),
        Action::Show(false) => words.conceal,
        Action::Unveil => words.show,
        Action::Tick(checklist::Tick::Need) => checklist::word(lang, "@tick"),
        Action::Tick(checklist::Tick::All) => checklist::word(lang, "@tick_all"),
        Action::Tick(checklist::Tick::Off) => checklist::word(lang, "@untick"),
    }
}

/// A magnifying glass `size` across, its middle at `(cx, cy)`.
fn magnifier(c: &mut paint::Canvas, cx: f32, cy: f32, size: f32, rgb: paint::Rgb) {
    let r = size * 0.32;
    let (gx, gy) = (cx - size * 0.1, cy - size * 0.1);
    c.ring(gx, gy, r, size * 0.11, rgb);
    let d = r * 0.72;
    c.line(
        (gx + d, gy + d),
        (cx + size * 0.42, cy + size * 0.42),
        size * 0.13,
        rgb,
    );
}

/// Where the filters' tabs were last painted, left and right on the page
/// at 1080 rows, for a click.
/// Where the search shows, left to right in 1080 units.
static SEARCH_SPOT: Mutex<(f32, f32)> = Mutex::new((0.0, 0.0));

static TAB_SPOTS: Mutex<Vec<(f32, f32, Filter)>> = Mutex::new(Vec::new());

/// A "?" in a tile, for what is not to be seen yet.
fn question(c: &mut paint::Canvas, cx: f32, cy: f32, k: f32) {
    let q_f = paint::font(38.0 * k, 600);
    let qw = c.width("?", q_f);
    c.text(cx - qw / 2.0, cy - 26.0 * k, "?", q_f, pal().muted);
}

/// A fold's arrow, `r` from its middle to its tips: down when unfolded, else
/// to the right.
fn chevron(c: &mut paint::Canvas, (cx, cy): (f32, f32), r: f32, down: bool, rgb: paint::Rgb) {
    let h = r * 0.55;
    let at = |along: f32, out: f32| {
        if down {
            (cx + along, cy + out)
        } else {
            (cx + out, cy + along)
        }
    };
    let t = r * 0.42;
    c.line(at(-r, -h), at(0.0, h), t, rgb);
    c.line(at(0.0, h), at(r, -h), t, rgb);
}

/// A bar from `x0` to `x1` at `y`, `part` of it filled.
fn progress_bar(
    c: &mut paint::Canvas,
    (x0, x1): (f32, f32),
    y: f32,
    k: f32,
    part: f32,
    rgb: paint::Rgb,
) {
    let t = 5.0 * k;
    c.rounded(x0, y, x1, y + t, t / 2.0, pal().track);
    if part > 0.0 {
        let fill = ((x1 - x0) * part.min(1.0)).max(t);
        c.rounded(x0, y, x0 + fill, y + t, t / 2.0, rgb);
    }
}

/// One card (or heading) of the list, its top at `y` on `c`, `w` wide.
#[allow(clippy::too_many_arguments)]
fn paint_item(
    c: &mut paint::Canvas,
    item: &Item,
    y: f32,
    w: f32,
    k: f32,
    d: &BoardData,
    chosen: bool,
) {
    let words = words(d.config.lang);
    let accent = accent_of(&d.config);
    if let Item::Heading(section, n) = item {
        let title = match section {
            Section::Unlocked => words.unlocked_section,
            Section::Locked => words.locked_section,
            Section::Hidden => words.hidden_section,
        };
        c.text(
            4.0 * k,
            y + 16.0 * k,
            &format!("{title} ({n})"),
            paint::font(15.0 * k, 600),
            pal().muted,
        );
        return;
    }
    let open = match item {
        Item::One { got, .. } => got.unlocked(),
        _ => false,
    };
    let left = 0.0;
    let ch = (item.height() - GAP) * k;
    let mut bg = if open { pal().card_done } else { pal().card };
    if chosen {
        bg = paint::mix(bg, pal().white, 0.07);
        c.rounded(left, y, w, y + ch, 9.0 * k, accent);
        c.rounded(
            left + 3.0 * k,
            y + 3.0 * k,
            w - 3.0 * k,
            y + ch - 3.0 * k,
            7.0 * k,
            bg,
        );
    } else {
        c.rounded(left, y, w, y + ch, 9.0 * k, bg);
    }
    let tile = 64.0 * k;
    let (tx, ty) = (left + 12.0 * k, y + (ch - tile) / 2.0);
    let (cx, cy) = (tx + tile / 2.0, ty + tile / 2.0);
    let text_x = tx + tile + 18.0 * k;
    let mut right = w - 18.0 * k;
    let name_f = paint::font(20.0 * k, 600);
    let detail_f = paint::font(16.0 * k, 400);
    let status_f = paint::font(15.0 * k, 400);
    let tile_rgb = if open {
        paint::mix(pal().tile, accent, 0.35)
    } else {
        pal().tile
    };
    // The chosen card's own action, at its right.
    if chosen && let Some(action) = item.action() {
        let confirm = glyphs(d.device, &d.config).confirm;
        let label = action_word(d.config.lang, action);
        let pw = prompt_width(c, &confirm, label, k);
        prompt(c, &confirm, label, right - pw, y + ch / 2.0, k, pal().white);
        right -= pw + 24.0 * k;
    }
    match item {
        Item::One { id, got, entry } => {
            match d.icons.get(id) {
                Some(icon) => {
                    c.icon(tx, ty, tile, 8.0 * k, icon, !open);
                    if !open {
                        let (bx, by) = (tx + tile - 12.0 * k, ty + tile - 12.0 * k);
                        c.disc(bx, by, 11.0 * k, GLYPH_DARK);
                        c.lock(bx, by, 13.0 * k, pal().name_locked, GLYPH_DARK);
                    }
                }
                None => {
                    c.rounded(tx, ty, tx + tile, ty + tile, 8.0 * k, tile_rgb);
                    if open {
                        c.trophy(cx, cy, tile * 0.62, pal().white, tile_rgb);
                    } else {
                        c.lock(cx, cy, tile * 0.62, pal().subtle, tile_rgb);
                    }
                }
            }
            let e = entry.clone().unwrap_or_default();
            let name = if e.name.is_empty() {
                format!("#{id}")
            } else {
                e.name
            };
            let bar = !open && got.percent > 0;
            let (name_y, detail_y) = if bar {
                (y + 9.0 * k, y + 36.0 * k)
            } else {
                (y + 16.0 * k, y + 45.0 * k)
            };
            let mut name_room = right - text_x;
            if let Some(p) = e.points {
                let t = format!("{p} {}", words.points);
                c.text_right(
                    right,
                    name_y + 3.0 * k,
                    &t,
                    detail_f,
                    if open { pal().white } else { pal().muted },
                );
                name_room -= c.width(&t, detail_f) + 16.0 * k;
            }
            let name = c.fitted(&name, name_f, name_room);
            c.text(
                text_x,
                name_y,
                &name,
                name_f,
                if open { pal().white } else { pal().name_locked },
            );
            let mut detail_room = right - text_x;
            if open {
                let when = if got.when > 0 {
                    format!(
                        "{} {}",
                        words.unlocked_on,
                        when_text(got.when, d.offset, d.config.lang)
                    )
                } else {
                    words.unlocked_on.trim_end_matches(':').to_owned()
                };
                c.text_right(right, detail_y + 1.0 * k, &when, status_f, pal().muted);
                detail_room -= c.width(&when, status_f) + 24.0 * k;
            }
            let detail = c.fitted(&e.detail, detail_f, detail_room);
            c.text(text_x, detail_y, &detail, detail_f, pal().muted);
            if bar {
                let pct = progress_text(got.percent, e.goal);
                let pct_w = c.width("100%", status_f).max(c.width(&pct, status_f));
                let bar_w = (right - text_x - pct_w - 14.0 * k).max(40.0 * k);
                let (by, bt) = (y + 67.0 * k, 6.0 * k);
                c.rounded(text_x, by, text_x + bar_w, by + bt, bt / 2.0, pal().track);
                let fill = (bar_w * f32::from(got.percent) / 100.0).max(bt);
                c.rounded(text_x, by, text_x + fill, by + bt, bt / 2.0, accent);
                c.text_right(right, by - 10.0 * k, &pct, status_f, pal().white);
            }
        }
        Item::Fold(n, _) => {
            c.rounded(tx, ty, tx + tile, ty + tile, 8.0 * k, tile_rgb);
            question(c, cx, cy, k);
            c.text(
                text_x,
                y + 16.0 * k,
                &format!("{} {n}", words.hidden_count),
                name_f,
                pal().white,
            );
            let detail = c.fitted(words.hidden_detail, detail_f, right - text_x);
            c.text(text_x, y + 45.0 * k, &detail, detail_f, pal().muted);
        }
        Item::Masked { got, .. } => {
            c.rounded(tx, ty, tx + tile, ty + tile, 8.0 * k, tile_rgb);
            question(c, cx, cy, k);
            let bar = got.percent > 0;
            let (name_y, detail_y) = if bar {
                (y + 9.0 * k, y + 36.0 * k)
            } else {
                (y + 16.0 * k, y + 45.0 * k)
            };
            c.text(text_x, name_y, words.masked_name, name_f, pal().name_locked);
            let detail = c.fitted(words.masked_detail, detail_f, right - text_x);
            c.text(text_x, detail_y, &detail, detail_f, pal().muted);
            if bar {
                let pct = format!("{}%", got.percent);
                let pct_w = c.width("100%", status_f);
                let bar_w = (right - text_x - pct_w - 14.0 * k).max(40.0 * k);
                let (by, bt) = (y + 67.0 * k, 6.0 * k);
                c.rounded(text_x, by, text_x + bar_w, by + bt, bt / 2.0, pal().track);
                let fill = (bar_w * f32::from(got.percent) / 100.0).max(bt);
                c.rounded(text_x, by, text_x + fill, by + bt, bt / 2.0, accent);
                c.text_right(right, by - 10.0 * k, &pct, status_f, pal().white);
            }
        }
        Item::Unnamed(n) => {
            c.rounded(tx, ty, tx + tile, ty + tile, 8.0 * k, tile_rgb);
            c.lock(cx, cy, tile * 0.62, pal().subtle, tile_rgb);
            c.text(
                text_x,
                y + 16.0 * k,
                &unnamed_rest(d.config.lang, *n),
                name_f,
                pal().name_locked,
            );
        }
        Item::Nothing => {
            c.rounded(tx, ty, tx + tile, ty + tile, 8.0 * k, tile_rgb);
            c.trophy(cx, cy, tile * 0.62, pal().subtle, tile_rgb);
            c.text(text_x, y + 30.0 * k, words.nothing, name_f, pal().muted);
        }
        Item::NoMatch => {
            c.rounded(tx, ty, tx + tile, ty + tile, 8.0 * k, tile_rgb);
            magnifier(c, cx, cy, tile * 0.42, pal().subtle);
            let [open, close] = words.quote;
            let text = format!("{} {open}{}{close}", words.no_match, d.search.trim());
            c.text(text_x, y + 30.0 * k, &text, name_f, pal().muted);
        }
        // (The checklist's are `checklist_page`'s.)
        _ => {}
    }
}

/// The page: a header with the count, the percentage, the points and a bar;
/// the list of cards, scrolled to the chosen one; and a footer of button
/// prompts for what was last used.
fn paint_board(d: &BoardData, w: u32, h: u32) -> Option<Image> {
    if let Some(shown) = &d.welcome {
        return welcome::paint(d, shown, w, h);
    }
    use_list_look(&d.config);
    let k = scale(h) * f32::from(d.config.list_scale) / 100.0;
    let size = (w as f32 / k, h as f32 / k);
    board().size = size;
    let l = layout(&d.items, size, d.place());
    let words = words(d.config.lang);
    let accent = accent_of(&d.config);
    let (bw, bh) = ((l.bw * k).round(), (l.bh * k).round());
    if bw as u32 > w || bh as u32 > h {
        return None;
    }
    let mut c = paint::Canvas::new(bw as u32, bh as u32)?;
    c.fill(pal().page);
    let pad = PAD * k;

    // The header.
    let done = d.got.values().filter(|g| g.unlocked()).count();
    let title_f = paint::font(38.0 * k, 600);
    let small_f = paint::font(17.0 * k, 400);
    let lang = d.config.lang;
    let (title, about) = if d.found.is_some() {
        checklist::text(lang, "@map_title")
    } else if d.whole.is_some() {
        (
            checklist::word(lang, "@title"),
            checklist::word(lang, "@kept"),
        )
    } else {
        (words.page, words.kept)
    };
    c.text(pad, 24.0 * k, title, title_f, pal().white);
    c.text(pad + 2.0 * k, 76.0 * k, about, small_f, pal().subtle);
    let words_end = pad
        + c.width(title, title_f)
            .max(2.0 * k + c.width(about, small_f));
    // (The checklist has its own in its left column.)
    let count = if let Some(found) = d.found {
        checklist::of(lang, found)
    } else if d.whole.is_some() {
        String::new()
    } else if d.config.total > 0 {
        format!("{done}/{}", d.config.total)
    } else {
        format!("{done}")
    };
    c.text_right(bw - pad, 24.0 * k, &count, title_f, pal().white);
    let mut sub = Vec::new();
    if d.found.is_some() {
        sub.push(checklist::word(lang, "@map_found").to_owned());
    } else if let Some(whole) = d.whole {
        sub.push(format!("True 100%: {}/{}", whole.all.0, whole.all.1));
    } else if d.config.total > 0 {
        sub.push(format!("{}%", percent_of_total(done, d.config.total)));
    }
    let (have, all): (u32, u32) = d.names.iter().fold((0, 0), |(have, all), (id, e)| {
        let p = e.points.unwrap_or(0);
        let open = d.got.get(id).is_some_and(|g| g.unlocked());
        (have + if open { p } else { 0 }, all + p)
    });
    // The points with the notice's star coin, then what is left of them.
    let mut right = bw - pad;
    if all > 0 && d.whole.is_none() && d.found.is_none() {
        let t = format!("{have}/{all} {}", words.points);
        c.text_right(right, 76.0 * k, &t, small_f, pal().muted);
        right -= c.width(&t, small_f) + 6.0 * k;
        // On the middle of the digits beside it.
        let cy = 89.0 * k;
        c.disc(right - 8.0 * k, cy, 8.0 * k, accent);
        c.star(right - 8.0 * k, cy, 5.0 * k, pal().pill);
        right -= 16.0 * k;
        if !sub.is_empty() {
            sub.push(String::new());
        }
    }
    let sub = sub.join("  ·  ");
    c.text_right(right, 76.0 * k, &sub, small_f, pal().muted);
    // Without the map's pack: where it goes, between the title and the
    // count (not over the map).
    if d.no_pack {
        let end = (bw - pad - c.width(&count, title_f)).min(right - c.width(&sub, small_f));
        map_page::no_pack(&mut c, d, (words_end + 28.0 * k, end - 28.0 * k), k);
    }
    let (bar_y, bar_t) = (112.0 * k, 8.0 * k);
    c.rounded(
        pad,
        bar_y,
        bw - pad,
        bar_y + bar_t,
        bar_t / 2.0,
        pal().track,
    );
    let part = match d.whole {
        _ if d.found.is_some() => d.found.map_or(0.0, |(a, b)| a as f32 / b.max(1) as f32),
        Some(whole) => whole.percent / 100.0,
        None if d.config.total > 0 => {
            done.min(d.config.total as usize) as f32 / d.config.total as f32
        }
        None => 0.0,
    };
    if part > 0.0 {
        let fill = ((bw - 2.0 * pad) * part).max(bar_t);
        c.rounded(pad, bar_y, pad + fill, bar_y + bar_t, bar_t / 2.0, accent);
    }

    // The filters, then the search, over the list.
    let tabs_y = 136.0 * k;
    let tab_h = 40.0 * k;
    let filter_glyphs = glyphs(d.device, &d.config).filter;
    let mut x = pad;
    for (i, g) in filter_glyphs.iter().enumerate() {
        // The one before is first when there are two.
        let on = match d.pressed {
            Some(Press::FilterBack) => i == 0 && filter_glyphs.len() > 1,
            Some(Press::Filter) => i + 1 == filter_glyphs.len(),
            _ => false,
        };
        x += pressed_glyph(&mut c, g, x, tabs_y + tab_h / 2.0, k, on) + 5.0 * k;
    }
    x += 6.0 * k;
    let total = (d.config.total as usize).max(done);
    let counts = [total, done, total - done];
    let tab_f = paint::font(16.0 * k, 600);
    let mut spots = Vec::new();
    for (i, filter) in Filter::ALL.into_iter().enumerate() {
        let label = match words.filters.get(i) {
            Some(name) if total > 0 => format!("{name} ({})", counts[i]),
            Some(name) => (*name).to_owned(),
            None if filter == Filter::Map => checklist::word(lang, "@map_tab").to_owned(),
            None => checklist::word(lang, "@tab").to_owned(),
        };
        let tw = c.width(&label, tab_f) + 32.0 * k;
        // On the gear's page the gear is the one lit.
        let on = filter == d.filter && d.settings.is_none();
        let (back, front) = if on {
            (accent, [0x10, 0x10, 0x12])
        } else {
            (pal().track, pal().muted)
        };
        c.rounded(x, tabs_y, x + tw, tabs_y + tab_h, tab_h / 2.0, back);
        c.text(x + 16.0 * k, tabs_y + 7.0 * k, &label, tab_f, front);
        spots.push((x / k, (x + tw) / k, filter));
        x += tw + 10.0 * k;
    }
    *TAB_SPOTS.lock().unwrap_or_else(PoisonError::into_inner) = spots;
    // A pad's button for the keyboard, beside the search.
    let mut opener = glyphs(d.device, &d.config).search;
    if d.photo {
        // (It is the photo's now.)
        opener.clear();
    }
    let opener_w = if opener.is_empty() { 0.0 } else { 40.0 * k };
    // The gear, at the right end.
    let gear_r = tab_h / 2.0;
    let gear_cx = bw - pad - gear_r;
    let gear_on = d.settings.is_some();
    if d.on_gear && !gear_on {
        // The d-pad on it: a ring, as a chosen card has.
        c.disc(gear_cx, tabs_y + tab_h / 2.0, gear_r + 3.0 * k, accent);
    }
    c.disc(
        gear_cx,
        tabs_y + tab_h / 2.0,
        gear_r,
        if gear_on { accent } else { pal().track },
    );
    gear(
        &mut c,
        gear_cx,
        tabs_y + tab_h / 2.0,
        10.0 * k,
        if gear_on { pal().page } else { pal().muted },
        if gear_on { accent } else { pal().track },
    );
    *GEAR_SPOT.lock().unwrap_or_else(PoisonError::into_inner) =
        ((gear_cx - gear_r) / k, (gear_cx + gear_r) / k);
    // A pad's button for the gear (X, the square), before it.
    let gear_glyph = glyphs(d.device, &d.config).menu.into_iter().next();
    let gear_glyph_w = match &gear_glyph {
        Some(g) => {
            let mut scratch = paint::Canvas::new(1, 1)?;
            glyph(&mut scratch, g, -1000.0, -1000.0, k) + 12.0 * k
        }
        None => 0.0,
    };
    if let Some(g) = &gear_glyph {
        pressed_glyph(
            &mut c,
            g,
            gear_cx - gear_r - gear_glyph_w,
            tabs_y + tab_h / 2.0,
            k,
            d.pressed == Some(Press::Gear),
        );
    }
    let search_end = bw - pad - 2.0 * gear_r - 10.0 * k - gear_glyph_w;
    let search_w = (search_end - x - 10.0 * k - opener_w).min(420.0 * k);
    if search_w > 160.0 * k {
        let sx = search_end - search_w;
        *SEARCH_SPOT.lock().unwrap_or_else(PoisonError::into_inner) = (sx / k, search_end / k);
        if let Some(g) = opener.first() {
            let mut scratch = paint::Canvas::new(1, 1)?;
            let gw = glyph(&mut scratch, g, -1000.0, -1000.0, k);
            pressed_glyph(
                &mut c,
                g,
                sx - 12.0 * k - gw,
                tabs_y + tab_h / 2.0,
                k,
                d.pressed == Some(Press::Search) && d.keyboard.is_none(),
            );
        }
        let searching = !d.search.is_empty() || d.keyboard.is_some() || d.focus;
        c.rounded(
            sx,
            tabs_y,
            search_end,
            tabs_y + tab_h,
            tab_h / 2.0,
            pal().card,
        );
        if searching {
            c.rounded(sx, tabs_y, search_end, tabs_y + tab_h, tab_h / 2.0, accent);
            c.rounded(
                sx + 2.0 * k,
                tabs_y + 2.0 * k,
                search_end - 2.0 * k,
                tabs_y + tab_h - 2.0 * k,
                tab_h / 2.0 - 2.0 * k,
                pal().card,
            );
        }
        magnifier(
            &mut c,
            sx + 22.0 * k,
            tabs_y + tab_h / 2.0,
            16.0 * k,
            pal().muted,
        );
        let room = search_w - 56.0 * k;
        if searching {
            // The caret where the keyboard types (else at the end).
            let at = if d.keyboard.is_some() {
                d.cursor.min(d.search.chars().count())
            } else {
                d.search.chars().count()
            };
            let (before, after): (String, String) = (
                d.search.chars().take(at).collect(),
                d.search.chars().skip(at).collect(),
            );
            if d.all && !d.search.is_empty() {
                // Selected (Ctrl+A): the text on the accent, no caret.
                let shown = c.fitted(&d.search, tab_f, room);
                let tw = c.width(&shown, tab_f);
                c.rounded(
                    sx + 38.0 * k,
                    tabs_y + 7.0 * k,
                    sx + 46.0 * k + tw,
                    tabs_y + tab_h - 7.0 * k,
                    4.0 * k,
                    accent,
                );
                c.text(sx + 42.0 * k, tabs_y + 7.0 * k, &shown, tab_f, pal().page);
            } else {
                let shown = c.fitted(&format!("{before}|{after}"), tab_f, room);
                c.text(sx + 42.0 * k, tabs_y + 7.0 * k, &shown, tab_f, pal().white);
            }
            if d.search.is_empty() && d.keyboard.is_none() {
                // Clicked, nothing typed yet: where to type.
                let left = sx + 42.0 * k + c.width("|", tab_f) + 6.0 * k;
                let hint = c.fitted(words.type_hint, small_f, room - (left - sx - 42.0 * k));
                c.text(left, tabs_y + 7.5 * k, &hint, small_f, pal().subtle);
            }
        } else if !opener.is_empty() {
            c.text(
                sx + 42.0 * k,
                tabs_y + 7.5 * k,
                words.search_pad,
                small_f,
                pal().subtle,
            );
        } else {
            let shown = c.fitted(words.search, small_f, room);
            c.text(
                sx + 42.0 * k,
                tabs_y + 7.5 * k,
                &shown,
                small_f,
                pal().subtle,
            );
        }
    }

    // The list, on its own picture so that cards cut at its edges (or the
    // gear's page in its place).
    let (lw, lh) = ((bw - 2.0 * pad).round(), (l.view * k).round());
    let mut list = paint::Canvas::new(lw as u32, lh as u32)?;
    list.fill(pal().page);
    let scroll = d.scroll.clamp(0.0, l.max_scroll());
    if let Some(s) = &d.settings {
        let list_top = (l.top * k).round();
        paint_settings(&mut list, d, s, list_top, k)?;
        c.paste(pad, list_top, &mut list);
        drop(list);
        return settings_footer(c, d, s, bw, bh, pad, k);
    }
    let items = if d.whole.is_some() {
        checklist_page::paint(&mut c, d, size, k)?;
        &[]
    } else if d.found.is_some() {
        checklist_page::paint_layers(&mut c, d, size, k)?;
        &[]
    } else {
        &d.items[..]
    };
    for (i, item) in items.iter().enumerate() {
        let y = (l.ys[i] - scroll) * k;
        if y + item.height() * k < 0.0 || y > lh {
            continue;
        }
        let chosen = i == d.selected && !d.on_gear;
        paint_item(&mut list, item, y, lw, k, d, chosen);
    }
    let list_top = (l.top * k).round();
    let own_list = d.whole.is_none() && d.found.is_none();
    if own_list {
        c.paste(pad, list_top, &mut list);
    }
    drop(list);
    // The scroll bar, in the room at the right.
    if own_list {
        scroll_bar(&mut c, &l, bw / k - PAD + BAR_GAP, scroll, k);
    }

    // The footer: the prompts.
    let foot_y = bh - 31.0 * k;
    let Prompts {
        menu,
        choose,
        confirm,
        page,
        back,
        search,
        ..
    } = glyphs(d.device, &d.config);
    // The glyphs to show pressed, of a prompt for `what`.
    let on = |what: Press, glyphs: &[Glyph]| -> Vec<usize> {
        if d.pressed == Some(what) {
            (0..glyphs.len()).collect()
        } else {
            Vec::new()
        }
    };
    let mut x = pad;
    if d.turns && d.keyboard.is_none() {
        // A large photo of several: how to turn it and to put it away.
        let keys = d.device == Device::Keys;
        let sides = if keys {
            vec![Glyph::Key("←".into()), Glyph::Key("→".into()), Glyph::Mouse]
        } else {
            choose.clone()
        };
        let lit = match d.pressed {
            Some(Press::Left) => vec![0],
            Some(Press::Right) => vec![usize::from(keys)],
            _ => Vec::new(),
        };
        let word = d.on_map.then(map::tick_word).flatten();
        let tick = if word.is_some() { &confirm[..1] } else { &[] };
        for (glyphs, word, lit) in [
            (&sides[..], "@turn_photo", lit),
            (tick, word.unwrap_or_default(), on(Press::Confirm, tick)),
            (&back[..1], "@shrink", on(Press::Back, &back[..1])),
        ] {
            if !glyphs.is_empty() {
                let word = checklist::word(lang, word);
                x = pressed_prompt(&mut c, glyphs, word, x, foot_y, k, pal().muted, &lit)
                    + 30.0 * k;
            }
        }
        let (iw, ih) = (bw as u32, bh as u32);
        return Some(Image {
            width: iw,
            height: ih,
            pixels: c.finish(),
            mask: Some(rounded_mask(iw, ih, 18.0 * k)),
        });
    }
    if d.on_map && d.keyboard.is_none() {
        // The map has its own.
        let stick = match d.device {
            Device::Xbox => Glyph::Shoulder("LS"),
            Device::PlayStation => Glyph::Shoulder("L"),
            Device::Keys => Glyph::Mouse,
        };
        let jump = match d.device {
            Device::Keys => &choose[..2],
            _ => &choose[..],
        };
        // To where the player is, when that is known.
        let me = [match d.device {
            Device::Xbox => Glyph::Shoulder("LS"),
            Device::PlayStation => Glyph::Shoulder("L3"),
            Device::Keys => Glyph::Key("Home".into()),
        }];
        let me = if d.here { &me[..] } else { &[] };
        // The arrow over the game to the chosen place.
        let arrow = [map_page::guide_glyph(d.device)];
        let chosen = map::scene().chosen;
        let can = chosen.is_some_and(guide::can);
        let arrow = if can { &arrow[..] } else { &[] };
        let word = map::tick_word();
        let tick = if word.is_some() { &confirm[..1] } else { &[] };
        for (glyphs, word, lit) in [
            (jump, "@jump", choose_pressed(d.pressed, jump)),
            (&[stick][..], "@move", Vec::new()),
            (&page[..], "@zoom", Vec::new()),
            (tick, word.unwrap_or_default(), on(Press::Confirm, tick)),
            (arrow, "@navigate", Vec::new()),
            (me, "@me", Vec::new()),
            (&back[..1], "@leave", on(Press::Back, &back[..1])),
        ] {
            if !glyphs.is_empty() {
                let word = checklist::word(lang, word);
                x = pressed_prompt(&mut c, glyphs, word, x, foot_y, k, pal().muted, &lit)
                    + 30.0 * k;
            }
        }
        let (iw, ih) = (bw as u32, bh as u32);
        return Some(Image {
            width: iw,
            height: ih,
            pixels: c.finish(),
            mask: Some(rounded_mask(iw, ih, 18.0 * k)),
        });
    }
    x = pressed_prompt(
        &mut c,
        &choose,
        words.choose,
        x,
        foot_y,
        k,
        pal().muted,
        &choose_pressed(d.pressed, &choose),
    ) + 34.0 * k;
    if d.keyboard.is_some() {
        // The on-screen keyboard's own (the rest are on its keys).
        let typed = if matches!(d.pressed, Some(Press::Key(..))) {
            (0..confirm.len()).collect()
        } else {
            Vec::new()
        };
        x = pressed_prompt(
            &mut c,
            &confirm,
            words.type_key,
            x,
            foot_y,
            k,
            pal().muted,
            &typed,
        ) + 34.0 * k;
        prompt(&mut c, &back[..1], words.close, x, foot_y, k, pal().muted);
        paint_keyboard(&mut c, d, pad, list_top, bw - 2.0 * pad, lh, k);
        let (iw, ih) = (bw as u32, bh as u32);
        return Some(Image {
            width: iw,
            height: ih,
            pixels: c.finish(),
            mask: Some(rounded_mask(iw, ih, 18.0 * k)),
        });
    }
    if l.max_scroll() > 0.0 {
        x = pressed_prompt(
            &mut c,
            &page,
            if d.device == Device::Keys {
                words.page_jump
            } else {
                words.section_jump
            },
            x,
            foot_y,
            k,
            pal().muted,
            &match d.pressed {
                // The one pressed (of the two).
                Some(Press::PageUp) => vec![0],
                Some(Press::PageDown) => vec![page.len().saturating_sub(1)],
                _ => Vec::new(),
            },
        ) + 34.0 * k;
    }
    let chosen = d.items.get(d.selected).filter(|_| !d.on_gear);
    if let Some(action) = chosen.and_then(Item::action) {
        x = pressed_prompt(
            &mut c,
            &confirm,
            action_word(d.config.lang, action),
            x,
            foot_y,
            k,
            pal().muted,
            &on(Press::Confirm, &confirm),
        ) + 34.0 * k;
    }
    if !search.is_empty() && !d.photo {
        x = pressed_prompt(
            &mut c,
            &search,
            words.find,
            x,
            foot_y,
            k,
            pal().muted,
            &on(Press::Search, &search),
        ) + 34.0 * k;
    }
    if !menu.is_empty() {
        let label = words.settings.to_lowercase();
        x = prompt(&mut c, &menu, &label, x, foot_y, k, pal().muted) + 34.0 * k;
    }
    // While something is typed, going back clears it (F4 still closes).
    // (Under an unfolded heading of the checklist, it folds that first.)
    let folds = !(d.deep && d.photo && map::large_open())
        && heading_back(&d.items, d.selected, d.filter).is_some();
    let (back, back_word) = if folds {
        (&back[..1], words.collapse)
    } else if d.deep {
        (&back[..1], checklist::word(lang, "@leave"))
    } else if d.search.is_empty() {
        (&back[..], words.close)
    } else {
        (&back[..1], words.clear)
    };
    let back_on = on(Press::Back, back);
    let end = pressed_prompt(&mut c, back, back_word, x, foot_y, k, pal().muted, &back_on);
    // Who made it, at the right where there is room.
    if let Some(credit) = host().credit() {
        let f = paint::font(15.0 * k, 400);
        if bw - pad - c.width(&credit, f) > end + 24.0 * k {
            c.text_right(bw - pad, foot_y - 11.8 * k, &credit, f, pal().subtle);
        }
    }
    let (iw, ih) = (bw as u32, bh as u32);
    Some(Image {
        width: iw,
        height: ih,
        pixels: c.finish(),
        mask: Some(rounded_mask(iw, ih, 18.0 * k)),
    })
}

/// The on-screen keyboard's keys in the middle, by layout: four rows of
/// ten.
const LETTERS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl-", "zxcvbnm_@."];
const SYMBOLS: [&str; 4] = ["!?\"'#%&*()", ",.:;/\\+=<>", "[]{}|~^$€£", "§°«»¿¡…_@-"];
const ACCENTS: [&str; 4] = ["ąćęłńóśźżé", "áàâäãåæçèê", "ëíìîïñòôöõ", "øœúùûüýÿß-"];

/// The on-screen keyboard's cells: five rows of twelve (the sides' keys and
/// the bottom's span several).
const OSK_ROWS: usize = 5;
const OSK_COLS: usize = 12;

/// The on-screen keyboard (as a console's): its chosen cell, its layout and
/// whether it types capitals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct Osk {
    row: usize,
    col: usize,
    layout: OskLayout,
    caps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum OskLayout {
    #[default]
    Letters,
    Symbols,
    Accents,
}

/// A key of the on-screen keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OskKey {
    Char(char),
    CursorLeft,
    CursorRight,
    Symbols,
    Accents,
    Caps,
    Backspace,
    Space,
    Done,
}

impl Osk {
    /// The keyboard as it opens: on Q.
    fn new() -> Osk {
        Osk {
            row: 1,
            col: 1,
            ..Osk::default()
        }
    }

    /// The key at a cell, and its first cell (the same for every cell it
    /// spans).
    fn key_at(&self, row: usize, col: usize) -> (OskKey, (usize, usize)) {
        // The sides: two rows, two rows, and the bottom one.
        let side = |row: usize| match row {
            0 | 1 => 0,
            2 | 3 => 1,
            _ => 2,
        };
        let first = [0, 2, 4];
        match col {
            0 => {
                let g = side(row);
                let key = [OskKey::CursorLeft, OskKey::Symbols, OskKey::Caps][g];
                (key, (first[g], 0))
            }
            c if c == OSK_COLS - 1 => {
                let g = side(row);
                let key = [OskKey::CursorRight, OskKey::Accents, OskKey::Done][g];
                (key, (first[g], c))
            }
            1..=5 if row == OSK_ROWS - 1 => (OskKey::Backspace, (row, 1)),
            _ if row == OSK_ROWS - 1 => (OskKey::Space, (row, 6)),
            c => {
                let rows = match self.layout {
                    OskLayout::Letters => LETTERS,
                    OskLayout::Symbols => SYMBOLS,
                    OskLayout::Accents => ACCENTS,
                };
                let ch = rows[row].chars().nth(c - 1).unwrap_or(' ');
                let ch = if self.caps {
                    ch.to_uppercase().next().unwrap_or(ch)
                } else {
                    ch
                };
                (OskKey::Char(ch), (row, c))
            }
        }
    }

    fn key(&self) -> (OskKey, (usize, usize)) {
        self.key_at(self.row, self.col)
    }

    /// Moves to the next key `dr` rows and `dc` columns over (round at the
    /// edges), past the cells of the key it is on.
    fn step(&mut self, dr: isize, dc: isize) {
        let (_, from) = self.key();
        for _ in 0..OSK_COLS {
            self.row = (self.row as isize + dr).rem_euclid(OSK_ROWS as isize) as usize;
            self.col = (self.col as isize + dc).rem_euclid(OSK_COLS as isize) as usize;
            if self.key().1 != from {
                return;
            }
        }
    }

    /// The layout `to`, or back to the letters if it is the one shown.
    fn switch(&mut self, to: OskLayout) {
        self.layout = if self.layout == to {
            OskLayout::Letters
        } else {
            to
        };
    }

    /// The first cell of `key` (the chosen one for a letter).
    fn first_of(&self, key: OskKey) -> (usize, usize) {
        if matches!(key, OskKey::Char(_)) {
            return self.key().1;
        }
        (0..OSK_ROWS)
            .flat_map(|r| (0..OSK_COLS).map(move |c| (r, c)))
            .map(|(r, c)| self.key_at(r, c))
            .find(|(k, _)| *k == key)
            .map_or((self.row, self.col), |(_, first)| first)
    }
}

/// The on-screen keyboard (a pad's search), over the bottom of the list,
/// laid out as a console's: the cursor, the symbols and capitals at the
/// left, the cursor, the accents and done at the right, erasing and the
/// space at the bottom, each with its button.
fn paint_keyboard(
    c: &mut paint::Canvas,
    d: &BoardData,
    x0: f32,
    list_top: f32,
    list_w: f32,
    list_h: f32,
    k: f32,
) {
    let Some(osk) = d.keyboard else {
        return;
    };
    let Some(mut scratch) = paint::Canvas::new(1, 1) else {
        return;
    };
    let words = words(d.config.lang);
    let prompts = glyphs(d.device, &d.config);
    let (key_w, side_w, key_h, gap) = (58.0 * k, 136.0 * k, 50.0 * k, 8.0 * k);
    let inner = 2.0 * side_w + 10.0 * key_w + 11.0 * gap;
    let (pad_x, pad_y) = (18.0 * k, 16.0 * k);
    let (pw, ph) = (
        inner + 2.0 * pad_x,
        OSK_ROWS as f32 * key_h + (OSK_ROWS - 1) as f32 * gap + 2.0 * pad_y,
    );
    let px = x0 + (list_w - pw) / 2.0;
    let py = list_top + list_h - ph;
    c.rounded(
        px - 1.5 * k,
        py - 1.5 * k,
        px + pw + 1.5 * k,
        py + ph + 1.5 * k,
        16.0 * k,
        pal().track,
    );
    c.rounded(px, py, px + pw, py + ph, 15.0 * k, pal().page);
    let key_f = paint::font(21.0 * k, 600);
    let label_f = paint::font(16.0 * k, 500);
    let accent = accent_of(&d.config);
    // A cell's left edge and right edge, and a row's top.
    let col_x = |col: usize| -> f32 {
        let x = px + pad_x;
        if col == 0 {
            x
        } else {
            x + side_w + gap + (col - 1) as f32 * (key_w + gap)
        }
    };
    let col_right = |col: usize| -> f32 {
        if col == 0 || col == OSK_COLS - 1 {
            col_x(col) + side_w
        } else {
            col_x(col) + key_w
        }
    };
    let row_y = |row: usize| py + pad_y + row as f32 * (key_h + gap);
    let (_, chosen) = osk.key();
    let mut drawn = BTreeSet::new();
    for row in 0..OSK_ROWS {
        for col in 0..OSK_COLS {
            let (key, first) = osk.key_at(row, col);
            if !drawn.insert(first) {
                continue;
            }
            // How many cells it spans each way.
            let (mut rows, mut cols) = (1, 1);
            while first.0 + rows < OSK_ROWS && osk.key_at(first.0 + rows, first.1).1 == first {
                rows += 1;
            }
            while first.1 + cols < OSK_COLS && osk.key_at(first.0, first.1 + cols).1 == first {
                cols += 1;
            }
            let (x, right) = (col_x(first.1), col_right(first.1 + cols - 1));
            let (y, bottom) = (row_y(first.0), row_y(first.0 + rows - 1) + key_h);
            let on = first == chosen;
            let lit = match key {
                OskKey::Symbols => osk.layout == OskLayout::Symbols,
                OskKey::Accents => osk.layout == OskLayout::Accents,
                OskKey::Caps => osk.caps,
                _ => false,
            };
            let dark = [0x10, 0x10, 0x12];
            let (back, front) = if on {
                (accent, dark)
            } else if lit {
                (PRESS_LIGHT, pal().white)
            } else {
                (pal().card, pal().white)
            };
            // Pressed: pushed in, and lit.
            let pushed = d.pressed == Some(Press::Key(first.0, first.1));
            let (inset, back, front) = if pushed {
                (3.0 * k, pal().white, dark)
            } else {
                (0.0, back, front)
            };
            c.rounded(
                x + inset,
                y + inset,
                right - inset,
                bottom - inset,
                8.0 * k,
                back,
            );
            let (w, h) = (right - x, bottom - y);
            let (label, button): (String, &[Glyph]) = match key {
                OskKey::Char(ch) => {
                    let s = ch.to_string();
                    let tw = c.width(&s, key_f);
                    // Digits and capitals by their height, small letters
                    // by theirs.
                    let up = if ch.is_ascii_digit() || ch.is_uppercase() {
                        15.3
                    } else {
                        16.5
                    };
                    c.text(x + (w - tw) / 2.0, y + h / 2.0 - up * k, &s, key_f, front);
                    continue;
                }
                OskKey::CursorLeft => (format!("← {}", words.cursor), &prompts.cursor[0]),
                OskKey::CursorRight => (format!("{} →", words.cursor), &prompts.cursor[1]),
                OskKey::Symbols => (words.symbols.into(), &prompts.symbols),
                OskKey::Accents => (words.accents.into(), &prompts.accents),
                OskKey::Caps => (words.caps.into(), &prompts.caps),
                OskKey::Backspace => (words.backspace.into(), &prompts.erase),
                OskKey::Space => (words.space.into(), &prompts.search),
                OskKey::Done => (words.done.into(), &prompts.done),
            };
            let lw = c.width(&label, label_f);
            let mut gk = k * 0.9;
            let mut width_at = |gk: f32| -> f32 {
                button
                    .iter()
                    .map(|g| glyph(&mut scratch, g, -1000.0, -1000.0, gk) + 4.0 * k)
                    .sum()
            };
            let mut gw = width_at(gk);
            // Beside the name, it keeps within the key (a long button, such
            // as OPTIONS, smaller).
            let room = w - 20.0 * k - if rows > 1 { 0.0 } else { lw + 6.0 * k };
            if gw > room && gw > 0.0 {
                gk *= (room / gw).max(0.5);
                gw = width_at(gk);
            }
            if rows > 1 {
                // Tall: the button over the name.
                // Centred without the gap after the last one.
                let mut gx = x + (w - gw + 4.0 * k) / 2.0;
                for g in button {
                    gx += glyph(c, g, gx, y + h * 0.34, gk) + 4.0 * k;
                }
                c.text(x + (w - lw) / 2.0, y + h * 0.56, &label, label_f, front);
            } else {
                // Wide: the button beside the name.
                let mut gx = x + (w - gw - lw - 6.0 * k) / 2.0;
                for g in button {
                    gx += glyph(c, g, gx, y + h / 2.0, gk) + 4.0 * k;
                }
                c.text(gx + 6.0 * k, y + h / 2.0 - 12.6 * k, &label, label_f, front);
            }
        }
    }
}

/// The folder of the user's pictures for the achievements: `<id>.png` (or
/// .jpg, .bmp, .gif).
pub(crate) const ICONS_DIR: &str = "achievements-icons";

/// The pictures read so far, by folder and id (emptied as the page opens,
/// so that new ones are seen).
type IconCache = BTreeMap<(PathBuf, u32), Option<std::sync::Arc<paint::Icon>>>;
static ICON_CACHE: Mutex<IconCache> = Mutex::new(BTreeMap::new());

/// The pictures for `ids` in `dir`, as read; each file is read once.
fn icons_in(
    dir: &Path,
    ids: impl Iterator<Item = u32>,
) -> BTreeMap<u32, std::sync::Arc<paint::Icon>> {
    let mut cache = ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    ids.filter_map(|id| {
        cache
            .entry((dir.to_owned(), id))
            .or_insert_with(|| {
                ["png", "jpg", "jpeg", "bmp", "gif"]
                    .iter()
                    .map(|ext| dir.join(format!("{id}.{ext}")))
                    .find(|p| p.is_file())
                    .and_then(|p| paint::load_icon(&p))
                    .map(std::sync::Arc::new)
            })
            .clone()
            .map(|icon| (id, icon))
    })
    .collect()
}

/// The pictures for `ids`: the user's own, or those the program carries.
fn icons_of(ids: impl Iterator<Item = u32>) -> BTreeMap<u32, std::sync::Arc<paint::Icon>> {
    if let Some(dir) = path_of(ICONS_DIR) {
        return icons_in(&dir, ids);
    }
    let mut cache = ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    ids.filter_map(|id| {
        cache
            .entry((PathBuf::new(), id))
            .or_insert_with(|| {
                let bytes = host().carried(&format!("{ICONS_DIR}/{id}.png"))?;
                paint::read_picture(bytes).map(std::sync::Arc::new)
            })
            .clone()
            .map(|icon| (id, icon))
    })
    .collect()
}

fn ids_of(items: &[Item]) -> impl Iterator<Item = u32> + '_ {
    items.iter().filter_map(|i| match i {
        Item::One { id, .. } => Some(*id),
        _ => None,
    })
}

fn show_board() {
    let (
        items,
        selected,
        scroll,
        filter,
        search,
        focus,
        all,
        keyboard,
        cursor,
        settings,
        welcome,
        pressed,
        device,
        other,
        deep,
        line,
    ) = {
        let b = board();
        // (Late, from another thread: the page was closed meanwhile.)
        if !b.open {
            return;
        }
        (
            b.items.clone(),
            b.selected,
            b.scroll,
            b.filter,
            b.search.clone(),
            b.focus,
            b.all,
            b.keyboard,
            b.cursor,
            b.settings,
            b.welcome,
            b.pressed
                .filter(|(_, at)| at.elapsed() < PRESS_SHOWN)
                .map(|(p, _)| p),
            b.device,
            b.other.clone(),
            b.deep,
            b.line,
        )
    };
    let icons = icons_of(ids_of(&items));
    let checklist = filter == Filter::Checklist;
    let data = BoardData {
        items,
        other,
        deep: checklist && deep,
        line: checklist.then(|| checklist::goal(line)).flatten(),
        got: progress(),
        config: config().clone(),
        names: names(),
        selected,
        scroll,
        filter,
        search,
        focus,
        all,
        keyboard,
        cursor,
        settings,
        welcome,
        on_gear: GEAR_FOCUS.load(Ordering::Relaxed),
        whole: checklist.then(checklist::whole),
        found: (filter == Filter::Map).then(map::found),
        no_pack: filter == Filter::Map && !pack::has_pack(),
        on_map: map_focused(),
        photo: checklist && deep && map::has_photo(),
        turns: matches!(filter, Filter::Map | Filter::Checklist) && map::turns(),
        here: map::me().is_some(),
        pressed,
        device,
        icons,
        offset: local_offset(),
    };
    let data = Arc::new(data);
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) = Some(data.clone());
    show(data);
}

/// What the page showed last, for the map to move on it.
static LAST: Mutex<Option<Arc<BoardData>>> = Mutex::new(None);

/// The page without its map, as last painted: what it shows, the output's
/// size, and the picture.
type Painted = (Arc<BoardData>, (u32, u32), Image);
static PAGE: Mutex<Option<Painted>> = Mutex::new(None);

/// Whether the page shows a map now.
fn on_a_map() -> bool {
    if !board_open_now() {
        return false;
    }
    let last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    last.as_ref().is_some_and(|d| {
        matches!(d.filter, Filter::Checklist | Filter::Map) && d.settings.is_none()
    })
}

/// Only the map changed on the page.
fn show_map() {
    let last = LAST.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(data) = last {
        show(data);
    }
}

fn show(data: Arc<BoardData>) {
    let scene = matches!(data.filter, Filter::Checklist | Filter::Map).then(map::scene);
    host().show_board(Arc::new(move |w, h| {
        paint_page(&data, scene.as_ref(), w, h)
    }));
}

/// The page, with its map if it has one: the page itself is painted once
/// for all the moves of the map.
fn paint_page(d: &Arc<BoardData>, scene: Option<&map::Scene>, w: u32, h: u32) -> Option<Image> {
    let k = scale(h) * f32::from(d.config.list_scale) / 100.0;
    let rect = d.map_rect((w as f32 / k, h as f32 / k));
    let (Some(rect), Some(scene)) = (rect, scene) else {
        return paint_board(d, w, h);
    };
    let mut page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
    if !page
        .as_ref()
        .is_some_and(|(of, size, _)| Arc::ptr_eq(of, d) && *size == (w, h))
    {
        *page = Some((d.clone(), (w, h), paint_board(d, w, h)?));
    }
    let (_, _, under) = page.as_ref()?;
    let mut image = Image {
        width: under.width,
        height: under.height,
        pixels: under.pixels.clone(),
        mask: under.mask.clone(),
    };
    drop(page);
    use_list_look(&d.config);
    let mut map = map_page::picture(d, scene, rect, k)?;
    let (x0, y0) = ((rect.0 * k).round() as usize, (rect.1 * k).round() as usize);
    let (mw, width) = (map.w as usize, image.width as usize);
    for (y, row) in map.words().chunks_exact(mw).enumerate() {
        let Some(line) = image.pixels.get_mut((y0 + y) * width..(y0 + y + 1) * width) else {
            break;
        };
        for (to, from) in line[x0.min(width)..].iter_mut().zip(row) {
            let [b, g, r, _] = from.to_le_bytes();
            *to = [r, g, b];
        }
    }
    Some(image)
}

/// Shows the page again with the progress as it is now (the worker, after
/// the title reported some).
fn refresh_board() {
    {
        let mut b = board();
        if !b.open {
            return;
        }
        // The chosen card stays chosen, wherever it is now.
        let was = b.items.get(b.selected).and_then(Item::ident);
        let other = b.other.items.get(b.other.selected).and_then(Item::ident);
        let at = b.selected;
        b.refresh();
        b.selected = found_again(&b.items, was, b.selected);
        b.other.selected = found_again(&b.other.items, other, b.other.selected);
        let moved = b.selected != at;
        b.settle(moved);
    }
    show_board();
}

/// Where the card known as `was` is in `items` now (or `at` still).
fn found_again(items: &[Item], was: Option<String>, at: usize) -> usize {
    let Some(was) = was else {
        return at;
    };
    if items.get(at).and_then(Item::ident).as_ref() == Some(&was) {
        return at;
    }
    (items.iter())
        .position(|i| i.ident().as_ref() == Some(&was))
        .unwrap_or(at)
}

/// Whether the page shows (and takes the input).
pub fn board_open() -> bool {
    board().open
}

/// Whether the page is open, as last opened or closed: without waiting on
/// the page (for the game's input, read many times a frame).
static OPEN: AtomicBool = AtomicBool::new(false);

pub fn board_open_now() -> bool {
    OPEN.load(Ordering::Acquire)
}

/// Whether the settings had the game pause when the page was opened.
static PAUSES: AtomicBool = AtomicBool::new(false);

/// Whether the game is to be paused now, what it showed blurred.
pub fn game_held() -> bool {
    board_open_now() && PAUSES.load(Ordering::Acquire)
}

/// The page's key, as a virtual key; None when it is off.
pub fn page_key() -> Option<u8> {
    config().key
}

/// The modifiers held with the page's key (`MOD_*`).
pub fn page_key_mods() -> u8 {
    config().key_mods
}

/// The key that shows the hidden achievements while the page shows.
pub fn reveal_key() -> Option<u8> {
    config().reveal_key.filter(|_| board_open())
}

/// The page's key (or the pad's own button) went down: shows the page, or
/// hides it.
pub fn page_key_pressed() {
    {
        let mut b = board();
        if b.open {
            b.close();
            return;
        }
        open_page(&mut b);
    }
    ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    show_board();
}

/// The welcome window, if it has not been closed yet: the host asks for it
/// once the game shows something to be pressed. Whether it shows now.
pub fn greet() -> bool {
    {
        let mut b = board();
        if b.open || !config().tutorial {
            return false;
        }
        open_page(&mut b);
        welcome::open(&mut b, false);
    }
    show_board();
    true
}

fn open_page(b: &mut Board) {
    {
        b.open = true;
        PAUSES.store(config().pause, Ordering::Release);
        OPEN.store(true, Ordering::Release);
        b.settings = None;
        b.hidden = Hidden::Folded;
        b.search.clear();
        b.focus = false;
        b.all = false;
        b.keyboard = None;
        b.cursor = 0;
        b.device = device_now();
        b.selected = 0;
        b.scroll = 0.0;
        // What is held as it opens does nothing until let go.
        b.held = u32::MAX;
        b.repeat_at = None;
        let filter = b.filter;
        if matches!(filter, Filter::Checklist | Filter::Map) {
            checklist::read(config(), false);
        }
        b.narrow(filter);
    }
}

/// The reveal key went down while the page shows: the hidden ones are
/// listed masked, then all revealed, then folded again.
pub fn reveal_key_pressed() {
    {
        let mut b = board();
        if !b.open || b.welcome.is_some() || matches!(b.filter, Filter::Checklist | Filter::Map) {
            return;
        }
        // Listed masked, then all revealed, then folded again.
        let masked: BTreeSet<u32> = b
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Masked { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        let next = match &b.hidden {
            Hidden::Folded => Hidden::Listed(BTreeSet::new()),
            Hidden::Listed(shown) if !masked.is_empty() => {
                Hidden::Listed(shown.union(&masked).copied().collect())
            }
            Hidden::Listed(_) => Hidden::Folded,
        };
        b.hide_as(next);
    }
    show_board();
}

/// The page's actions, as `board_input` takes them.
pub const NAV_UP: u32 = 1;
pub const NAV_DOWN: u32 = 2;
pub const NAV_PAGE_UP: u32 = 4;
pub const NAV_PAGE_DOWN: u32 = 8;
pub const NAV_CONFIRM: u32 = 16;
pub const NAV_BACK: u32 = 32;
/// The next filter, and the one before.
pub const NAV_FILTER: u32 = 64;
pub const NAV_FILTER_BACK: u32 = 128;
pub const NAV_LEFT: u32 = 256;
pub const NAV_RIGHT: u32 = 512;
/// The search's on-screen keyboard, and its erasing.
pub const NAV_SEARCH: u32 = 1024;
pub const NAV_ERASE: u32 = 2048;
/// The on-screen keyboard's capitals, and done.
pub const NAV_CAPS: u32 = 4096;
pub const NAV_MENU: u32 = 8192;
/// The gear's page (X, or the square): outside the on-screen keyboard.
pub const NAV_GEAR: u32 = 16384;
/// The arrow over the game to the chosen place, or none (R3, G).
pub const NAV_GUIDE: u32 = 32768;
/// The chosen place's code, kept back until then (C; the gear's button).
pub const NAV_CODE: u32 = 65536;

/// The d-pad is on the gear (up from the first card).
static GEAR_FOCUS: AtomicBool = AtomicBool::new(false);

/// How soon a move held for so `long` is made again, and how many rows it
/// goes then: the longer, the faster.
fn pace(long: Duration) -> (Duration, usize) {
    let (every, rows) = match long.as_millis() {
        0..1000 => (85, 1),
        1000..1800 => (55, 1),
        1800..3000 => (50, 2),
        3000..4500 => (50, 4),
        _ => (50, 7),
    };
    (Duration::from_millis(every), rows)
}

/// Whether a large photo shows that the sides turn.
pub fn photo_turns() -> bool {
    map::turns()
}

/// The left stick as it turns a large photo, from how far it is to the side:
/// [`NAV_LEFT`], [`NAV_RIGHT`] or neither.
pub fn photo_stick(x: f32) -> u32 {
    static WAS: AtomicU32 = AtomicU32::new(0);
    let now = stick_side(x, WAS.load(Ordering::Relaxed));
    WAS.store(now, Ordering::Relaxed);
    now
}

/// Once over to a side the stick stays there until nearly back, so a hand
/// that shakes turns one photo and not two.
fn stick_side(x: f32, was: u32) -> u32 {
    let past = |nav| if was == nav { 0.3 } else { 0.5 };
    if x < -past(NAV_LEFT) {
        NAV_LEFT
    } else if x > past(NAV_RIGHT) {
        NAV_RIGHT
    } else {
        0
    }
}

/// The actions held now (a poll's, from the pads and the keyboard), while
/// the page shows: up and down choose a card (repeating while held), the
/// shoulders a list's height, confirm shows or folds the hidden ones, back
/// hides the page.
pub fn board_input(held: u32) {
    use std::time::Instant;
    // What repeats while held (a page up or down does not: one press, one
    // page).
    const MOVES: u32 = NAV_UP | NAV_DOWN | NAV_LEFT | NAV_RIGHT;
    {
        let mut b = board();
        if !b.open {
            return;
        }
        let now = Instant::now();
        let pressed = held & !b.held;
        let mut acts = pressed;
        // How many rows a held move goes.
        let mut rows = 1;
        if pressed & MOVES != 0 {
            b.repeat_at = Some(now + Duration::from_millis(380));
            b.held_since = Some(now);
        } else if held & MOVES == 0 {
            b.repeat_at = None;
            b.held_since = None;
        } else if b.repeat_at.is_some_and(|at| now >= at) {
            acts |= held & MOVES;
            let long = b.held_since.map_or(Duration::ZERO, |since| now - since);
            let every;
            (every, rows) = pace(long);
            b.repeat_at = Some(now + every);
        }
        b.held = held;
        let device = device_now();
        if acts == 0 && device == b.device {
            return;
        }
        b.device = device;
        if b.welcome.is_some() {
            welcome::input(&mut b, acts, pressed);
            drop(b);
            show_board();
            return;
        }
        if let Some(osk) = b.keyboard {
            keyboard_input(&mut b, osk, acts, pressed);
            drop(b);
            show_board();
            return;
        }
        // The chosen place's code, before the gear has its button.
        if pressed & (NAV_CODE | NAV_GEAR) != 0
            && b.settings.is_none()
            && b.keyboard.is_none()
            && !map::large_open()
            && matches!(b.filter, Filter::Map | Filter::Checklist)
            && let Some(place) = map::scene().chosen
            && map::tell_code(place)
        {
            drop(b);
            show_board();
            return;
        }
        // The gear: its button, or confirm while the d-pad is on it.
        let on_gear = GEAR_FOCUS.load(Ordering::Relaxed);
        // The gear sits after the tabs: R1 from the last one, L1 from the
        // first one.
        let past_tabs = b.filter == Filter::Map && pressed & NAV_FILTER != 0
            || b.filter == Filter::All && pressed & NAV_FILTER_BACK != 0;
        let opens = pressed & (NAV_MENU | NAV_GEAR) != 0
            || on_gear && pressed & NAV_CONFIRM != 0
            || past_tabs;
        if b.settings.is_some() || opens {
            // The buttons into or out of the gear show pressed too.
            for (bit, what) in [
                (NAV_FILTER_BACK, Press::FilterBack),
                (NAV_FILTER, Press::Filter),
                (NAV_GEAR | NAV_MENU, Press::Gear),
                (NAV_CONFIRM, Press::Confirm),
                (NAV_BACK, Press::Back),
                (NAV_SEARCH, Press::Search),
            ] {
                if pressed & bit != 0 {
                    press(&mut b, what);
                }
            }
            if b.settings.is_some() {
                for (bit, what) in [
                    (NAV_UP, Press::Up),
                    (NAV_DOWN, Press::Down),
                    (NAV_LEFT, Press::Left),
                    (NAV_RIGHT, Press::Right),
                ] {
                    if acts & bit != 0 {
                        press(&mut b, what);
                    }
                }
            }
            if b.settings.is_none() {
                map::focus(false, false);
                GEAR_FOCUS.store(false, Ordering::Relaxed);
                b.settings = Some(Settings::default());
            } else {
                settings_input(&mut b, acts, pressed);
            }
            drop(b);
            show_board();
            return;
        }
        // The arrow over the game to the chosen place, or none.
        if pressed & NAV_GUIDE != 0
            && matches!(b.filter, Filter::Map | Filter::Checklist)
            && let Some(place) = map::scene().chosen.filter(|&p| guide::can(p))
        {
            guide::toggle(place);
            drop(b);
            show_board();
            return;
        }
        // A large photo of several: the sides turn it, once a push.
        const SIDES: u32 = NAV_LEFT | NAV_RIGHT;
        if acts & SIDES != 0 && matches!(b.filter, Filter::Map | Filter::Checklist) && map::turns()
        {
            for (bit, what, on) in [
                (NAV_LEFT, Press::Left, false),
                (NAV_RIGHT, Press::Right, true),
            ] {
                if pressed & bit != 0 {
                    map::turn(on);
                    press(&mut b, what);
                }
            }
            acts &= !SIDES;
            if acts == 0 {
                drop(b);
                show_board();
                return;
            }
        }
        if map_focused() && acts & (NAV_FILTER | NAV_FILTER_BACK) == 0 {
            map_input(&mut b, acts, pressed);
            drop(b);
            show_board();
            return;
        }
        if on_gear {
            // Down, back or a filter leaves the gear; up and the sides stay.
            if acts & (NAV_DOWN | NAV_BACK | NAV_PAGE_DOWN | NAV_FILTER | NAV_FILTER_BACK) != 0 {
                GEAR_FOCUS.store(false, Ordering::Relaxed);
            }
            if acts & (NAV_DOWN | NAV_PAGE_DOWN | NAV_BACK) != 0 {
                drop(b);
                show_board();
                return;
            }
        } else if acts & NAV_UP != 0
            && !b.deep
            && !b.items[..b.selected.min(b.items.len())]
                .iter()
                .any(Item::selectable)
        {
            // Up from the first card: the gear.
            GEAR_FOCUS.store(true, Ordering::Relaxed);
            drop(b);
            show_board();
            return;
        }
        for (bit, what) in [
            (NAV_CONFIRM, Press::Confirm),
            (NAV_BACK, Press::Back),
            (NAV_SEARCH, Press::Search),
            (NAV_PAGE_UP, Press::PageUp),
            (NAV_PAGE_DOWN, Press::PageDown),
            (NAV_FILTER_BACK, Press::FilterBack),
            (NAV_FILTER, Press::Filter),
        ] {
            if pressed & bit != 0 {
                press(&mut b, what);
            }
        }
        for (bit, what) in [(NAV_UP, Press::Up), (NAV_DOWN, Press::Down)] {
            if acts & bit != 0 {
                press(&mut b, what);
            }
        }
        // To the sides: the checklist's columns, parts and numbers.
        for (bit, what) in [(NAV_LEFT, Press::Left), (NAV_RIGHT, Press::Right)] {
            let again = pressed & bit == 0;
            if acts & bit != 0 && !on_gear && b.sideways(bit == NAV_RIGHT, again) {
                press(&mut b, what);
            }
        }
        // A photo is looked at from the list too.
        if acts & (NAV_SEARCH | NAV_BACK) != 0 && b.deep && b.filter == Filter::Checklist {
            let done = if acts & NAV_BACK != 0 {
                map::shrink()
            } else {
                map::has_photo() && map::enlarge()
            };
            if done {
                drop(b);
                show_board();
                return;
            }
        }
        if acts & NAV_SEARCH != 0 {
            b.all = false;
            b.keyboard = Some(Osk::new());
            b.cursor = b.search.chars().count();
        }
        // Out of the checklist's right column first.
        if acts & NAV_BACK != 0 && !b.back_one() && !b.surface() {
            b.all = false;
            if b.search.is_empty() {
                // A clicked search box lets go first.
                if !b.focus {
                    b.close();
                    return;
                }
                b.focus = false;
            }
            b.search.clear();
            let filter = b.filter;
            b.narrow(filter);
        }
        if acts & NAV_FILTER != 0 {
            let next = b.filter.next();
            b.narrow(next);
        }
        if acts & NAV_FILTER_BACK != 0 {
            let before = b.filter.prev();
            b.narrow(before);
        }
        for (bit, down) in [(NAV_UP, false), (NAV_DOWN, true)] {
            if acts & bit != 0 {
                for _ in 0..rows {
                    b.step(down);
                }
            }
        }
        // On a pad the triggers go a section up or down; PgUp and PgDn
        // a list's height.
        let pad = b.device != Device::Keys;
        if acts & NAV_PAGE_UP != 0 {
            if pad {
                b.section(false);
            } else {
                b.page(false);
            }
        }
        if acts & NAV_PAGE_DOWN != 0 {
            if pad {
                b.section(true);
            } else {
                b.page(true);
            }
        }
        if acts & NAV_CONFIRM == 0 || !b.choose() {
            b.settle(true);
        }
        b.follow();
    }
    show_board();
}

/// The page's actions while the map has them (its sticks and triggers are
/// [`map_moves`]'s).
fn map_input(b: &mut Board, acts: u32, pressed: u32) {
    for (bit, what) in [
        (NAV_CONFIRM, Press::Confirm),
        (NAV_BACK, Press::Back),
        (NAV_SEARCH, Press::Search),
        (NAV_UP, Press::Up),
        (NAV_DOWN, Press::Down),
        (NAV_LEFT, Press::Left),
        (NAV_RIGHT, Press::Right),
    ] {
        if acts & bit != 0 {
            press(b, what);
        }
    }
    if pressed & NAV_BACK != 0 && !map::shrink() {
        map::focus(false, false);
    }
    if pressed & NAV_SEARCH != 0 {
        map::enlarge();
    }
    if pressed & NAV_CAPS != 0 {
        map::to_me(false);
    }
    for (bit, dx, dy) in [
        (NAV_UP, 0.0, 1.0),
        (NAV_DOWN, 0.0, -1.0),
        (NAV_LEFT, -1.0, 0.0),
        (NAV_RIGHT, 1.0, 0.0),
    ] {
        if acts & bit != 0 {
            map::jump(dx, dy);
        }
    }
    for (bit, by) in [(NAV_PAGE_UP, 1.0 / 1.5), (NAV_PAGE_DOWN, 1.5)] {
        if pressed & bit != 0 {
            map::zoom(by, (0.0, 0.0), false);
        }
    }
    if pressed & NAV_CONFIRM != 0 && map::tick() {
        b.refresh();
    }
}

/// The mouse at `(x, y)` on the page moved or was pressed: whether that was
/// a scroll bar's, and whether the page is to be shown again.
fn bar_pointer(b: &mut Board, x: f32, y: f32, click: bool) -> (bool, bool) {
    let mut held = BAR.lock().unwrap_or_else(PoisonError::into_inner);
    if click {
        *held = b.bars().into_iter().find_map(|(other, l, left)| {
            let over = (left - 5.0..left + BAR_WIDE + 7.0).contains(&x)
                && (l.top..l.top + l.view).contains(&y);
            let scroll = if other { b.other.scroll } else { b.scroll };
            let (top, long) = l.thumb(scroll).filter(|_| over)?;
            // Beside its thumb: that comes to the mouse.
            let into = y - top;
            let on = (0.0..long).contains(&into);
            Some((other, if on { into } else { long / 2.0 }))
        });
    }
    let Some((other, into)) = *held else {
        return (false, false);
    };
    let Some((_, l, _)) = b.bars().into_iter().find(|bar| bar.0 == other) else {
        *held = None;
        return (false, false);
    };
    let to = l.scrolled(y - into);
    let scroll = if other {
        &mut b.other.scroll
    } else {
        &mut b.scroll
    };
    let moved = (*scroll - to).abs() > 0.1;
    *scroll = to;
    (true, moved || click)
}

/// Where the mouse is over the map, in units from its middle.
static OVER_MAP: Mutex<Option<(f32, f32)>> = Mutex::new(None);
/// The map is dragged: where the mouse was last on the page, and whether it
/// moved since it went down.
static DRAG: Mutex<Option<(f32, f32, bool)>> = Mutex::new(None);

/// The mouse at `(x, y)` on the page moved or was pressed: whether that was
/// the map's, and whether the page is to be shown again.
fn map_pointer(b: &mut Board, x: f32, y: f32, click: bool) -> (bool, bool) {
    let Some((x0, y0, x1, y1)) = b.map_rect() else {
        return (false, false);
    };
    if b.filter == Filter::Checklist && b.line == map::WEAPONS {
        return ((x0..x1).contains(&x) && (y0..y1).contains(&y), false);
    }
    let mut drag = DRAG.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((px, py, moved)) = drag.filter(|_| !click) {
        let (dx, dy) = (x - px, y - py);
        // (A hand that shakes drags nothing.)
        if moved || dx.hypot(dy) > 4.0 {
            map::drag(dx, dy);
            *drag = Some((x, y, true));
        }
        return (true, false);
    }
    let inside = (x0..x1).contains(&x) && (y0..y1).contains(&y);
    // A large photo takes its own clicks, and the list keeps its focus if
    // it had it (the map taking it would put the photo away).
    if click && inside && map::large_open() {
        GEAR_FOCUS.store(false, Ordering::Relaxed);
        b.focus = false;
        match map_page::spot(x - x0, y - y0) {
            map_page::Spot::Prev => map::turn(false),
            map_page::Spot::Next => map::turn(true),
            _ => map::enlarge(),
        };
        return (true, true);
    }
    let at = (x - (x0 + x1) / 2.0, y - (y0 + y1) / 2.0);
    *OVER_MAP.lock().unwrap_or_else(PoisonError::into_inner) = inside.then_some(at);
    if !click {
        return (inside, false);
    }
    if !inside {
        map::focus(false, false);
        return (false, false);
    }
    GEAR_FOCUS.store(false, Ordering::Relaxed);
    map::focus(true, false);
    b.focus = false;
    match map_page::spot(x - x0, y - y0) {
        map_page::Spot::Button => {
            if map::tick() {
                b.refresh();
            }
        }
        map_page::Spot::Photo => {
            map::enlarge();
        }
        map_page::Spot::Guide => {
            if let Some(place) = map::scene().chosen {
                guide::toggle(place);
            }
        }
        map_page::Spot::Code => {
            if let Some(place) = map::scene().chosen {
                map::tell_code(place);
            }
        }
        // (A large photo's clicks are taken above.)
        map_page::Spot::Card | map_page::Spot::Prev | map_page::Spot::Next => {}
        map_page::Spot::Map => {
            *drag = Some((x, y, false));
        }
    }
    (true, true)
}

/// The mouse's button was let go: what is there is chosen, unless the map
/// was dragged.
fn map_let_go() {
    *BAR.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let drag = DRAG.lock().unwrap_or_else(PoisonError::into_inner).take();
    let at = *OVER_MAP.lock().unwrap_or_else(PoisonError::into_inner);
    if let (Some((_, _, false)), Some(at)) = (drag, at) {
        map::click(at);
        show_board();
    }
}

/// The on-screen keyboard's input, as a console's: the d-pad or stick
/// chooses a key and confirming presses it; the buttons on its keys press
/// them too; going back puts it away.
fn keyboard_input(b: &mut Board, mut osk: Osk, acts: u32, pressed: u32) {
    if acts & NAV_BACK != 0 {
        b.keyboard = None;
        return;
    }
    for (bit, dr, dc) in [
        (NAV_UP, -1, 0),
        (NAV_DOWN, 1, 0),
        (NAV_LEFT, 0, -1),
        (NAV_RIGHT, 0, 1),
    ] {
        if acts & bit != 0 {
            osk.step(dr, dc);
        }
    }
    b.keyboard = Some(osk);
    // The keys pressed: the chosen one, and those with their own button.
    let mut keys = Vec::new();
    if pressed & NAV_CONFIRM != 0 {
        keys.push(osk.key().0);
    }
    for (bit, key) in [
        (NAV_ERASE, OskKey::Backspace),
        (NAV_SEARCH, OskKey::Space),
        (NAV_FILTER_BACK, OskKey::CursorLeft),
        (NAV_FILTER, OskKey::CursorRight),
        (NAV_PAGE_UP, OskKey::Symbols),
        (NAV_PAGE_DOWN, OskKey::Accents),
        (NAV_CAPS, OskKey::Caps),
        (NAV_MENU, OskKey::Done),
    ] {
        if pressed & bit != 0 {
            keys.push(key);
        }
    }
    for key in keys {
        // Shown pressed where it is (as the keyboard was then).
        let first = b.keyboard.unwrap_or(osk).first_of(key);
        press(b, Press::Key(first.0, first.1));
        osk_press(b, key);
    }
}

/// What a key of the on-screen keyboard does.
fn osk_press(b: &mut Board, key: OskKey) {
    let len = b.search.chars().count();
    match key {
        OskKey::Char(ch) => {
            type_into(b, Some(ch));
        }
        OskKey::Space => {
            type_into(b, Some(' '));
        }
        OskKey::Backspace => {
            type_into(b, None);
        }
        OskKey::CursorLeft => b.cursor = b.cursor.min(len).saturating_sub(1),
        OskKey::CursorRight => b.cursor = (b.cursor + 1).min(len),
        OskKey::Symbols | OskKey::Accents | OskKey::Caps => {
            if let Some(osk) = b.keyboard.as_mut() {
                match key {
                    OskKey::Symbols => osk.switch(OskLayout::Symbols),
                    OskKey::Accents => osk.switch(OskLayout::Accents),
                    _ => osk.caps = !osk.caps,
                }
            }
        }
        OskKey::Done => b.keyboard = None,
    }
}

/// Puts `ch` into the search where the cursor is (`None`: takes the one
/// before it out), and lists what matches; false when nothing changed.
fn type_into(b: &mut Board, ch: Option<char>) -> bool {
    let mut chars: Vec<char> = b.search.chars().collect();
    let at = b.cursor.min(chars.len());
    match ch {
        None => {
            if at == 0 {
                return false;
            }
            chars.remove(at - 1);
            b.cursor = at - 1;
        }
        // A space starts nothing.
        Some(' ') if chars.is_empty() => return false,
        Some(ch) if !ch.is_control() && chars.len() < SEARCH_CHARS => {
            chars.insert(at, ch);
            b.cursor = at + 1;
        }
        Some(_) => return false,
    }
    b.search = chars.into_iter().collect();
    let filter = b.filter;
    b.narrow(filter);
    true
}

/// Where the page's left edge is, `page` wide in `total` (pixels or the
/// page's units): in the middle, or a fortieth of the width in from the
/// left or the right.
fn side_offset(total: f32, page: f32, side: u8) -> f32 {
    let room = (total - page).max(0.0);
    match side {
        1 => (total / 40.0).min(room),
        2 => (room - total / 40.0).max(0.0),
        _ => room / 2.0,
    }
}

/// Where the page's left edge goes in an output `w` wide, the page being
/// `page` wide.
pub fn board_left(w: u32, page: u32) -> u32 {
    let side = if welcome::shows() {
        0
    } else {
        config().list_side
    };
    side_offset(w as f32, page as f32, side).round() as u32
}

/// How opaque the page is, 0 to 255.
pub fn board_alpha() -> u8 {
    if welcome::shows() {
        return 255;
    }
    (u32::from(config().list_opacity.min(100)) * 255 / 100) as u8
}

/// The cursor over the client area (0..1 each way) moved or clicked while
/// the page shows: the card under it is chosen; a click on the hidden ones
/// shows or folds them.
fn board_pointer(nx: f32, ny: f32, click: bool) {
    {
        let mut b = board();
        if !b.open {
            return;
        }
        if b.welcome.is_some() {
            let changed = welcome::pointer(&mut b, nx, ny, click);
            drop(b);
            if changed {
                show_board();
            }
            return;
        }
        // The on-screen keyboard is a pad's: a click puts it away.
        if b.keyboard.is_some() {
            if click {
                b.keyboard = None;
                drop(b);
                show_board();
            }
            return;
        }
        let l = b.layout();
        let (wk, hk) = b.size;
        let x = nx * wk - side_offset(wk, l.bw, config().list_side);
        let y = ny * hk - (hk - l.bh) / 2.0;
        if click && (136.0..176.0).contains(&y) {
            let (left, right) = *GEAR_SPOT.lock().unwrap_or_else(PoisonError::into_inner);
            if (left..right).contains(&x) {
                if b.settings.is_some() {
                    b.settings = None;
                    end_capture(&mut b);
                } else {
                    map::focus(false, false);
                    GEAR_FOCUS.store(false, Ordering::Relaxed);
                    b.settings = Some(Settings::default());
                    b.keyboard = None;
                }
                drop(b);
                show_board();
                return;
            }
        }
        if b.settings.is_some() {
            let tabs = click && (136.0..176.0).contains(&y);
            if !tabs {
                let right = l.bw - PAD;
                if settings_pointer(&mut b, x, y, click, right) {
                    drop(b);
                    show_board();
                }
                return;
            }
            // The filters and the search are the list's: back to it.
            b.settings = None;
            end_capture(&mut b);
        }
        if click && (136.0..176.0).contains(&y) {
            let (left, right) = *SEARCH_SPOT.lock().unwrap_or_else(PoisonError::into_inner);
            if (left..right).contains(&x) {
                // A mouse's: typing searches; no on-screen keyboard. It
                // shows a caret, to say so.
                b.device = Device::Keys;
                b.focus = true;
                b.all = false;
                drop(b);
                host().note_input(LastInput::KeyboardMouse);
                show_board();
                return;
            }
            b.focus = false;
            b.all = false;
            let tab = TAB_SPOTS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|(left, right, _)| (*left..*right).contains(&x))
                .map(|&(_, _, filter)| filter);
            if let Some(filter) = tab.filter(|&f| f != b.filter) {
                b.narrow(filter);
                drop(b);
                show_board();
            }
            return;
        }
        let (on_bar, changed) = bar_pointer(&mut b, x, y, click);
        if on_bar {
            drop(b);
            if changed {
                show_board();
            }
            return;
        }
        let (on_map, changed) = map_pointer(&mut b, x, y, click);
        if on_map {
            drop(b);
            if changed {
                show_board();
            }
            return;
        }
        if b.filter == Filter::Checklist {
            if checklist_page::pointer(&mut b, x, y, click) {
                b.follow();
                drop(b);
                show_board();
            }
            return;
        }
        let right = if b.filter == Filter::Map {
            checklist_page::spans(l.bw).0.1
        } else {
            l.bw - PAD
        };
        let inside = x >= PAD && x <= right && y >= l.top && y < l.top + l.view;
        let Some(i) = inside
            .then(|| l.hit(&b.items, y - l.top + b.scroll))
            .flatten()
        else {
            return;
        };
        // (Off the gear too, if the d-pad was on it.)
        let moved = GEAR_FOCUS.swap(false, Ordering::Relaxed) || b.selected != i;
        b.selected = i;
        let chosen = click && b.choose();
        if !chosen && !moved {
            return;
        }
    }
    show_board();
}

/// The longest search.
const SEARCH_CHARS: usize = 40;

/// A character typed while the page shows: it goes into the search (a
/// backspace takes the last one out), which lists what matches.
fn board_char(code: u32) {
    let Some(ch) = char::from_u32(code) else {
        return;
    };
    {
        let mut b = board();
        if !b.open || b.settings.is_some() {
            return;
        }
        // The map is brought nearer and further; anything else is typed.
        if map_focused() {
            let by = match ch {
                '+' | '=' => Some(1.0 / 1.5),
                '-' | '_' => Some(1.5),
                _ => None,
            };
            if let Some(by) = by {
                map::zoom(by, (0.0, 0.0), false);
                return;
            }
            // (A space ticks, and Enter; Escape leaves.)
            if ch == ' ' || ch.is_control() && ch != '\u{8}' {
                return;
            }
            map::focus(false, false);
        }
        // (Escape, Enter and Tab come as characters too: none of them is
        // typing, and going back must not find the search box in the way.)
        if ch.is_control() && !matches!(ch, '\u{1}' | '\u{8}' | '\u{7f}') {
            return;
        }
        // Ctrl+A: all of it selected.
        if ch == '\u{1}' {
            if b.search.is_empty() || b.all {
                return;
            }
            b.all = true;
            b.focus = true;
            drop(b);
            show_board();
            return;
        }
        // Typed on a keyboard: at the end.
        b.cursor = usize::MAX;
        b.focus = true;
        // A backspace, a delete (or Ctrl+Backspace) on all of it clears
        // it; a character replaces it.
        let replaced = std::mem::take(&mut b.all);
        if replaced {
            b.search.clear();
            if matches!(ch, '\u{8}' | '\u{7f}') {
                let filter = b.filter;
                b.narrow(filter);
                drop(b);
                show_board();
                return;
            }
        }
        if ch == '\u{7f}' && !replaced {
            return;
        }
        let ch = if ch == '\u{8}' { None } else { Some(ch) };
        // (A space starts nothing: it chooses, as Enter does.)
        if !type_into(&mut b, ch) {
            if !replaced {
                return;
            }
            // Replaced by nothing typeable: what was there is gone.
            let filter = b.filter;
            b.narrow(filter);
            drop(b);
            show_board();
            return;
        }
    }
    host().note_input(LastInput::KeyboardMouse);
    board().device = Device::Keys;
    show_board();
}

/// Whether something is typed into the page's search (a space types then).
pub fn board_searching() -> bool {
    let b = board();
    b.open && !map_focused() && (!b.search.is_empty() || b.focus)
}

/// The wheel turned by `delta` (120 a notch) while the page shows.
fn board_wheel(delta: i16) {
    {
        let mut b = board();
        if !b.open || b.welcome.is_some() {
            return;
        }
        if let Some(mut s) = b.settings {
            let by = -f32::from(delta) / 120.0 * ROW_STEP;
            let far = s.furthest(b.layout().view);
            s.scroll = (f32::from(s.scroll) + by).clamp(0.0, far).ceil() as u16;
            b.settings = Some(s);
            drop(b);
            show_board();
            return;
        }
        let over = *OVER_MAP.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = over.filter(|_| b.map_rect().is_some()) {
            map::zoom(0.8f32.powf(f32::from(delta) / 120.0), at, false);
            return;
        }
        let by = f32::from(delta) / 120.0 * 90.0;
        if b.filter == Filter::Checklist {
            checklist_page::wheel(&mut b, by);
        } else {
            b.scroll -= by;
            b.settle(false);
        }
    }
    show_board();
}

/// The game window's messages while the page shows: the cursor shows as an
/// arrow, and the mouse is the page's (the title gets none of it).
// The window is the caller's own (its window procedure passes it on).
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn window_message(
    hwnd: *mut std::ffi::c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> Option<isize> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;
    if !board_open() {
        return None;
    }
    match message {
        wm::WM_SETCURSOR if (lparam & 0xFFFF) as u32 == wm::HTCLIENT => {
            // SAFETY: plain Win32 calls on the window's thread; a system cursor.
            unsafe { wm::SetCursor(wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW)) };
            Some(1)
        }
        wm::WM_MOUSEMOVE | wm::WM_LBUTTONDOWN => {
            if message == wm::WM_LBUTTONDOWN {
                note_mouse();
            } else if wparam & 1 == 0 {
                // (MK_LBUTTON: let go where the page did not see it.)
                map_let_go();
            }
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: the window this message is for.
            unsafe { wm::GetClientRect(hwnd, &mut r) };
            let (x, y) = (lparam as u16 as i16, (lparam >> 16) as u16 as i16);
            let nx = f32::from(x) / (r.right - r.left).max(1) as f32;
            let ny = f32::from(y) / (r.bottom - r.top).max(1) as f32;
            board_pointer(nx, ny, message == wm::WM_LBUTTONDOWN);
            Some(0)
        }
        wm::WM_CHAR => {
            board_char(wparam as u32);
            Some(0)
        }
        wm::WM_MOUSEWHEEL => {
            note_mouse();
            board_wheel((wparam >> 16) as u16 as i16);
            Some(0)
        }
        wm::WM_RBUTTONDOWN => {
            board().close();
            Some(0)
        }
        wm::WM_LBUTTONUP => {
            map_let_go();
            Some(0)
        }
        wm::WM_LBUTTONDBLCLK
        | wm::WM_RBUTTONUP
        | wm::WM_MBUTTONDOWN
        | wm::WM_MBUTTONUP
        | wm::WM_XBUTTONDOWN
        | wm::WM_XBUTTONUP => Some(0),
        _ => None,
    }
}

/// The mouse was used on the page: its prompts become the keyboard's.
fn note_mouse() {
    host().note_input(LastInput::KeyboardMouse);
    let changed = {
        let mut b = board();
        let changed = b.device != Device::Keys;
        b.device = Device::Keys;
        changed
    };
    if changed {
        show_board();
    }
}

/// When the pad's own button (Xbox, PS) was last seen held, in
/// milliseconds since [`clock`]'s start; 0: never.
static PAD_BUTTON_AT: AtomicU64 = AtomicU64::new(0);

fn clock() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
        + 1
}

/// A pad reader saw the pad's own button held (any pad, any reader).
pub fn pad_button_held() {
    PAD_BUTTON_AT.store(clock(), Ordering::Relaxed);
}

/// Whether the pad's own button is held now (seen within the last few
/// reads), when it is to show the page.
pub fn pad_button_down() -> bool {
    let at = PAD_BUTTON_AT.load(Ordering::Relaxed);
    if CAPTURING.load(Ordering::Relaxed) || QUIET_PAD.load(Ordering::Relaxed) {
        return false;
    }
    match config().pad_open {
        PadOpen::Off => false,
        PadOpen::Guide => at != 0 && clock().saturating_sub(at) < 60,
        PadOpen::Combo(_) => COMBO_DOWN.load(Ordering::Relaxed),
    }
}

// ------------------------------------------------------------ the gear

/// The gear's rows, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    // The groups' headings: bold words over their rows, never chosen.
    HeadControls,
    HeadLook,
    HeadSound,
    HeadGeneral,
    HeadData,
    Key,
    Pad,
    Position,
    Theme,
    Seconds,
    SoundStyle,
    Sound,
    Language,
    Checklist,
    Veil,
    Pause,
    Backup,
    Restore,
    Tutorial,
    HeadAbout,
    CreditsLoc,
    CreditsAi,
    SupportZ9ip,
    // The custom style's editor.
    Layout,
    Accent,
    Background,
    Effect,
    ListLook,
}

const EDIT_ROWS: [Row; 5] = [
    Row::Layout,
    Row::Accent,
    Row::Background,
    Row::Effect,
    Row::ListLook,
];

/// The rows the gear shows: its own, or the custom style's editor's.
fn rows_of(s: &Settings) -> &'static [Row] {
    if s.editor { &EDIT_ROWS } else { &ROWS }
}

/// Where the Theme row is among the gear's.
fn theme_row() -> usize {
    ROWS.iter().position(|&r| r == Row::Theme).unwrap_or(0)
}

const ROWS: [Row; 23] = [
    Row::HeadControls,
    Row::Key,
    Row::Pad,
    Row::HeadLook,
    Row::Theme,
    Row::Position,
    Row::Seconds,
    Row::HeadSound,
    Row::SoundStyle,
    Row::Sound,
    Row::HeadGeneral,
    Row::Language,
    Row::Checklist,
    Row::Veil,
    Row::Pause,
    Row::HeadData,
    Row::Backup,
    Row::Restore,
    Row::Tutorial,
    Row::HeadAbout,
    Row::CreditsLoc,
    Row::CreditsAi,
    Row::SupportZ9ip,
];

impl Row {
    /// A group's heading, not a setting.
    fn is_head(self) -> bool {
        matches!(
            self,
            Row::HeadControls
                | Row::HeadLook
                | Row::HeadSound
                | Row::HeadGeneral
                | Row::HeadData
                | Row::HeadAbout
        )
    }
}

/// `row` moved off a heading, on the way it went (`down`), or back the
/// other way at the end.
fn off_heads(rows: &[Row], row: usize, down: bool) -> usize {
    let row = row.min(rows.len() - 1);
    let on = |i: usize| !rows[i].is_head();
    let ahead = if down {
        (row..rows.len()).find(|&i| on(i))
    } else {
        (0..=row).rev().find(|&i| on(i))
    };
    ahead
        .or_else(|| {
            if down {
                (0..=row).rev().find(|&i| on(i))
            } else {
                (row..rows.len()).find(|&i| on(i))
            }
        })
        .unwrap_or(row)
}

/// How high a row is, how far the next one starts below it, and where the
/// first one is.
const ROW_TALL: f32 = 50.0;
const ROW_STEP: f32 = 54.0;
/// A group's heading takes less.
const HEAD_STEP: f32 = 40.0;

fn step_of(row: Row) -> f32 {
    if row.is_head() { HEAD_STEP } else { ROW_STEP }
}

/// How far down `rows`' row `i` starts, from the first.
fn row_top(rows: &[Row], i: usize) -> f32 {
    rows.iter().take(i).map(|&r| step_of(r)).sum()
}
const ROWS_TOP: f32 = 48.0;

/// The notices' times, as stepped through.
const SECONDS: [u32; 8] = [3, 4, 5, 6, 8, 10, 12, 15];

/// What the gear waits for, to set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Capture {
    /// A key, for the page's.
    Key,
    /// Buttons held together: `armed` once all are let go (what started
    /// it among them); `held` since `since`; waiting since `started`.
    Pad {
        armed: bool,
        held: u32,
        since: std::time::Instant,
        started: std::time::Instant,
    },
}

/// The gear's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Settings {
    row: usize,
    capture: Option<Capture>,
    /// The last key pressed for the page's was taken (a letter, the
    /// page's own).
    refused: bool,
    /// Restoring waits for a second press, until then.
    confirm: Option<std::time::Instant>,
    /// The row whose action was just done.
    done: Option<Row>,
    /// The custom style's editor shows (its rows, `EDIT_ROWS`).
    editor: bool,
    /// How far the rows are scrolled, where there is no room for them all.
    scroll: u16,
}

impl Default for Settings {
    /// On its first setting (past the first heading).
    fn default() -> Self {
        Settings {
            row: off_heads(&ROWS, 0, true),
            capture: None,
            refused: false,
            confirm: None,
            done: None,
            editor: false,
            scroll: 0,
        }
    }
}

impl Settings {
    /// The furthest they scroll, `view` of them seen.
    fn furthest(&self, view: f32) -> f32 {
        let rows = rows_of(self);
        let all = ROWS_TOP + row_top(rows, rows.len());
        (all - view).max(0.0)
    }

    /// The chosen row is in sight.
    fn follow(&mut self, view: f32) {
        let rows = rows_of(self);
        let low = ROWS_TOP + row_top(rows, self.row) + ROW_STEP - view;
        // (Its group's heading with it, when it is the group's first.)
        let first = self.row.checked_sub(1).filter(|&i| rows[i].is_head());
        let top = row_top(rows, first.unwrap_or(self.row));
        let scroll = f32::from(self.scroll).clamp(low.min(top), top);
        self.scroll = scroll.clamp(0.0, self.furthest(view)).ceil() as u16;
    }
}

/// The gear waits for a key or the pad: the keys are the gear's
/// (`key_captured`), and nothing shows or hides the page.
static CAPTURING: AtomicBool = AtomicBool::new(false);
/// The pad's buttons that show the page are held (`PadOpen::Combo`).
static COMBO_DOWN: AtomicBool = AtomicBool::new(false);
/// What was just set on the pad is still held: nothing on the pad shows
/// or hides the page until all is let go.
static QUIET_PAD: AtomicBool = AtomicBool::new(false);
/// When the pad's wait was last painted (`clock`).
static PAD_PAINTED: AtomicU64 = AtomicU64::new(0);
/// How long buttons are held to be taken.
const HOLD: Duration = Duration::from_millis(1000);
/// How long the gear waits for the pad with nothing held.
const WAIT: Duration = Duration::from_secs(10);

/// Whether the keys are the gear's now (the host gives them to
/// `key_captured`, and not to the title).
pub fn capturing_key() -> bool {
    CAPTURING.load(Ordering::Relaxed)
}

/// Whether a key may show the page: not the page's own keys, not a letter
/// or digit (they type into the search), not a modifier; and one the
/// settings' file can name.
fn key_free(vk: u8, mods: u8) -> bool {
    if mods != 0 {
        // Held with Ctrl, Shift or Alt any key will do, but a modifier, the
        // Windows keys, and what Windows keeps (Alt+Tab, Alt+F4, Ctrl+Esc).
        let windows = (mods & MOD_ALT != 0 && matches!(vk, 0x09 | 0x73 | 0x1B | 0x20))
            || (mods & MOD_CTRL != 0 && vk == 0x1B);
        return !is_modifier(vk)
            && !windows
            && !matches!(vk, 0x5B..=0x5D)
            && host().key(&host().key_name(vk)) == Some(vk);
    }
    let taken = matches!(
        vk,
        0x08 | 0x09 | 0x0D | 0x10..=0x12 | 0x14 | 0x1B | 0x20..=0x22 | 0x25..=0x28 | 0x2E
            | 0x30..=0x39 | 0x41..=0x5A | 0x5B..=0x5D | 0xA0..=0xA5
    );
    !taken && host().key(&host().key_name(vk)) == Some(vk)
}

/// Shift, Ctrl, Alt, Windows, Caps Lock: passed over while a key is
/// waited for.
fn is_modifier(vk: u8) -> bool {
    matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// The gear's wait is over: what is held stays quiet until let go.
fn end_capture(b: &mut Board) {
    if let Some(s) = b.settings.as_mut() {
        s.capture = None;
    }
    CAPTURING.store(false, Ordering::Relaxed);
    b.held = u32::MAX;
}

/// A key went down while the gear waits (`capturing_key`): Escape stops
/// waiting; for the page's key, a free one is set.
pub fn key_captured(vk: u8, mods: u8) {
    {
        let mut b = board();
        let Some(mut s) = b.settings else {
            return;
        };
        let Some(capture) = s.capture else {
            return;
        };
        if vk == 0x1B && mods == 0 {
            s.refused = false;
            b.settings = Some(s);
            end_capture(&mut b);
        } else if capture == Capture::Key {
            if is_modifier(vk) {
                return;
            }
            if !key_free(vk, mods) {
                s.refused = true;
                b.settings = Some(s);
            } else {
                s.refused = false;
                b.settings = Some(s);
                end_capture(&mut b);
                change_config(
                    |c| {
                        c.key = Some(vk);
                        c.key_mods = mods;
                    },
                    "key",
                    &key_text(vk, mods),
                );
            }
        } else {
            return;
        }
    }
    show_board();
}

/// The pad's buttons now (`PAD_*`, XInput's with the triggers), from the
/// host at each read of the pad: for buttons held together that show the
/// page, and for the gear waiting for them.
pub fn pad_buttons(buttons: u32) {
    if buttons == 0 {
        QUIET_PAD.store(false, Ordering::Relaxed);
    }
    let combo = match config().pad_open {
        PadOpen::Combo(bits) => bits,
        _ => 0,
    };
    COMBO_DOWN.store(combo != 0 && buttons & combo == combo, Ordering::Relaxed);
    if !CAPTURING.load(Ordering::Relaxed) {
        return;
    }
    let now = std::time::Instant::now();
    {
        let mut b = board();
        let Some(mut s) = b.settings else {
            return;
        };
        let Some(Capture::Pad {
            mut armed,
            mut held,
            mut since,
            started,
        }) = s.capture
        else {
            return;
        };
        let mut set = None;
        let mut paint = false;
        if !armed {
            armed = buttons == 0;
        } else if buttons & PAD_GUIDE != 0 {
            set = Some(PadOpen::Guide);
        } else if buttons != held {
            // One button pressed and let go: no, thanks.
            if buttons == 0 && held.count_ones() == 1 {
                s.capture = None;
            }
            held = buttons;
            since = now;
            paint = true;
        } else if held.count_ones() >= 2 && now >= since + HOLD {
            set = Some(PadOpen::Combo(held));
        } else if held.count_ones() >= 2 {
            // The hold's bar fills.
            let at = clock();
            paint = at.saturating_sub(PAD_PAINTED.load(Ordering::Relaxed)) >= 100;
        } else if held == 0 && now >= started + WAIT {
            s.capture = None;
        }
        if s.capture.is_some() && set.is_none() {
            s.capture = Some(Capture::Pad {
                armed,
                held,
                since,
                started,
            });
            b.settings = Some(s);
            if !paint {
                return;
            }
        } else {
            b.settings = Some(s);
            end_capture(&mut b);
            if let Some(open) = set {
                QUIET_PAD.store(true, Ordering::Relaxed);
                let value = match open {
                    PadOpen::Combo(bits) => combo_text(bits),
                    PadOpen::Guide => "on".to_owned(),
                    PadOpen::Off => "off".to_owned(),
                };
                change_config(|c| c.pad_open = open, "pad_button", &value);
            }
        }
    }
    PAD_PAINTED.store(clock(), Ordering::Relaxed);
    show_board();
}

/// The gear's page's input (moves, confirming, going back).
fn settings_input(b: &mut Board, acts: u32, pressed: u32) {
    let Some(mut s) = b.settings else {
        return;
    };
    match s.capture {
        // The pad's buttons are what is waited for (`pad_buttons`).
        Some(Capture::Pad { .. }) => return,
        Some(Capture::Key) => {
            if pressed & NAV_BACK != 0 {
                s.refused = false;
                b.settings = Some(s);
                end_capture(b);
            }
            return;
        }
        None => {}
    }
    // Back from the editor: to the gear's Theme row.
    if s.editor && pressed & NAV_BACK != 0 {
        s.editor = false;
        s.row = theme_row();
        s.follow(b.layout().view);
        b.settings = Some(s);
        return;
    }
    if pressed & (NAV_BACK | NAV_MENU | NAV_GEAR) != 0 {
        b.settings = None;
        return;
    }
    // The tabs around the gear: R1 the first, L1 the last.
    if pressed & (NAV_FILTER | NAV_FILTER_BACK) != 0 {
        b.settings = None;
        let to = if pressed & NAV_FILTER != 0 {
            Filter::All
        } else {
            Filter::Map
        };
        b.narrow(to);
        return;
    }
    if acts & (NAV_UP | NAV_DOWN) != 0 {
        s.confirm = None;
        s.done = None;
    }
    let rows = rows_of(&s);
    if acts & NAV_UP != 0 {
        s.row = off_heads(rows, s.row.saturating_sub(1), false);
    }
    if acts & NAV_DOWN != 0 {
        s.row = off_heads(rows, (s.row + 1).min(rows.len() - 1), true);
    }
    s.row = off_heads(rows, s.row, true);
    s.follow(b.layout().view);
    let row = rows[s.row.min(rows.len() - 1)];
    b.settings = Some(s);
    if pressed & NAV_SEARCH != 0 {
        if row == Row::Theme && config().custom {
            open_editor(b);
        } else {
            settings_default(row);
        }
    } else if pressed & NAV_CONFIRM != 0 {
        settings_choose(b);
    } else if acts & (NAV_LEFT | NAV_RIGHT) != 0 {
        settings_step(row, acts & NAV_RIGHT != 0);
        row_changed(b, row);
    }
}

/// The list again after a row's setting it is made from.
fn row_changed(b: &mut Board, row: Row) {
    if row == Row::Checklist && b.filter == Filter::Checklist {
        checklist::read(config(), false);
    }
    if matches!(row, Row::Language | Row::Checklist | Row::Veil) {
        b.refresh();
        b.settle(true);
    }
}

/// The chosen row: waits for a key or the pad, or steps on.
fn settings_choose(b: &mut Board) {
    let Some(mut s) = b.settings else {
        return;
    };
    let now = std::time::Instant::now();
    s.refused = false;
    s.capture = match rows_of(&s)[s.row.min(rows_of(&s).len() - 1)] {
        Row::Key => Some(Capture::Key),
        Row::Pad => Some(Capture::Pad {
            armed: false,
            held: 0,
            since: now,
            started: now,
        }),
        Row::Tutorial => {
            welcome::open(b, true);
            return;
        }
        Row::Backup => {
            s.done = back_up().map(|_| Row::Backup);
            None
        }
        Row::Restore => {
            let armed = s
                .confirm
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5));
            if armed {
                s.confirm = None;
                s.done = restore_newest().then_some(Row::Restore);
                b.refresh();
            } else if !backups().is_empty() {
                s.confirm = Some(now);
                s.done = None;
            }
            None
        }
        row => {
            settings_step(row, true);
            row_changed(b, row);
            None
        }
    };
    CAPTURING.store(s.capture.is_some(), Ordering::Relaxed);
    b.settings = Some(s);
}

/// The places of the notices, as stepped through: clockwise from the top.
/// The places in the order the gear steps through them, by
/// `Config::position`: the corners, then the middles.
const POSITIONS: [u8; 6] = [0, 3, 4, 5, 1, 2];
const POSITION_NAMES: [&str; 6] = [
    "top-right",
    "top",
    "bottom",
    "bottom-right",
    "top-left",
    "bottom-left",
];

/// `rgb` as the settings' file has it.
fn hex_text([r, g, b]: paint::Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// The look has its own accent again, none of the settings' over it.
fn no_accent() {
    if config().accent != DEFAULT_ACCENT {
        let value = hex_text(DEFAULT_ACCENT);
        change_config(|c| c.accent = DEFAULT_ACCENT, "accent", &value);
    }
}

/// The style `name` chosen: one of the five, "custom" or a theme file's.
fn choose_theme(name: &str) {
    if name == "custom" {
        change_config(
            |c| {
                c.custom = true;
                c.custom_theme = None;
                c.theme = c.custom_layout;
            },
            "popup_theme",
            "custom",
        );
        return;
    }
    let chosen = match NoticeTheme::parse(name) {
        Some(t) => Some((t, None)),
        None => theme_file(name).map(|(base, _)| (base, Some(name.to_owned()))),
    };
    if let Some((theme, custom)) = chosen {
        change_config(
            |c| {
                c.theme = theme;
                c.custom = false;
                c.custom_theme = custom;
            },
            "popup_theme",
            name,
        );
    }
}
/// A row's setting, the next one (or the one before).
fn settings_step(row: Row, forward: bool) {
    let c = config();
    match row {
        Row::Key => {}
        Row::Pad => {
            let next = match c.pad_open {
                PadOpen::Off => PadOpen::Guide,
                _ => PadOpen::Off,
            };
            let value = if next == PadOpen::Off { "off" } else { "on" };
            change_config(|c| c.pad_open = next, "pad_button", value);
        }
        Row::Position => {
            let at = POSITIONS.iter().position(|&p| p == c.position).unwrap_or(0);
            let n = POSITIONS.len();
            let next = POSITIONS[(at + if forward { 1 } else { n - 1 }) % n];
            change_config(
                |c| c.position = next,
                "popup_position",
                POSITION_NAMES[usize::from(next)],
            );
            sample_notice();
        }
        Row::Theme => {
            // The five, the custom one, then the theme files.
            let mut all: Vec<String> = NoticeTheme::ALL
                .iter()
                .map(|t| t.name().to_owned())
                .collect();
            all.push("custom".to_owned());
            all.extend(theme_files());
            let now = if c.custom {
                "custom".to_owned()
            } else {
                c.custom_theme
                    .clone()
                    .unwrap_or_else(|| c.theme.name().to_owned())
            };
            let at = all.iter().position(|n| *n == now).unwrap_or(0);
            let next = all[(at + if forward { 1 } else { all.len() - 1 }) % all.len()].clone();
            choose_theme(&next);
        }
        Row::Backup | Row::Restore | Row::Tutorial | Row::CreditsLoc | Row::CreditsAi | Row::SupportZ9ip => {}
        Row::Checklist => {
            let all = checklist::Source::ALL;
            let at = all.iter().position(|&s| s == c.checklist).unwrap_or(0);
            let next = all[(at + if forward { 1 } else { all.len() - 1 }) % all.len()];
            change_config(|c| c.checklist = next, "checklist", next.name());
        }
        Row::Veil => {
            let next = !c.veil;
            let value = if next { "on" } else { "off" };
            change_config(|c| c.veil = next, "hide_missions", value);
        }
        Row::Pause => {
            let next = !c.pause;
            let value = if next { "on" } else { "off" };
            change_config(|c| c.pause = next, "pause_game", value);
        }
        Row::Layout => {
            let all = NoticeTheme::ALL;
            let at = all.iter().position(|&t| t == c.custom_layout).unwrap_or(0);
            let next = all[(at + if forward { 1 } else { all.len() - 1 }) % all.len()];
            change_config(
                |c| {
                    c.custom_layout = next;
                    if c.custom {
                        c.theme = next;
                    }
                },
                "custom_layout",
                next.name(),
            );
        }
        Row::Accent => {
            let all = ACCENT_CHOICES;
            let next = match all.iter().position(|&a| a == c.custom_accent) {
                Some(at) => all[(at + if forward { 1 } else { all.len() - 1 }) % all.len()],
                None => all[0],
            };
            change_config(|c| c.custom_accent = next, "custom_accent", &hex_text(next));
            no_accent();
        }
        Row::Background => {
            let n = BACKGROUNDS.len();
            let at = usize::from(c.custom_background).min(n - 1);
            let next = (at + if forward { 1 } else { n - 1 }) % n;
            change_config(
                |c| c.custom_background = next as u8,
                "custom_background",
                BACKGROUNDS[next].0,
            );
        }
        Row::Effect => {
            let n = EFFECT_NAMES.len();
            let at = usize::from(c.custom_effect).min(n - 1);
            let next = (at + if forward { 1 } else { n - 1 }) % n;
            change_config(
                |c| c.custom_effect = next as u8,
                "custom_effect",
                EFFECT_NAMES[next],
            );
        }
        Row::ListLook => {
            let next = !c.custom_list;
            change_config(
                |c| c.custom_list = next,
                "custom_list",
                if next { "on" } else { "off" },
            );
        }
        Row::Language => {
            // The game's, Windows', then each one.
            let mut all = vec![
                (LangFrom::Game, game_lang()),
                (LangFrom::Windows, windows_lang()),
            ];
            all.extend(Lang::ALL.iter().map(|&l| (LangFrom::Chosen, l)));
            let at = all
                .iter()
                .position(|&(from, l)| {
                    from == c.lang_from && (from != LangFrom::Chosen || l == c.lang)
                })
                .unwrap_or(0);
            let n = all.len();
            let (from, lang) = all[(at + if forward { 1 } else { n - 1 }) % n];
            let value = match from {
                LangFrom::Game => "auto",
                LangFrom::Windows => "windows",
                LangFrom::Chosen => lang.code(),
            };
            change_config(
                |c| {
                    c.lang = lang;
                    c.lang_from = from;
                },
                "language",
                value,
            );
        }
        Row::Seconds => {
            let at = SECONDS
                .iter()
                .position(|&n| n >= c.seconds)
                .unwrap_or(SECONDS.len() - 1);
            let at = if forward {
                (at + 1).min(SECONDS.len() - 1)
            } else {
                at.saturating_sub(1)
            };
            let n = SECONDS[at];
            change_config(|c| c.seconds = n, "popup_seconds", &n.to_string());
        }
        Row::Sound => {
            // Off, then 10% to 100%.
            let now = if c.sound {
                c.volume.div_ceil(10) * 10
            } else {
                0
            };
            let next = if forward {
                (now + 10).min(100)
            } else {
                now.saturating_sub(10)
            };
            if next == 0 {
                change_config(|c| c.sound = false, "sound", "off");
            } else {
                change_config(
                    |c| {
                        c.sound = true;
                        c.volume = next;
                    },
                    "volume",
                    &next.to_string(),
                );
                if !c.sound {
                    change_config(|_| {}, "sound", "on");
                }
                play_sound(Tone::Normal);
            }
        }
        Row::SoundStyle => {
            let all = SoundStyle::ALL;
            let at = all.iter().position(|&s| s == c.sound_style).unwrap_or(0);
            let next = all[(at + if forward { 1 } else { all.len() - 1 }) % all.len()];
            change_config(|c| c.sound_style = next, "sound_style", next.name());
            // Heard as it is chosen, whatever the volume row says.
            if c.sound {
                play_sound(Tone::Normal);
            }
        }
        Row::HeadControls
        | Row::HeadLook
        | Row::HeadSound
        | Row::HeadGeneral
        | Row::HeadData
        | Row::HeadAbout
        | Row::CreditsLoc
        | Row::CreditsAi
        | Row::SupportZ9ip => {}
    }
}

/// Whether a sample notice is showing, and how many were asked for.
static SAMPLING: AtomicBool = AtomicBool::new(false);
static SAMPLES: AtomicU64 = AtomicU64::new(0);

/// A short notice as the settings now show one (the first achievement,
/// no sound), so a style or a place can be seen as it is chosen. One at a
/// time: the next takes the place of the one showing, and none stays when
/// the settings are left.
fn sample_notice() {
    SAMPLES.fetch_add(1, Ordering::AcqRel);
    if SAMPLING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let mut was = None;
        loop {
            let mut config = config().clone();
            config.seconds = 2;
            let asked = SAMPLES.load(Ordering::Acquire);
            let place = Some(config.position);
            let until = || {
                if SAMPLES.load(Ordering::Acquire) != asked {
                    Stay::Gone
                } else if !board_open() || board().settings.is_none() {
                    Stay::Leave
                } else {
                    Stay::On
                }
            };
            // (Another style in the same place is there at once.)
            let slide = was != place;
            notice(sample_data(config), false, slide, &until);
            was = place;
            if SAMPLES.load(Ordering::Acquire) != asked {
                continue;
            }
            SAMPLING.store(false, Ordering::Release);
            // (One asked for right before that is this thread's still,
            // unless another has taken it.)
            if SAMPLES.load(Ordering::Acquire) == asked || SAMPLING.swap(true, Ordering::AcqRel) {
                return;
            }
        }
    });
}

/// The sample notice's, in `config`'s look.
fn sample_data(config: Config) -> NoticeData {
    let entry = names().get(&1).cloned().or_else(|| {
        Some(Entry {
            name: words(config.lang).unlocked.into(),
            ..Entry::default()
        })
    });
    NoticeData {
        notice: Notice::One(1),
        config,
        done: 1,
        entry,
        icon: None,
        platinum: false,
    }
}

/// Where the gear's button and rows are, in the page's units at 1080 rows
/// (as last painted): the button's left and right, the rows' tops and
/// bottoms.
static GEAR_SPOT: Mutex<(f32, f32)> = Mutex::new((0.0, 0.0));
static ROW_SPOTS: Mutex<Vec<(f32, f32)>> = Mutex::new(Vec::new());
/// Across the page, by row: its back arrow and its Default button, if it
/// has them.
type Span = Option<(f32, f32)>;
static ROW_PARTS: Mutex<Vec<(Span, Span)>> = Mutex::new(Vec::new());

/// Whether a row's setting is stepped through (it has arrows).
fn stepped_row(row: Row) -> bool {
    matches!(
        row,
        Row::Pad
            | Row::Position
            | Row::Theme
            | Row::Seconds
            | Row::SoundStyle
            | Row::Sound
            | Row::Language
            | Row::Checklist
            | Row::Veil
            | Row::Pause
            | Row::Layout
            | Row::Accent
            | Row::Background
            | Row::Effect
            | Row::ListLook
    )
}

/// The indices of the choose prompt's glyphs that `pressed` shows pressed:
/// the arrow keys' each, the d-pad's one.
fn choose_pressed(pressed: Option<Press>, choose: &[Glyph]) -> Vec<usize> {
    let keys = choose.len() > 1;
    match pressed {
        Some(Press::Up) => vec![0],
        Some(Press::Down) => vec![usize::from(keys)],
        Some(Press::Left | Press::Right) if !keys => vec![0],
        _ => Vec::new(),
    }
}

/// The custom style's editor, in place of the gear's rows.
fn open_editor(b: &mut Board) {
    if let Some(mut s) = b.settings {
        s.editor = true;
        s.row = 0;
        s.scroll = 0;
        s.confirm = None;
        s.done = None;
        b.settings = Some(s);
    }
}

/// A row's default back: the Key row's key, the Pad row's button.
fn settings_default(row: Row) {
    match row {
        Row::Key => {
            let key = host().default_key();
            change_config(
                |c| {
                    c.key = Some(key);
                    c.key_mods = 0;
                },
                "key",
                &key_text(key, 0),
            );
        }
        Row::Pad => change_config(|c| c.pad_open = PadOpen::Guide, "pad_button", "on"),
        _ => {}
    }
}

/// A click or a move of the mouse on the gear's page (`x`, `y` in the
/// page's units): a row is chosen, a click starts what a confirm does; a
/// click stops a wait. Whether it is to be shown again.
fn settings_pointer(b: &mut Board, x: f32, y: f32, click: bool, right: f32) -> bool {
    let Some(mut s) = b.settings else {
        return false;
    };
    if s.capture.is_some() {
        if click {
            s.refused = false;
            b.settings = Some(s);
            end_capture(b);
        }
        return click;
    }
    let rows = rows_of(&s);
    let hit = ROW_SPOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .position(|&(top, bottom)| (top..bottom).contains(&y) && (PAD..right).contains(&x));
    let Some(i) = hit else {
        return false;
    };
    if rows.get(i).is_some_and(|r| r.is_head()) {
        return false;
    }
    let moved = s.row != i;
    if moved {
        s.confirm = None;
        s.done = None;
    }
    s.row = i;
    b.settings = Some(s);
    if click {
        let (back, default) = ROW_PARTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(i)
            .copied()
            .unwrap_or_default();
        let row = rows.get(i).copied().unwrap_or(Row::Key);
        if default.is_some_and(|(x0, x1)| (x0..x1).contains(&x)) {
            press(b, Press::Search);
            if row == Row::Theme {
                open_editor(b);
            } else {
                settings_default(row);
            }
        } else if back.is_some_and(|(x0, x1)| (x0..x1).contains(&x)) {
            // The back arrow: a step back.
            press(b, Press::Left);
            settings_step(row, false);
            row_changed(b, row);
        } else {
            press(
                b,
                if stepped_row(row) {
                    Press::Right
                } else {
                    Press::Confirm
                },
            );
            settings_choose(b);
        }
    }
    moved || click
}

/// A pad's button, as drawn: `playstation`'s names on PlayStation's pads.
fn pad_glyph(bit: u32, playstation: bool) -> Glyph {
    let face = |letter, rgb| Glyph::Face(letter, rgb);
    match (bit, playstation) {
        (0x1000, false) => face('A', [0x6c, 0xc2, 0x3a]),
        (0x2000, false) => face('B', [0xf0, 0x4c, 0x3e]),
        (0x4000, false) => face('X', [0x3c, 0x8c, 0xf0]),
        (0x8000, false) => face('Y', [0xf5, 0xc5, 0x18]),
        (0x1000, true) => Glyph::Cross,
        (0x2000, true) => Glyph::Circle,
        (0x4000, true) => Glyph::Square,
        (0x8000, true) => Glyph::Triangle,
        (PAD_UP, _) => Glyph::Shoulder("↑"),
        (PAD_DOWN, _) => Glyph::Shoulder("↓"),
        (PAD_LEFT, _) => Glyph::Shoulder("←"),
        (PAD_RIGHT, _) => Glyph::Shoulder("→"),
        (0x10, false) => Glyph::Shoulder("MENU"),
        (0x10, true) => Glyph::Shoulder("OPTIONS"),
        (0x20, false) => Glyph::Shoulder("VIEW"),
        (0x20, true) => Glyph::Shoulder("CREATE"),
        _ => {
            let (_, names, ps) = PAD_NAMES
                .iter()
                .find(|(b, _, _)| *b == bit)
                .copied()
                .unwrap_or((0, &["?"], "?"));
            Glyph::Shoulder(if playstation { ps } else { names[0] })
        }
    }
}

/// Draws the gear: teeth round a ring.
fn gear(c: &mut paint::Canvas, cx: f32, cy: f32, r: f32, rgb: paint::Rgb, under: paint::Rgb) {
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let (dx, dy) = (a.cos(), a.sin());
        c.line(
            (cx + dx * r * 0.55, cy + dy * r * 0.55),
            (cx + dx * r, cy + dy * r),
            r * 0.38,
            rgb,
        );
    }
    c.disc(cx, cy, r * 0.74, rgb);
    c.disc(cx, cy, r * 0.32, under);
}

/// Draws `glyphs` with `between` (" + ") between them, ending at `right`.
fn glyphs_right(
    c: &mut paint::Canvas,
    glyphs: &[Glyph],
    between: &str,
    right: f32,
    cy: f32,
    k: f32,
) -> Option<f32> {
    let f = paint::font(17.0 * k, 600);
    let mut scratch = paint::Canvas::new(1, 1)?;
    let gap = c.width(between, f);
    let widths: Vec<f32> = glyphs
        .iter()
        .map(|g| glyph(&mut scratch, g, -1000.0, -1000.0, k))
        .collect();
    let all = widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32;
    let mut x = right - all;
    let left = x;
    for (i, (g, w)) in glyphs.iter().zip(&widths).enumerate() {
        if i > 0 {
            c.text(x, cy - 14.0 * k, between, f, pal().muted);
            x += gap;
        }
        glyph(c, g, x, cy, k);
        x += w;
    }
    Some(left)
}

/// The gear's page's prompts, and the page finished.
fn settings_footer(
    mut c: paint::Canvas,
    d: &BoardData,
    s: &Settings,
    bw: f32,
    bh: f32,
    pad: f32,
    k: f32,
) -> Option<Image> {
    let words = words(d.config.lang);
    let foot_y = bh - 31.0 * k;
    let Prompts {
        choose,
        confirm,
        back,
        search,
        ..
    } = glyphs(d.device, &d.config);
    match s.capture {
        Some(_) => {
            // Escape stops a wait (and on the pad: one button alone).
            let esc = if d.device == Device::Keys || matches!(s.capture, Some(Capture::Pad { .. }))
            {
                vec![Glyph::Key("Esc".into())]
            } else {
                back[..1].to_vec()
            };
            prompt(&mut c, &esc, words.cancel, pad, foot_y, k, pal().muted);
        }
        None => {
            let all = |what: Press, glyphs: &[Glyph]| -> Vec<usize> {
                if d.pressed == Some(what) {
                    (0..glyphs.len()).collect()
                } else {
                    Vec::new()
                }
            };
            let mut x = pressed_prompt(
                &mut c,
                &choose,
                words.choose,
                pad,
                foot_y,
                k,
                pal().muted,
                &choose_pressed(d.pressed, &choose),
            ) + 34.0 * k;
            x = pressed_prompt(
                &mut c,
                &confirm,
                words.change,
                x,
                foot_y,
                k,
                pal().muted,
                &all(Press::Confirm, &confirm),
            ) + 34.0 * k;
            let row = d
                .settings
                .map_or(Row::Key, |s| rows_of(&s)[s.row.min(rows_of(&s).len() - 1)]);
            let y_does = match row {
                Row::Key | Row::Pad => Some(words.default),
                Row::Theme if d.config.custom => Some(words.edit),
                _ => None,
            };
            if let Some(word) = y_does
                && !search.is_empty()
            {
                let label = word.to_lowercase();
                x = pressed_prompt(
                    &mut c,
                    &search,
                    &label,
                    x,
                    foot_y,
                    k,
                    pal().muted,
                    &all(Press::Search, &search),
                ) + 34.0 * k;
            }
            pressed_prompt(
                &mut c,
                &back[..1],
                words.back,
                x,
                foot_y,
                k,
                pal().muted,
                &all(Press::Back, &back[..1]),
            );
        }
    }
    let (iw, ih) = (bw as u32, bh as u32);
    Some(Image {
        width: iw,
        height: ih,
        pixels: c.finish(),
        mask: Some(rounded_mask(iw, ih, 18.0 * k)),
    })
}

/// The value of the Key or the Pad row, ending at `right` on the height `cy`:
/// what opens the page, or (it `waits`) what is pressed for it. Where it
/// starts; `under` is what it is drawn on.
#[allow(clippy::too_many_arguments)]
fn key_or_pad(
    c: &mut paint::Canvas,
    d: &BoardData,
    s: &Settings,
    row: Row,
    waits: bool,
    under: paint::Rgb,
    (right, cy): (f32, f32),
    k: f32,
) -> Option<f32> {
    let words = words(d.config.lang);
    let accent = accent_of(&d.config);
    let playstation = d.device == Device::PlayStation;
    let named = |bits: u32| -> Vec<Glyph> {
        (PAD_NAMES.iter())
            .filter(|(bit, _, _)| bits & bit != 0)
            .map(|(bit, _, _)| pad_glyph(*bit, playstation))
            .collect()
    };
    let mut text = |t: &str, rgb| {
        // (The row's name is to have its room.)
        let mut px = 18.0;
        while px > 13.0 && c.width(t, paint::font(px * k, 600)) > right * 0.62 {
            px -= 0.5;
        }
        let f = paint::font(px * k, 600);
        c.text_right(right, cy - 13.5 * k, t, f, rgb);
        Some(right - c.width(t, f))
    };
    match (row, s.capture.filter(|_| waits)) {
        (_, Some(Capture::Key)) if s.refused => text(words.key_taken, [0xff, 0x8a, 0x80]),
        (_, Some(Capture::Key)) => text(words.press_key, accent),
        (_, Some(Capture::Pad { held: 0, .. })) => text(words.hold_pad, accent),
        (_, Some(Capture::Pad { held, since, .. })) => {
            let left = glyphs_right(c, &named(held), " + ", right, cy - 8.0 * k, k)?;
            // The hold, filling.
            let part = if held.count_ones() >= 2 {
                (since.elapsed().as_secs_f32() / HOLD.as_secs_f32()).min(1.0)
            } else {
                0.0
            };
            let (x0, y, t) = (left.min(right - 120.0 * k), cy + 16.0 * k, 5.0 * k);
            c.rounded(x0, y, right, y + t, t / 2.0, pal().track);
            if part > 0.0 {
                let end = x0 + (right - x0) * part;
                c.rounded(x0, y, end, y + t, t / 2.0, accent);
            }
            Some(x0)
        }
        (Row::Key, None) => match d.config.key {
            Some(key) => {
                let glyphs: Vec<Glyph> = MOD_NAMES
                    .iter()
                    .filter(|(bit, _)| d.config.key_mods & bit != 0)
                    .map(|(_, name)| Glyph::Key((*name).into()))
                    .chain([Glyph::Key(host().key_name(key))])
                    .collect();
                glyphs_right(c, &glyphs, " + ", right, cy, k)
            }
            None => text(words.off, pal().white),
        },
        (_, None) => match d.config.pad_open {
            PadOpen::Combo(bits) => glyphs_right(c, &named(bits), " + ", right, cy, k),
            PadOpen::Off => text(words.off, pal().white),
            PadOpen::Guide => Some(welcome::pads(c, right, cy, k, accent, under)),
        },
    }
}

/// The gear's page, in place of the list: its rows on `c` (the list's
/// room, `w` by `h`, at `top` of the page).
fn paint_settings(
    c: &mut paint::Canvas,
    d: &BoardData,
    s: &Settings,
    top: f32,
    k: f32,
) -> Option<()> {
    let words = words(d.config.lang);
    let accent = accent_of(&d.config);
    let w = c.w as f32;
    let view = c.h as f32 / k;
    let scroll = f32::from(s.scroll).min(s.furthest(view)) * k;
    c.text(
        4.0 * k,
        16.0 * k - scroll,
        &if s.editor {
            words.custom_title.to_uppercase()
        } else {
            words.settings.to_uppercase()
        },
        paint::font(15.0 * k, 600),
        pal().muted,
    );
    let (row_h, gap) = (ROW_TALL * k, (ROW_STEP - ROW_TALL) * k);
    let name_f = paint::font(20.0 * k, 600);
    let detail_f = paint::font(16.0 * k, 400);
    let value_f = paint::font(18.0 * k, 600);
    let mut y = ROWS_TOP * k - scroll;
    let mut spots = Vec::new();
    let mut parts = Vec::new();
    for (i, row) in rows_of(s).iter().enumerate() {
        if row.is_head() {
            // A group's heading: its word in bold, low in its room, so it
            // sits over the rows it heads.
            let key = match row {
                Row::HeadControls => "@head_controls",
                Row::HeadLook => "@head_look",
                Row::HeadSound => "@head_sound",
                Row::HeadGeneral => "@head_general",
                Row::HeadData => "@head_data",
                _ => "@head_about",
            };
            let t = checklist::word(d.config.lang, key).to_uppercase();
            let head_h = HEAD_STEP * k - gap;
            let font = paint::font(17.0 * k, 700);
            c.text(4.0 * k, y + head_h - 28.0 * k, &t, font, accent);
            parts.push((None, None));
            let seen = |y: f32| (top + y.clamp(0.0, c.h as f32)) / k;
            spots.push((seen(y), seen(y + head_h)));
            y += HEAD_STEP * k;
            continue;
        }
        let chosen = i == s.row;
        let waiting = chosen && s.capture.is_some();
        let bg = if chosen {
            paint::mix(pal().card, pal().white, 0.07)
        } else {
            pal().card
        };
        if chosen {
            c.rounded(0.0, y, w, y + row_h, 9.0 * k, accent);
            c.rounded(
                3.0 * k,
                y + 3.0 * k,
                w - 3.0 * k,
                y + row_h - 3.0 * k,
                7.0 * k,
                bg,
            );
        } else {
            c.rounded(0.0, y, w, y + row_h, 9.0 * k, bg);
        }
        let (name, detail) = match row {
            Row::Key => (words.set_key, words.set_key_detail),
            Row::Pad => (words.set_pad, checklist::word(d.config.lang, "@w_pad")),
            Row::Position => (words.set_position, words.set_position_detail),
            Row::Theme => (words.set_theme, words.set_theme_detail),
            Row::Seconds => (words.set_seconds, words.set_seconds_detail),
            Row::SoundStyle => checklist::text(d.config.lang, "@sound_style"),
            Row::Sound => (words.set_sound, words.set_sound_detail),
            Row::HeadControls
            | Row::HeadLook
            | Row::HeadSound
            | Row::HeadGeneral
            | Row::HeadData
            | Row::HeadAbout => ("", ""),
            Row::Language => (words.set_lang, words.set_lang_detail),
            Row::Checklist => checklist::text(d.config.lang, "@set"),
            Row::Veil => checklist::text(d.config.lang, "@veil"),
            Row::Pause => checklist::text(d.config.lang, "@pause"),
            Row::Backup => (words.set_backup, words.set_backup_detail),
            Row::Restore => (words.set_restore, words.set_restore_detail),
            Row::Tutorial => checklist::text(d.config.lang, "@tutorial"),
            Row::CreditsLoc => checklist::text(d.config.lang, "@credits_loc"),
            Row::CreditsAi => checklist::text(d.config.lang, "@credits_ai"),
            Row::SupportZ9ip => checklist::text(d.config.lang, "@support_z9ip"),
            Row::Layout => (words.set_layout, words.set_layout_detail),
            Row::Accent => (words.set_accent, words.set_accent_detail),
            Row::Background => (words.set_background, words.set_background_detail),
            Row::Effect => (words.set_effect, words.set_effect_detail),
            Row::ListLook => (words.set_list_look, words.set_list_look_detail),
        };
        let detail = match (row, s.capture) {
            (Row::Pad, Some(Capture::Pad { .. })) if waiting => words.pad_cancel,
            _ => detail,
        };
        c.text(22.0 * k, y, name, name_f, pal().white);
        c.text(22.0 * k, y + 25.5 * k, detail, detail_f, pal().muted);
        let right = w - 24.0 * k;
        let cy = y + row_h / 2.0;
        // What can be stepped through shows its arrows.
        let stepped = stepped_row(*row) && !waiting;
        // What shows pressed on this row (it being the chosen one).
        let pressed_here = if chosen { d.pressed } else { None };
        let arrow_f = paint::font(22.0 * k, 600);
        let inner = if stepped { right - 22.0 * k } else { right };
        let left = match (row, s.capture) {
            (
                Row::HeadControls
                | Row::HeadLook
                | Row::HeadSound
                | Row::HeadGeneral
                | Row::HeadData
                | Row::HeadAbout,
                _,
            ) => inner,
            (Row::CreditsLoc, _) => {
                let t = checklist::word(d.config.lang, "@credits_dev");
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().muted);
                inner - c.width(t, value_f)
            }
            (Row::CreditsAi, _) => inner,
            (Row::SupportZ9ip, _) => {
                let t = "ko-fi.com/z9ip_";
                c.text_right(inner, cy - 13.5 * k, t, value_f, accent);
                inner - c.width(t, value_f)
            }
            (Row::Key | Row::Pad, _) => key_or_pad(c, d, s, *row, waiting, bg, (inner, cy), k)?,
            (Row::Position, _) => {
                let t = words.positions[usize::from(d.config.position.min(5))];
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::Theme, _) => {
                let at = NoticeTheme::ALL.iter().position(|&t| t == d.config.theme);
                let t = if d.config.custom {
                    words.custom
                } else {
                    d.config
                        .custom_theme
                        .as_deref()
                        .unwrap_or(words.themes[at.unwrap_or(0)])
                };
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::Seconds, _) => {
                let t = format!("{}{}", d.config.seconds, words.secs);
                c.text_right(inner, cy - 13.5 * k, &t, value_f, pal().white);
                inner - c.width(&t, value_f)
            }
            (Row::SoundStyle, _) => {
                let t = d.config.sound_style.label(d.config.lang);
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::Sound, _) => {
                let t = if d.config.sound {
                    format!("{}%", d.config.volume)
                } else {
                    words.off.to_owned()
                };
                c.text_right(inner, cy - 13.5 * k, &t, value_f, pal().white);
                inner - c.width(&t, value_f)
            }
            (Row::Layout, _) => {
                let at = NoticeTheme::ALL
                    .iter()
                    .position(|&t| t == d.config.custom_layout);
                let t = words.themes[at.unwrap_or(0)];
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::Accent, _) => {
                let t = hex_text(d.config.custom_accent);
                c.text_right(inner, cy - 13.5 * k, &t, value_f, pal().white);
                let left = inner - c.width(&t, value_f);
                let dr = 10.0 * k;
                c.disc(left - 10.0 * k - dr, cy, dr, d.config.custom_accent);
                left - 10.0 * k - 2.0 * dr
            }
            (Row::Background, _) => {
                let (_, look) =
                    BACKGROUNDS[usize::from(d.config.custom_background).min(BACKGROUNDS.len() - 1)];
                // Its page, card and tile, side by side.
                let (sw, sh) = (22.0 * k, 22.0 * k);
                let mut x = inner;
                for rgb in [look.tile, look.card, look.page] {
                    c.rounded(
                        x - sw,
                        cy - sh / 2.0,
                        x,
                        cy + sh / 2.0,
                        5.0 * k,
                        pal().pill_edge,
                    );
                    c.rounded(
                        x - sw + 1.5 * k,
                        cy - sh / 2.0 + 1.5 * k,
                        x - 1.5 * k,
                        cy + sh / 2.0 - 1.5 * k,
                        4.0 * k,
                        rgb,
                    );
                    x -= sw + 6.0 * k;
                }
                x + 6.0 * k
            }
            (Row::Effect, _) => {
                let t = words.effects[usize::from(d.config.custom_effect).min(2)];
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::ListLook, _) => {
                let t = if d.config.custom_list {
                    words.yes
                } else {
                    words.no
                };
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::Language, _) => {
                let lang = native_name(d.config.lang);
                let t = match d.config.lang_from {
                    LangFrom::Game => format!("{} ({lang})", words.lang_game),
                    LangFrom::Windows => format!("Windows ({lang})"),
                    LangFrom::Chosen => lang.to_owned(),
                };
                c.text_right(inner, cy - 13.5 * k, &t, value_f, pal().white);
                inner - c.width(&t, value_f)
            }
            (Row::Checklist, _) => {
                let t = d.config.checklist.label(d.config.lang);
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::Veil | Row::Pause, _) => {
                let on = match row {
                    Row::Veil => d.config.veil,
                    _ => d.config.pause,
                };
                let t = if on {
                    checklist::word(d.config.lang, "@on")
                } else {
                    words.off
                };
                c.text_right(inner, cy - 13.5 * k, t, value_f, pal().white);
                inner - c.width(t, value_f)
            }
            (Row::Tutorial, _) => {
                let t = welcome::large(checklist::word(d.config.lang, "@enter"));
                c.text_right(inner, cy - 13.5 * k, &t, value_f, pal().white);
                inner - c.width(&t, value_f)
            }
            (Row::Backup, _) => {
                let (t, rgb) = if s.done == Some(Row::Backup) {
                    (words.backed_up.to_owned(), accent)
                } else {
                    match backups().last().and_then(|p| backup_time(p)) {
                        Some(at) => (when_text(at, local_offset(), d.config.lang), pal().white),
                        None => (words.backup_none.to_owned(), pal().muted),
                    }
                };
                c.text_right(inner, cy - 13.5 * k, &t, value_f, rgb);
                inner - c.width(&t, value_f)
            }
            (Row::Restore, _) => {
                let armed = s
                    .confirm
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(5));
                let (t, rgb) = if armed {
                    (words.press_again.to_owned(), accent)
                } else if s.done == Some(Row::Restore) {
                    (words.restored.to_owned(), accent)
                } else {
                    (format!("{} {}", words.copies, backups().len()), pal().white)
                };
                c.text_right(inner, cy - 13.5 * k, &t, value_f, rgb);
                inner - c.width(&t, value_f)
            }
        };
        let mut back = None;
        let mut default = None;
        let mut left = left;
        if stepped {
            let lit = |on: bool| if on { accent } else { pal().muted };
            c.text_right(
                right,
                cy - 18.5 * k,
                "›",
                arrow_f,
                lit(pressed_here == Some(Press::Right)),
            );
            c.text_right(
                left - 10.0 * k,
                cy - 18.5 * k,
                "‹",
                arrow_f,
                lit(pressed_here == Some(Press::Left)),
            );
            let arrow_x0 = left - 10.0 * k - c.width("‹", arrow_f);
            back = Some(((arrow_x0 - 14.0 * k) / k + PAD, (left - 4.0 * k) / k + PAD));
            left = arrow_x0;
        }
        let pill = match row {
            Row::Key | Row::Pad => Some(words.default),
            Row::Theme if d.config.custom => Some(words.edit),
            _ => None,
        };
        if let Some(label) = pill.filter(|_| !waiting) {
            let f = paint::font(15.0 * k, 600);
            // On a pad, its button for it (Y, the triangle) in the button.
            let pad_glyph = (d.device != Device::Keys)
                .then(|| glyphs(d.device, &d.config).search.into_iter().next())
                .flatten();
            let gk = k * 0.8;
            let bh = 30.0 * k;
            // The glyph's disc as round as the pill's end, the label after
            // it, as far from the pill's end as from the glyph.
            let (inset, gw) = match &pad_glyph {
                Some(g) => {
                    let mut scratch = paint::Canvas::new(1, 1)?;
                    let d = glyph(&mut scratch, g, -1000.0, -1000.0, gk);
                    ((bh - d) / 2.0, d + 7.0 * k)
                }
                None => (12.0 * k, 0.0),
            };
            let bw = inset
                + gw
                + c.width(label, f)
                + if pad_glyph.is_some() {
                    8.0 * k
                } else {
                    12.0 * k
                };
            let x1 = left - 18.0 * k;
            let x0 = x1 - bw;
            let pill_on = pressed_here == Some(Press::Search);
            let pill_rgb = if pill_on {
                paint::mix(pal().pill, accent, 0.35)
            } else {
                pal().pill
            };
            c.rounded(x0, cy - bh / 2.0, x1, cy + bh / 2.0, bh / 2.0, pill_rgb);
            if let Some(g) = &pad_glyph {
                pressed_glyph(c, g, x0 + inset, cy, gk, pill_on);
            }
            c.text(x0 + inset + gw, cy - 12.5 * k, label, f, pal().muted);
            default = Some((x0 / k + PAD, x1 / k + PAD));
        }
        parts.push((back, default));
        // (Only where it is seen.)
        let seen = |y: f32| (top + y.clamp(0.0, c.h as f32)) / k;
        spots.push((seen(y), seen(y + row_h)));
        y += row_h + gap;
    }
    *ROW_SPOTS.lock().unwrap_or_else(PoisonError::into_inner) = spots;
    *ROW_PARTS.lock().unwrap_or_else(PoisonError::into_inner) = parts;
    // The style chosen: a notice in it, under the rows (as it shows, a
    // little smaller).
    let chosen = rows_of(s)[s.row.min(rows_of(s).len() - 1)];
    if (s.editor || chosen == Row::Theme) && s.capture.is_none() {
        let data = sample_data(d.config.clone());
        let pk = k * 0.8;
        let (height, _) = d.config.theme.shape(pk);
        let room = c.h as f32 - y;
        if room >= height + 8.0 * k
            && let Some((mut n, radius)) = notice_canvas(&data, pk)
        {
            let mask = rounded_mask(n.w, n.h, radius);
            let x = (w - n.w as f32) / 2.0;
            let ny = y + (room - n.h as f32) / 2.0;
            c.paste_masked(x, ny, &mut n, &mask);
        }
        use_list_look(&d.config);
    }
    // The place chosen: a screen with the notice where it shows.
    if chosen == Row::Position && s.capture.is_none() {
        let (sh, room) = (84.0 * k, c.h as f32 - y);
        if room >= sh + 8.0 * k {
            let sw = sh * 16.0 / 9.0;
            let (x0, y0) = ((w - sw) / 2.0, y + (room - sh) / 2.0);
            c.rounded(x0, y0, x0 + sw, y0 + sh, 6.0 * k, pal().card);
            let (nw, nh, inset) = (sw * 0.3, sh * 0.14, 6.0 * k);
            let (left, middle, right) = (x0 + inset, x0 + (sw - nw) / 2.0, x0 + sw - inset - nw);
            let (top, bottom) = (y0 + inset, y0 + sh - inset - nh);
            let (nx, ny) = match d.config.position {
                1 => (middle, top),
                2 => (middle, bottom),
                3 => (right, bottom),
                4 => (left, top),
                5 => (left, bottom),
                _ => (right, top),
            };
            c.rounded(nx, ny, nx + nw, ny + nh, nh / 2.0, accent);
        }
    }
    Some(())
}

// ------------------------------------------------------------ the worker

/// Hands a raise to the worker, which shows the notices (started at the
/// first).
fn send(r: Raised) {
    static EVENTS: OnceLock<Option<Mutex<Sender<Raised>>>> = OnceLock::new();
    let events = EVENTS.get_or_init(|| {
        let (send, receive) = channel();
        std::thread::Builder::new()
            .name("vodka-achievements".into())
            .spawn(move || worker(receive))
            .map_err(|e| tracing::warn!("achievements: no notices, the worker did not start: {e}"))
            .ok()
            .map(|_| Mutex::new(send))
    });
    if let Some(events) = events {
        let _ = events.lock().unwrap_or_else(|e| e.into_inner()).send(r);
    }
}

/// How many unlocks at once still show one notice each, one after
/// another; past it the rest share one more.
const ONE_BY_ONE: usize = 8;

fn worker(events: Receiver<Raised>) {
    while let Ok(first) = events.recv() {
        // A raise, and any that follow it closely (a loaded save's at once).
        let mut batch = vec![first];
        while let Ok(more) = events.recv_timeout(Duration::from_millis(800)) {
            batch.push(more);
        }
        refresh_board();
        let unlocked: Vec<u32> = batch
            .iter()
            .filter_map(|r| match r {
                Raised::Unlocked(id) => Some(*id),
                Raised::Progress(..) => None,
            })
            .collect();
        let config = config();
        if unlocked.is_empty() || !config.popup {
            continue;
        }
        let names = names();
        let all_done = progress().values().filter(|g| g.unlocked()).count();
        let total = config.total as usize;
        // Counted as each came, so the count goes up notice by notice.
        let before = all_done.saturating_sub(unlocked.len());
        let one_by_one = if unlocked.len() > ONE_BY_ONE {
            ONE_BY_ONE - 1
        } else {
            unlocked.len()
        };
        let mut shown = Vec::new();
        for (n, &id) in unlocked[..one_by_one].iter().enumerate() {
            shown.push(NoticeData {
                notice: Notice::One(id),
                config: config.clone(),
                done: before + n + 1,
                entry: names.get(&id).cloned(),
                icon: icons_of(std::iter::once(id)).remove(&id),
                platinum: total > 0 && before + n + 1 == total,
            });
        }
        if one_by_one < unlocked.len() {
            shown.push(NoticeData {
                notice: Notice::Many(unlocked.len() - one_by_one),
                config: config.clone(),
                done: all_done,
                entry: None,
                icon: None,
                platinum: total > 0 && all_done >= total,
            });
        }
        // The sound once, as the first shows (and the platinum one's own).
        for (n, data) in shown.into_iter().enumerate() {
            let sound = n == 0 || data.platinum;
            notice(data, sound, true, &|| Stay::On);
        }
    }
}

/// How long a notice takes to slide in, and out.
const NOTICE_IN: Duration = Duration::from_millis(420);
const NOTICE_OUT: Duration = Duration::from_millis(320);

/// Whether a notice stays for its time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stay {
    On,
    /// It slides out now.
    Leave,
    /// Another takes its place.
    Gone,
}

/// Shows a notice for its time, with its sound if `sound`: it slides in
/// from its side (if `slide`), holds while `stay` says so, and slides out.
fn notice(data: NoticeData, sound: bool, slide: bool, stay: &dyn Fn() -> Stay) {
    let points = data.entry.as_ref().and_then(|e| e.points);
    let sound = (sound && data.config.sound).then(|| Tone::of(points, data.platinum));
    let seconds = data.config.seconds;
    let heads = if data.platinum { 2 } else { 1 };
    let start = std::time::Instant::now();
    // The card is painted once for the output's height; each frame only
    // puts the light where it is then.
    type Card = (u32, Image, Vec<(usize, f32, f32)>);
    let card: Arc<Mutex<Option<Card>>> = Arc::new(Mutex::new(None));
    let phase = Arc::new(AtomicU64::new(0));
    let painted = Arc::new(AtomicBool::new(false));
    let painter: Painter = {
        let (phase, painted) = (phase.clone(), painted.clone());
        std::sync::Arc::new(move |w, h| {
            let mut card = card.lock().unwrap_or_else(PoisonError::into_inner);
            if card.as_ref().is_none_or(|(at, ..)| *at != h) {
                let image = paint_notice(&data, w, h)?;
                let k = scale(h);
                let (_, radius) = data.config.theme.shape(k);
                let edge = edge_pixels(image.width, image.height, radius, 7.0 * k);
                *card = Some((h, image, edge));
                painted.store(true, Ordering::Relaxed);
            }
            let (_, image, edge) = card.as_ref()?;
            let mut pixels = image.pixels.clone();
            let at = f32::from_bits(phase.load(Ordering::Relaxed) as u32);
            with_light(&mut pixels, edge, at, heads);
            Some(Image {
                width: image.width,
                height: image.height,
                pixels,
                mask: image.mask.clone(),
            })
        })
    };
    // A loop of the light takes this long.
    const LOOP: f32 = 1.8;
    let frame = |painter: &Painter| {
        let t = start.elapsed().as_secs_f32() / LOOP;
        phase.store(u64::from(t.rem_euclid(1.0).to_bits()), Ordering::Relaxed);
        host().show_toast(painter.clone());
    };
    // Painting the card takes longer than a frame: it is done out of sight,
    // before the clock starts.
    if slide {
        host().slide_toast(SLIDE_GONE);
    }
    frame(&painter);
    let asked = std::time::Instant::now();
    while !painted.load(Ordering::Relaxed) && asked.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(2));
    }
    if let Some(tone) = sound {
        play_sound(tone);
    }
    // By the clock, not by the count of frames: as fast on a slow frame as
    // on a quick one. A long pause (the game loading) does not skip the move.
    let run = |length: Duration, off: &dyn Fn(f32) -> f32| {
        let (mut at, mut last) = (Duration::ZERO, std::time::Instant::now());
        while at < length {
            let t = at.as_secs_f32() / length.as_secs_f32();
            host().slide_toast((off(t).clamp(0.0, 1.0) * SLIDE_GONE as f32) as u32);
            frame(&painter);
            host().wait_frame();
            at += last.elapsed().min(Duration::from_millis(50));
            last = std::time::Instant::now();
        }
    };
    // In, slowing down; out, speeding up.
    if slide {
        run(NOTICE_IN, &|t| (1.0 - t).powi(3));
    }
    let held = std::time::Instant::now();
    host().slide_toast(0);
    while stay() == Stay::On && held.elapsed() < Duration::from_secs(u64::from(seconds)) {
        frame(&painter);
        host().wait_frame();
    }
    if stay() == Stay::Gone {
        return;
    }
    run(NOTICE_OUT, &|t| t.powi(3));
    host().hide_toast();
    host().slide_toast(0);
}

// ------------------------------------------------------------ the sound

/// The packets of an Ogg stream (of one logical stream), in order.
fn ogg_packets(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut packets = Vec::new();
    let mut packet = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let head = bytes.get(at..at + 27)?;
        if &head[..4] != b"OggS" {
            return None;
        }
        let count = usize::from(head[26]);
        let lacing = bytes.get(at + 27..at + 27 + count)?;
        let mut body = at + 27 + count;
        for &len in lacing {
            let len = usize::from(len);
            packet.extend_from_slice(bytes.get(body..body + len)?);
            body += len;
            // A packet ends with a segment shorter than 255 bytes.
            if len < 255 {
                packets.push(std::mem::take(&mut packet));
            }
        }
        at = body;
    }
    Some(packets)
}

/// A 16-bit WAV of `samples` (interleaved, -1 to 1).
fn wav(rate: u32, channels: u16, samples: &[f32]) -> Vec<u8> {
    let data: Vec<u8> = samples
        .iter()
        .flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend(b"RIFF");
    wav.extend((36 + data.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(channels.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * u32::from(channels) * 2).to_le_bytes());
    wav.extend((channels * 2).to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((data.len() as u32).to_le_bytes());
    wav.extend(data);
    wav
}

/// An Ogg Opus file decoded into a 48 kHz WAV, for `PlaySoundW`; empty
/// when it cannot be read.
fn opus_wav(ogg: &[u8]) -> Vec<u8> {
    let decoded = || -> Option<Vec<u8>> {
        let packets = ogg_packets(ogg)?;
        let head = packets.first().filter(|p| p.starts_with(b"OpusHead"))?;
        let channels = usize::from(*head.get(9)?);
        let skip = usize::from(u16::from_le_bytes([*head.get(10)?, *head.get(11)?]));
        if !(1..=2).contains(&channels) {
            return None;
        }
        let mut decoder = larp_opus::Decoder::new(48_000, channels).ok()?;
        let mut pcm = Vec::new();
        let mut frame = vec![0f32; 5760 * channels];
        // After the head and the tags.
        for packet in packets.iter().skip(2) {
            let n = decoder.decode(packet, 5760, &mut frame).ok()?;
            pcm.extend_from_slice(&frame[..n * channels]);
        }
        Some(wav(48_000, channels as u16, pcm.get(skip * channels..)?))
    };
    decoded().unwrap_or_default()
}

/// The notice's sound: a short chime of two bell notes, synthesised from
/// sine partials for VODKA (Ogg Opus, 1.3 s).
fn chime() -> &'static [u8] {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    WAV.get_or_init(|| opus_wav(include_bytes!("chime.opus")))
}

/// The last achievement's sound (every one unlocked): a rising arpeggio
/// that rings into a chord, made the same way (Ogg Opus, 3.2 s, as loud as
/// the chime).
fn platinum_chime() -> &'static [u8] {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    WAV.get_or_init(|| opus_wav(include_bytes!("platinum.opus")))
}

// SAFETY (declaration): `PlaySoundW`'s signature as in Windows' `mmsystem.h`.
#[link(name = "winmm")]
unsafe extern "system" {
    fn PlaySoundW(sound: *const u16, module: isize, flags: u32) -> i32;
}

/// Whether `bytes` look like a WAV file small enough to keep in memory.
fn is_wav(bytes: &[u8]) -> bool {
    bytes.len() > 44 && bytes.len() <= 8 << 20 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE"
}

/// A style's sound for `tone` (the chime's: `sound`).
fn style_sound(style: SoundStyle, tone: Tone) -> &'static [u8] {
    macro_rules! kept {
        ($file:literal) => {{
            static WAV: OnceLock<Vec<u8>> = OnceLock::new();
            WAV.get_or_init(|| opus_wav(include_bytes!($file)))
                .as_slice()
        }};
    }
    match (style, tone) {
        (SoundStyle::Chime, tone) => sound(tone == Tone::Platinum),
        (SoundStyle::Xbox, Tone::Normal) => kept!("sounds/xbox-normal.opus"),
        (SoundStyle::Xbox, Tone::Rare) => kept!("sounds/xbox-rare.opus"),
        (SoundStyle::Xbox, Tone::Mythic | Tone::Platinum) => kept!("sounds/xbox-mythic.opus"),
        (SoundStyle::Ps4, _) => kept!("sounds/ps4.opus"),
        (SoundStyle::Ps5, Tone::Platinum) => kept!("sounds/ps5-platinum.opus"),
        (SoundStyle::Ps5, _) => kept!("sounds/ps5.opus"),
        (SoundStyle::Steam, _) => kept!("sounds/steam.opus"),
        (SoundStyle::SteamDeck, _) => kept!("sounds/steam-deck.opus"),
    }
}

/// The notice's sound: the user's own `achievement.wav` (for the last one
/// `achievement-platinum.wav`) if there is one, else the built-in one.
fn sound(platinum: bool) -> &'static [u8] {
    static SOUNDS: [OnceLock<Option<std::borrow::Cow<'static, [u8]>>>; 2] =
        [OnceLock::new(), OnceLock::new()];
    let (file, built_in): (_, fn() -> &'static [u8]) = if platinum {
        (PLATINUM_SOUND_FILE, platinum_chime)
    } else {
        (SOUND_FILE, chime)
    };
    SOUNDS[usize::from(platinum)]
        .get_or_init(|| {
            let Some(path) = path_of(file) else {
                return host().carried(file).map(Into::into);
            };
            let bytes = std::fs::read(&path).ok()?;
            if is_wav(&bytes) {
                tracing::info!(path = %path.display(), "achievements: the user's sound is used");
                Some(bytes.into())
            } else {
                tracing::warn!(path = %path.display(), "achievements: not a WAV file; the chime is used");
                None
            }
        })
        .as_deref()
        .unwrap_or_else(built_in)
}

fn play_sound(tone: Tone) {
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_MEMORY: u32 = 0x0004;
    let sound = style_sound(config().sound_style, tone);
    if !is_wav(sound) {
        return;
    }
    // Each sound's copy at each volume is kept (by where the sound is):
    // `PlaySoundW` plays from memory that must stay while it plays.
    static QUIETER: Mutex<Vec<(usize, u8, &'static [u8])>> = Mutex::new(Vec::new());
    let volume = config().volume.clamp(1, 100);
    let whose = sound.as_ptr() as usize;
    let sound = if volume == 100 {
        sound
    } else {
        let mut kept = QUIETER.lock().unwrap_or_else(PoisonError::into_inner);
        match kept.iter().find(|(p, v, _)| *p == whose && *v == volume) {
            Some((.., s)) => s,
            None => {
                let s: &'static [u8] = Vec::leak(at_volume(sound, volume));
                kept.push((whose, volume, s));
                s
            }
        }
    };
    // SAFETY: a WAV in memory that lives as long as the process.
    unsafe {
        PlaySoundW(
            sound.as_ptr().cast(),
            0,
            SND_ASYNC | SND_NODEFAULT | SND_MEMORY,
        )
    };
}

/// A WAV at `volume` percent: its 16-bit PCM samples scaled (others are
/// kept as they are).
fn at_volume(wav: &[u8], volume: u8) -> Vec<u8> {
    let mut out = wav.to_vec();
    let u16_at = |o: usize| u16::from_le_bytes([wav[o], wav[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes(wav[o..o + 4].try_into().unwrap_or_default());
    let (mut at, mut pcm16) = (12, false);
    while at + 8 <= wav.len() {
        let (id, size) = (&wav[at..at + 4], u32_at(at + 4) as usize);
        let body = at + 8;
        let end = (body + size).min(wav.len());
        if id == b"fmt " && size >= 16 && body + 16 <= wav.len() {
            pcm16 = u16_at(body) == 1 && u16_at(body + 14) == 16;
        } else if id == b"data" && pcm16 {
            let k = f32::from(volume) / 100.0;
            for sample in out[body..end].chunks_exact_mut(2) {
                let v = i16::from_le_bytes([sample[0], sample[1]]);
                sample.copy_from_slice(&((f32::from(v) * k) as i16).to_le_bytes());
            }
        }
        at = body + size + (size & 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the title sends it (the user and service ids changed).
    const URL: &str = "https://achievements.xboxlive.com/users/xuid(1234)/achievements/00000000-0000-0000-0000-000000000000/update";

    fn u(pairs: &[(u32, u8)]) -> Update {
        pairs.iter().copied().collect()
    }

    #[test]
    fn only_post_to_the_update_endpoint() {
        assert!(is_update("POST", URL));
        assert!(is_update(
            "POST",
            &URL.replace(
                "https://achievements.xboxlive.com",
                "HTTPS://Achievements.XboxLive.com"
            )
        ));
        assert!(is_update("POST", &URL.replace(".com/", ".com:443/")));
        assert!(!is_update("GET", URL));
        assert!(!is_update("post", URL));
        assert!(!is_update("POST", &format!("{URL}?x=1")));
        assert!(!is_update("POST", &URL.replace("/update", "/UPDATE")));
        assert!(!is_update("POST", &URL.replace("https", "http")));
        assert!(!is_update("POST", &URL.replace(".com/", ".com:8443/")));
        assert!(!is_update(
            "POST",
            &URL.replace(
                "achievements.xboxlive.com",
                "achievements.xboxlive.com.evil.example"
            )
        ));
        assert!(!is_update(
            "POST",
            "https://evil.example/achievements.xboxlive.com/users/x/achievements/y/update"
        ));
        assert!(!is_update(
            "POST",
            "https://achievements.xboxlive.com/users//achievements/y/update"
        ));
        assert!(!is_update("POST", ""));
        assert!(!is_update("POST", "https://é"));
    }

    #[test]
    fn the_title_body() {
        let body = br#"{"action":"progressUpdate","serviceConfigId":"00000000-0000-0000-0000-000000000000","titleId":1,"userId":"1234","achievements":[{"id":"3","percentComplete":100}]}"#;
        assert_eq!(parse_update(body), Some(u(&[(3, 100)])));
        assert_eq!(
            parse_update(b"{\"achievements\":[{\"id\":\"3\",\"percentComplete\":100}]}\0"),
            Some(u(&[(3, 100)]))
        );
    }

    #[test]
    fn bad_items_are_skipped_and_percent_clamped() {
        let body = br#"{"achievements":[
            {"id":"x","percentComplete":100},{"id":"-1","percentComplete":100},{"id":"4"},
            {"id":"10","percentComplete":-5},{"id":"5","percentComplete":250},{"id":"6","percentComplete":99.9},
            {"id": 9 ,"percentComplete":1e2},{"id":"8","percentComplete":100},{"id":"8","percentComplete":30},[1],null
        ]}"#;
        assert_eq!(
            parse_update(body),
            Some(u(&[(5, 100), (6, 99), (8, 100), (9, 100)]))
        );
    }

    #[test]
    fn malformed_bodies_are_refused() {
        for body in [
            &br#"{"achievements":[{"id":"1","percentComplete":100}"#[..],
            br#"{"achievements":[{"id":"1","percentComplete":100}]} x"#,
            br#"{"achievements":[{"id":"1","percentComplete":01}]}"#,
            br#"{"other":[{"id":"1","percentComplete":100}]}"#,
            b"{\"achievements\":[\xff]}",
            b"",
        ] {
            assert_eq!(
                parse_update(body),
                None,
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        let deep = format!(
            r#"{{"achievements":[],"x":{}{}}}"#,
            "[".repeat(100),
            "]".repeat(100)
        );
        assert_eq!(parse_update(deep.as_bytes()), None);
    }

    #[test]
    fn merge_keeps_the_maximum_and_the_first_unlock_time() {
        let mut kept = Progress::new();
        assert_eq!(
            merge(&mut kept, &u(&[(1, 40), (2, 100)]), 1000),
            vec![Raised::Progress(1, 40), Raised::Unlocked(2)]
        );
        // A loaded save reports them again: nothing changes, nothing unlocks twice.
        assert_eq!(merge(&mut kept, &u(&[(1, 30), (2, 100)]), 2000), vec![]);
        assert_eq!(
            kept[&2],
            Got {
                percent: 100,
                when: 1000
            }
        );
        assert_eq!(
            merge(&mut kept, &u(&[(1, 100)]), 3000),
            vec![Raised::Unlocked(1)]
        );
        assert_eq!(
            kept[&1],
            Got {
                percent: 100,
                when: 3000
            }
        );
        // 0% is not worth a line.
        assert_eq!(merge(&mut kept, &u(&[(7, 0)]), 4000), vec![]);
    }

    #[test]
    fn file_round_trip_and_hand_edits() {
        let mut kept = Progress::new();
        kept.insert(
            3,
            Got {
                percent: 100,
                when: 1_796_774_400,
            },
        );
        kept.insert(
            12,
            Got {
                percent: 40,
                when: 0,
            },
        );
        let text = format_file(&kept);
        assert!(text.starts_with('#'));
        assert!(text.ends_with("3\t100\t1796774400\n12\t40\t0\n"));
        assert_eq!(parse_file(&text), Some((kept, 0)));
        // #3313's two columns, hand edits, junk.
        let edited = "\u{FEFF}# x\r\n3 50\r\n\njunk\n3\t100\n4\n5  300 7\n6\t-1\n7 1 2 3\n";
        let (got, skipped) = parse_file(edited).unwrap();
        assert_eq!(skipped, 4);
        assert_eq!(
            got[&3],
            Got {
                percent: 100,
                when: 0
            }
        );
        assert_eq!(
            got[&5],
            Got {
                percent: 100,
                when: 7
            }
        );
        assert_eq!(parse_file("junk\nmore junk\n"), None);
        assert_eq!(parse_file(""), Some((Progress::new(), 0)));
    }

    #[test]
    fn file_write_and_read() {
        let dir = std::env::temp_dir().join(format!("vodka-achievements-{}", std::process::id()));
        let path = dir.join("sub").join(FILE);
        let read_file = |path: &Path| progress_in(std::fs::read(path), FILE);
        assert_eq!(read_file(&path).unwrap(), Progress::new());
        let mut kept = Progress::new();
        kept.insert(
            1,
            Got {
                percent: 100,
                when: 5,
            },
        );
        write_whole(&path, &format_file(&kept)).unwrap();
        assert_eq!(read_file(&path).unwrap(), kept);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend("3\t100\r\n".encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(read_file(&path).unwrap()[&3].percent, 100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_brought_over_keep_their_values() {
        let old = "; old words\r\ntotal = 55\r\npopup_position=bottom\r\nkey = F9 \r\nlist_scale = 120\r\n";
        let new = settings_of(old);
        let (c, bad) = parse_config(&new);
        assert!(bad.is_empty() && !new.contains("old words"), "{new}");
        assert_eq!((c.total, c.list_scale, c.key), (55, 120, Some(0x78)));
        assert_eq!(new.lines().count(), config_text().lines().count());
        assert!(CONFIG_TEXT.contains(CONFIG_FILES) && CONFIG_TEXT.contains(CONFIG_SOUND));
    }

    #[test]
    fn settings_and_names() {
        let (c, bad) = parse_config(&config_text());
        assert_eq!(c, Config::default());
        assert!(bad.is_empty(), "{bad:?}");
        let (c, bad) = parse_config(
            "total = 55\nlanguage = PL\npopup = off\nsound=0 ; quiet\npopup_seconds = 99\nkey = F3\n\
             popup_position = bottom\naccent = #ff8800\npad_button = off\nreveal_key = off\nwhat = 1\n\
             popup_theme = PlayStation\n",
        );
        assert_eq!(c.total, 55);
        assert_eq!(c.lang, Lang::Pl);
        assert!(!c.popup && !c.sound && c.pad_open == PadOpen::Off);
        assert_eq!(c.seconds, 6);
        assert_eq!(parse_config("volume = 40%").0.volume, 40);
        assert_eq!(parse_config("volume = 0").1, vec!["volume = 0"]);
        assert_eq!(c.key, Some(0x72));
        assert_eq!(c.position, 2);
        assert_eq!(c.accent, [0xff, 0x88, 0x00]);
        assert_eq!(c.theme, NoticeTheme::PlayStation);
        assert_eq!(
            parse_config("popup_theme = ps").0.theme,
            NoticeTheme::PlayStation
        );
        assert_eq!(
            parse_config("popup_theme = what").1,
            vec!["popup_theme = what"]
        );
        assert_eq!(c.reveal_key, None);
        assert_eq!(bad, vec!["popup_seconds = 99", "what = 1"]);
        assert_eq!(parse_config("key = off").0.key, None);
        assert_eq!(parse_config("language = auto").0.lang, game_lang());
        assert_eq!(lang_of("pl-PL"), Lang::Pl);
        assert_eq!(lang_of("en-US"), Lang::En);
        assert_eq!(lang_of("de-DE"), Lang::De);
        assert_eq!(lang_of("pt-BR"), Lang::Pt);
        assert_eq!(lang_of("es-MX"), Lang::Es);
        assert_eq!(lang_of("zh-CN"), Lang::ZhHans);
        assert_eq!(lang_of("zh-TW"), Lang::ZhHant);
        assert_eq!(lang_of("zh-Hant-HK"), Lang::ZhHant);
        assert_eq!(lang_of("nl-NL"), Lang::En);
        assert_eq!(parse_config("language = zh-Hant").0.lang, Lang::ZhHant);
        assert_eq!(parse_config("language = ko").0.lang, Lang::Ko);
        assert_eq!(
            parse_config("language = windows").0.lang_from,
            LangFrom::Windows
        );
        assert_eq!(parse_config("language = ko").0.lang_from, LangFrom::Chosen);
        assert_eq!(parse_config("popup_position = top-left").0.position, 4);
        assert_eq!(parse_config("popup_position = bottom-left").0.position, 5);
        assert_eq!(parse_config("list_side = right").0.list_side, 2);
        assert_eq!(parse_config("list_scale = 200").0.list_scale, 100);
        let (base, look) = parse_theme("base = minimal\naccent = #ff0000 ; red\npage = #010203\n");
        assert_eq!(base, NoticeTheme::Minimal);
        assert_eq!(look.accent, Some([0xff, 0, 0]));
        assert_eq!(look.page, [1, 2, 3]);
        assert_eq!(look.card, MINIMAL_LOOK.card);
        let (c, bad) = parse_config(
            "custom_layout = xbox\npopup_theme = custom\ncustom_accent = #FF5CA8\n\
             custom_background = plum\ncustom_effect = glow\ncustom_list = off\n",
        );
        assert!(bad.is_empty(), "{bad:?}");
        assert!(c.custom && c.theme == NoticeTheme::Xbox);
        assert_eq!((c.custom_background, c.custom_effect), (3, 2));
        assert!(!c.custom_list);
        assert_eq!(look_of(&c).accent, Some([0xff, 0x5c, 0xa8]));
        assert_eq!(list_look_of(&c), OWN_LOOK);
        assert!(!parse_config("popup_theme = own").0.custom);
        for lang in Lang::ALL {
            assert_eq!(lang_named(lang.code()), Some(lang));
        }

        let names = parse_names(
            "# x\n12=Pierwsza\n 3 = Trzecia | Zrób trzecią rzecz. | 20 \n7=Tajna|Opis|ukryte|5|/100\nbad\n5=\n9= | Sam opis\n",
        );
        assert_eq!(names.len(), 4);
        assert_eq!(
            names[&12],
            Entry {
                name: "Pierwsza".into(),
                ..Entry::default()
            }
        );
        assert_eq!(
            names[&3],
            Entry {
                name: "Trzecia".into(),
                detail: "Zrób trzecią rzecz.".into(),
                points: Some(20),
                secret: false,
                goal: None,
            }
        );
        assert_eq!(
            names[&7],
            Entry {
                name: "Tajna".into(),
                detail: "Opis".into(),
                points: Some(5),
                secret: true,
                goal: Some(100),
            }
        );
        assert_eq!(names[&9].detail, "Sam opis");
        assert_eq!(progress_text(59, Some(100)), "59/100");
        assert_eq!(progress_text(12, Some(8)), "1/8");
        assert_eq!(progress_text(59, Some(250)), "~148/250");
        assert_eq!(progress_text(59, None), "59%");
    }

    #[test]
    fn counts_dates_and_words() {
        assert_eq!(count_text(12, 55), "12/55 (22%)");
        assert_eq!(count_text(199, 200), "199/200 (99%)");
        assert_eq!(count_text(55, 55), "55/55 (100%)");
        assert_eq!(count_text(0, 55), "0/55 (0%)");
        assert_eq!(count_text(3, 0), "3");
        assert_eq!(when_text(1_796_774_400, 0, Lang::Pl), "9 gru 2026, 00:00");
        assert_eq!(
            when_text(1_796_774_400 + 3 * 3600 + 7 * 60, 3600, Lang::Pl),
            "9 gru 2026, 04:07"
        );
        assert_eq!(
            when_text(1_796_774_400, -3600, Lang::En),
            "8 Dec 2026, 23:00"
        );
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(
            backup_time("achievements.backup-20261209-000107.txt"),
            Some(1_796_774_400 + 67)
        );
        assert_eq!(backup_time("achievements.backup-2026.txt"), None);
        assert_eq!(backup_time("achievements.txt"), None);
        assert_eq!(credited(Lang::Pl, 1), "Zaliczono 1 osiągnięcie!");
        assert_eq!(credited(Lang::Pl, 3), "Zaliczono 3 osiągnięcia!");
        assert_eq!(credited(Lang::Pl, 12), "Zaliczono 12 osiągnięć!");
        assert_eq!(credited(Lang::Pl, 22), "Zaliczono 22 osiągnięcia!");
        assert_eq!(credited(Lang::Ru, 21), "Засчитано 21 достижение!");
        assert_eq!(credited(Lang::Ru, 12), "Засчитано 12 достижений!");
        assert_eq!(when_text(1_796_774_400, 0, Lang::Ja), "2026年12月9日 00:00");
        assert_eq!(when_text(1_796_774_400, 0, Lang::De), "9. Dez. 2026, 00:00");
        assert_eq!(folded("Pánico São Ñandú"), "panico sao nandu");
    }

    fn sample() -> (Progress, BTreeMap<u32, Entry>, Config) {
        let mut got = Progress::new();
        got.insert(
            1,
            Got {
                percent: 100,
                when: 100,
            },
        );
        got.insert(
            19,
            Got {
                percent: 100,
                when: 200,
            },
        );
        got.insert(
            34,
            Got {
                percent: 59,
                when: 0,
            },
        );
        got.insert(
            8,
            Got {
                percent: 20,
                when: 0,
            },
        );
        let names = parse_names(
            "1=Raj | Opis | 5\n8=Tajne w toku | x | secret\n40=Zwykła\n41=Tajna | y | secret\n42=Druga tajna | z | secret\n",
        );
        let config = Config {
            total: 55,
            lang: Lang::Pl,
            ..Config::default()
        };
        (got, names, config)
    }

    fn names_of(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                Item::Heading(s, n) => format!("{s:?} {n}"),
                Item::One { id, .. } => format!("{id}"),
                Item::Fold(n, false) => format!("fold {n}"),
                Item::Fold(n, true) => format!("unfold {n}"),
                Item::Masked { .. } => "?".into(),
                Item::Unnamed(n) => format!("rest {n}"),
                Item::Nothing => "nothing".into(),
                Item::NoMatch => "no match".into(),
                Item::Reading(r) => format!("{r:?}"),
                Item::Unfold(open) => format!("all {open}"),
                Item::Part { done, n, .. } => format!("{done}/{n}"),
                Item::Goal(g) => g.line.key.into(),
                Item::Count(g) => format!("{} {}", g.line.key, g.have),
                Item::Map(row) => format!("map {row:?}"),
                Item::Dots { have, all, .. } => format!("dots {have}/{all}"),
                Item::Head(h) => format!("# {}/{}", h.done, h.n()),
                Item::Every(h) => format!("* {}/{}", h.done, h.n()),
                Item::Step(s) if s.veiled => format!("{} ?", s.n),
                Item::Step(s) => format!("{} {} {:?}", s.n, s.step.name(Lang::En), s.had),
            })
            .collect()
    }

    #[test]
    fn items_are_in_order_and_hidden_ones_folded() {
        let (got, names, config) = sample();
        let start = [
            "Unlocked 2",
            "19",
            "1",
            "Locked 50",
            "34",
            "40",
            "rest 48",
            "Hidden 3",
        ];
        let with = |more: &[&str]| -> Vec<String> {
            start.iter().chain(more).map(|s| s.to_string()).collect()
        };
        // Newest unlock first; locked: in progress, then named, then the rest;
        // the secret ones (8 in progress too) folded, masked or shown.
        assert_eq!(
            names_of(&items(&got, &config, &names, &Hidden::Folded)),
            with(&["fold 3"])
        );
        assert_eq!(
            names_of(&items(&got, &config, &names, &masked())),
            with(&["unfold 3", "?", "?", "?"])
        );
        assert_eq!(
            names_of(&items(&got, &config, &names, &all_shown(&names))),
            with(&["unfold 3", "8", "41", "42"])
        );
        assert_eq!(
            names_of(&items(
                &Progress::new(),
                &Config::default(),
                &BTreeMap::new(),
                &Hidden::Folded
            )),
            ["Unlocked 0", "nothing"]
        );
    }

    #[test]
    fn filters_and_the_search_narrow_the_list() {
        let (got, names, config) = sample();
        let all = |hidden: Hidden| items(&got, &config, &names, &hidden);
        let unlocked = narrowed(all(Hidden::Folded), Filter::Unlocked, "");
        assert_eq!(names_of(&unlocked), ["Unlocked 2", "19", "1"]);
        let locked = names_of(&narrowed(all(Hidden::Folded), Filter::Locked, ""));
        assert_eq!(locked[0], "Locked 50");
        assert!(locked.iter().any(|l| l.starts_with("Hidden")));
        assert!(!locked.iter().any(|l| l.starts_with("Unlocked")));
        // Without the marks, in any case; the headings count what is left.
        assert_eq!(
            names_of(&narrowed(all(Hidden::Folded), Filter::All, " ZWYKLA ")),
            ["Locked 1", "40"]
        );
        assert_eq!(
            names_of(&narrowed(all(Hidden::Folded), Filter::All, "opis")),
            ["Unlocked 1", "1"]
        );
        assert_eq!(
            names_of(&narrowed(all(Hidden::Folded), Filter::Unlocked, "zwykła")),
            ["no match"]
        );
        // Hidden ones match only once shown.
        assert_eq!(
            names_of(&narrowed(all(masked()), Filter::All, "tajn")),
            ["no match"]
        );
        let shown = names_of(&narrowed(all(all_shown(&names)), Filter::All, "tajn"));
        assert_eq!(shown, ["Hidden 3", "8", "41", "42"]);
        assert_eq!(Filter::Locked.next(), Filter::Checklist);
        assert_eq!(Filter::Checklist.next(), Filter::Map);
        assert_eq!(Filter::Map.next(), Filter::All);
    }

    fn board_of(items: Vec<Item>, hidden: Hidden, selected: usize, size: (f32, f32)) -> Board {
        Board {
            open: true,
            items,
            selected,
            scroll: 0.0,
            other: Column::default(),
            deep: false,
            line: "story",
            hidden,
            filter: Filter::All,
            search: String::new(),
            focus: false,
            all: false,
            keyboard: None,
            cursor: 0,
            pressed: None,
            device: Device::Keys,
            held: 0,
            repeat_at: None,
            held_since: None,
            size,
            settings: None,
            welcome: None,
        }
    }

    #[test]
    fn the_choice_moves_and_the_list_follows() {
        let (got, names, config) = sample();
        let mut many = names.clone();
        for id in 100..130 {
            many.insert(
                id,
                Entry {
                    name: format!("A{id}"),
                    ..Entry::default()
                },
            );
        }
        let mut b = board_of(
            items(&got, &config, &many, &Hidden::Folded),
            Hidden::Folded,
            0,
            (1920.0, 1080.0),
        );
        b.settle(true);
        // Headings are passed over.
        assert_eq!(b.selected, 1);
        assert!(!b.step(false));
        assert!(b.step(true) && b.step(true));
        assert_eq!(b.selected, 4);
        b.page(true);
        b.settle(true);
        let l = b.layout();
        let y = l.ys[b.selected];
        assert!(b.scroll > 0.0 && y >= b.scroll && y + 84.0 <= b.scroll + l.view);
        // The card under a point.
        assert_eq!(l.hit(&b.items, l.ys[1] + 10.0), Some(1));
        assert_eq!(l.hit(&b.items, 10.0), None);
    }

    #[test]
    fn hidden_ones_unfold_then_show() {
        let (got, names, config) = sample();
        // (`hide_as` reads the files, which tests have not: the steps by hand.)
        let mut b = board_of(
            items(&got, &config, &names, &Hidden::Folded),
            Hidden::Folded,
            0,
            (1920.0, 1080.0),
        );
        while b.step(true) {}
        assert_eq!(b.items[b.selected].action(), Some(Action::Expand));
        // Listed: the card over them folds them again; each masked one
        // reveals itself alone.
        b.items = items(&got, &config, &names, &masked());
        b.selected = b
            .items
            .iter()
            .position(|i| matches!(i, Item::Fold(_, true)))
            .unwrap();
        assert_eq!(b.items[b.selected].action(), Some(Action::Collapse));
        assert!(b.step(true));
        assert_eq!(b.items[b.selected].action(), Some(Action::Reveal(8)));
        let one = Hidden::Listed([41].into());
        let listed = names_of(&items(&got, &config, &names, &one));
        assert_eq!(listed[listed.len() - 4..], ["unfold 3", "?", "41", "?"]);
        let i = items(&got, &config, &names, &one)
            .iter()
            .position(|i| matches!(i, Item::One { id: 41, .. }))
            .unwrap();
        assert_eq!(
            items(&got, &config, &names, &one)[i].action(),
            Some(Action::Conceal(41))
        );
        // An unlocked secret one is not among them, and folds nothing.
        let unlocked_secret = Item::One {
            id: 1,
            got: Got {
                percent: 100,
                when: 1,
            },
            entry: Some(Entry {
                secret: true,
                ..Entry::default()
            }),
        };
        assert_eq!(unlocked_secret.action(), None);
    }

    fn masked() -> Hidden {
        Hidden::Listed(BTreeSet::new())
    }

    fn all_shown(names: &BTreeMap<u32, Entry>) -> Hidden {
        Hidden::Listed(
            names
                .iter()
                .filter(|(_, e)| e.secret)
                .map(|(id, _)| *id)
                .collect(),
        )
    }

    fn data_for(
        got: &Progress,
        config: &Config,
        names: &BTreeMap<u32, Entry>,
        hidden: Hidden,
        selected: usize,
        device: Device,
        icons: BTreeMap<u32, std::sync::Arc<paint::Icon>>,
    ) -> BoardData {
        let mut b = board_of(
            items(got, config, names, &hidden),
            hidden,
            selected,
            (2560.0 * 1080.0 / 1440.0, 1080.0),
        );
        b.settle(true);
        BoardData {
            items: b.items,
            got: got.clone(),
            config: config.clone(),
            names: names.clone(),
            selected: b.selected,
            scroll: b.scroll,
            filter: Filter::All,
            search: String::new(),
            focus: false,
            all: false,
            keyboard: None,
            cursor: 0,
            settings: None,
            welcome: None,
            on_gear: false,
            whole: None,
            found: None,
            no_pack: false,
            on_map: false,
            photo: false,
            turns: false,
            here: false,
            pressed: None,
            device,
            other: Column::default(),
            deep: false,
            line: None,
            icons,
            offset: 3600,
        }
    }

    /// `d` with the checklist, its `line` chosen, and gone into when `deep`.
    fn show_checklist(d: &mut BoardData, line: &'static str, deep: bool) {
        let mut b = board_of(
            Vec::new(),
            Hidden::Folded,
            0,
            (2560.0 * 1080.0 / 1440.0, 1080.0),
        );
        b.filter = Filter::Checklist;
        b.items = checklist::items(&d.config, "");
        b.line = line;
        b.selected = b
            .items
            .iter()
            .position(|i| matches!(i, Item::Goal(g) if g.line.key == line))
            .unwrap_or(0);
        b.other.items = checklist::steps(&d.config, "", line).1;
        b.go_on();
        b.settle(true);
        if deep {
            b.cross();
        }
        d.filter = Filter::Checklist;
        d.whole = Some(checklist::whole());
        d.line = checklist::goal(line);
        (d.items, d.selected, d.scroll) = (b.items, b.selected, b.scroll);
        (d.other, d.deep) = (b.other, b.deep);
    }

    #[test]
    fn vector_pictures_are_filled_and_lined() {
        use larp_formats::gfx::{Layer, Paint, Picture, Piece};
        let square = |a: f64, b: f64| {
            vec![
                Piece::Line([a, a], [b, a]),
                Piece::Curve([b, a], [b, (a + b) / 2.0], [b, b]),
                Piece::Line([b, b], [a, b]),
                Piece::Line([a, b], [a, a]),
            ]
        };
        let picture = Picture {
            layers: vec![
                Layer {
                    paint: Paint::Solid([255, 0, 0, 255]),
                    width: None,
                    pieces: square(0.0, 1000.0),
                },
                Layer {
                    paint: Paint::Solid([0, 0, 255, 255]),
                    width: Some(100.0),
                    pieces: vec![Piece::Line([0.0, 500.0], [1000.0, 500.0])],
                },
            ],
        };
        let mut c = paint::Canvas::new(40, 40).unwrap();
        c.fill([0, 0, 0]);
        // The line's ends reach 50 twips past the square: 22 pixels wide.
        let w = c.picture(&picture, 10.0, 20.0, 20.0);
        assert!((w - 22.0).abs() < 0.01, "{w}");
        let px = c.finish();
        let at = |x: usize, y: usize| px[y * 40 + x];
        assert_eq!(at(14, 13), [255, 0, 0]);
        assert_eq!(at(25, 27), [255, 0, 0]);
        assert_eq!(at(20, 20), [0, 0, 255]);
        assert_eq!(at(5, 20), [0, 0, 0]);
        assert_eq!(at(35, 13), [0, 0, 0]);
        assert_eq!(at(20, 5), [0, 0, 0]);
    }

    #[test]
    fn pictures_are_painted() {
        let (got, names, config) = sample();
        for h in [720, 1080, 1440, 2160] {
            let w = h * 16 / 9;
            for data in [
                NoticeData {
                    notice: Notice::One(1),
                    config: config.clone(),
                    done: 2,
                    entry: names.get(&1).cloned(),
                    icon: None,
                    platinum: false,
                },
                NoticeData {
                    notice: Notice::One(19),
                    config: config.clone(),
                    done: 2,
                    entry: None,
                    icon: None,
                    platinum: false,
                },
                NoticeData {
                    notice: Notice::Many(12),
                    config: config.clone(),
                    done: 12,
                    entry: None,
                    icon: None,
                    platinum: false,
                },
            ] {
                let image = paint_notice(&data, w, h).expect("a notice");
                assert_eq!(image.pixels.len(), (image.width * image.height) as usize);
                let mask = image.mask.as_ref().unwrap();
                // Round ends: the corners are not drawn, the middle is.
                assert!(
                    !mask[0] && mask[(image.height / 2 * image.width + image.width / 2) as usize]
                );
                assert!(image.width < w / 2);
            }
            for (hidden, device) in [
                (Hidden::Folded, Device::Keys),
                (masked(), Device::Xbox),
                (all_shown(&names), Device::PlayStation),
            ] {
                let icon = std::sync::Arc::new(paint::Icon {
                    w: 2,
                    h: 2,
                    bgra: vec![200; 16],
                    kept: Default::default(),
                });
                let icons = [(1, icon.clone()), (40, icon)].into_iter().collect();
                let data = data_for(&got, &config, &names, hidden, 3, device, icons);
                let image = paint_board(&data, w, h).expect("a page");
                assert!(image.width <= w && image.height <= h);
            }
        }
    }

    /// The header of a map without its pack, in every language (written
    /// out when `VODKA_ACHIEVEMENTS_PREVIEW` is set).
    #[test]
    fn the_header_without_a_pack_is_painted() {
        let (got, _, config) = sample();
        let preview = std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW").map(PathBuf::from);
        for lang in Lang::ALL {
            let config = Config {
                lang,
                ..config.clone()
            };
            let names = BTreeMap::new();
            let mut d = data_for(
                &got,
                &config,
                &names,
                Hidden::Folded,
                0,
                Device::Xbox,
                BTreeMap::new(),
            );
            d.found = Some((62, 3449));
            d.no_pack = true;
            let (name, detail) = checklist::text(lang, "@map_pack");
            assert!(!name.is_empty() && !detail.is_empty(), "{lang:?}");
            let image = paint_board(&d, 1920, 1080).expect("the page");
            if let Some(dir) = &preview {
                let head = format!("P6 {} {} 255\n", image.width, image.height);
                let bytes = [head.as_bytes(), image.pixels.as_flattened()].concat();
                std::fs::write(dir.join(format!("no-pack-{}.ppm", lang.code())), bytes).unwrap();
            }
        }
    }

    /// The welcome window, in every language and style: no text is cut
    /// (`welcome::paint` sees to that), and all of it can be chosen.
    #[test]
    fn the_welcome_window_is_painted() {
        let (got, _, config) = sample();
        let preview = std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW").map(PathBuf::from);
        let shown = |name: &str, d: &BoardData, w: u32, h: u32| {
            let image = paint_board(d, w, h).expect("the window");
            assert!(image.width <= w && image.height <= h);
            if let Some(dir) = &preview {
                let head = format!("P6 {} {} 255\n", image.width, image.height);
                let bytes = [head.as_bytes(), image.pixels.as_flattened()].concat();
                std::fs::write(dir.join(format!("{name}.ppm")), bytes).unwrap();
            }
        };
        for lang in Lang::ALL {
            let names = parse_names(built_in_names(0x7952_987A, lang).unwrap_or_default());
            let config = Config {
                lang,
                ..config.clone()
            };
            let mut d = data_for(
                &got,
                &config,
                &names,
                Hidden::Folded,
                0,
                Device::Xbox,
                BTreeMap::new(),
            );
            let spot = welcome::Spot::Theme(0);
            d.welcome = Some(Welcome { spot, again: false });
            d.settings = Some(Settings::default());
            shown(&format!("welcome-{}", lang.code()), &d, 1920, 1080);
            // A PlayStation pad's prompts are the longest (Options).
            d.device = Device::PlayStation;
            shown(&format!("welcome-{}-ps", lang.code()), &d, 1920, 1080);
            // Waiting for a key, then told that it is taken.
            d.device = Device::Keys;
            for refused in [false, true] {
                d.settings = Some(Settings {
                    capture: Some(Capture::Key),
                    refused,
                    ..Settings::default()
                });
                d.welcome = Some(Welcome {
                    spot: welcome::Spot::Key,
                    again: false,
                });
                let name = format!("welcome-{}-key{}", lang.code(), u8::from(refused));
                shown(&name, &d, 2560, 1440);
            }
            if lang != Lang::Pl {
                continue;
            }
            d.settings = Some(Settings::default());
            for (i, theme) in NoticeTheme::ALL.into_iter().enumerate() {
                d.config.theme = theme;
                d.device = Device::PlayStation;
                let spot = [
                    welcome::Spot::Go,
                    welcome::Spot::Accent(0),
                    welcome::Spot::Accent(5),
                    welcome::Spot::Pad,
                    welcome::Spot::Theme(5),
                ][i];
                d.welcome = Some(Welcome { spot, again: true });
                shown(&format!("welcome-{}", theme.name()), &d, 1920, 1080);
            }
            for (w, h) in [(1280, 720), (1440, 1080), (3440, 1440), (3840, 2160)] {
                shown(&format!("welcome-{w}"), &d, w, h);
            }
        }
    }

    /// Each sound style has a sound for each unlock, chosen as consoles do.
    #[test]
    fn every_sound_style_has_its_sounds() {
        for style in SoundStyle::ALL {
            for tone in [Tone::Normal, Tone::Rare, Tone::Mythic, Tone::Platinum] {
                assert!(is_wav(style_sound(style, tone)), "{style:?} {tone:?}");
            }
            assert_eq!(
                parse_config(&format!("sound_style = {}", style.name()))
                    .0
                    .sound_style,
                style
            );
        }
        assert_eq!(Tone::of(Some(10), false), Tone::Normal);
        assert_eq!(Tone::of(Some(20), false), Tone::Rare);
        assert_eq!(Tone::of(Some(40), false), Tone::Mythic);
        assert_eq!(Tone::of(None, true), Tone::Platinum);
        let xbox = |t| style_sound(SoundStyle::Xbox, t).as_ptr();
        assert_ne!(xbox(Tone::Normal), xbox(Tone::Rare));
        assert_ne!(xbox(Tone::Rare), xbox(Tone::Mythic));
        let ps5 = |t| style_sound(SoundStyle::Ps5, t).as_ptr();
        assert_ne!(ps5(Tone::Mythic), ps5(Tone::Platinum));
        let ps4 = |t| style_sound(SoundStyle::Ps4, t).as_ptr();
        assert_eq!(ps4(Tone::Normal), ps4(Tone::Platinum));
        assert_eq!(
            parse_config("sound_style = nothing").0.sound_style,
            SoundStyle::Chime
        );
    }

    /// The groups' headings are passed over: up and down go from setting
    /// to setting, and the page opens on the first one.
    #[test]
    fn the_settings_headings_are_passed_over() {
        let first = Settings::default().row;
        assert_eq!(ROWS[first], Row::Key);
        assert_eq!(off_heads(&ROWS, 0, false), first);
        let pad = ROWS.iter().position(|&r| r == Row::Pad).unwrap();
        assert_eq!(ROWS[off_heads(&ROWS, pad + 1, true)], Row::Theme);
        let theme = ROWS.iter().position(|&r| r == Row::Theme).unwrap();
        assert_eq!(ROWS[off_heads(&ROWS, theme - 1, false)], Row::Pad);
        for (i, row) in ROWS.iter().enumerate() {
            assert!(!ROWS[off_heads(&ROWS, i, true)].is_head(), "{row:?}");
            assert!(!ROWS[off_heads(&ROWS, i, false)].is_head(), "{row:?}");
        }
        assert_eq!(ROWS.last(), Some(&Row::SupportZ9ip));
    }

    /// The gear's rows all have room; with the page larger they scroll.
    #[test]
    fn the_settings_rows_scroll_when_they_must() {
        let view = layout(&[], (1920.0, 1080.0), Place::List).view;
        let mut s = Settings::default();
        // At 1080p the first four groups are in sight.
        let general = ROWS.iter().position(|&r| r == Row::HeadGeneral).unwrap();
        assert!(ROWS_TOP + row_top(&ROWS, general) + HEAD_STEP + ROW_STEP <= view);
        let small = layout(&[], (1920.0 / 1.3, 1080.0 / 1.3), Place::List).view;
        for row in (0..ROWS.len()).chain((0..ROWS.len()).rev()) {
            if ROWS[row].is_head() {
                continue;
            }
            s.row = row;
            s.follow(small);
            let top = ROWS_TOP + row_top(&ROWS, row) - f32::from(s.scroll);
            assert!(top >= 0.0 && top + ROW_TALL <= small, "{row}: {top}");
        }
        assert_eq!(s.scroll, 0);
    }

    #[test]
    fn the_built_in_lists_are_whole() {
        for lang in Lang::ALL {
            let list = parse_names(built_in_names(0x7952_987A, lang).unwrap());
            assert_eq!(list.len(), 55, "{lang:?}");
            assert!(list.keys().copied().eq(1..=55));
            assert!(
                list.values()
                    .all(|e| !e.name.is_empty() && e.points.is_some())
            );
            let points: u32 = list.values().filter_map(|e| e.points).sum();
            assert_eq!(points, 1000, "{lang:?}");
        }
        assert_eq!(built_in_names(1, Lang::En), None);
    }

    #[test]
    fn the_chime_is_a_wav() {
        // 48 kHz stereo, 16 bits: 192 000 bytes a second.
        let seconds = |wav: &[u8]| (wav.len() - 44) as f32 / 192_000.0;
        assert!(is_wav(chime()));
        assert!(
            (1.1..1.4).contains(&seconds(chime())),
            "{}",
            seconds(chime())
        );
        assert!(is_wav(platinum_chime()));
        assert!((3.0..3.4).contains(&seconds(platinum_chime())));
        assert!(!is_wav(b"RIFF"));
        let loud = |wav: &[u8]| -> i64 {
            wav[44..]
                .chunks_exact(2)
                .map(|b| i64::from(i16::from_le_bytes([b[0], b[1]])).abs())
                .sum()
        };
        let half = at_volume(chime(), 50);
        assert_eq!(half.len(), chime().len());
        let ratio = loud(&half) as f64 / loud(chime()) as f64;
        assert!((0.48..0.52).contains(&ratio), "{ratio}");
        assert!(opus_wav(b"OggS").is_empty());
    }

    #[test]
    fn pad_buttons_held_together_are_written_and_read() {
        let combo = parse_combo("LB+RB+Down").unwrap();
        assert_eq!(combo, 0x100 | 0x200 | PAD_DOWN);
        assert_eq!(combo_text(combo), "LB+RB+Down");
        assert_eq!(parse_combo(" l1 + R1 + down "), Some(combo));
        assert_eq!(parse_combo("LT+Cross"), Some(PAD_LT | 0x1000));
        // One button is not enough; an unknown one spoils it.
        assert_eq!(parse_combo("A"), None);
        assert_eq!(parse_combo("LB+Foo"), None);
        let (c, bad) = parse_config("pad_button = L1+R1+Down\n");
        assert!(bad.is_empty());
        assert_eq!(c.pad_open, PadOpen::Combo(combo));
        let (c, _) = parse_config("pad_button = on\n");
        assert_eq!(c.pad_open, PadOpen::Guide);
    }

    #[test]
    fn a_setting_is_written_in_its_line() {
        let text = "; key = F2 is a comment\r\nkey = F7\r\nsound = on\r\n";
        assert_eq!(
            with_setting(text, "key", "F9"),
            "; key = F2 is a comment\r\nkey = F9\r\nsound = on\r\n"
        );
        assert_eq!(
            with_setting("sound = on\n", "pad_button", "LB+RB+Down"),
            "sound = on\npad_button = LB+RB+Down\n"
        );
        let (c, _) = parse_config(&with_setting(&config_text(), "popup_position", "bottom"));
        assert_eq!(c.position, 2);
    }

    #[test]
    fn only_free_keys_open_the_page() {
        assert!(key_free(0x76, 0)); // F7
        assert!(key_free(0x7A, 0)); // F11
        for taken in [0x41, 0x31, 0x0D, 0x1B, 0x20, 0x09, 0x26, 0x10] {
            assert!(!key_free(taken, 0), "{taken:#x}");
        }
        // Held with Ctrl, Shift or Alt, a letter will do; Alt+F4 will not.
        assert!(key_free(0x41, MOD_CTRL | MOD_SHIFT));
        assert!(!key_free(0x73, MOD_ALT));
        assert!(!key_free(0x10, MOD_CTRL));
        assert_eq!(
            key_setting("Ctrl+Shift+A"),
            Some((Some(0x41), MOD_CTRL | MOD_SHIFT))
        );
        assert_eq!(key_text(0x41, MOD_CTRL | MOD_SHIFT), "Ctrl+Shift+A");
        assert_eq!(key_setting("Hyper+A"), None);
    }

    /// The tests that use the page's own state, one at a time.
    static PAGE: Mutex<()> = Mutex::new(());

    /// A card that lies at one of two places, ticked by hand at one: it is
    /// ticked at both, and taken back at either.
    #[test]
    fn a_thing_ticked_at_one_place_is_ticked_at_all() {
        use checklist::{Had, Reading};
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let a = map::place_of("card_top_hooker_chastity_standard").unwrap();
        let b = map::place_of("card_top_hooker_chastity_standard_02").unwrap();
        let had = || (checklist::place_had(a), checklist::place_had(b));
        checklist::set_for_tests(None, &[], Reading::Never);
        checklist::place_ticked(b, true);
        assert_eq!(had(), (Had::Own, Had::Own));
        checklist::place_ticked(a, false);
        assert_eq!(had(), (Had::No, Had::No));
        checklist::set_for_tests(None, &[], Reading::Never);
    }

    /// R1 goes round the tabs and the gear, and L1 back; up from the first
    /// card puts the choice on the gear alone.
    #[test]
    fn the_shoulders_go_round_the_tabs_and_the_gear() {
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let at = || {
            let b = board();
            b.settings.is_none().then_some(b.filter)
        };
        let tap = |bit| {
            board_input(bit);
            board_input(0);
        };
        board().open = true;
        board().narrow(Filter::All);
        board_input(0);
        let tabs = [
            Some(Filter::All),
            Some(Filter::Unlocked),
            Some(Filter::Locked),
            Some(Filter::Checklist),
            Some(Filter::Map),
            None,
        ];
        for i in 0..18 {
            assert_eq!(at(), tabs[i % 6], "R1, {i}");
            tap(NAV_FILTER);
        }
        for i in (1..=18).rev() {
            assert_eq!(at(), tabs[i % 6], "L1, {i}");
            tap(NAV_FILTER_BACK);
        }
        assert_eq!(at(), Some(Filter::All));
        // The gear chosen, then left by R1.
        board().selected = 0;
        tap(NAV_UP);
        assert!(GEAR_FOCUS.load(Ordering::Relaxed));
        tap(NAV_FILTER);
        assert!(!GEAR_FOCUS.load(Ordering::Relaxed));
        assert_eq!(at(), Some(Filter::Unlocked));
        board().close();
    }

    /// The checklist's tab: its parts and lines on the left, what is in the
    /// one chosen on the right, ticked and unticked, and the search in both.
    #[test]
    fn the_checklist_is_ticked() {
        use checklist::Reading;
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let tap = |bit| {
            board_input(bit);
            board_input(0);
        };
        let here = || {
            let b = board();
            (
                b.deep,
                names_of(&b.items[b.selected..=b.selected]).remove(0),
            )
        };
        let there = |n: usize| {
            let b = board();
            let items = if b.deep { &b.items } else { &b.other.items };
            names_of(items)[..n].to_vec()
        };
        let left = || {
            let b = board();
            names_of(if b.deep { &b.other.items } else { &b.items })
        };
        let choose = |key: &str| {
            let mut b = board();
            b.surface();
            let is = |i: &Item| matches!(i, Item::Goal(g) if g.line.key == key);
            b.selected = b.items.iter().position(is).unwrap();
            b.settle(true);
        };
        checklist::set_for_tests(None, &[("jewelry", 3)], Reading::Never);
        checklist::unfold_for_tests([true, false, false, false]);
        board().open = true;
        board().line = "story";
        board().narrow(Filter::All);
        board().narrow(Filter::Checklist);
        board_input(0);
        // (Nothing here can read the game.) The story shows first, the names
        // after its first mission kept back.
        let names = left();
        // (The thread that tries may not have come to it yet.)
        assert!(["Failed", "Never"].contains(&&*names[0]), "{}", names[0]);
        assert_eq!(names[1..4], ["all true", "0/13", "story"]);
        assert_eq!(names.len(), 2 + 4 + 13);
        assert_eq!(here(), (false, "story".into()));
        // Only the chapter where it goes on is unfolded.
        let first = ["# 0/1", "1 Prologue No", "# 0/22", "# 0/14"];
        assert_eq!(there(4), first);
        // Into it: where the story goes on. Ticked, the next name shows.
        tap(NAV_RIGHT);
        assert_eq!(here(), (true, "1 Prologue No".into()));
        tap(NAV_CONFIRM);
        assert_eq!(here(), (true, "1 Prologue Own".into()));
        assert_eq!(there(5)[3..], ["2 Gone Fishing No", "3 ?"]);
        // A name asked for before its turn, and only then its tick.
        for _ in 0..3 {
            tap(NAV_DOWN);
        }
        assert_eq!(here().1, "3 ?");
        tap(NAV_CONFIRM);
        assert_eq!(here().1, "3 Gear Up No");
        tap(NAV_CONFIRM);
        assert_eq!(here().1, "3 Gear Up Own");
        tap(NAV_CONFIRM);
        assert_eq!(here().1, "3 Gear Up No");
        // Back from in a chapter: one level, to its heading, folded (as
        // the hint at the foot says: fold, not close).
        let folds = || {
            let b = board();
            heading_back(&b.items, b.selected, b.filter).is_some()
        };
        assert!(folds());
        tap(NAV_BACK);
        assert_eq!(here(), (true, "# 0/22".into()));
        assert!(!folds());
        assert_eq!(there(4)[2..], ["# 0/22", "# 0/14"]);
        tap(NAV_CONFIRM);
        tap(NAV_DOWN);
        tap(NAV_DOWN);
        assert_eq!(here(), (true, "3 Gear Up No".into()));
        // A whole chapter by its heading, and back.
        tap(NAV_PAGE_UP);
        board().section(false);
        board().section(true);
        assert_eq!(here().1, "# 0/22");
        // (It folds by itself, and by the sides.)
        tap(NAV_CONFIRM);
        assert_eq!(there(4)[2..], ["# 0/22", "# 0/14"]);
        tap(NAV_RIGHT);
        assert_eq!(there(4)[2..], ["# 0/22", "2 Gone Fishing No"]);
        tap(NAV_LEFT);
        assert_eq!(here(), (true, "# 0/22".into()));
        assert_eq!(there(4)[2..], ["# 0/22", "# 0/14"]);
        tap(NAV_CONFIRM);
        let whole = || {
            let mut b = board();
            let Some(Item::Head(head)) = b.items.get(b.selected).cloned() else {
                panic!("no heading");
            };
            checklist::head_ticked(&head, head.tick().unwrap());
            b.refresh();
        };
        whole();
        assert_eq!(here().1, "# 22/22");
        whole();
        assert_eq!(here().1, "# 0/22");
        whole();
        // Back goes to the left first; the page stays.
        tap(NAV_BACK);
        assert_eq!(here(), (false, "story".into()));
        assert!(board().open);
        // The next line: the right column is its, and so on.
        tap(NAV_DOWN);
        assert_eq!(here().1, "tasks");
        assert_eq!(there(2), ["tasks 0", "# 0/10"]);
        tap(NAV_DOWN);
        assert_eq!(there(1), ["# 0/2"]);
        // Back in a part: to the part, folded; the page stays.
        tap(NAV_BACK);
        assert_eq!(here(), (false, "0/13".into()));
        assert_eq!(left()[2..4], ["0/13", "0/20"]);
        assert!(board().open);
        tap(NAV_CONFIRM);
        for _ in 0..3 {
            tap(NAV_DOWN);
        }
        assert_eq!(there(1), ["# 0/2"]);
        // Left: its part, folded and unfolded.
        tap(NAV_LEFT);
        assert_eq!(here().1, "0/13");
        tap(NAV_LEFT);
        assert_eq!(left()[2..], ["0/13", "0/20", "0/3", "0/6"]);
        // Gone into once more, the story goes on after the first chapter.
        tap(NAV_UP);
        tap(NAV_CONFIRM);
        assert_eq!(left().len(), 2 + 4 + 42);
        choose("story");
        tap(NAV_CONFIRM);
        assert_eq!(here().1, "24 What's in the Bag? No");
        // Places to rob have no names to keep back.
        choose("banks");
        assert_eq!(there(2), ["# 0/8", "1 Fleeca - Downtown No"]);
        // Numbers: one more, one less, all, all there are, none.
        choose("waink");
        assert_eq!(there(1), ["waink 0"]);
        // With a map: its places, the first one to find chosen, then the
        // map itself; back, and up to the count.
        assert_eq!(inner_place("waink"), Place::Left);
        tap(NAV_RIGHT);
        assert!(board().deep && !map_focused());
        // Its kinds, folded: only the one chosen shows on the map.
        let rows = board().items.len();
        assert_eq!(rows, 1 + 5);
        assert!(map::scene().chosen.is_none());
        let pins = || map::scene().lists.pins.len();
        let of_kind = pins();
        assert!(of_kind < 108);
        tap(NAV_CONFIRM);
        assert_eq!(board().items.len(), rows + of_kind);
        tap(NAV_DOWN);
        assert!(map::scene().chosen.is_some());
        assert_eq!(pins(), of_kind);
        tap(NAV_RIGHT);
        assert!(map_focused());
        tap(NAV_BACK);
        assert!(board().deep && !map_focused());
        // Back in a set: to its heading, folded, then to the left.
        tap(NAV_BACK);
        assert!(board().deep && board().items.len() == rows);
        assert!(matches!(here().1.as_str(), s if s.starts_with("map ")));
        tap(NAV_BACK);
        assert_eq!(here(), (false, "waink".into()));
        tap(NAV_RIGHT);
        assert!(board().deep && board().items.len() == rows);
        tap(NAV_CONFIRM);
        tap(NAV_DOWN);
        assert_eq!(board().items.len(), rows + of_kind);
        assert!(map::scene().chosen.is_some());
        // (The gear's page has all of the page, whatever it is opened from.)
        {
            let mut b = board();
            b.settings = Some(Settings::default());
            assert_eq!(b.place(), Place::List);
            b.settings = None;
        }
        tap(NAV_UP);
        tap(NAV_LEFT);
        tap(NAV_UP);
        assert_eq!(pins(), 108);
        for (bit, n) in [
            (NAV_RIGHT, 1),
            (NAV_RIGHT, 2),
            (NAV_LEFT, 1),
            (NAV_CONFIRM, 100),
            (NAV_CONFIRM, 108),
            (NAV_CONFIRM, 0),
        ] {
            tap(bit);
            assert_eq!(here(), (true, format!("waink {n}")));
        }
        // Nothing left to take: back to the left.
        tap(NAV_LEFT);
        assert_eq!(here(), (false, "waink".into()));
        choose("drugs");
        tap(NAV_RIGHT);
        tap(NAV_RIGHT);
        assert_eq!(here().1, "drugs 5000");
        // The game's own counts, and a tick over them.
        choose("jewelry");
        tap(NAV_RIGHT);
        board().selected = 0;
        assert_eq!(here().1, "jewelry 3");
        let mut counts = Counts::default();
        counts.shares.insert(0x830d_57d1, 80.0);
        counts_read(Some(counts.clone()));
        assert_eq!(here().1, "jewelry 80000");
        // Another save: what the one before had is not shown as its.
        counts_gone();
        assert_eq!(here().1, "jewelry 3");
        counts_read(Some(counts));
        assert_eq!(here().1, "jewelry 80000");
        tap(NAV_CONFIRM);
        assert_eq!(here().1, "jewelry 100000");
        // A line by its name, then one by what is in it.
        let search = |text: &str| {
            let mut b = board();
            b.search = text.into();
            b.narrow(Filter::Checklist);
        };
        search(checklist::word(config().lang, "jewelry"));
        assert_eq!(left(), ["1/1", "jewelry"]);
        assert_eq!(there(1), ["jewelry 100000"]);
        let name = {
            let fishing = checklist::steps(config(), "", "story").1.remove(3);
            match fishing {
                Item::Step(s) => s.step.name(config().lang),
                other => panic!("{other:?}"),
            }
        };
        search(name);
        assert_eq!(left(), ["0/1", "story"]);
        assert_eq!(there(2), ["# 22/22", "2 Gone Fishing Own"]);
        // (A name kept back is not found.)
        for name in ["cartel heist", "napad na kartel"] {
            search(name);
            assert_eq!(left(), ["no match"]);
        }
        search("");
        {
            let mut b = board();
            b.narrow(Filter::All);
            b.close();
        }
        // (Shown late, from another thread: it stays closed.)
        show_board();
        assert!(LAST.lock().unwrap().is_none() && !on_a_map());
        checklist::set_for_tests(None, &[], Reading::Never);
        checklist::unfold_for_tests([true, false, false, false]);
    }

    /// The scroll bars are dragged with the mouse, and a move held goes on
    /// faster and faster.
    #[test]
    fn the_lists_are_scrolled() {
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        checklist::set_for_tests(None, &[], checklist::Reading::Never);
        board().open = true;
        board().line = "flamingos";
        for (filter, deep) in [
            (Filter::All, false),
            (Filter::Checklist, false),
            (Filter::Checklist, true),
            (Filter::Map, false),
        ] {
            checklist::unfold_for_tests([true; 4]);
            map::set_for_tests(&["@tests"], &[], &[]);
            board().narrow(filter);
            if deep {
                board().go_in();
            }
            if filter == Filter::All {
                let one = Item::Unnamed(3);
                board().items = vec![one; 60];
            }
            if filter == Filter::Map {
                let row = Item::Map(map::Row::Counted);
                board().items = vec![row; 60];
            }
            let mut b = board();
            b.scroll = 0.0;
            let bars = b.bars();
            assert_eq!(bars.len(), 1, "{filter:?}");
            let (_, l, x) = &bars[0];
            let x = x + 3.0;
            let max = l.max_scroll();
            assert!(max > 200.0, "{filter:?}");
            // Caught at its thumb it stays, goes along, and not past the end.
            assert_eq!(bar_pointer(&mut b, x, l.top + 5.0, true), (true, true));
            assert_eq!(b.scroll, 0.0);
            bar_pointer(&mut b, x + 300.0, l.top + 5.0 + l.view / 4.0, false);
            assert!(b.scroll > 0.2 * max && b.scroll < 0.5 * max);
            bar_pointer(&mut b, x, 5_000.0, false);
            assert_eq!(b.scroll, max);
            drop(b);
            map_let_go();
            let mut b = board();
            assert_eq!(bar_pointer(&mut b, x, l.top, false), (false, false));
            // Pressed in the middle it comes there; beside it is none.
            bar_pointer(&mut b, x, l.top + l.view / 2.0, true);
            assert!((b.scroll - max / 2.0).abs() < 2.0);
            assert!(!bar_pointer(&mut b, x - 30.0, l.top + 5.0, true).0);
        }
        map_let_go();
        // (Two columns have a bar each.)
        board().line = "challenges";
        board().narrow(Filter::Checklist);
        assert_eq!(board().bars().len(), 2);
        let speed = |ms| {
            let (every, rows) = pace(Duration::from_millis(ms));
            rows as f32 / every.as_secs_f32()
        };
        let speeds: Vec<f32> = (0..60).map(|i| speed(i * 100)).collect();
        assert!(speeds.is_sorted() && speeds[0] < 12.0 && speeds[59] > 100.0);
        {
            let mut b = board();
            b.narrow(Filter::All);
            b.close();
        }
        checklist::unfold_for_tests([true, false, false, false]);
    }

    /// The map's tab, open, with a place chosen that has several photos.
    fn choose_two_photos() -> usize {
        let data = map::data();
        map::set_for_tests(&[], &[], &[]);
        // (From the last: those are not the story's.)
        for place in (0..data.places.len()).rev() {
            if map::photos_of(place).len() < 2 {
                continue;
            }
            let p = &data.places[place];
            map::set_for_tests(&[], &[data.layers[p.layer].key], &[]);
            board().open = true;
            board().narrow(Filter::Map);
            board_input(0);
            map::look_for_tests(p.x, p.y, 1.0);
            let rect = board().map_rect().unwrap();
            let middle = ((rect.0 + rect.2) / 2.0, (rect.1 + rect.3) / 2.0);
            // (Painted, for no spot of an earlier picture to be left; by
            // itself, as no press need paint it: no test before may have
            // changed the device.)
            show_board();
            let d = LAST.lock().unwrap_or_else(PoisonError::into_inner).clone();
            assert!(map_page::picture(&d.unwrap(), &map::scene(), rect, 1.0).is_some());
            {
                let mut b = board();
                map_pointer(&mut b, middle.0, middle.1, true);
            }
            map_let_go();
            map::settle_for_tests();
            // (Asked again: a secret's photos are kept back once the page
            // knows it for one.)
            if map::scene().chosen == Some(place) && map::photos_of(place).len() > 1 {
                return place;
            }
        }
        panic!("no place with two photos");
    }

    /// A large photo of several turns round its ends, by the pad, the keys
    /// and the mouse, once a push.
    #[test]
    fn large_photos_are_turned() {
        assert_eq!(map::turned(0, 2, true), 1);
        assert_eq!(map::turned(1, 2, true), 0);
        assert_eq!(map::turned(0, 3, false), 2);
        assert_eq!(map::turned(2, 3, true), 0);
        // The stick goes over at half way and comes back near the middle.
        assert_eq!(stick_side(0.4, 0), 0);
        assert_eq!(stick_side(0.6, 0), NAV_RIGHT);
        assert_eq!(stick_side(0.4, NAV_RIGHT), NAV_RIGHT);
        assert_eq!(stick_side(0.2, NAV_RIGHT), 0);
        assert_eq!(stick_side(-0.6, NAV_RIGHT), NAV_LEFT);
        assert_eq!(stick_side(-0.4, NAV_LEFT), NAV_LEFT);

        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        checklist::set_for_tests(None, &[], checklist::Reading::Never);
        let first = choose_two_photos();
        let shown = || map::scene().large;
        let n = map::photos_of(first).len();
        board_input(NAV_SEARCH);
        board_input(0);
        assert_eq!(shown(), Some(0));
        assert!(photo_turns());
        // Held, it turns once; back from the first is the last.
        for _ in 0..3 {
            board_input(NAV_LEFT);
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        board_input(0);
        assert_eq!(shown(), Some(n - 1));
        board_input(NAV_RIGHT);
        board_input(0);
        assert_eq!(shown(), Some(0));
        assert_eq!(map::scene().chosen, Some(first));
        // The arrows, once painted; a click on them leaves it large.
        let d = LAST
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap();
        let rect = board().map_rect().unwrap();
        assert!(map_page::picture(&d, &map::scene(), rect, 1.0).is_some());
        let (w, h) = (rect.2 - rect.0, rect.3 - rect.1);
        let click = |x: f32| {
            let mut b = board();
            map_pointer(&mut b, rect.0 + x, rect.1 + h / 2.0, true)
        };
        assert_eq!(click(w - 36.0), (true, true));
        assert_eq!(shown(), Some(1));
        click(36.0);
        click(36.0);
        assert_eq!(shown(), Some(n - 1));
        // Back puts it away; then the sides are the map's again.
        board_input(NAV_BACK);
        board_input(0);
        assert_eq!(shown(), None);
        assert!(!photo_turns() && map_focused());
        // (Painted again, as shown: the clicks are the map's once more.)
        let d = LAST.lock().unwrap_or_else(PoisonError::into_inner).clone();
        assert!(map_page::picture(&d.unwrap(), &map::scene(), rect, 1.0).is_some());
        board().close();
    }

    /// The map's tab: its pins by the mouse, the pad and the keyboard.
    #[test]
    fn the_map_is_moved_and_ticked() {
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let tap = |bit| {
            board_input(bit);
            board_input(0);
            map::settle_for_tests();
        };
        checklist::set_for_tests(None, &[], checklist::Reading::Never);
        map::set_for_tests(&[], &["flamingos"], &[]);
        board().open = true;
        board().narrow(Filter::Map);
        board_input(0);
        assert_eq!(map::scene().lists.pins.len(), 125);
        let rect = board().map_rect().unwrap();
        let middle = ((rect.0 + rect.2) / 2.0, (rect.1 + rect.3) / 2.0);
        let mouse = |x: f32, y: f32, click: bool| {
            let mut b = board();
            map_pointer(&mut b, x, y, click)
        };
        // A pin in the middle is clicked, and ticked by a key.
        let first = map::scene().lists.pins[0].0;
        let p = &map::data().places[first];
        map::look_for_tests(p.x, p.y, 1.0);
        assert_eq!(mouse(middle.0, middle.1, true), (true, true));
        map_let_go();
        assert!(map_focused());
        assert_eq!(map::scene().chosen, Some(first));
        let (found, _) = map::found();
        tap(NAV_CONFIRM);
        assert_eq!(map::found().0, found + 1);
        assert!(map::scene().had.done());
        // From far one pin stands for many: a click on it comes nearer.
        let whole = map::View {
            x: 0.0,
            y: 0.0,
            m: 40.0,
        };
        let lists = map::scene().lists;
        let bunches = map::bunches(&lists, whole.m);
        assert_eq!(bunches.iter().map(|b| b.count).sum::<u32>(), 125);
        let many = bunches.iter().find(|b| b.count > 1).unwrap().place;
        let p = &map::data().places[many];
        map::look_for_tests(p.x, p.y, whole.m);
        mouse(middle.0, middle.1, true);
        map_let_go();
        map::settle_for_tests();
        assert_eq!(map::scene().chosen, Some(many));
        assert!(map::scene().view.m < 20.0);
        // Beside the pins none is chosen.
        map::look_for_tests(-12_000.0, 12_000.0, 1.0);
        mouse(middle.0, middle.1, true);
        map_let_go();
        assert_eq!(map::scene().chosen, None);
        // Back to the first.
        let p = &map::data().places[first];
        map::look_for_tests(p.x, p.y, 1.0);
        mouse(middle.0, middle.1, true);
        map_let_go();
        assert_eq!(map::scene().chosen, Some(first));
        // Dragged: the ground goes with the hand; the pin stays chosen.
        let before = map::scene().view;
        mouse(middle.0 + 200.0, middle.1, true);
        mouse(middle.0 + 150.0, middle.1 + 30.0, false);
        map_let_go();
        let after = map::scene().view;
        assert!((after.x - before.x - 50.0).abs() < 1.0, "{after:?}");
        assert!((after.y - before.y - 30.0).abs() < 1.0, "{after:?}");
        assert_eq!(map::scene().chosen, Some(first));
        // Keys bring it nearer, the wheel further; a letter is searched.
        board_char('+' as u32);
        map::settle_for_tests();
        assert!(map::scene().view.m < 0.8);
        board_wheel(-120);
        map::settle_for_tests();
        assert!(map::scene().view.m > 0.8);
        board_char('\r' as u32);
        assert!(map_focused());
        // The d-pad goes to the next one, Back out of the map.
        tap(NAV_RIGHT);
        assert!(map::scene().chosen.is_some_and(|c| c != first));
        tap(NAV_BACK);
        assert!(!map_focused() && board().open);
        // In again by the pad; its stick moves once it was let go.
        tap(NAV_RIGHT);
        assert!(map_focused());
        let still = (0.0, 0.0);
        let at = map::scene().view.x;
        map_moves((1.0, 0.0), still, still);
        assert_eq!(map::scene().view.x, at);
        map_moves(still, still, still);
        std::thread::sleep(Duration::from_millis(5));
        map_moves((1.0, 0.0), still, still);
        assert!(map::scene().view.x > at);
        // R1 leaves it for the next tab.
        tap(NAV_FILTER);
        assert!(!map_focused() && board().settings.is_some());
        {
            let mut b = board();
            b.settings = None;
            b.narrow(Filter::All);
            b.close();
        }
        checklist::set_for_tests(None, &[], checklist::Reading::Never);
        map::set_for_tests(&[], &[], &[]);
    }

    /// How long a repaint of the page takes, for the list, the checklist
    /// and the gear (run with `--release --ignored --nocapture`).
    #[test]
    #[ignore = "measures"]
    fn how_long_the_page_takes() {
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let names = parse_names(built_in_names(0x7952_987A, Lang::En).unwrap());
        let mut got = Progress::new();
        for id in 1..=12 {
            got.insert(
                id,
                Got {
                    percent: 100,
                    when: 1,
                },
            );
        }
        let icon = std::sync::Arc::new(paint::Icon::plain(256, 256));
        let icons: BTreeMap<_, _> = (1..=55).map(|id| (id, icon.clone())).collect();
        let config = Config {
            total: 55,
            ..Config::default()
        };
        for what in ["list", "checklist", "gear"] {
            let mut d = data_for(
                &got,
                &config,
                &names,
                Hidden::Folded,
                1,
                Device::Xbox,
                icons.clone(),
            );
            if what == "checklist" {
                checklist::unfold_for_tests([true; 4]);
                show_checklist(&mut d, "story", false);
            }
            if what == "gear" {
                d.settings = Some(Settings::default());
            }
            paint_board(&d, 2560, 1440).unwrap();
            let since = std::time::Instant::now();
            for _ in 0..20 {
                paint_board(&d, 2560, 1440).unwrap();
            }
            println!("{what}: {:.1} ms", since.elapsed().as_secs_f32() * 50.0);
        }
        // The map's tab while it moves: many pins, heat, near and far.
        let mut d = data_for(
            &got,
            &config,
            &names,
            Hidden::Folded,
            1,
            Device::Xbox,
            icons.clone(),
        );
        d.filter = Filter::Map;
        d.found = Some((0, 1));
        let d = Arc::new(d);
        let heat = map::data().species.iter().max_by_key(|s| s.n).unwrap().key;
        let all: Vec<&str> = map::data().layers.iter().map(|l| l.key).collect();
        for (what, layers, species, m) in [
            ("map, far", &all[..], &[][..], 22.0),
            ("map, middle", &all[..], &[], 5.0),
            ("map, near", &all[..], &[], 0.8),
            ("map, heat", &[], &[heat], 22.0),
        ] {
            map::set_for_tests(&[], layers, species);
            map::relist(Filter::Map, "");
            let mut times = Vec::new();
            for i in 0..60 {
                map::look_for_tests(-3_600.0 + i as f32 * 8.0 * m, 1_100.0, m);
                let scene = map::scene();
                let since = std::time::Instant::now();
                paint_page(&d, Some(&scene), 2560, 1440).unwrap();
                times.push(since.elapsed().as_secs_f32() * 1000.0);
            }
            let first = times.remove(0);
            times.sort_by(f32::total_cmp);
            let (half, most) = (times[times.len() / 2], times[times.len() - 1]);
            println!("{what}: first {first:.1}, half under {half:.1}, most {most:.1} ms");
        }
        map::set_for_tests(&[], &[], &[]);
        map_page::let_go();
    }

    /// Escape's own character leaves the search box alone, so that the same
    /// press closes the list.
    #[test]
    fn escape_is_not_typed() {
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        board().open = true;
        board().search.clear();
        board().focus = false;
        for ch in [0x1B, 0x0D, 0x09] {
            board_char(ch);
            assert!(!board().focus && board().search.is_empty());
        }
        board().open = false;
    }

    /// Ctrl+A selects the whole search; a backspace clears it, a
    /// character replaces it.
    #[test]
    fn ctrl_a_selects_the_search() {
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let typed = |text: &str| text.chars().for_each(|c| board_char(c as u32));
        board().open = true;
        typed("napad");
        assert_eq!(board().search, "napad");
        board_char(1);
        assert!(board().all);
        board_char(8);
        assert_eq!(board().search, "");
        assert!(!board().all);
        typed("raj");
        board_char(1);
        typed("x");
        assert_eq!(board().search, "x");
        board_char(1);
        board_char(0x7F);
        assert_eq!(board().search, "");
        // Nothing to select in an empty search.
        board_char(1);
        assert!(!board().all);
        board().open = false;
    }

    #[test]
    fn the_on_screen_keyboard_types() {
        let mut b = board_of(Vec::new(), Hidden::Folded, 0, (1920.0, 1080.0));
        let osk = |b: &Board| b.keyboard.unwrap();
        // A button (`bit`) pressed on the keyboard as it is.
        let on = |b: &mut Board, bit: u32| {
            let o = b.keyboard.unwrap();
            keyboard_input(b, o, bit, bit);
        };
        b.keyboard = Some(Osk::new());
        assert_eq!(osk(&b).key().0, OskKey::Char('q'));
        // Q, then right to W, and down to the row under it (S).
        on(&mut b, NAV_CONFIRM);
        on(&mut b, NAV_RIGHT);
        on(&mut b, NAV_DOWN);
        on(&mut b, NAV_CONFIRM);
        assert_eq!(b.search, "qs");
        // The cursor back one, capitals, and A typed before the S.
        on(&mut b, NAV_FILTER_BACK);
        on(&mut b, NAV_CAPS);
        on(&mut b, NAV_LEFT);
        assert_eq!(osk(&b).key().0, OskKey::Char('A'));
        on(&mut b, NAV_CONFIRM);
        assert_eq!((b.search.as_str(), b.cursor), ("qAs", 2));
        // Erasing takes out the one before the cursor; the space types.
        on(&mut b, NAV_ERASE);
        on(&mut b, NAV_SEARCH);
        assert_eq!(b.search, "q s");
        // Left from the first letter is the side's tall key (the
        // symbols), and the accents type Polish letters.
        on(&mut b, NAV_LEFT);
        assert_eq!(osk(&b).key().0, OskKey::Symbols);
        on(&mut b, NAV_PAGE_DOWN);
        on(&mut b, NAV_CAPS);
        assert_eq!(osk(&b).key_at(0, 1).0, OskKey::Char('ą'));
        // Down from the letters to the wide bottom keys, across them.
        let mut o = osk(&b);
        o.row = 3;
        o.col = 2;
        o.step(1, 0);
        assert_eq!(o.key().0, OskKey::Backspace);
        o.step(0, 1);
        assert_eq!(o.key().0, OskKey::Space);
        o.step(0, 1);
        assert_eq!(o.key().0, OskKey::Done);
        // Done, and going back, put it away.
        on(&mut b, NAV_MENU);
        assert_eq!(b.keyboard, None);
        b.keyboard = Some(Osk::new());
        on(&mut b, NAV_BACK);
        assert_eq!((b.keyboard, b.search.as_str()), (None, "q s"));
    }

    #[test]
    fn the_light_runs_around_the_edge() {
        let (w, h) = (300u32, 60u32);
        let edge = edge_pixels(w, h, 12.0, 4.0);
        // Only near the edge, and once around: the top's middle comes
        // before the right side's, and the left side's last.
        let at = |x: u32, y: u32| {
            edge.iter()
                .find(|e| e.0 == (y * w + x) as usize)
                .map(|e| e.1)
        };
        assert!(at(150, 30).is_none());
        let (top, right, bottom, left) = (
            at(150, 0).unwrap(),
            at(299, 30).unwrap(),
            at(150, 59).unwrap(),
            at(0, 30).unwrap(),
        );
        assert!(
            top < right && right < bottom && bottom < left,
            "{top} {right} {bottom} {left}"
        );
        let mut pixels = vec![[0u8; 3]; (w * h) as usize];
        with_light(&mut pixels, &edge, top, 1);
        assert!(pixels[150][0] > 150);
        assert_eq!(pixels[(30 * w + 299) as usize], [0, 0, 0]);
    }

    /// A picture as a PNG file.
    fn png(path: &std::path::Path, w: u32, h: u32, rgb: &[[u8; 3]]) {
        fn crc(data: &[u8]) -> u32 {
            let mut c = 0xFFFF_FFFFu32;
            for &b in data {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let mut raw = Vec::new();
        for y in 0..h as usize {
            raw.push(0u8);
            for p in &rgb[y * w as usize..(y + 1) * w as usize] {
                raw.extend_from_slice(p);
            }
        }
        let mut z = vec![0x78, 0x01];
        for (i, block) in raw.chunks(65_535).enumerate() {
            let last = (i + 1) * 65_535 >= raw.len();
            z.push(u8::from(last));
            z.extend((block.len() as u16).to_le_bytes());
            z.extend((!(block.len() as u16)).to_le_bytes());
            z.extend_from_slice(block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + u32::from(x)) % 65_521;
            b = (b + a) % 65_521;
        }
        z.extend(((b << 16) | a).to_be_bytes());
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8], data: &[u8]| {
            out.extend((data.len() as u32).to_be_bytes());
            let mut c = kind.to_vec();
            c.extend_from_slice(data);
            out.extend_from_slice(&c);
            out.extend(crc(&c).to_be_bytes());
        };
        let mut ihdr = Vec::new();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IDAT", &z);
        chunk(b"IEND", &[]);
        std::fs::write(path, out).unwrap();
    }

    /// A picture's pixels, over a plain ground where it has none.
    fn shown(image: &Image) -> Vec<[u8; 3]> {
        image
            .pixels
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                if image.mask.as_ref().is_none_or(|m| m[i]) {
                    p
                } else {
                    [96, 120, 140]
                }
            })
            .collect()
    }

    /// Writes the map's pages as PNG files into
    /// `VODKA_ACHIEVEMENTS_PREVIEW_MAP` (a folder), as its buttons show them.
    #[test]
    #[ignore]
    fn preview_map() {
        let Some(dir) = std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_MAP").map(PathBuf::from)
        else {
            return;
        };
        static SHOWN: Mutex<Option<Painter>> = Mutex::new(None);
        struct Shots(PathBuf);
        impl Host for Shots {
            fn title_id(&self) -> u32 {
                0x7952_987A
            }
            fn file(&self, name: &str) -> Option<PathBuf> {
                Some(self.0.join(name))
            }
            fn key(&self, name: &str) -> Option<u8> {
                keys::key(name)
            }
            fn key_name(&self, vk: u8) -> String {
                keys::key_name(vk)
            }
            fn last_input(&self) -> Option<LastInput> {
                Some(LastInput::PlayStationPad)
            }
            fn set_toast_anchor(&self, _: u8) {}
            fn show_toast(&self, _: Painter) {}
            fn slide_toast(&self, _: u32) {}
            fn hide_toast(&self) {}
            fn show_board(&self, painter: Painter) {
                *SHOWN.lock().unwrap() = Some(painter);
            }
            fn hide_board(&self) {}
        }
        set_host(Box::leak(Box::new(Shots(dir.join("data")))));
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let settle = || {
            map::settle_for_tests();
            show_map();
        };
        let save = |name: &str, (w, h): (u32, u32)| {
            settle();
            let painter = SHOWN.lock().unwrap().clone().unwrap();
            painter(w, h);
            // (The page now knows the output's size.)
            show_board();
            settle();
            let painter = SHOWN.lock().unwrap().clone().unwrap();
            let image = painter(w, h).unwrap();
            let file = dir.join(format!("{name}.png"));
            png(&file, image.width, image.height, &shown(&image));
        };
        let big = (2560, 1440);
        let tap = |bits: &[u32]| {
            for &bit in bits {
                board_input(bit);
                settle();
                board_input(0);
            }
        };
        page_key_pressed();
        board_input(0);
        let line = |key: &str| {
            {
                let mut b = board();
                b.narrow(Filter::Checklist);
                let is = |i: &Item| matches!(i, Item::Goal(g) if g.line.key == key);
                b.selected = b.items.iter().position(is).unwrap();
                b.settle(true);
            }
            show_board();
            save(&format!("line-{key}"), big);
        };
        checklist::unfold_for_tests([true; 4]);
        line("flamingos");
        tap(&[NAV_RIGHT]);
        save("flamingos-in", big);
        tap(&[NAV_CONFIRM, NAV_RIGHT]);
        save("flamingos-ticked", big);
        // The arrow over the game to the chosen place: offered, then had.
        let place = map::scene().chosen.unwrap();
        let p = &map::data().places[place];
        let near = |dx: f32, dy: f32, ahead: (f32, f32)| Here {
            x: p.x + dx,
            y: p.y + dy,
            ahead,
        };
        map::me_for_tests(Some(near(-300.0, -400.0, (0.0, 1.0))));
        // (Not to one that is done.)
        assert!(checklist::place_had(place).done());
        tap(&[NAV_GUIDE]);
        assert!(!guiding());
        save("guide-done", big);
        checklist::place_ticked(place, false);
        save("guide-offer", big);
        tap(&[NAV_GUIDE]);
        assert!(guiding());
        save("guide-on", big);
        save("guide-on-720", (1280, 720));
        for (name, me) in [
            ("ahead-right", near(-300.0, -400.0, (0.0, 1.0))),
            ("behind", near(0.0, 2_345.0, (0.0, 1.0))),
            ("left", near(40.0, 0.0, (0.0, 1.0))),
        ] {
            let arrow = guide_now(Some(me)).unwrap();
            for (h, at) in [(1440, ""), (720, "-720")] {
                let image = guide_picture(arrow, h).unwrap();
                let file = dir.join(format!("guide-arrow-{name}{at}.png"));
                png(&file, image.width, image.height, &shown(&image));
            }
        }
        // There, it ends; and it is taken back as it is had.
        assert!(guide_now(Some(near(3.0, 4.0, (1.0, 0.0)))).is_none());
        assert!(!guiding());
        tap(&[NAV_GUIDE, NAV_GUIDE]);
        assert!(!guiding());
        // Ticked, it ends at once, however far the player is.
        tap(&[NAV_GUIDE]);
        let far = near(-300.0, -400.0, (0.0, 1.0));
        assert!(guiding() && guide_now(Some(far)).is_some());
        checklist::place_ticked(place, true);
        assert!(guide_now(Some(far)).is_none() && !guiding());
        map::me_for_tests(None);
        tap(&[NAV_SEARCH]);
        save("flamingos-photo", big);
        tap(&[NAV_BACK, NAV_BACK]);
        tap(&[NAV_SEARCH]);
        save("flamingos-list-photo", big);
        tap(&[NAV_BACK]);
        choose_two_photos();
        tap(&[NAV_SEARCH]);
        save("two-photos", big);
        tap(&[NAV_BACK, NAV_BACK]);
        // A code is kept back until it is asked for; then the button is the
        // gear's again.
        let coded = map::place_of("native_safe_c47d33c70487bffc").unwrap();
        map::set_for_tests(&[], &["safes"], &[]);
        let p = &map::data().places[coded];
        map::look_for_tests(p.x, p.y, 1.0);
        map::choose_for_tests(coded);
        map::focus(true, false);
        assert!(map::code_of(coded).is_some_and(|c| !c.1));
        save("code-kept", big);
        tap(&[NAV_GEAR]);
        assert!(map::code_of(coded).is_some_and(|c| c.1));
        assert!(board().settings.is_none());
        save("code-told", big);
        save("code-told-720", (1280, 720));
        tap(&[NAV_GEAR]);
        assert!(board().settings.is_some());
        tap(&[NAV_BACK]);
        for (key, name) in [
            ("native_safe_0edc4d3bcbe13a37", "code-many"),
            ("native_safe_143224d4d5f3854c", "code-varies"),
            ("native_safe_07bf01f7c63c8628", "code-first"),
        ] {
            let place = map::place_of(key).unwrap();
            let p = &map::data().places[place];
            map::look_for_tests(p.x, p.y, 1.0);
            map::choose_for_tests(place);
            assert!(map::tell_code(place));
            save(name, big);
        }
        board().narrow(Filter::Checklist);
        line("banks");
        tap(&[NAV_RIGHT, NAV_DOWN]);
        save("banks-step", big);
        for (key, name) in [
            ("hoops", "hoops-in"),
            ("doubloons", "doubloons-in"),
            ("bottles", "bottles-in"),
            ("standout", "standout-in"),
            ("stunts", "stunts-in"),
        ] {
            line(key);
            tap(&[NAV_RIGHT]);
            save(name, big);
            if key == "stunts" {
                board().settings = Some(Settings::default());
                show_board();
                save("settings-from-map", big);
                board().settings = None;
            }
            tap(&[NAV_BACK]);
        }
        line("cards");
        tap(&[NAV_RIGHT, NAV_DOWN, NAV_DOWN]);
        save("cards-step", big);
        save("cards-step-720", (1280, 720));
        save("cards-step-narrow", (800, 900));
        tap(&[NAV_CONFIRM]);
        tap(&[NAV_DOWN]);
        save("cards-set-in", big);
        // With the statistics of a game, if given: a line each of what it is
        // of and whose, the value last.
        let mut counts = checklist::shares_for_tests(&[
            ("vehicles", 29.0),
            ("weapons", 40.0),
            ("stunts", 1.0),
            ("story", 30.0),
        ]);
        if let Ok(told) = std::env::var("VODKA_ACHIEVEMENTS_PREVIEW_STATS") {
            for l in std::fs::read_to_string(told).unwrap().lines() {
                let l: Vec<&str> = l.split('\t').collect();
                let hash = |i: usize| u32::from_str_radix(l.get(i)?, 16).ok();
                if let (Some(name), Some(of), Some(1..)) = (hash(1), hash(2), hash(4)) {
                    counts.any.insert((name, of));
                }
            }
        }
        // And what its lists of things have, the keys one after another.
        if let Ok(found) = std::env::var("VODKA_ACHIEVEMENTS_PREVIEW_FOUND") {
            let text = std::fs::read_to_string(found).unwrap();
            let keys = (text.split_whitespace()).map(|w| u32::from_str_radix(w, 16).unwrap());
            counts.found = keys.collect();
            counts.met = true;
        }
        // Stores robbed: two the game has as completed, two only robbed.
        let stores = checklist::shares_for_tests(&[("stickups", 4.0)]);
        counts.shares.extend(stores.shares);
        for store in [0xe60a_0b3d, 0x0bab_32ce, 0xa6bc_8c2f, 0x5ff9_fcd3] {
            counts.counters.insert((0x3cc7_fbb1, store), 1);
        }
        counts.completed = Some([0xe60a_0b3d, 0xa6bc_8c2f].into());
        checklist::set_for_tests(Some(counts), &[], checklist::Reading::Done);
        for key in [
            "stickups",
            "kenton",
            "underwater",
            "books",
            "hoops",
            "cards",
            "waink",
            "story",
            "gangs",
            "meditation",
            "races",
        ] {
            line(key);
            tap(&[NAV_RIGHT, NAV_DOWN]);
            save(&format!("{key}-found"), big);
            tap(&[NAV_BACK]);
        }
        // The stores one by one: robbed (yellow) and done.
        line("stickups");
        tap(&[NAV_RIGHT, NAV_CONFIRM, NAV_DOWN, NAV_DOWN, NAV_DOWN]);
        save("stickups-rows", big);
        tap(&[NAV_BACK]);
        for key in ["weapons", "vehicles", "animals"] {
            line(key);
            tap(&[NAV_RIGHT]);
            for (i, name) in ["in", "kind", "one"].into_iter().enumerate() {
                match i {
                    0 => {}
                    1 => tap(&[NAV_DOWN]),
                    _ => tap(&[NAV_CONFIRM, NAV_DOWN, NAV_DOWN]),
                }
                save(&format!("{key}-{name}"), big);
            }
            tap(&[NAV_SEARCH]);
            save(&format!("{key}-photo"), big);
            tap(&[NAV_BACK, NAV_BACK]);
        }
        for key in ["story", "tasks", "strangers"] {
            line(key);
            tap(&[NAV_RIGHT, NAV_DOWN]);
            save(&format!("{key}-in"), big);
            if ["story", "tasks", "strangers"].contains(&key) {
                // What its single ones are about, and one that can be missed.
                for (what, least) in [("step", false), ("missable", true)] {
                    {
                        let mut b = board();
                        for i in (0..b.items.len()).rev() {
                            if matches!(&b.items[i], Item::Head(h) if h.open == Some(false)) {
                                b.selected = i;
                                b.choose();
                            }
                        }
                        let is = |i: &Item| matches!(i, Item::Step(s) if !s.veiled && s.step.missable == least);
                        if let Some(i) = b.items.iter().rposition(is) {
                            b.selected = i;
                        }
                    }
                    show_board();
                    tap(&[NAV_UP, NAV_DOWN]);
                    save(&format!("{key}-{what}"), big);
                }
            }
            tap(&[NAV_BACK]);
        }
        board().narrow(Filter::Map);
        show_board();
        save("tab", big);
        save("tab-720", (1280, 720));
        map::set_for_tests(
            &["@explore", "@m_secrets"],
            &["flamingos", "ahol", "murals", "eggs"],
            &[],
        );
        board().refresh();
        tap(&[NAV_DOWN, NAV_DOWN]);
        save("tab-layers", big);
        tap(&[NAV_RIGHT]);
        save("tab-in", big);
        map::look_for_tests(-2_500.0, 1_500.0, 1.4);
        save("tab-near", big);
        board().device = Device::Keys;
        show_board();
        save("tab-keys", big);
        board().device = Device::PlayStation;
        map::me_for_tests(Some(Here {
            x: -2_350.0,
            y: 1_420.0,
            ahead: (0.6, 0.8),
        }));
        save("me-near", big);
        map::look_for_tests(-5_500.0, 1_500.0, 1.4);
        save("me-away", big);
        map::me_for_tests(None);
        board().device = Device::PlayStation;
        for (name, key, open) in [
            (
                "heat-animal",
                "a.alligator_american",
                ["@heat_animals", "w.reptiles_amphibians"],
            ),
            ("heat-vehicle", "", ["@heat_vehicles", "c.motorcycle"]),
        ] {
            let of = |s: &&map::Species| {
                s.key == key || key.is_empty() && s.key.starts_with("v.") && s.photo.is_some()
            };
            let key = map::data().species.iter().find(of).unwrap().key;
            let kind = map::data().kinds.iter().find(|k| {
                map::data().species[k.species.clone()]
                    .iter()
                    .any(|s| s.key == key)
            });
            map::set_for_tests(&[open[0], kind.unwrap().key], &[], &[key]);
            {
                let mut b = board();
                b.refresh();
                let on = |i: &Item| matches!(i, Item::Map(map::Row::Species { on: true, .. }));
                b.selected = b.items.iter().position(on).unwrap();
            }
            show_board();
            save(name, big);
        }
        board().search = "fleeca".into();
        board().narrow(Filter::Map);
        show_board();
        save("tab-search", big);
        board().close();
    }

    /// Writes the pictures as PNG files into `VODKA_ACHIEVEMENTS_PREVIEW`
    /// (a folder), over a grey ground where they are not drawn, to look at.
    #[test]
    #[ignore]
    fn preview() {
        let Some(dir) = std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW") else {
            return;
        };
        // The game's button pictures, if given: its icon movie (xbox.gfx)
        // and VODKA's PlayStation redraw of it (playstation.gfx).
        if let Some(from) = std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_PROMPTS") {
            let from = std::path::PathBuf::from(from);
            let mut known = PICTURES.lock().unwrap();
            for (name, playstation) in [("xbox.gfx", false), ("playstation.gfx", true)] {
                let Ok(movie) = std::fs::read(from.join(name)) else {
                    continue;
                };
                let movie = larp_formats::gfx::Movie::parse(&movie).expect(name);
                for number in [10, 30, 31, 34, 36] {
                    let class = format!("platform_xbsx.input_icons.Main_Button_{number}");
                    match movie.picture(class.as_bytes()) {
                        Some(p) => known.push(((playstation, number), Arc::new(p))),
                        None => eprintln!("{name}: icon {number} not read"),
                    }
                }
            }
        }
        // The maker's line at the page's bottom right, if given.
        struct Credited(String);
        impl Host for Credited {
            fn title_id(&self) -> u32 {
                0
            }
            fn file(&self, _: &str) -> Option<PathBuf> {
                None
            }
            fn credit(&self) -> Option<String> {
                Some(self.0.clone())
            }
            fn key(&self, name: &str) -> Option<u8> {
                keys::key(name)
            }
            fn key_name(&self, vk: u8) -> String {
                keys::key_name(vk)
            }
            fn last_input(&self) -> Option<LastInput> {
                None
            }
            fn set_toast_anchor(&self, _: u8) {}
            fn show_toast(&self, _: Painter) {}
            fn slide_toast(&self, _: u32) {}
            fn hide_toast(&self) {}
            fn show_board(&self, _: Painter) {}
            fn hide_board(&self) {}
        }
        if let Ok(credit) = std::env::var("VODKA_ACHIEVEMENTS_PREVIEW_CREDIT") {
            set_host(Box::leak(Box::new(Credited(credit))));
        }
        let dir = std::path::PathBuf::from(dir);
        std::fs::write(dir.join("chime.wav"), chime()).unwrap();
        let (got, names, config) = sample();
        // The notices too from VODKA_ACHIEVEMENTS_PREVIEW_FROM's names and
        // settings, if given.
        let (names, config) = match std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_FROM") {
            Some(from) => {
                let from = std::path::PathBuf::from(from);
                let read = |n: &str| decode(&std::fs::read(from.join(n)).unwrap());
                let mut c = parse_config(&read(CONFIG_FILE)).0;
                c.total = c.total.max(config.total);
                (parse_names(&read(NAMES_FILE)), c)
            }
            None => (names, config),
        };
        let (w, h) = (2560, 1440);
        // Which achievement the notice is for, if given.
        let one: u32 = std::env::var("VODKA_ACHIEVEMENTS_PREVIEW_ONE")
            .ok()
            .and_then(|id| id.parse().ok())
            .unwrap_or(1);
        let notices = [
            (
                "notice-one",
                NoticeData {
                    notice: Notice::One(one),
                    config: config.clone(),
                    done: if one == 1 { 2 } else { 12 },
                    entry: names.get(&one).cloned(),
                    icon: std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_FROM").and_then(|from| {
                        icons_in(
                            &std::path::PathBuf::from(from).join(ICONS_DIR),
                            std::iter::once(one),
                        )
                        .remove(&one)
                    }),
                    platinum: false,
                },
            ),
            (
                "notice-number",
                NoticeData {
                    notice: Notice::One(19),
                    config: config.clone(),
                    done: 2,
                    entry: None,
                    icon: None,
                    platinum: false,
                },
            ),
            (
                "notice-many",
                NoticeData {
                    notice: Notice::Many(12),
                    config: config.clone(),
                    done: 12,
                    entry: None,
                    icon: None,
                    platinum: false,
                },
            ),
            (
                "notice-platinum",
                NoticeData {
                    notice: Notice::One(55),
                    config: config.clone(),
                    done: 55,
                    entry: names.get(&55).cloned().or(Some(Entry {
                        name: "Vice ma swoją cenę!".into(),
                        points: Some(0),
                        ..Entry::default()
                    })),
                    icon: std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_FROM").and_then(|from| {
                        icons_in(
                            &std::path::PathBuf::from(from).join(ICONS_DIR),
                            std::iter::once(55),
                        )
                        .remove(&55)
                    }),
                    platinum: true,
                },
            ),
        ];
        // Each in every look: the own one as notice-one.png, the others as
        // notice-one-xbox.png and so on.
        for theme in NoticeTheme::ALL {
            for (name, data) in &notices {
                let data = NoticeData {
                    config: Config {
                        theme,
                        ..data.config.clone()
                    },
                    ..data.clone()
                };
                let mut image = paint_notice(&data, w, h).unwrap();
                // As a frame of its light shows it.
                let k = scale(h);
                let (_, radius) = theme.shape(k);
                let edge = edge_pixels(image.width, image.height, radius, 7.0 * k);
                with_light(
                    &mut image.pixels,
                    &edge,
                    0.12,
                    if data.platinum { 2 } else { 1 },
                );
                let file = match theme {
                    NoticeTheme::Own => format!("{name}.png"),
                    _ => format!("{name}-{}.png", theme.short()),
                };
                png(&dir.join(file), image.width, image.height, &shown(&image));
            }
        }
        // The page from the files in VODKA_ACHIEVEMENTS_PREVIEW_FROM (a title's
        // data folder), if given; else the sample.
        let (got, names, config) = match std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_FROM") {
            Some(from) => {
                let from = std::path::PathBuf::from(from);
                let read = |n: &str| decode(&std::fs::read(from.join(n)).unwrap());
                let got = parse_file(&read(FILE)).unwrap().0;
                let names = parse_names(&read(NAMES_FILE));
                let config = parse_config(&read(CONFIG_FILE)).0;
                (got, names, config)
            }
            None => (got, names, config),
        };
        let icons = std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_FROM")
            .map(|from| icons_in(&std::path::PathBuf::from(from).join(ICONS_DIR), 1..=200))
            .unwrap_or_default();
        let fold = items(&got, &config, &names, &Hidden::Folded).len() - 1;
        let first_masked = items(&got, &config, &names, &masked())
            .iter()
            .position(|i| matches!(i, Item::Masked { .. }))
            .unwrap_or(0);
        // English, from the English names' file if there is one.
        let english = std::env::var_os("VODKA_ACHIEVEMENTS_PREVIEW_FROM")
            .and_then(|from| {
                std::fs::read(std::path::PathBuf::from(from).join(names_file_for(Lang::En))).ok()
            })
            .map(|b| parse_names(&decode(&b)));
        if let Some(en) = &english {
            let config = Config {
                lang: Lang::En,
                ..config.clone()
            };
            let data = data_for(
                &got,
                &config,
                en,
                Hidden::Folded,
                1,
                Device::Xbox,
                icons.clone(),
            );
            let image = paint_board(&data, w, h).unwrap();
            png(
                &dir.join("page-en.png"),
                image.width,
                image.height,
                &shown(&image),
            );
        }
        for (name, hidden, selected, device) in [
            ("page", Hidden::Folded, 1, Device::Keys),
            ("page-fold", Hidden::Folded, fold, Device::Xbox),
            ("page-masked", masked(), first_masked, Device::PlayStation),
            ("page-shown", all_shown(&names), first_masked, Device::Xbox),
        ] {
            let data = data_for(
                &got,
                &config,
                &names,
                hidden,
                selected,
                device,
                icons.clone(),
            );
            let image = paint_board(&data, w, h).unwrap();
            png(
                &dir.join(format!("{name}.png")),
                image.width,
                image.height,
                &shown(&image),
            );
        }
        for (name, filter, search, device) in [
            ("page-filter", Filter::Locked, "", Device::PlayStation),
            ("page-gear", Filter::Locked, "", Device::PlayStation),
            ("page-search", Filter::All, "napad", Device::Keys),
            ("page-search-clicked", Filter::All, "", Device::Keys),
            ("page-search-all", Filter::All, "napad", Device::Keys),
            ("page-nothing", Filter::All, "qqq", Device::Xbox),
            ("page-keyboard", Filter::All, "raj", Device::PlayStation),
            ("page-keyboard-xbox", Filter::All, "raj", Device::Xbox),
            ("page-settings", Filter::All, "", Device::Keys),
            ("page-settings-pad", Filter::All, "", Device::Xbox),
            ("page-settings-hold", Filter::All, "", Device::PlayStation),
            ("page-settings-key", Filter::All, "", Device::Keys),
            ("page-settings-custom", Filter::All, "", Device::PlayStation),
        ] {
            // English words for an English page.
            let search = match (config.lang, search) {
                (Lang::En, "napad") => "rob",
                (Lang::En, "raj") => "par",
                _ => search,
            };
            let mut data = data_for(
                &got,
                &config,
                &names,
                Hidden::Folded,
                0,
                device,
                icons.clone(),
            );
            data.items = narrowed(data.items, filter, search);
            data.filter = filter;
            data.search = search.to_string();
            if name.starts_with("page-keyboard") {
                data.keyboard = Some(Osk {
                    row: 2,
                    col: 4,
                    ..Osk::new()
                });
                data.cursor = 2;
                data.pressed = Some(Press::Key(0, 0));
            }
            if let Some(what) = name.strip_prefix("page-settings") {
                let now = std::time::Instant::now();
                data.settings = Some(Settings {
                    ..Settings::default()
                });
                data.settings = Some(Settings {
                    confirm: None,
                    done: None,
                    row: match what {
                        "-pad" | "-hold" => 1,
                        "" => 3,
                        _ => 0,
                    },
                    capture: match what {
                        "-hold" => Some(Capture::Pad {
                            armed: true,
                            held: 0x100 | 0x200 | PAD_DOWN,
                            since: now - Duration::from_millis(600),
                            started: now,
                        }),
                        "-key" => Some(Capture::Key),
                        _ => None,
                    },
                    refused: what == "-key",
                    editor: what == "-custom",
                    scroll: 0,
                });
                if what == "-custom" {
                    let c = &mut data.config;
                    c.custom = true;
                    c.custom_layout = NoticeTheme::Glass;
                    c.theme = NoticeTheme::Glass;
                    c.custom_accent = [0xff, 0x5c, 0xa8];
                    c.custom_background = 3;
                    c.custom_effect = 2;
                }
                if what == "-pad" {
                    data.config.pad_open = PadOpen::Combo(0x100 | 0x200 | PAD_DOWN);
                }
            }
            data.focus = name.starts_with("page-search-");
            data.all = name == "page-search-all";
            data.on_gear = name == "page-gear";
            if name == "page-filter" {
                data.pressed = Some(Press::Filter);
            }
            data.selected = data.items.iter().position(Item::selectable).unwrap_or(0);
            data.scroll = 0.0;
            let image = paint_board(&data, w, h).unwrap();
            png(
                &dir.join(format!("{name}.png")),
                image.width,
                image.height,
                &shown(&image),
            );
        }
        // The page in each look, and in two of the custom style's.
        let pink = Config {
            custom: true,
            theme: NoticeTheme::Glass,
            custom_layout: NoticeTheme::Glass,
            custom_accent: [0xff, 0x5c, 0xa8],
            custom_background: 3,
            custom_effect: 2,
            ..config.clone()
        };
        let orange = Config {
            theme: NoticeTheme::Own,
            custom_layout: NoticeTheme::Own,
            custom_accent: [0xff, 0x9d, 0x3c],
            custom_background: 2,
            custom_effect: 0,
            ..pink.clone()
        };
        let looks = NoticeTheme::ALL
            .map(|theme| {
                let config = Config {
                    theme,
                    ..config.clone()
                };
                (theme.short(), config)
            })
            .into_iter()
            .chain([("pink", pink), ("orange", orange)]);
        for (name, config) in looks {
            let data = data_for(
                &got,
                &config,
                &names,
                Hidden::Folded,
                1,
                Device::Xbox,
                icons.clone(),
            );
            let image = paint_board(&data, w, h).unwrap();
            png(
                &dir.join(format!("page-look-{name}.png")),
                image.width,
                image.height,
                &shown(&image),
            );
            let notice = NoticeData {
                notice: Notice::One(one),
                done: 12,
                entry: names.get(&one).cloned(),
                icon: icons.get(&one).cloned(),
                platinum: false,
                config,
            };
            let image = paint_notice(&notice, w, h).unwrap();
            png(
                &dir.join(format!("notice-look-{name}.png")),
                image.width,
                image.height,
                &shown(&image),
            );
        }
        // Each language: its page, its settings and a notice, with its
        // built-in names.
        for lang in Lang::ALL {
            let code = lang.code();
            let names = parse_names(built_in_names(0x7952_987A, lang).unwrap());
            let config = Config {
                lang,
                ..config.clone()
            };
            let notice = NoticeData {
                notice: Notice::One(one),
                config: config.clone(),
                done: 12,
                entry: names.get(&one).cloned(),
                icon: icons.get(&one).cloned(),
                platinum: false,
            };
            let image = paint_notice(&notice, w, h).unwrap();
            png(
                &dir.join(format!("lang-{code}-notice.png")),
                image.width,
                image.height,
                &shown(&image),
            );
            for settings in [false, true] {
                let mut data = data_for(
                    &got,
                    &config,
                    &names,
                    Hidden::Folded,
                    1,
                    Device::Xbox,
                    icons.clone(),
                );
                if settings {
                    data.settings = Some(Settings::default());
                }
                let image = paint_board(&data, w, h).unwrap();
                let what = if settings { "settings" } else { "page" };
                png(
                    &dir.join(format!("lang-{code}-{what}.png")),
                    image.width,
                    image.height,
                    &shown(&image),
                );
            }
        }
        // The checklist: in each language, then how it looks read, ticked
        // and not found.
        use checklist::Reading;
        let mut counts = Counts::default();
        for (row, share) in [
            (0, 47.31),
            (0xae6e_9c22, 56.43),
            (0x9cf7_e52d, 52.475),
            (0x3361_65a1, 100.0),
            (0xff8e_60ab, 27.27),
            (0x9fd5_c77f, 100.0),
            (0x986f_9d9b, 89.72),
            (0xf210_0f6e, 100.0),
            (0x3854_e2d1, 37.0),
            (0x5768_2bab, 100.0),
            (0x0a1a_8fe7, 41.67),
        ] {
            counts.shares.insert(row, share);
        }
        counts.counters.insert((0x41f1_4d28, 0x5768_2bab), 96);
        // The missions done in a real run, if given (hashes, by commas).
        if let Ok(done) = std::env::var("VODKA_ACHIEVEMENTS_PREVIEW_MISSIONS") {
            let hash = |h: &str| u32::from_str_radix(h, 16).ok();
            counts.missions = done.split(',').filter_map(hash).collect();
            counts.shares.insert(0xae6e_9c22, 19.8);
            counts.shares.insert(0x9cf7_e52d, 36.63);
        }
        for place in [0x7c33_2f0a, 0x02ac_6134, 0x0304_0242] {
            counts.counters.insert((0x3cc7_fbb1, place), 1);
        }
        let own = [
            ("waink", 52),
            ("murals", 5),
            ("doubloons", 12),
            ("strangers/skunk-apeology-101", 1),
            ("strangers/maritime-disputes", 1),
            ("strangers/search-the-dive-sites", 1),
            ("banks/fleeca-key-lento-small", 1),
        ];
        let pad = Device::PlayStation;
        let (no, yes) = (false, true);
        type Shot = (String, Lang, Device, &'static str, bool, Reading, [bool; 4]);
        let story = [yes, no, no, no];
        let mut shots: Vec<Shot> = Vec::new();
        for l in Lang::ALL {
            let name = format!("lang-{}-checklist", l.code());
            shots.push((name, l, pad, "story", no, Reading::Done, story));
            let name = format!("lang-{}-checklist-banks", l.code());
            shots.push((name, l, pad, "banks", yes, Reading::Done, [yes; 4]));
            let name = format!("lang-{}-checklist-tasks", l.code());
            shots.push((name, l, pad, "tasks", yes, Reading::Failed, [yes; 4]));
            let name = format!("lang-{}-checklist-shops", l.code());
            shots.push((name, l, pad, "stickups", no, Reading::Busy, [no; 4]));
        }
        let keys = Device::Keys;
        for (name, device, line, deep, reading, open) in [
            ("checklist-story", pad, "story", yes, Reading::Done, story),
            ("checklist-new", keys, "story", no, Reading::Never, story),
            ("checklist-tasks", pad, "tasks", yes, Reading::Done, story),
            ("checklist-fail", keys, "gangs", yes, Reading::Failed, story),
            (
                "checklist-strangers",
                pad,
                "strangers",
                yes,
                Reading::Done,
                story,
            ),
            (
                "checklist-waink",
                Device::Xbox,
                "waink",
                yes,
                Reading::Done,
                [no, yes, no, no],
            ),
            (
                "checklist-hoops",
                keys,
                "hoops",
                yes,
                Reading::Done,
                [no, yes, no, no],
            ),
            (
                "checklist-stunts",
                pad,
                "stunts",
                no,
                Reading::Done,
                [no, yes, no, no],
            ),
        ] {
            let name = name.into();
            shots.push((name, Lang::Pl, device, line, deep, reading, open));
        }
        for (name, lang, device, line, deep, reading, open) in shots {
            checklist::unfold_for_tests(open);
            let counts = (reading == Reading::Done).then(|| counts.clone());
            checklist::set_for_tests(counts, &own, reading);
            let config = Config {
                lang,
                ..config.clone()
            };
            let mut data = data_for(
                &got,
                &config,
                &names,
                Hidden::Folded,
                1,
                device,
                icons.clone(),
            );
            show_checklist(&mut data, line, deep);
            for (w, h, size) in [(w, h, ""), (1280, 720, "-720"), (800, 900, "-narrow")] {
                // (The small ones in one language.)
                if !size.is_empty() && !name.starts_with("checklist-") {
                    continue;
                }
                let image = paint_board(&data, w, h).unwrap();
                png(
                    &dir.join(format!("{name}{size}.png")),
                    image.width,
                    image.height,
                    &shown(&image),
                );
            }
        }
        checklist::set_for_tests(None, &[], Reading::Never);
        checklist::unfold_for_tests([true, false, false, false]);
    }

    /// The story's line gone into, with `search` typed.
    fn open_the_story(search: &str) {
        use checklist::Reading;
        checklist::set_for_tests(None, &[], Reading::Never);
        checklist::unfold_for_tests([true, false, false, false]);
        {
            let mut b = board();
            b.open = true;
            b.line = "story";
            b.search = search.into();
            b.narrow(Filter::All);
            b.narrow(Filter::Checklist);
        }
        board_input(0);
        let mut b = board();
        b.surface();
        let story = |i: &Item| matches!(i, Item::Goal(g) if g.line.key == "story");
        b.selected = b.items.iter().position(story).unwrap();
        b.go_in();
        assert!(b.deep);
    }

    /// The headings in the right column: where, and whether open.
    fn headings() -> Vec<(usize, Option<bool>)> {
        (board().items.iter().enumerate())
            .filter_map(|(i, it)| match it {
                Item::Head(h) => Some((i, h.open)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_heading_unfolds_under_a_search_for_its_line() {
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let tap = |bit| {
            board_input(bit);
            board_input(0);
        };
        let name = checklist::text(config().lang, "story").0;
        let mut out = Vec::new();
        for search in ["", name] {
            open_the_story(search);
            let (i, _) = (headings().into_iter())
                .find(|h| h.1 == Some(false))
                .expect("a folded heading");
            board().selected = i;
            tap(NAV_CONFIRM);
            let open = |b: &Board| match &b.items[i] {
                Item::Head(h) => h.open,
                _ => None,
            };
            out.push(open(&board()));
            // And it folds again.
            tap(NAV_CONFIRM);
            out.push(open(&board()));
            board().close();
        }
        assert_eq!(out, [Some(true), Some(false), Some(true), Some(false)]);
        // What a search of the steps finds is all shown, nothing folded.
        open_the_story("");
        let step = (board().items.iter())
            .find_map(|i| match i {
                Item::Step(s) if !s.veiled => Some(s.step.name(config().lang).to_string()),
                _ => None,
            })
            .expect("a step shown");
        board().close();
        open_the_story(&step);
        let heads = headings();
        assert!(!heads.is_empty() && heads.iter().all(|h| h.1.is_none()));
        assert!((board().items.iter()).any(|i| matches!(i, Item::Step(_))));
        board().close();
        board().search.clear();
        checklist::unfold_for_tests([true, false, false, false]);
    }

    #[test]
    fn the_chosen_heading_stays_chosen_when_counts_arrive() {
        use checklist::Reading;
        let _page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
        open_the_story("");
        let heads = headings();
        // The second folded heading is chosen.
        let (i, _) = (heads.iter().filter(|h| h.1 == Some(false)))
            .nth(1)
            .copied()
            .unwrap();
        let title = |b: &Board, i: usize| match &b.items[i] {
            Item::Head(h) => h.title.clone(),
            other => format!("{:?}", names_of(std::slice::from_ref(other))),
        };
        let chosen = title(&board(), i);
        board().selected = i;
        // The steps under the first heading done, as the game's counts
        // would tell: the story goes on under the next one, unfolded.
        let keys: Vec<String> = {
            let b = board();
            let next = heads.get(1).map_or(b.items.len(), |h| h.0);
            (b.items[heads[0].0..next].iter())
                .filter_map(|it| match it {
                    Item::Step(s) => Some(s.place_key()),
                    _ => None,
                })
                .collect()
        };
        let own: Vec<(&str, u32)> = keys.iter().map(|k| (k.as_str(), 1)).collect();
        checklist::set_for_tests(None, &own, Reading::Never);
        checklist::counts_read(None);
        let now = {
            let b = board();
            title(&b, b.selected)
        };
        board().close();
        checklist::set_for_tests(None, &[], Reading::Never);
        checklist::unfold_for_tests([true, false, false, false]);
        assert_eq!(now, chosen);
    }
}
