//! The window the mod greets with, once: what opens the list, how the notices
//! look, and what else the settings have. The settings' last row opens it
//! again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use super::checklist::word;
use super::{
    ACCENT_CHOICES, Board, BoardData, Capture, Config, DEFAULT_ACCENT, Device, Glyph, Image, Lang,
    NAV_BACK, NAV_CONFIRM, NAV_DOWN, NAV_FILTER, NAV_FILTER_BACK, NAV_LEFT, NAV_MENU, NAV_RIGHT,
    NAV_UP, NoticeTheme, Press, Prompts, ROWS, Row, Settings, accent_of, change_config,
    choose_theme, config, end_capture, gear, glyph, glyphs, hex_text, host, key_or_pad,
    notice_canvas, paint, pal, press, pressed_prompt, rounded_mask, sample_data, scale,
    settings_choose, settings_step, small_top, use_list_look, words,
};

/// What is chosen in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    Key,
    Pad,
    /// By `NoticeTheme::ALL`, then the custom one.
    Theme(usize),
    /// The theme's own accent, then `ACCENT_CHOICES`.
    Accent(usize),
    /// The notices' sound: left and right step through the styles.
    Sound,
    Go,
}

/// Left, top, right and bottom.
type Area = [f32; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Welcome {
    pub(crate) spot: Spot,
    /// It was opened from the settings, and goes back to them.
    pub(crate) again: bool,
}

const THEMES: usize = NoticeTheme::ALL.len() + 1;
const ACROSS: usize = 3;
const ACCENTS: usize = ACCENT_CHOICES.len() + 1;

/// The window's size, at 1080 rows, and the least room around it.
const WIDE: f32 = 1720.0;
const TALL: f32 = 984.0;
const AROUND: f32 = 40.0;

/// The window shows (for the place and the opacity of the page's picture).
static SHOWS: AtomicBool = AtomicBool::new(false);
/// Where what can be chosen is, as last painted, each 0 to 1 of the output.
static SPOTS: Mutex<Vec<(Spot, Area)>> = Mutex::new(Vec::new());

pub(crate) fn shows() -> bool {
    SHOWS.load(Ordering::Acquire)
}

/// The window, in place of what the open page shows.
pub(crate) fn open(b: &mut Board, again: bool) {
    let spot = Spot::Theme(theme_now(config()).unwrap_or(0));
    b.welcome = Some(Welcome { spot, again });
    b.settings = Some(Settings::default());
    b.keyboard = None;
    SHOWS.store(true, Ordering::Release);
}

/// The window is closed: it does not greet again.
pub(crate) fn closed(b: &mut Board) {
    SHOWS.store(false, Ordering::Release);
    if b.welcome.take().is_some() && config().tutorial {
        change_config(|c| c.tutorial = false, "tutorial", "off");
    }
}

fn leave(b: &mut Board) {
    if b.welcome.is_some_and(|w| w.again) {
        closed(b);
        b.settings = Some(Settings {
            row: ROWS
                .iter()
                .position(|&r| r == Row::Tutorial)
                .unwrap_or(ROWS.len() - 1),
            ..Settings::default()
        });
    } else {
        b.close();
    }
}

/// Which of the window's themes is in use (none: one of a file).
fn theme_now(c: &Config) -> Option<usize> {
    if c.custom {
        return Some(THEMES - 1);
    }
    let own = c.custom_theme.is_none();
    NoticeTheme::ALL.iter().position(|&t| own && t == c.theme)
}

fn set_theme(at: usize) {
    choose_theme(NoticeTheme::ALL.get(at).map_or("custom", |t| t.name()));
}

/// The colour an accent of the window sets. The default one in the settings
/// means "the theme's own", so that green is written a shade off it.
fn accent_at(at: usize) -> paint::Rgb {
    let mut rgb = at
        .checked_sub(1)
        .and_then(|i| ACCENT_CHOICES.get(i).copied())
        .unwrap_or(DEFAULT_ACCENT);
    if at > 0 && rgb == DEFAULT_ACCENT {
        rgb[2] += 1;
    }
    rgb
}

/// Which of the window's accents is in use.
fn accent_now(c: &Config) -> Option<usize> {
    let rgb = if c.custom && c.accent == DEFAULT_ACCENT {
        c.custom_accent
    } else {
        c.accent
    };
    (0..ACCENTS).find(|&i| accent_at(i) == rgb)
}

fn set_accent(at: usize) {
    let rgb = accent_at(at);
    if !config().custom {
        change_config(|c| c.accent = rgb, "accent", &hex_text(rgb));
        return;
    }
    // The custom style has its own, which the settings change too.
    change_config(|c| c.custom_accent = rgb, "custom_accent", &hex_text(rgb));
    super::no_accent();
}

/// Where a move goes from `spot`, with these theme and accent in use.
fn moved(spot: Spot, nav: u32, theme: usize, accent: usize) -> Spot {
    match (spot, nav) {
        (Spot::Key, NAV_DOWN) => Spot::Pad,
        (Spot::Key, NAV_RIGHT) => Spot::Theme(0),
        (Spot::Pad, NAV_UP) => Spot::Key,
        (Spot::Pad, NAV_DOWN) => Spot::Go,
        (Spot::Pad, NAV_RIGHT) => Spot::Theme(ACROSS),
        (Spot::Theme(0), NAV_LEFT) => Spot::Key,
        (Spot::Theme(i), NAV_LEFT) if i % ACROSS == 0 => Spot::Pad,
        (Spot::Theme(i), NAV_LEFT) => Spot::Theme(i - 1),
        (Spot::Theme(i), NAV_RIGHT) if i % ACROSS + 1 < ACROSS => Spot::Theme(i + 1),
        (Spot::Theme(i), NAV_UP) if i >= ACROSS => Spot::Theme(i - ACROSS),
        (Spot::Theme(i), NAV_DOWN) if i + ACROSS < THEMES => Spot::Theme(i + ACROSS),
        (Spot::Theme(_), NAV_DOWN) => Spot::Accent(accent),
        (Spot::Accent(0), NAV_LEFT) => Spot::Pad,
        (Spot::Accent(i), NAV_LEFT) => Spot::Accent(i - 1),
        (Spot::Accent(i), NAV_RIGHT) if i + 1 < ACCENTS => Spot::Accent(i + 1),
        (Spot::Accent(_), NAV_UP) => Spot::Theme(theme.max(ACROSS)),
        (Spot::Accent(_), NAV_DOWN) => Spot::Sound,
        (Spot::Sound, NAV_UP) => Spot::Accent(accent),
        (Spot::Sound, NAV_DOWN) => Spot::Go,
        (Spot::Go, NAV_UP) => Spot::Sound,
        (Spot::Go, NAV_LEFT) => Spot::Pad,
        _ => spot,
    }
}

/// What is chosen is pressed.
fn choose(b: &mut Board, spot: Spot) {
    match spot {
        Spot::Key | Spot::Pad => {
            let row = if spot == Spot::Key {
                Row::Key
            } else {
                Row::Pad
            };
            b.settings = Some(Settings {
                row: ROWS.iter().position(|&r| r == row).unwrap_or(0),
                ..Settings::default()
            });
            settings_choose(b);
        }
        Spot::Theme(i) => set_theme(i),
        Spot::Accent(i) => set_accent(i),
        Spot::Sound => settings_step(Row::SoundStyle, true),
        Spot::Go => leave(b),
    }
}

/// The page's actions while the window shows.
pub(crate) fn input(b: &mut Board, acts: u32, pressed: u32) {
    let Some(mut w) = b.welcome else {
        return;
    };
    match b.settings.and_then(|s| s.capture) {
        // The pad's buttons are what is waited for (`pad_buttons`).
        Some(Capture::Pad { .. }) => return,
        Some(Capture::Key) => {
            if pressed & NAV_BACK != 0 {
                end_capture(b);
            }
            return;
        }
        None => {}
    }
    for (bit, what) in [
        (NAV_UP, Press::Up),
        (NAV_DOWN, Press::Down),
        (NAV_LEFT, Press::Left),
        (NAV_RIGHT, Press::Right),
        (NAV_FILTER_BACK, Press::FilterBack),
        (NAV_FILTER, Press::Filter),
        (NAV_CONFIRM, Press::Confirm),
        (NAV_BACK, Press::Back),
    ] {
        if acts & bit != 0 {
            press(b, what);
        }
    }
    if pressed & NAV_BACK != 0 {
        return leave(b);
    }
    // Start (Menu, Options), the game's own pause button: the window's
    // button, as it pauses the game to begin playing.
    if pressed & NAV_MENU != 0 {
        press(b, Press::Gear);
        return choose(b, Spot::Go);
    }
    let theme = theme_now(config());
    if pressed & (NAV_FILTER | NAV_FILTER_BACK) != 0 {
        let by = if pressed & NAV_FILTER != 0 {
            1
        } else {
            THEMES - 1
        };
        let next = theme.map_or(0, |t| (t + by) % THEMES);
        set_theme(next);
        w.spot = Spot::Theme(next);
    }
    let accent = accent_now(config()).unwrap_or(0);
    for nav in [NAV_UP, NAV_DOWN, NAV_LEFT, NAV_RIGHT] {
        if acts & nav == 0 {
            continue;
        }
        if w.spot == Spot::Sound && nav & (NAV_LEFT | NAV_RIGHT) != 0 {
            settings_step(Row::SoundStyle, nav == NAV_RIGHT);
        } else {
            w.spot = moved(w.spot, nav, theme.unwrap_or(0), accent);
        }
    }
    b.welcome = Some(w);
    if pressed & NAV_CONFIRM != 0 {
        choose(b, w.spot);
    }
}

/// The mouse over the output (0 to 1 each way) moved or clicked; whether the
/// window is to be shown again.
pub(crate) fn pointer(b: &mut Board, x: f32, y: f32, click: bool) -> bool {
    let Some(mut w) = b.welcome else {
        return false;
    };
    if b.settings.is_some_and(|s| s.capture.is_some()) {
        if click {
            end_capture(b);
        }
        return click;
    }
    let hit = SPOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(_, [x0, y0, x1, y1])| (*x0..*x1).contains(&x) && (*y0..*y1).contains(&y))
        .map(|&(spot, _)| spot);
    let Some(spot) = hit else {
        return false;
    };
    let moved = std::mem::replace(&mut w.spot, spot) != spot;
    b.welcome = Some(w);
    if click {
        press(b, Press::Confirm);
        choose(b, spot);
    }
    moved || click
}

// ------------------------------------------------------------ the pads

/// A part of a pad, in a drawing `DRAWN` wide.
enum Part {
    /// The body: where its edge starts, then curves (two controls and an
    /// end each).
    Body((f32, f32), &'static [[f32; 6]]),
    Disc(f32, f32, f32),
    Box(f32, f32, f32, f32, f32),
}

/// What colour a part has.
#[derive(Clone, Copy)]
enum Ink {
    Body,
    Well,
    Light,
    Lit,
}

const DRAWN: f32 = 120.0;

/// Pads by their shapes only (no maker's marks), the button that opens the
/// list lit: one with the sticks apart, and one with a touch pad.
const PADS: [&[(Ink, Part)]; 2] = [
    &[
        (
            Ink::Body,
            Part::Body(
                (33.0, 13.0),
                &[
                    [39.0, 8.0, 46.0, 9.0, 50.0, 12.0],
                    [50.0, 12.0, 70.0, 12.0, 70.0, 12.0],
                    [74.0, 9.0, 81.0, 8.0, 87.0, 13.0],
                    [99.0, 19.0, 109.0, 45.0, 111.0, 62.0],
                    [112.0, 75.0, 104.0, 81.0, 97.0, 78.0],
                    [89.0, 75.0, 85.0, 62.0, 76.0, 58.0],
                    [76.0, 58.0, 44.0, 58.0, 44.0, 58.0],
                    [35.0, 62.0, 31.0, 75.0, 23.0, 78.0],
                    [16.0, 81.0, 8.0, 75.0, 9.0, 62.0],
                    [11.0, 45.0, 21.0, 19.0, 33.0, 13.0],
                ],
            ),
        ),
        (Ink::Well, Part::Disc(34.0, 28.0, 9.0)),
        (Ink::Light, Part::Disc(34.0, 28.0, 6.0)),
        (Ink::Well, Part::Disc(73.0, 45.0, 9.0)),
        (Ink::Light, Part::Disc(73.0, 45.0, 6.0)),
        (Ink::Light, Part::Box(44.0, 38.0, 49.0, 53.0, 1.2)),
        (Ink::Light, Part::Box(39.0, 43.0, 54.0, 48.0, 1.2)),
        (Ink::Light, Part::Disc(86.0, 20.5, 3.1)),
        (Ink::Light, Part::Disc(93.5, 28.0, 3.1)),
        (Ink::Light, Part::Disc(86.0, 35.5, 3.1)),
        (Ink::Light, Part::Disc(78.5, 28.0, 3.1)),
        (Ink::Well, Part::Disc(60.0, 21.0, 7.4)),
        (Ink::Lit, Part::Disc(60.0, 21.0, 5.6)),
    ],
    &[
        (
            Ink::Body,
            Part::Body(
                (27.0, 13.0),
                &[
                    [31.0, 9.0, 38.0, 9.0, 42.0, 11.0],
                    [42.0, 11.0, 78.0, 11.0, 78.0, 11.0],
                    [82.0, 9.0, 89.0, 9.0, 93.0, 13.0],
                    [101.0, 20.0, 110.0, 47.0, 112.0, 65.0],
                    [113.0, 78.0, 104.0, 83.0, 98.0, 77.0],
                    [92.0, 71.0, 90.0, 60.0, 82.0, 57.0],
                    [82.0, 57.0, 38.0, 57.0, 38.0, 57.0],
                    [30.0, 60.0, 28.0, 71.0, 22.0, 77.0],
                    [16.0, 83.0, 7.0, 78.0, 8.0, 65.0],
                    [10.0, 47.0, 19.0, 20.0, 27.0, 13.0],
                ],
            ),
        ),
        (Ink::Well, Part::Box(43.0, 13.0, 77.0, 33.0, 4.0)),
        (Ink::Light, Part::Box(25.7, 19.0, 30.3, 27.0, 1.2)),
        (Ink::Light, Part::Box(25.7, 30.0, 30.3, 38.0, 1.2)),
        (Ink::Light, Part::Box(18.5, 26.2, 26.5, 30.8, 1.2)),
        (Ink::Light, Part::Box(29.5, 26.2, 37.5, 30.8, 1.2)),
        (Ink::Light, Part::Disc(92.0, 20.5, 3.1)),
        (Ink::Light, Part::Disc(99.5, 28.5, 3.1)),
        (Ink::Light, Part::Disc(92.0, 36.5, 3.1)),
        (Ink::Light, Part::Disc(84.5, 28.5, 3.1)),
        (Ink::Well, Part::Disc(44.0, 47.0, 9.0)),
        (Ink::Light, Part::Disc(44.0, 47.0, 6.0)),
        (Ink::Well, Part::Disc(76.0, 47.0, 9.0)),
        (Ink::Light, Part::Disc(76.0, 47.0, 6.0)),
        (Ink::Well, Part::Disc(60.0, 41.0, 5.6)),
        (Ink::Lit, Part::Disc(60.0, 41.0, 4.2)),
    ],
];

/// The points of a body's edge, each put where it is drawn by `at`.
fn edge(
    from: (f32, f32),
    curves: &[[f32; 6]],
    at: impl Fn(f32, f32) -> (f32, f32),
) -> Vec<(f32, f32)> {
    const STEPS: u8 = 10;
    let mut p = from;
    let mut out = Vec::new();
    for &[ax, ay, bx, by, x, y] in curves {
        for i in 1..=STEPS {
            let t = f32::from(i) / f32::from(STEPS);
            let u = 1.0 - t;
            let on = |p: f32, a: f32, b: f32, q: f32| {
                u * u * u * p + 3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t * q
            };
            out.push(at(on(p.0, ax, bx, x), on(p.1, ay, by, y)));
        }
        p = (x, y);
    }
    out
}

/// Both pads, the last ending at `right` and their middle at `cy`; where
/// they start. `under` is what they are drawn on.
pub(crate) fn pads(
    c: &mut paint::Canvas,
    right: f32,
    cy: f32,
    k: f32,
    accent: paint::Rgb,
    under: paint::Rgb,
) -> f32 {
    let (wide, gap) = (50.0 * k, 12.0 * k);
    let s = wide / DRAWN;
    let left = right - 2.0 * wide - gap;
    for (i, parts) in PADS.iter().enumerate() {
        let (x0, y0) = (left + i as f32 * (wide + gap), cy - 44.5 * s);
        let at = |x: f32, y: f32| (x0 + x * s, y0 + y * s);
        for (ink, part) in *parts {
            let rgb = match ink {
                Ink::Body => paint::mix(pal().white, under, 0.15),
                Ink::Well => under,
                Ink::Light => paint::mix(under, pal().white, 0.3),
                Ink::Lit => accent,
            };
            match *part {
                Part::Body(from, curves) => c.polygon(&edge(from, curves, at), rgb),
                Part::Disc(x, y, r) => {
                    let (x, y) = at(x, y);
                    c.disc(x, y, r * s, rgb);
                }
                Part::Box(ax, ay, bx, by, r) => {
                    let ((ax, ay), (bx, by)) = (at(ax, ay), at(bx, by));
                    c.rounded(ax, ay, bx, by, r * s, rgb);
                }
            }
        }
    }
    left
}

// ------------------------------------------------------------ painting

/// A font's size and weight, in the window's units.
type Pen = (f32, i32);

/// The window's picture, drawn on in units at 1080 rows.
struct Sheet {
    c: paint::Canvas,
    k: f32,
    /// Texts that did not fit, even smaller.
    cut: Vec<String>,
}

impl Sheet {
    fn font(&self, (px, weight): Pen) -> paint::Font {
        paint::font(px * self.k, weight)
    }

    fn wide(&mut self, t: &str, pen: Pen) -> f32 {
        let f = self.font(pen);
        self.c.width(t, f) / self.k
    }

    fn area(&mut self, [x0, y0, x1, y1]: Area, r: f32, rgb: paint::Rgb) {
        let k = self.k;
        self.c.rounded(x0 * k, y0 * k, x1 * k, y1 * k, r * k, rgb);
    }

    fn disc(&mut self, x: f32, y: f32, r: f32, rgb: paint::Rgb) {
        let k = self.k;
        self.c.disc(x * k, y * k, r * k, rgb);
    }

    /// Where `t` ends.
    fn text(&mut self, x: f32, top: f32, t: &str, pen: Pen, rgb: paint::Rgb) -> f32 {
        let (f, k) = (self.font(pen), self.k);
        self.c.text(x * k, top * k, t, f, rgb);
        x + self.wide(t, pen)
    }

    /// `t` as it fits in `room`: in smaller letters, at last cut.
    fn fit(&mut self, t: &str, (px, weight): Pen, room: f32) -> (String, Pen) {
        let mut pen = (px, weight);
        while self.wide(t, pen) > room && pen.0 > px * 0.76 {
            pen.0 -= 0.5;
        }
        let f = self.font(pen);
        let shown = self.c.fitted(t, f, room * self.k);
        if shown != t {
            self.cut.push(t.to_owned());
        }
        (shown, pen)
    }

    /// `t` from `x`, no wider than `room`, the small letters' middle at `cy`.
    fn line(&mut self, (x, cy): (f32, f32), t: &str, pen: Pen, rgb: paint::Rgb, room: f32) {
        let (t, pen) = self.fit(t, pen, room);
        self.text(x, small_top(cy, paint::font(pen.0, pen.1)), &t, pen, rgb);
    }

    /// The same with its middle at `x`.
    fn middle(&mut self, (x, cy): (f32, f32), t: &str, pen: Pen, rgb: paint::Rgb, room: f32) {
        let (t, pen) = self.fit(t, pen, room);
        let x = x - self.wide(&t, pen) / 2.0;
        self.text(x, small_top(cy, paint::font(pen.0, pen.1)), &t, pen, rgb);
    }

    /// A row's box, in the accent's frame when `on`; its colour.
    fn frame(&mut self, at: Area, on: bool, accent: paint::Rgb) -> paint::Rgb {
        if !on {
            self.area(at, 9.0, pal().card);
            return pal().card;
        }
        let lit = paint::mix(pal().card, pal().white, 0.07);
        self.area(at, 9.0, accent);
        self.area(grown(at, -3.0), 7.0, lit);
        lit
    }
}

fn grown([x0, y0, x1, y1]: Area, by: f32) -> Area {
    [x0 - by, y0 - by, x1 + by, y1 + by]
}

/// `t` with its first letter large.
pub(crate) fn large(t: &str) -> String {
    let mut chars = t.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_uppercase().collect::<String>() + chars.as_str()
    })
}

const DARK: paint::Rgb = [0x10, 0x10, 0x12];
const HEADING: Pen = (15.0, 600);
const NAME: Pen = (20.0, 600);
const DETAIL: Pen = (16.0, 400);

pub(crate) fn paint(d: &BoardData, w: &Welcome, ow: u32, oh: u32) -> Option<Image> {
    let k = scale(oh)
        .min(oh as f32 / 1080.0)
        .min(ow as f32 / (WIDE + AROUND));
    let (iw, ih) = ((WIDE * k) as u32, (TALL * k) as u32);
    let mut s = Sheet {
        c: paint::Canvas::new(iw, ih)?,
        k,
        cut: Vec::new(),
    };
    let spots = draw(&mut s, d, w)?;
    if cfg!(test) {
        assert!(s.cut.is_empty(), "{:?}: {:?}", d.config.lang, s.cut);
    }
    // Where they are in the output: the window is in its middle.
    let (x0, y0) = ((ow - iw) as f32 / 2.0, (oh - ih) as f32 / 2.0);
    let x = |x: f32| (x0 + x * k) / ow as f32;
    let y = |y: f32| (y0 + y * k) / oh as f32;
    *SPOTS.lock().unwrap_or_else(PoisonError::into_inner) = spots
        .into_iter()
        .map(|(spot, [l, t, r, b])| (spot, [x(l), y(t), x(r), y(b)]))
        .collect();
    Some(Image {
        width: iw,
        height: ih,
        pixels: s.c.finish(),
        mask: Some(rounded_mask(iw, ih, 18.0 * k)),
    })
}

fn draw(s: &mut Sheet, d: &BoardData, w: &Welcome) -> Option<Vec<(Spot, Area)>> {
    use_list_look(&d.config);
    let lang = d.config.lang;
    let accent = accent_of(&d.config);
    let k = s.k;
    s.c.fill(pal().page);
    let (left, right) = (32.0, WIDE - 32.0);
    // The title.
    s.area([left, 28.0, left + 72.0, 100.0], 14.0, pal().badge);
    let (x, y) = ((left + 36.0) * k, 64.0 * k);
    s.c.trophy(x, y, 43.0 * k, accent, pal().badge);
    let title = word(lang, "@w_title").replace("{}", host().name());
    s.text(left + 92.0, 20.0, &title, (38.0, 600), pal().white);
    let about = word(lang, "@w_about");
    let room = right - left - 94.0;
    s.line((left + 94.0, 87.0), about, (18.0, 400), pal().muted, room);

    let (top, end) = (128.0, TALL - 86.0);
    let mid = left + 780.0;
    let mut spots = Vec::new();
    let heading = |s: &mut Sheet, x: f32, y: f32, key: &str| {
        s.text(x + 4.0, y, word(lang, key), HEADING, pal().muted);
    };
    heading(s, left, top, "@w_open");
    for (i, spot) in [Spot::Key, Spot::Pad].into_iter().enumerate() {
        let y = top + 32.0 + 59.0 * i as f32;
        let at = [left, y, mid, y + 54.0];
        opener(s, d, spot, at, w.spot == spot)?;
        spots.push((spot, at));
    }
    let y = top + 32.0 + 113.0 + 28.0;
    heading(s, left, y, "@w_more");
    let hint = end - 56.0;
    options(s, lang, [left, y + 32.0, mid, hint - 10.0]);
    how_again(s, lang, [left, hint, mid, end]);

    let x = mid + 32.0;
    heading(s, x, top, "@w_theme");
    let (gap, high) = (10.0, 128.0);
    let wide = (right - x - gap * (ACROSS - 1) as f32) / ACROSS as f32;
    for i in 0..THEMES {
        let x = x + (i % ACROSS) as f32 * (wide + gap);
        let y = top + 32.0 + (i / ACROSS) as f32 * (high + gap);
        let at = [x, y, x + wide, y + high];
        theme(s, d, i, at, w.spot == Spot::Theme(i))?;
        spots.push((Spot::Theme(i), at));
    }
    let y = top + 32.0 + 2.0 * (high + gap);
    accents(s, d, [x, y, right, y + 54.0], w.spot, &mut spots);
    let y = y + 54.0 + gap;
    let at = [x, y, right, y + 54.0];
    sound(s, d, at, w.spot == Spot::Sound);
    spots.push((Spot::Sound, at));
    let y = y + 54.0 + 28.0;
    heading(s, x, y, "@w_preview");
    preview(s, d, [x, y + 32.0, right, end])?;

    // The button, then the prompts.
    let cy = TALL - 43.0;
    let go = word(lang, "@w_go");
    // A pad's Start (Menu, Options) in front: it is the button's.
    let start = (d.device != Device::Keys)
        .then(|| glyphs(d.device, &d.config).done.into_iter().next())
        .flatten();
    let start_w = match &start {
        Some(g) => {
            let mut scratch = paint::Canvas::new(1, 1)?;
            glyph(&mut scratch, g, -1000.0, -1000.0, 0.9 * k) / k + 10.0
        }
        None => 0.0,
    };
    let x = right - s.wide(go, NAME) - 64.0 - start_w;
    let at = [x, cy - 25.0, right, cy + 25.0];
    if w.spot == Spot::Go {
        s.area(grown(at, 6.0), 31.0, pal().white);
        s.area(grown(at, 3.0), 28.0, pal().page);
    }
    let waits = d.settings.is_some_and(|s| s.capture.is_some());
    let (back, front) = if waits {
        (pal().track, pal().subtle)
    } else {
        (accent, DARK)
    };
    s.area(at, 25.0, back);
    if let Some(g) = &start {
        glyph(&mut s.c, g, (x + 22.0) * k, cy * k, 0.9 * k);
    }
    s.text(x + 32.0 + start_w, cy - 15.5, go, NAME, front);
    spots.push((Spot::Go, at));
    footer(&mut s.c, d, w, (left * k, cy * k), waits, k);
    Some(spots)
}

/// The row of the key, or of the pad.
fn opener(s: &mut Sheet, d: &BoardData, spot: Spot, at: Area, on: bool) -> Option<()> {
    let (lang, words) = (d.config.lang, words(d.config.lang));
    let under = s.frame(at, on, accent_of(&d.config));
    let [x0, y, x1, y1] = at;
    let cy = (y + y1) / 2.0;
    let (row, name, detail) = if spot == Spot::Key {
        (Row::Key, words.set_key, words.set_key_detail)
    } else {
        (Row::Pad, words.set_pad, word(lang, "@w_pad"))
    };
    let set = d.settings.unwrap_or_default();
    let waits = set.capture.is_some() && ROWS.get(set.row) == Some(&row);
    let k = s.k;
    let place = ((x1 - 24.0) * k, cy * k);
    let value = key_or_pad(&mut s.c, d, &set, row, waits, under, place, k)? / k;
    let mut room = value - x0 - 22.0 - 18.0;
    if !waits {
        // The button, a pad's own for it in front when it is chosen.
        let button = (on && d.device != Device::Keys)
            .then(|| glyphs(d.device, &d.config).confirm.into_iter().next())
            .flatten();
        let label = large(words.change);
        let pen = (15.0, 600);
        let (before, after, rgb) = match &button {
            Some(g) => {
                let mut scratch = paint::Canvas::new(1, 1)?;
                let w = glyph(&mut scratch, g, -1000.0, -1000.0, 0.8 * k) / k;
                (4.6 + w + 7.0, 10.0, pal().white)
            }
            None => (14.0, 14.0, pal().muted),
        };
        let end = value - 18.0;
        let start = end - before - s.wide(&label, pen) - after;
        s.area([start, cy - 15.0, end, cy + 15.0], 15.0, pal().tile);
        if let Some(g) = &button {
            glyph(&mut s.c, g, (start + 4.6) * k, cy * k, 0.8 * k);
        }
        s.text(start + before, cy - 12.5, &label, pen, rgb);
        room = start - x0 - 22.0 - 12.0;
    }
    let detail = if waits && row == Row::Pad {
        words.pad_cancel
    } else {
        detail
    };
    labels(s, (x0, y), name, detail, room);
    Some(())
}

/// A row's name, and what it does under it.
fn labels(s: &mut Sheet, (x0, y): (f32, f32), name: &str, detail: &str, room: f32) {
    let (t, pen) = s.fit(name, NAME, room);
    s.text(x0 + 22.0, y + 1.0, &t, pen, pal().white);
    let (t, pen) = s.fit(detail, DETAIL, room);
    s.text(x0 + 22.0, y + 28.0, &t, pen, pal().muted);
}

/// The notices' sound, stepped through with arrows (it plays as it changes).
fn sound(s: &mut Sheet, d: &BoardData, at: Area, on: bool) {
    let lang = d.config.lang;
    s.frame(at, on, accent_of(&d.config));
    let [x0, y, x1, y1] = at;
    let cy = (y + y1) / 2.0;
    let pen = (18.0, 600);
    let value = d.config.sound_style.label(lang);
    let arrow = (22.0, 600);
    let end = x1 - 24.0;
    let right_arrow = end - s.wide("›", arrow);
    let value_end = right_arrow - 12.0;
    let value_start = value_end - s.wide(value, pen);
    let left_arrow = value_start - 12.0 - s.wide("‹", arrow);
    let rgb = if on { pal().white } else { pal().muted };
    s.text(left_arrow, cy - 15.5, "‹", arrow, rgb);
    s.text(value_start, cy - 13.5, value, pen, pal().white);
    s.text(right_arrow, cy - 15.5, "›", arrow, rgb);
    let (name, detail) = super::checklist::text(lang, "@sound_style");
    labels(s, (x0, y), name, detail, left_arrow - x0 - 22.0 - 12.0);
}

/// What else there is in the settings.
fn options(s: &mut Sheet, lang: Lang, at: Area) {
    let w = words(lang);
    let all = [
        (w.set_position, "@w_position"),
        (w.set_seconds, "@w_seconds"),
        (w.set_sound, "@w_sound"),
        (w.set_lang, "@w_lang"),
        (word(lang, "@set"), "@w_counts"),
        (word(lang, "@veil"), "@w_veil"),
        (word(lang, "@pause"), "@w_pause"),
        (w.set_backup, "@w_backup"),
    ];
    let [x0, y0, x1, y1] = at;
    s.area(at, 9.0, pal().card);
    let high = (y1 - y0 - 16.0) / all.len() as f32;
    // Two columns, each in letters of one size.
    let mut widest = 0f32;
    for (name, _) in &all {
        widest = widest.max(s.wide(name, (18.0, 600)));
    }
    let column = widest.clamp(226.0, 290.0);
    let from = x0 + 22.0 + column + 14.0;
    let room = x1 - 22.0 - from;
    let (mut names, mut details) = (18f32, 17f32);
    for (name, detail) in &all {
        names = names.min(s.fit(name, (18.0, 600), column).1.0);
        details = details.min(s.fit(word(lang, detail), (17.0, 400), room).1.0);
    }
    for (i, (name, detail)) in all.into_iter().enumerate() {
        let y = y0 + 8.0 + i as f32 * high;
        if i > 0 {
            let line = [x0 + 22.0, y - 0.75, x1 - 22.0, y + 0.75];
            s.area(line, 0.75, pal().tile);
        }
        let cy = y + high / 2.0;
        s.line((x0 + 22.0, cy), name, (names, 600), pal().white, column);
        let (detail, pen) = (word(lang, detail), (details, 400));
        s.line((from, cy), detail, pen, pal().muted, room);
    }
}

/// How to have the window again.
fn how_again(s: &mut Sheet, lang: Lang, at: Area) {
    let [x0, y0, x1, y1] = at;
    let (k, cy) = (s.k, (y0 + y1) / 2.0);
    s.area(at, 9.0, pal().card);
    s.disc(x0 + 38.0, cy, 16.0, pal().track);
    let (x, y) = ((x0 + 38.0) * k, cy * k);
    gear(&mut s.c, x, y, 8.0 * k, pal().muted, pal().track);
    let name = word(lang, "@tutorial");
    let text = word(lang, "@w_again");
    // (The name is a little wider than the rest.)
    let whole = text.replace("{}", name);
    let (_, pen) = s.fit(&whole, (17.0, 400), x1 - x0 - 70.0 - 26.0);
    let top = small_top(cy, paint::font(pen.0, pen.1));
    let (before, after) = text.split_once("{}").unwrap_or((text, ""));
    let x = s.text(x0 + 70.0, top, before, pen, pal().muted);
    let x = s.text(x, top, name, (pen.0, 600), pal().white);
    s.text(x, top, after, pen, pal().muted);
}

/// A notice in the look of `config` at `size`, its middle at `(x, y)`, no
/// wider than `room`.
fn notice(
    s: &mut Sheet,
    d: &BoardData,
    config: Config,
    size: f32,
    (x, y): (f32, f32),
    room: f32,
) -> Option<()> {
    let k = s.k;
    let mut data = sample_data(config);
    data.entry = d.names.get(&1).cloned().or(data.entry);
    data.done = 12;
    let mut painted = notice_canvas(&data, size * k)?;
    let wide = painted.0.w as f32 / k;
    if wide > room {
        painted = notice_canvas(&data, size * k * room / wide)?;
    }
    let (mut n, radius) = painted;
    let size = (n.w, n.h);
    let (x, y) = (x * k - size.0 as f32 / 2.0, y * k - size.1 as f32 / 2.0);
    s.c.lay(x, y, size, n.words(), radius);
    use_list_look(&d.config);
    Some(())
}

/// A theme's tile: a small notice over its name.
fn theme(s: &mut Sheet, d: &BoardData, i: usize, at: Area, on: bool) -> Option<()> {
    let (lang, words) = (d.config.lang, words(d.config.lang));
    let accent = accent_of(&d.config);
    s.frame(at, on, accent);
    let [x0, y0, x1, y1] = at;
    let name = y1 - 41.0;
    let inner = [x0 + 9.0, y0 + 9.0, x1 - 9.0, name - 8.0];
    s.area(inner, 6.0, pal().track);
    let (mx, my) = ((x0 + x1) / 2.0, (inner[1] + inner[3]) / 2.0);
    let room = inner[2] - inner[0] - 16.0;
    match NoticeTheme::ALL.get(i) {
        Some(&theme) => {
            let mut config = d.config.clone();
            (config.theme, config.custom, config.custom_theme) = (theme, false, None);
            notice(s, d, config, 0.52, (mx, my), room)?;
        }
        None => {
            let k = s.k;
            let (x, y) = ((mx - 51.0) * k, (my - 11.0) * k);
            gear(&mut s.c, x, y, 12.0 * k, pal().white, pal().track);
            for (j, at) in [4, 7, 2].into_iter().enumerate() {
                let x = mx - 17.0 + 30.0 * j as f32;
                s.disc(x, my - 11.0, 9.0, ACCENT_CHOICES[at]);
            }
            let own = word(lang, "@w_own");
            s.middle((mx, my + 20.0), own, (14.0, 400), pal().muted, room);
        }
    }
    let (back, front) = if theme_now(&d.config) == Some(i) {
        (accent, DARK)
    } else {
        (pal().track, pal().muted)
    };
    s.area([x0 + 9.0, name, x1 - 9.0, name + 32.0], 16.0, back);
    let label = words.themes.get(i).copied().unwrap_or(words.custom);
    s.middle((mx, name + 16.0), label, (16.0, 600), front, room);
    Some(())
}

fn accents(s: &mut Sheet, d: &BoardData, at: Area, spot: Spot, spots: &mut Vec<(Spot, Area)>) {
    let (lang, words) = (d.config.lang, words(d.config.lang));
    let accent = accent_of(&d.config);
    let under = s.frame(at, matches!(spot, Spot::Accent(_)), accent);
    let [x0, y, x1, y1] = at;
    let cy = (y + y1) / 2.0;
    let now = accent_now(&d.config);
    let (step, r) = (36.0, 11.0);
    let first = x1 - 24.0 - r - step * (ACCENT_CHOICES.len() - 1) as f32;
    let (label, pen) = (word(lang, "@w_from"), (15.0, 600));
    let end = first - r - 14.0;
    let start = end - s.wide(label, pen) - 28.0;
    let pill = [start, cy - 15.0, end, cy + 15.0];
    if spot == Spot::Accent(0) {
        s.area(grown(pill, 5.0), 20.0, pal().white);
        s.area(grown(pill, 2.5), 17.5, under);
    }
    let (back, front) = if now == Some(0) {
        (accent, DARK)
    } else {
        (pal().track, pal().muted)
    };
    s.area(pill, 15.0, back);
    s.text(start + 14.0, cy - 12.5, label, pen, front);
    spots.push((Spot::Accent(0), [start, y, end + 4.0, y1]));
    for (i, &rgb) in ACCENT_CHOICES.iter().enumerate() {
        let x = first + step * i as f32;
        // A ring around the one chosen, a dot in the one in use.
        if spot == Spot::Accent(i + 1) {
            s.disc(x, cy, r + 5.5, pal().white);
            s.disc(x, cy, r + 3.0, under);
        }
        s.disc(x, cy, r, rgb);
        if now == Some(i + 1) {
            s.disc(x, cy, 4.5, DARK);
        }
        let half = step / 2.0;
        spots.push((Spot::Accent(i + 1), [x - half, y, x + half, y1]));
    }
    let room = start - x0 - 22.0 - 12.0;
    labels(s, (x0, y), words.set_accent, words.set_accent_detail, room);
}

/// How an unlocked one shows, large.
fn preview(s: &mut Sheet, d: &BoardData, at: Area) -> Option<()> {
    let [x0, y0, x1, y1] = at;
    s.area(at, 9.0, [0x3d, 0x2d, 0x4a]);
    let mx = (x0 + x1) / 2.0;
    let at = (mx, (y0 + y1 - 40.0) / 2.0 + 4.0);
    notice(s, d, d.config.clone(), 1.6, at, x1 - x0 - 60.0)?;
    let shown = word(d.config.lang, "@w_shown");
    let room = x1 - x0 - 40.0;
    s.middle((mx, y1 - 25.0), shown, DETAIL, [0xd9, 0xcf, 0xe2], room);
    Some(())
}

fn footer(
    c: &mut paint::Canvas,
    d: &BoardData,
    w: &Welcome,
    (x, cy): (f32, f32),
    waits: bool,
    k: f32,
) {
    let (lang, words) = (d.config.lang, words(d.config.lang));
    let rgb = pal().muted;
    if waits {
        let esc = [Glyph::Key("Esc".into())];
        pressed_prompt(c, &esc, words.cancel, x, cy, k, rgb, &[]);
        return;
    }
    let Prompts {
        mut choose,
        confirm,
        back,
        filter,
        done,
        ..
    } = glyphs(d.device, &d.config);
    let keys = d.device == Device::Keys;
    if keys {
        choose.splice(2..2, [Glyph::Key("←".into()), Glyph::Key("→".into())]);
    }
    // The glyphs shown pressed: by what each does, or all for one thing.
    let lit = |what: &[Press], n: usize| -> Vec<usize> {
        let at = d.pressed.and_then(|p| what.iter().position(|&w| w == p));
        match at {
            Some(i) if n == what.len() => vec![i],
            Some(_) => (0..n).collect(),
            None => Vec::new(),
        }
    };
    // (The mouse is beside the keys.)
    let moves = [Press::Up, Press::Down, Press::Left, Press::Right];
    let mut moving = lit(&moves, choose.len().min(moves.len()));
    moving.truncate(1);
    let does = match w.spot {
        Spot::Key | Spot::Pad => words.change,
        _ => word(lang, "@w_pick"),
    };
    let theme = word(lang, "@w_theme").to_lowercase();
    // (German writes it large.)
    let theme = if lang == Lang::De {
        large(&theme)
    } else {
        theme
    };
    let sides = [Press::FilterBack, Press::Filter];
    let mut prompts = vec![
        (&choose[..], words.choose, moving),
        (&confirm[..], does, lit(&[Press::Confirm], confirm.len())),
    ];
    if !keys {
        prompts.push((&filter[..], &theme, lit(&sides, filter.len())));
        prompts.push((&done[..], word(lang, "@w_go"), lit(&[Press::Gear], 1)));
    }
    prompts.push((&back[..1], words.close, lit(&[Press::Back], 1)));
    let mut x = x;
    for (glyphs, label, lit) in prompts {
        x = pressed_prompt(c, glyphs, label, x, cy, k, rgb, &lit) + 34.0 * k;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spot_is_reached() {
        let mut seen = vec![Spot::Theme(0)];
        let mut i = 0;
        while i < seen.len() {
            for nav in [NAV_UP, NAV_DOWN, NAV_LEFT, NAV_RIGHT] {
                let to = moved(seen[i], nav, 4, 2);
                if !seen.contains(&to) {
                    seen.push(to);
                }
            }
            i += 1;
        }
        assert_eq!(seen.len(), 4 + THEMES + ACCENTS);
        assert_eq!(moved(Spot::Accent(9), NAV_UP, 4, 2), Spot::Theme(4));
        assert_eq!(moved(Spot::Accent(9), NAV_DOWN, 4, 2), Spot::Sound);
        assert_eq!(moved(Spot::Go, NAV_UP, 4, 2), Spot::Sound);
        assert_eq!(moved(Spot::Sound, NAV_UP, 4, 2), Spot::Accent(2));
    }

    #[test]
    fn the_accents_are_told_apart() {
        let mut c = Config::default();
        for i in 0..ACCENTS {
            c.accent = accent_at(i);
            assert_eq!(accent_now(&c), Some(i));
        }
        c.accent = DEFAULT_ACCENT;
        c.custom = true;
        for i in 0..ACCENTS {
            c.custom_accent = accent_at(i);
            assert_eq!(accent_now(&c), Some(i));
        }
        // Green over a look with an accent of its own stays green.
        c.custom = false;
        c.theme = NoticeTheme::PlayStation;
        use_list_look(&c);
        c.accent = accent_at(1);
        assert_eq!(accent_of(&c), accent_at(1));
        c.accent = accent_at(0);
        assert_ne!(accent_of(&c), DEFAULT_ACCENT);
    }
}
