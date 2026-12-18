//! The arrow over the game to a place chosen on the map (or beside the
//! checklist): which way it is as the camera looks, and how far. There is
//! nothing to draw until a place is chosen; it ends at the place, or once
//! the place is done, and another place chosen takes its place.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::{Here, Image, Lang, checklist, config, map, paint};

/// No place.
const NONE: usize = usize::MAX;
/// The place guided to.
static TO: AtomicUsize = AtomicUsize::new(NONE);
/// When the place was last asked whether it is done.
static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
/// Something was ticked since: it is asked at once.
static TICKED: AtomicBool = AtomicBool::new(false);
/// How often the place is asked whether it is done.
const ASK_EVERY: Duration = Duration::from_secs(1);
/// Closer than this, in metres, the player is there.
pub(crate) const THERE: f32 = 15.0;
/// The arrow turns in so many steps a turn.
pub(crate) const STEPS: u16 = 120;

/// The place guided to, if any.
pub(crate) fn to() -> Option<usize> {
    Some(TO.load(Ordering::Acquire)).filter(|&p| p != NONE)
}

/// Whether there is an arrow to draw (as cheap as a load).
pub fn guiding() -> bool {
    TO.load(Ordering::Acquire) != NONE
}

/// Whether the arrow can be had to `place`: it is not done yet, and where
/// the player is is known (or it is the one guided to, to be taken back).
pub(crate) fn can(place: usize) -> bool {
    (to() == Some(place) || map::me().is_some()) && !checklist::place_had(place).done()
}

/// Something was ticked, or a tick taken back.
pub(crate) fn ticked() {
    TICKED.store(true, Ordering::Release);
}

/// Guides to `place`, or stops if it is the one guided to; whether it
/// guides now.
pub(crate) fn toggle(place: usize) -> bool {
    if to() == Some(place) {
        stop("taken back");
        return false;
    }
    ticked();
    TO.store(place, Ordering::Release);
    tracing::info!(place = map::data().places[place].key, "guiding to a place");
    true
}

/// No more arrow.
pub(crate) fn stop(why: &str) {
    if TO.swap(NONE, Ordering::AcqRel) != NONE {
        tracing::info!(why, "guiding ended");
    }
}

/// Which way `to` is from the player as they look: clockwise from straight
/// ahead, in radians (-π to π), and how far, in metres.
pub(crate) fn bearing(me: &Here, (x, y): (f32, f32)) -> (f32, f32) {
    let (dx, dy) = (x - me.x, y - me.y);
    let (ax, ay) = me.ahead;
    // Ahead, and to the right of it (east of north).
    let ahead = dx * ax + dy * ay;
    let right = dx * ay - dy * ax;
    (right.atan2(ahead), dx.hypot(dy))
}

/// What the arrow shows: its turn, in steps clockwise from up, and how far
/// as it is written (metres, rounded as shown).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrow {
    pub turn: u16,
    pub metres: u32,
}

/// How far as shown: to 10 m, and to 100 m from a kilometre on.
fn shown_metres(m: f32) -> u32 {
    let step = if m >= 995.0 { 100.0 } else { 10.0 };
    ((m / step).round() * step).max(10.0) as u32
}

/// The arrow for a player `me` (none when where they are is not known);
/// none when there is nothing to draw. Ends the guiding at the place, and
/// once the place is done.
pub fn guide_now(me: Option<Here>) -> Option<Arrow> {
    let place = to()?;
    {
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        if TICKED.swap(false, Ordering::AcqRel) || asked.is_none_or(|at| at.elapsed() >= ASK_EVERY)
        {
            *asked = Some(Instant::now());
            if checklist::place_had(place).done() {
                drop(asked);
                stop("the place is done");
                return None;
            }
        }
    }
    let p = &map::data().places[place];
    let (turn, far) = bearing(&me?, (p.x, p.y));
    if far < THERE {
        stop("the player is there");
        return None;
    }
    let step = std::f32::consts::TAU / f32::from(STEPS);
    let turn = (turn / step).round().rem_euclid(f32::from(STEPS)) as u16;
    Some(Arrow {
        turn,
        metres: shown_metres(far),
    })
}

/// How far, written: "350 m", "1.2 km" (a comma where the language has).
fn far_text(lang: Lang, metres: u32) -> String {
    if lang == Lang::Ar {
        if metres < 1000 {
            return format!("{metres} م");
        }
        let km = format!("{:.1}", metres as f32 / 1000.0);
        return format!("{km} كم");
    }
    if metres < 1000 {
        return format!("{metres} m");
    }
    let km = format!("{:.1}", metres as f32 / 1000.0);
    let dot = matches!(
        lang,
        Lang::En | Lang::Ja | Lang::Ko | Lang::ZhHans | Lang::ZhHant
    );
    let km = if dot { km } else { km.replace('.', ",") };
    format!("{km} km")
}

/// The arrow's picture for an output `h` high: a small pill in the
/// notices' look, the arrow in the accent and how far beside it.
pub fn guide_picture(arrow: Arrow, h: u32) -> Option<Image> {
    let config = config();
    super::use_look(config);
    let pal = super::pal();
    let k = super::scale(h) * 0.9;
    let text = far_text(config.lang, arrow.metres);
    let f = paint::font(19.0 * k, 600);
    let height = (40.0 * k).round();
    let r = height / 2.0;
    let text_w = paint::Canvas::new(8, 8)?.width(&text, f);
    let width = (height + 4.0 * k + text_w + 16.0 * k).round();
    let mut c = super::notice_card(width, height, r, k, pal.pill_edge, pal.pill)?;
    let (cx, cy) = (r, r);
    let accent = super::accent_of(config);
    c.disc(cx, cy, r - 5.0 * k, accent);
    let a = f32::from(arrow.turn) * std::f32::consts::TAU / f32::from(STEPS);
    pointer(
        &mut c,
        (cx, cy),
        r - 7.0 * k,
        a.sin(),
        -a.cos(),
        [0x10, 0x10, 0x12],
    );
    let x = height + 4.0 * k;
    c.text(x, super::small_top(cy, f), &text, f, pal.white);
    let (w, h) = (c.w, c.h);
    Some(Image {
        width: w,
        height: h,
        pixels: c.finish(),
        mask: Some(super::rounded_mask(w, h, r)),
    })
}

/// An arrow as the map's mark of the player has, `r` long from its middle,
/// pointing to `(dx, dy)` (right and down on the picture, one long).
pub(crate) fn pointer(
    c: &mut paint::Canvas,
    (x, y): (f32, f32),
    r: f32,
    dx: f32,
    dy: f32,
    rgb: paint::Rgb,
) {
    let to = |along: f32, aside: f32| {
        (
            x + (dx * along - dy * aside) * r,
            y + (dy * along + dx * aside) * r,
        )
    };
    let [tip, right, notch, left] = [
        to(0.95, 0.0),
        to(-0.65, 0.52),
        to(-0.3, 0.0),
        to(-0.65, -0.52),
    ];
    let side = |(ax, ay): (f32, f32), (bx, by): (f32, f32), px: f32, py: f32| {
        let (ex, ey) = (bx - ax, by - ay);
        ((px - ax) * ey - (py - ay) * ex) / ex.hypot(ey).max(1e-3)
    };
    c.shape((x - r, y - r, x + r, y + r), rgb, |px, py| {
        // Two triangles that meet along the middle.
        let one = side(tip, right, px, py)
            .max(side(right, notch, px, py))
            .max(side(notch, tip, px, py));
        let two = side(tip, notch, px, py)
            .max(side(notch, left, px, py))
            .max(side(left, tip, px, py));
        one.min(two)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ahead: (f32, f32)) -> Here {
        Here {
            x: 100.0,
            y: 200.0,
            ahead,
        }
    }

    #[test]
    fn the_arrow_turns_with_the_camera() {
        use std::f32::consts::{FRAC_PI_2, PI};
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // Looking north: north is ahead, east to the right, west to the
        // left, south behind.
        let north = at((0.0, 1.0));
        let (turn, far) = bearing(&north, (100.0, 300.0));
        assert!(close(turn, 0.0) && close(far, 100.0));
        assert!(close(bearing(&north, (150.0, 200.0)).0, FRAC_PI_2));
        assert!(close(bearing(&north, (50.0, 200.0)).0, -FRAC_PI_2));
        assert!(close(bearing(&north, (100.0, 100.0)).0.abs(), PI));
        // Looking east: north is to the left, south to the right.
        let east = at((1.0, 0.0));
        assert!(close(bearing(&east, (100.0, 300.0)).0, -FRAC_PI_2));
        assert!(close(bearing(&east, (100.0, 100.0)).0, FRAC_PI_2));
        assert!(close(bearing(&east, (300.0, 200.0)).0, 0.0));
        // As here.rs has it from a camera that looks north.
        let (s, c) = 0.2f32.sin_cos();
        let back = [0.0, -c, s];
        let ahead = (-back[0] / c, -back[1] / c);
        assert!(close(bearing(&at(ahead), (100.0, 300.0)).0, 0.0));
    }

    #[test]
    fn how_far_is_written() {
        assert_eq!(shown_metres(3.0), 10);
        assert_eq!(shown_metres(346.0), 350);
        assert_eq!(shown_metres(994.0), 990);
        assert_eq!(shown_metres(996.0), 1000);
        assert_eq!(shown_metres(1_249.0), 1_200);
        assert_eq!(far_text(Lang::En, 350), "350 m");
        assert_eq!(far_text(Lang::En, 1_200), "1.2 km");
        assert_eq!(far_text(Lang::Pl, 12_300), "12,3 km");
    }
}
