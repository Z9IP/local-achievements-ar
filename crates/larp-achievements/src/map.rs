//! The map of Leonida: where things are (built in, see `map/places.txt`),
//! which of them it shows, where it looks, and how it is moved.
//!
//! Nothing is loaded from anywhere: it is all in the program.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::checklist::{self, Had};
use super::{Filter, Here, Item, Lang, folded};

/// Metres from the world's middle to its edge.
pub(crate) const EDGE: f32 = 16384.0;
/// How far the map can be looked at: metres a unit (a pixel at 1080 rows).
const NEAR: f32 = 0.45;
const FAR: f32 = 44.0;

// ------------------------------------------------------------ the data

/// A kind of places, shown or hidden together.
#[derive(Debug)]
pub(crate) struct Layer {
    pub(crate) key: &'static str,
    pub(crate) icon: usize,
    /// The checklist's line it belongs to ("": none).
    pub(crate) line: &'static str,
    /// Its places can be ticked.
    pub(crate) ticks: bool,
    /// Each of its places counts as one of its line.
    pub(crate) each: bool,
    /// Each whole set of them does.
    pub(crate) sets: bool,
    pub(crate) places: Range<usize>,
}

#[derive(Debug)]
pub(crate) struct Place {
    pub(crate) key: &'static str,
    pub(crate) layer: usize,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) icon: usize,
    /// What it is of its layer ("": its layer has one kind).
    pub(crate) sub: &'static str,
    /// Its photos: of this very place, or none.
    pub(crate) photos: Vec<usize>,
    /// The checklist's step it is ("<line>/<step>"), or its steps, with
    /// commas between.
    pub(crate) step: &'static str,
    /// How high it is, in metres over the sea.
    pub(crate) z: i32,
    /// It is only somewhere about there.
    pub(crate) about: bool,
    /// What the game keeps it under: one, or each thing that lies there
    /// (none: that is not known).
    pub(crate) game: Vec<u32>,
    /// Which one of its layer it is, by the districts' names, from 1.
    pub(crate) n: usize,
    /// The first place of its layer of the very same thing: a card or a
    /// watch that may lie at one of several places, a book's copies.
    pub(crate) same: usize,
}

/// How far a code is the one to type in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeKind {
    /// The same in every game.
    Same,
    /// Only the first time; another one after.
    First,
    /// For some players another of those.
    Differs,
    /// Another one each time.
    Varies,
}

/// The code to a door or a safe.
#[derive(Debug)]
pub(crate) struct Code {
    pub(crate) kind: CodeKind,
    /// "" when it is another one each time.
    pub(crate) code: &'static str,
    /// Where it is found: in English, and in Polish.
    at: [&'static str; 2],
    /// The same in the other languages is with their names, as "c.<place>".
    place: &'static str,
}

impl Code {
    pub(crate) fn found_at(&self, lang: Lang) -> &'static str {
        if matches!(lang, Lang::En | Lang::Pl) {
            return self.at[usize::from(lang == Lang::Pl)];
        }
        let own = named(lang, &format!("c.{}", self.place)).1;
        if own.is_empty() { self.at[0] } else { own }
    }
}

/// The codes, by their places.
fn codes() -> &'static HashMap<usize, Code> {
    static READ: OnceLock<HashMap<usize, Code>> = OnceLock::new();
    READ.get_or_init(|| {
        let lines = include_str!("map/codes.txt").lines();
        let read = |l: &'static str| {
            let mut f = l.split('|').map(str::trim);
            let key = f.next()?;
            let place = place_of(key)?;
            let kind = match f.next()? {
                "s" => CodeKind::Same,
                "f" => CodeKind::First,
                "d" => CodeKind::Differs,
                "v" => CodeKind::Varies,
                _ => return None,
            };
            let code = f.next()?;
            let at = [f.next()?, f.next()?];
            let code = Code {
                kind,
                code,
                at,
                place: key,
            };
            Some((place, code))
        };
        lines
            .filter(|l| !l.starts_with('#'))
            .filter_map(read)
            .collect()
    })
}

/// The places whose code was asked for, until the game is closed.
static TOLD: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

/// The code of `place`, if it has one, and whether it was asked for.
pub(crate) fn code_of(place: usize) -> Option<(&'static Code, bool)> {
    let code = codes().get(&place)?;
    let told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    Some((code, told.contains(&place)))
}

/// Tells the code of `place`; whether there was one kept back.
pub(crate) fn tell_code(place: usize) -> bool {
    codes().contains_key(&place)
        && (TOLD.lock().unwrap_or_else(PoisonError::into_inner)).insert(place)
}

impl Place {
    /// The checklist's steps it has.
    pub(crate) fn steps(&self) -> impl Iterator<Item = &'static str> {
        self.step.split(',').filter(|s| !s.is_empty())
    }
}

#[derive(Debug)]
pub(crate) struct Group {
    pub(crate) key: &'static str,
    pub(crate) layers: Range<usize>,
}

/// Animals, vehicles or weapons of a kind.
#[derive(Debug)]
pub(crate) struct Kind {
    pub(crate) key: &'static str,
    /// Which of the three: the key of their line in the checklist.
    pub(crate) what: &'static str,
    pub(crate) species: Range<usize>,
}

/// An animal or a vehicle, with where it is met; or a weapon.
#[derive(Debug)]
pub(crate) struct Species {
    pub(crate) key: &'static str,
    pub(crate) what: &'static str,
    /// What the game keeps it under, in its statistics and its lists (none:
    /// that is not known).
    pub(crate) game: Vec<u32>,
    /// It counts as one of its kind's line: not the one-off vehicles, nor
    /// the trailers.
    pub(crate) counts: bool,
    /// Its heat map (none for a weapon).
    heat: usize,
    pub(crate) n: u32,
    /// What it looks like.
    pub(crate) photo: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct District {
    pub(crate) title: &'static str,
    pub(crate) x: f32,
    pub(crate) y: f32,
    /// From how near it is named: 0 the largest parts.
    pub(crate) z: u8,
}

#[derive(Debug, Default)]
pub(crate) struct Data {
    pub(crate) groups: Vec<Group>,
    pub(crate) layers: Vec<Layer>,
    pub(crate) places: Vec<Place>,
    pub(crate) kinds: Vec<Kind>,
    pub(crate) species: Vec<Species>,
    pub(crate) districts: Vec<District>,
    by_key: HashMap<&'static str, usize>,
    by_step: HashMap<&'static str, usize>,
    by_met: HashMap<&'static str, usize>,
    /// How many places each set of a layer has.
    sets: HashMap<&'static str, u32>,
}

pub(crate) fn data() -> &'static Data {
    static READ: OnceLock<Data> = OnceLock::new();
    READ.get_or_init(|| parse(include_str!("map/places.txt")))
}

fn parse(text: &'static str) -> Data {
    let mut d = Data::default();
    let mut what = "";
    for l in text.lines() {
        let Some((kind, rest)) = l.split_once('|') else {
            continue;
        };
        let f: Vec<&'static str> = rest.split('|').collect();
        let at = |i: usize| f.get(i).copied().unwrap_or("");
        let n = |i: usize| at(i).parse::<usize>().unwrap_or(0);
        let m = |i: usize| at(i).parse::<f32>().unwrap_or(0.0);
        let hashes = |i: usize| -> Vec<u32> {
            (at(i).split(','))
                .filter_map(|h| u32::from_str_radix(h, 16).ok())
                .collect()
        };
        match kind {
            "G" => {
                let from = d.layers.len();
                d.groups.push(Group {
                    key: at(0),
                    layers: from..from,
                });
            }
            "L" => {
                let from = d.places.len();
                d.layers.push(Layer {
                    key: at(0),
                    icon: n(1),
                    line: at(2),
                    ticks: at(3).contains('t'),
                    each: at(3).contains('c'),
                    sets: at(3).contains('s'),
                    places: from..from,
                });
                if let Some(g) = d.groups.last_mut() {
                    g.layers.end = d.layers.len();
                }
            }
            "P" => {
                let i = d.places.len();
                let layer = d.layers.len() - 1;
                let of = &mut d.layers[layer];
                of.places.end = i + 1;
                let icon = at(3).parse().unwrap_or(of.icon);
                d.places.push(Place {
                    key: at(0),
                    layer,
                    x: m(1),
                    y: m(2),
                    icon,
                    sub: at(4),
                    photos: (at(5).split(',')).filter_map(|p| p.parse().ok()).collect(),
                    about: at(6) == "~",
                    step: at(7),
                    z: at(8).parse().unwrap_or(0),
                    game: hashes(9),
                    n: 0,
                    same: i,
                });
                d.by_key.insert(at(0), i);
                if !at(7).is_empty() {
                    for step in at(7).split(',') {
                        d.by_step.entry(step).or_insert(i);
                    }
                }
            }
            "H" => what = at(0),
            "K" => {
                let from = d.species.len();
                d.kinds.push(Kind {
                    key: at(0),
                    what,
                    species: from..from,
                });
            }
            "S" => {
                d.by_met.insert(at(0), d.species.len());
                d.species.push(Species {
                    key: at(0),
                    what,
                    game: hashes(4),
                    counts: at(5) != "x",
                    heat: n(1),
                    n: n(2) as u32,
                    photo: at(3).parse().ok(),
                });
                if let Some(k) = d.kinds.last_mut() {
                    k.species.end = d.species.len();
                }
            }
            "D" => d.districts.push(District {
                title: at(0),
                x: m(1),
                y: m(2),
                z: n(3) as u8,
            }),
            _ => {}
        }
    }
    // Those without a name are told apart by a number: the ones of a
    // district follow one another.
    for l in &d.layers {
        let mut order: Vec<(&str, usize)> = l
            .places
            .clone()
            .map(|i| (district_of(&d.districts, d.places[i].x, d.places[i].y), i))
            .collect();
        order.sort_unstable();
        for (n, (_, i)) in order.into_iter().enumerate() {
            d.places[i].n = n + 1;
        }
    }
    // One thing at several places is the game's one hash at each. (A car
    // somebody wants is not: its places are its missions.)
    for l in d.layers.iter().filter(|l| l.key != "jobs") {
        let mut first: HashMap<u32, usize> = HashMap::new();
        for i in l.places.clone() {
            if let [game] = d.places[i].game[..] {
                d.places[i].same = *first.entry(game).or_insert(i);
            }
        }
    }
    for (i, p) in d.places.iter().enumerate() {
        if d.layers[p.layer].sets && p.same == i {
            *d.sets.entry(p.sub).or_default() += 1;
        }
    }
    d
}

/// Whether the place is the one that counts for its thing.
pub(crate) fn is_first(place: usize) -> bool {
    data().places[place].same == place
}

/// How many things a layer has: one at several places is one.
pub(crate) fn things(layer: usize) -> usize {
    data().layers[layer]
        .places
        .clone()
        .filter(|&p| is_first(p))
        .count()
}

/// The place called `key`, if there is one.
pub(crate) fn place_of(key: &str) -> Option<usize> {
    data().by_key.get(key).copied()
}

/// The animal, vehicle or weapon called `key`, if there is one.
pub(crate) fn met_of(key: &str) -> Option<usize> {
    data().by_met.get(key).copied()
}

/// How many of each line the places ticked make (`keys`: theirs).
pub(crate) fn counted<'a>(keys: impl Iterator<Item = &'a str>) -> HashMap<&'static str, u32> {
    let d = data();
    let mut lines: HashMap<&'static str, u32> = HashMap::new();
    let mut sets: HashMap<(&'static str, &'static str), u32> = HashMap::new();
    let things: BTreeSet<usize> = keys
        .filter_map(place_of)
        .map(|i| d.places[i].same)
        .collect();
    for p in things.into_iter().map(|i| &d.places[i]) {
        let layer = &d.layers[p.layer];
        if layer.each {
            *lines.entry(layer.line).or_default() += 1;
        } else if layer.sets {
            *sets.entry((layer.line, p.sub)).or_default() += 1;
        }
    }
    for ((line, set), n) in sets {
        if d.sets.get(set).is_some_and(|&all| n >= all) {
            *lines.entry(line).or_default() += 1;
        }
    }
    lines
}

// ------------------------------------------------------------ the names

const NAMES: [(Lang, &str); 14] = [
    (Lang::En, include_str!("map/names-en.txt")),
    (Lang::Pl, include_str!("map/names-pl.txt")),
    (Lang::De, include_str!("map/names-de.txt")),
    (Lang::Fr, include_str!("map/names-fr.txt")),
    (Lang::It, include_str!("map/names-it.txt")),
    (Lang::Es, include_str!("map/names-es.txt")),
    (Lang::Pt, include_str!("map/names-pt.txt")),
    (Lang::Ru, include_str!("map/names-ru.txt")),
    (Lang::Ja, include_str!("map/names-ja.txt")),
    (Lang::Ko, include_str!("map/names-ko.txt")),
    (Lang::ZhHans, include_str!("map/names-zh-hans.txt")),
    (Lang::ZhHant, include_str!("map/names-zh-hant.txt")),
    (Lang::Tr, include_str!("map/names-tr.txt")),
    (Lang::Ar, include_str!("map/names-ar.txt")),
];

type Names = HashMap<&'static str, (&'static str, &'static str)>;

/// What a step or a layer is about, and when it has to be done, in a language
/// that is neither English nor Polish: with its names, as "a.<key>" ("": it is
/// not there).
pub(crate) fn told(lang: Lang, key: &str) -> (&'static str, &'static str) {
    named(lang, &format!("a.{key}"))
}

/// What `key` is called and the hint about it ("": none), in `lang` or in
/// English.
fn named(lang: Lang, key: &str) -> (&'static str, &'static str) {
    static READ: [OnceLock<Names>; 14] = [const { OnceLock::new() }; 14];
    let of = |at: usize| {
        READ[at]
            .get_or_init(|| {
                NAMES[at]
                    .1
                    .lines()
                    .filter_map(|l| {
                        let (key, rest) = l.split_once('=')?;
                        Some((key, rest.split_once('|').unwrap_or((rest, ""))))
                    })
                    .collect()
            })
            .get(key)
            .copied()
            .unwrap_or_default()
    };
    let (name, hint) = of(NAMES.iter().position(|(l, _)| *l == lang).unwrap_or(0));
    let other = if name.is_empty() || hint.is_empty() {
        of(0)
    } else {
        (name, hint)
    };
    (
        if name.is_empty() { other.0 } else { name },
        if hint.is_empty() { other.1 } else { hint },
    )
}

pub(crate) fn layer_name(lang: Lang, layer: &Layer) -> &'static str {
    let own = checklist::word(lang, &format!("@l_{}", layer.key));
    if !own.is_empty() {
        return own;
    }
    match named(lang, &format!("l.{}", layer.key)).0 {
        "" => checklist::word(lang, layer.line),
        name => name,
    }
}

/// What a place is of, when its layer has more than one kind.
pub(crate) fn sub_name(lang: Lang, p: &Place) -> &'static str {
    if p.sub.is_empty() {
        return "";
    }
    named(lang, &format!("s.{}", p.sub)).0
}

/// What the missions' places are called, as the checklist has it, and which
/// of the names are kept back; made anew with the lists.
static TITLES: Mutex<Option<HashMap<String, (String, bool)>>> = Mutex::new(None);

fn title(p: &Place) -> Option<(String, bool)> {
    let titles = TITLES.lock().unwrap_or_else(PoisonError::into_inner);
    titles.as_ref()?.get(p.step).cloned()
}

/// Whether what a place is of is kept back, as a mission to come is.
pub(crate) fn secret(place: usize) -> bool {
    let p = &data().places[place];
    !p.step.is_empty() && title(p).is_some_and(|t| t.1)
}

/// The photos to be shown of a place: none without the map's pack.
pub(crate) fn photos_of(place: usize) -> &'static [usize] {
    if secret(place) || !super::pack::has_pack() {
        &[]
    } else {
        &data().places[place].photos
    }
}

/// What a place is called: its own name, or what it is and its number.
pub(crate) fn place_name(lang: Lang, i: usize) -> String {
    let p = &data().places[i];
    let (name, _) = named(lang, p.key);
    if !name.is_empty() {
        return name.to_owned();
    }
    if !p.step.is_empty()
        && let Some((title, _)) = title(p)
    {
        return title;
    }
    let what = match sub_name(lang, p) {
        "" => layer_name(lang, &data().layers[p.layer]),
        sub => sub,
    };
    format!("{what} #{}", p.n)
}

/// What there is to say about where a place is.
pub(crate) fn place_hint(lang: Lang, i: usize) -> &'static str {
    if data().places[i].about {
        return checklist::word(lang, "@about");
    }
    named(lang, data().places[i].key).1
}

/// What is near a place, and how far under water it is: "Near: Burger Shot,
/// 120 m".
pub(crate) fn place_near(lang: Lang, i: usize) -> String {
    /// The places one knows the town by: those of a name that are no secret.
    fn known() -> &'static [usize] {
        static KNOWN: OnceLock<Vec<usize>> = OnceLock::new();
        KNOWN.get_or_init(|| {
            let d = data();
            let of = |g: &&Group| matches!(g.key, "@m_services" | "@m_heists");
            d.groups
                .iter()
                .filter(of)
                .flat_map(|g| g.layers.clone())
                .filter(|&l| !matches!(d.layers[l].key, "gangs" | "atms" | "contacts" | "fishing"))
                .flat_map(|l| d.layers[l].places.clone())
                .filter(|&p| !named(Lang::En, d.places[p].key).0.is_empty())
                .collect()
        })
    }
    let d = data();
    let p = &d.places[i];
    let mut out = Vec::new();
    let near = known()
        .iter()
        .filter(|&&o| o != i)
        .map(|&o| (o, (d.places[o].x - p.x).hypot(d.places[o].y - p.y)))
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((o, far)) = near.filter(|n| n.1 < 1500.0) {
        let far = ((far / 10.0).round() as u32 * 10).max(10);
        let name = place_name(lang, o);
        out.push(format!(
            "{}: {name}, {far} m",
            checklist::word(lang, "@near")
        ));
    }
    if p.z < -3 {
        out.push(format!("{}: {} m", checklist::word(lang, "@deep"), -p.z));
    }
    out.join("  ·  ")
}

/// What there is to say about a weapon: where it is got.
pub(crate) fn met_hint(lang: Lang, key: &str) -> &'static str {
    named(lang, key).1
}

pub(crate) fn heat_name(lang: Lang, key: &str) -> &'static str {
    named(lang, key).0
}

/// The district `(x, y)` is in: of those near, the smallest one.
pub(crate) fn district(x: f32, y: f32) -> &'static str {
    district_of(&data().districts, x, y)
}

fn district_of(districts: &[District], x: f32, y: f32) -> &'static str {
    districts
        .iter()
        .filter(|d| d.z > 0)
        .map(|d| {
            let far = (d.x - x).hypot(d.y - y);
            // A large one reaches further.
            (
                far * if d.z >= 4 {
                    1.5
                } else {
                    1.0 + f32::from(d.z) * 0.05
                },
                d.title,
            )
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or("", |d| d.1)
}

/// Where a species is met most: the districts with the most of it.
pub(crate) fn haunts(species: usize) -> Vec<&'static str> {
    let mut n: HashMap<&str, u32> = HashMap::new();
    for (x, y, many) in cells(data().species[species].heat) {
        let at = district(f32::from(x) * 32.0 - EDGE, EDGE - f32::from(y) * 32.0);
        *n.entry(at).or_default() += u32::from(many);
    }
    let mut n: Vec<_> = n.into_iter().collect();
    n.sort_unstable_by_key(|&(name, n)| (std::cmp::Reverse(n), name));
    n.into_iter().map(|n| n.0).take(3).collect()
}

/// A heat map's cells: where (32 m each way), and how many are there.
fn cells(heat: usize) -> impl Iterator<Item = (u16, u16, u8)> {
    super::map_page::blob(super::map_page::Blob::Heat(heat))
        .as_chunks::<5>()
        .0
        .iter()
        .map(|c| {
            (
                u16::from_le_bytes([c[0], c[1]]),
                u16::from_le_bytes([c[2], c[3]]),
                c[4],
            )
        })
}

// ------------------------------------------------------------ what shows

/// Where the map looks: its middle, and metres a unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct View {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) m: f32,
}

impl View {
    /// All of Leonida.
    const ALL: View = View {
        x: -3600.0,
        y: 1100.0,
        m: 28.0,
    };

    fn kept(self) -> View {
        View {
            x: self.x.clamp(-13_000.0, 6_000.0),
            y: self.y.clamp(-11_000.0, 13_000.0),
            m: self.m.clamp(NEAR, FAR),
        }
    }
}

/// The map's two looks: beside the checklist, and the tab of its own.
const CHECKLIST: usize = 0;
const TAB: usize = 1;

/// What the map lists, made anew when a tick or a layer changes.
#[derive(Debug, Default)]
pub(crate) struct Lists {
    /// The places it shows, and whether each is done.
    pub(crate) pins: Vec<(usize, bool)>,
    /// Those of them robbed that the game does not have as done yet.
    pub(crate) robbed: HashSet<usize>,
    /// Where animals or vehicles are: x, y, how many, in cells of 32 m.
    pub(crate) heat: Vec<(u16, u16, u8)>,
}

struct State {
    /// The tab shows, not the one beside the checklist.
    at: usize,
    views: [View; 2],
    chosen: [Option<usize>; 2],
    /// Where it slides to.
    to: Option<View>,
    line: &'static str,
    /// The animal or vehicle chosen beside the checklist.
    species: Option<usize>,
    /// The set chosen there ("": none): only its places show.
    set: &'static str,
    /// The layers and species the tab shows; None until they are read.
    on: Option<(BTreeSet<usize>, BTreeSet<usize>)>,
    hide_done: bool,
    /// The headings unfolded, by their keys.
    open: BTreeSet<&'static str>,
    lists: Option<Arc<Lists>>,
    /// The photo shown large: which of the chosen place's.
    large: Option<usize>,
    /// Its size on the page, in units.
    size: (f32, f32),
    moved_at: Option<Instant>,
}

/// Where the player was when last asked, when that was, and where the tab
/// was last brought to them.
#[derive(Default)]
struct Me {
    now: Option<Here>,
    asked: Option<Instant>,
    seen: Option<(f32, f32)>,
}

static ME: Mutex<Me> = Mutex::new(Me {
    now: None,
    asked: None,
    seen: None,
});

/// Asks where the player is; whether that is elsewhere than it was shown.
fn look_for_me() -> bool {
    let now = super::host().here();
    let mut me = ME.lock().unwrap_or_else(PoisonError::into_inner);
    me.asked = Some(Instant::now());
    let same = match (me.now, now) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            let turn = a.ahead.0 * b.ahead.0 + a.ahead.1 * b.ahead.1;
            (a.x - b.x).hypot(a.y - b.y) < 1.0 && turn > 0.998
        }
        _ => false,
    };
    if !same {
        me.now = now;
    }
    !same
}

/// Where the player is, if that is known.
pub(crate) fn me() -> Option<Here> {
    ME.lock().unwrap_or_else(PoisonError::into_inner).now
}

/// Brings the map to the player; false when nobody knows where they are.
pub(crate) fn to_me(at_once: bool) -> bool {
    look_for_me();
    let Some(me) = me() else {
        return false;
    };
    let mut s = state();
    let at = s.at;
    s.large = None;
    s.chosen[at] = None;
    let to = View {
        x: me.x,
        y: me.y,
        m: s.views[at].m.min(3.0),
    };
    if at_once {
        s.views[at] = to.kept();
        s.to = None;
    } else {
        slide(&mut s, to);
    }
    true
}

/// The map's tab shows: at the player, unless they are about where they were
/// when it last did.
pub(crate) fn arrive() {
    look_for_me();
    let near = {
        let mut me = ME.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(now) = me.now else {
            return;
        };
        let near = |(x, y): (f32, f32)| (now.x - x).hypot(now.y - y) < 150.0;
        let was = me.seen.is_some_and(near);
        me.seen = Some((now.x, now.y));
        was
    };
    if !near {
        to_me(true);
    }
}

static STATE: Mutex<State> = Mutex::new(State {
    at: CHECKLIST,
    views: [View::ALL; 2],
    chosen: [None; 2],
    to: None,
    line: "",
    species: None,
    set: "",
    on: None,
    hide_done: false,
    open: BTreeSet::new(),
    lists: None,
    large: None,
    size: (732.0, 400.0),
    moved_at: None,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The map takes the sticks, the d-pad and the keys.
static FOCUS: AtomicBool = AtomicBool::new(false);
/// It slides to somewhere.
static SLIDES: AtomicBool = AtomicBool::new(false);
/// A hand moved it since the last tick (a mouse moves far more often).
static DRAGGED: AtomicBool = AtomicBool::new(false);
/// The left stick, which may have led into the map, was let go since.
static STICK_FREE: AtomicBool = AtomicBool::new(true);

/// Whether the sticks and the triggers move the map now.
pub fn map_focused() -> bool {
    FOCUS.load(Ordering::Relaxed)
}

/// The layers of a line, and the one kind of them it is about.
fn layers_of(line: &str) -> impl Iterator<Item = (usize, &'static str)> {
    // (The vaults are the large banks'.)
    let (line, sub) = match line {
        "vaults" => ("banks", "big_banks"),
        line => (line, ""),
    };
    data()
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| l.line == line && !line.is_empty())
        .map(|(i, _)| i)
        .collect::<Vec<_>>()
        .into_iter()
        .map(move |i| (i, sub))
}

/// The line of the checklist with the weapons: what is beside it is no map,
/// only their pictures.
pub(crate) const WEAPONS: &str = "weapons";

/// Whether `line` is about animals, vehicles or weapons, and not places.
fn met(line: &str) -> bool {
    matches!(line, "animals" | "vehicles" | WEAPONS)
}

/// Whether there is a map (or a picture) beside `line` of the checklist.
pub(crate) fn has(line: &str) -> bool {
    met(line) || layers_of(line).next().is_some()
}

/// The layers shown in the tab until the user chooses.
const AT_FIRST: [&str; 8] = [
    "flamingos",
    "waink",
    "underwater",
    "meditation",
    "kenton",
    "ahol",
    "murals",
    "eggs",
];

/// The user's choice of layers, as kept with the ticks.
const CHOSEN_KEY: &str = "@map/chosen";
const HIDE_KEY: &str = "@map/hide-done";

impl State {
    fn on(&mut self) -> &mut (BTreeSet<usize>, BTreeSet<usize>) {
        if self.on.is_none() {
            let kept = checklist::flags();
            let chosen = kept.contains(CHOSEN_KEY);
            self.hide_done = kept.contains(HIDE_KEY);
            let d = data();
            let layers = (0..d.layers.len())
                .filter(|&i| {
                    if chosen {
                        kept.contains(&format!("@layer/{}", d.layers[i].key))
                    } else {
                        AT_FIRST.contains(&d.layers[i].key)
                    }
                })
                .collect();
            let species = (0..d.species.len())
                .filter(|&i| kept.contains(&format!("@heat/{}", d.species[i].key)))
                .collect();
            self.on = Some((layers, species));
        }
        self.on.get_or_insert_default()
    }

    /// Keeps which layers are on.
    fn keep(&mut self) {
        let d = data();
        let (layers, species) = self.on().clone();
        let mut flags: Vec<String> = vec![CHOSEN_KEY.to_owned()];
        flags.extend(self.hide_done.then(|| HIDE_KEY.to_owned()));
        flags.extend(
            layers
                .iter()
                .map(|&i| format!("@layer/{}", d.layers[i].key)),
        );
        flags.extend(
            species
                .iter()
                .map(|&i| format!("@heat/{}", d.species[i].key)),
        );
        checklist::set_flags(&flags);
    }
}

/// Makes the map's lists for what the page shows: the tab of its own, or
/// `line` of the checklist.
pub(crate) fn relist(filter: Filter, line: &'static str) {
    if !matches!(filter, Filter::Map | Filter::Checklist) {
        return;
    }
    let had = checklist::places_had();
    *TITLES.lock().unwrap_or_else(PoisonError::into_inner) = Some(checklist::titles());
    let d = data();
    let mut s = state();
    s.at = if filter == Filter::Map {
        TAB
    } else {
        CHECKLIST
    };
    s.line = line;
    let mut lists = Lists::default();
    let mut heat: BTreeMap<(u16, u16), u32> = BTreeMap::new();
    let mut add = |i: usize| {
        if d.species[i].what == WEAPONS {
            return;
        }
        for (x, y, n) in cells(d.species[i].heat) {
            *heat.entry((y, x)).or_default() += u32::from(n);
        }
    };
    if s.at == TAB {
        let (layers, species) = s.on().clone();
        let hide = s.hide_done;
        for i in layers {
            lists.pins.extend(
                d.layers[i]
                    .places
                    .clone()
                    .map(|p| (p, had[p].done()))
                    .filter(|&(_, done)| !(hide && done)),
            );
        }
        species.into_iter().for_each(&mut add);
    } else {
        for (layer, sub) in layers_of(line) {
            lists.pins.extend(
                d.layers[layer]
                    .places
                    .clone()
                    .filter(|&p| sub.is_empty() || d.places[p].sub == sub)
                    .filter(|&p| s.set.is_empty() || d.places[p].sub == s.set)
                    .map(|p| (p, had[p].done())),
            );
        }
        s.species.into_iter().for_each(&mut add);
    }
    lists.robbed = (lists.pins.iter())
        .filter(|p| had[p.0] == Had::Tried)
        .map(|p| p.0)
        .collect();
    lists.heat = heat
        .into_iter()
        .map(|((y, x), n)| (x, y, n.min(255) as u8))
        .collect();
    let at = s.at;
    if s.chosen[at].is_some_and(|c| !lists.pins.iter().any(|p| p.0 == c)) {
        s.chosen[at] = None;
        s.large = None;
    }
    s.lists = Some(Arc::new(lists));
}

/// Forgets what it was doing, as the page closes or goes elsewhere.
pub(crate) fn leave() {
    FOCUS.store(false, Ordering::Relaxed);
    state().large = None;
}

/// What the map shows, for painting.
#[derive(Clone)]
pub(crate) struct Scene {
    pub(crate) view: View,
    pub(crate) lists: Arc<Lists>,
    pub(crate) chosen: Option<usize>,
    /// How far the chosen place is, and whether it can be ticked (or its
    /// tick taken back).
    pub(crate) had: Had,
    pub(crate) tick: Option<bool>,
    pub(crate) focus: bool,
    pub(crate) large: Option<usize>,
    /// The animal or vehicle chosen beside the checklist.
    pub(crate) met: Option<usize>,
    /// The weapon whose picture shows instead of a map.
    pub(crate) weapon: Option<usize>,
    pub(crate) me: Option<Here>,
}

pub(crate) fn scene() -> Scene {
    let (view, lists, chosen, large, met, weapons) = {
        let s = state();
        let list = s.at == CHECKLIST;
        (
            s.views[s.at],
            s.lists.clone().unwrap_or_default(),
            s.chosen[s.at],
            s.large,
            s.species.filter(|_| list),
            list && s.line == WEAPONS,
        )
    };
    // (Before one is chosen, the next one to find.)
    let weapon = weapons
        .then(|| {
            let all = || (0..data().species.len()).filter(|&i| data().species[i].what == WEAPONS);
            met.or_else(|| {
                let had = checklist::mets_had();
                all().find(|&i| !had[i].done())
            })
            .or_else(|| all().next())
        })
        .flatten();
    let had = chosen.map_or(Had::No, checklist::place_had);
    Scene {
        view,
        chosen,
        had,
        tick: chosen.and_then(|c| can_tick(c, had)),
        focus: map_focused(),
        large: large.filter(|_| chosen.is_some() || met.is_some()),
        met,
        weapon,
        me: me(),
        lists,
    }
}

/// The same, as it stands.
pub(crate) fn can_tick_now(place: usize) -> Option<bool> {
    can_tick(place, checklist::place_had(place))
}

/// What [`tick`] would do now, as a word of the languages' files; None: not
/// a thing (no place is chosen, or it is a shop or had by the game).
pub(crate) fn tick_word() -> Option<&'static str> {
    let chosen = {
        let s = state();
        s.chosen[s.at]
    };
    word_of(chosen.and_then(can_tick_now))
}

fn word_of(ticks: Option<bool>) -> Option<&'static str> {
    ticks.map(|on| if on { "@tick" } else { "@untick" })
}

/// The same of an animal, a vehicle or a weapon.
pub(crate) fn can_tick_met(species: usize) -> Option<bool> {
    ticks_to(checklist::mets_had()[species])
}

/// Whether a place can be ticked (true) or its tick taken back (false).
fn can_tick(place: usize, had: Had) -> Option<bool> {
    let p = &data().places[place];
    if !data().layers[p.layer].ticks && p.step.is_empty() {
        return None;
    }
    ticks_to(had)
}

fn ticks_to(had: Had) -> Option<bool> {
    match had {
        Had::No | Had::Tried => Some(true),
        Had::Own => Some(false),
        Had::Game => None,
    }
}

// ------------------------------------------------------------ the moves

/// The page has room for a map of `size` units.
pub(crate) fn sized(size: (f32, f32)) {
    state().size = size;
}

fn slide(s: &mut State, to: View) {
    s.to = Some(to.kept());
    SLIDES.store(true, Ordering::Relaxed);
}

/// Looks at all of what it shows.
fn fit(s: &mut State, at_once: bool) {
    let d = data();
    let Some(lists) = s.lists.clone() else {
        return;
    };
    let spots = lists
        .pins
        .iter()
        .map(|&(p, _)| (d.places[p].x, d.places[p].y))
        .chain(
            lists
                .heat
                .iter()
                .map(|&(x, y, _)| (f32::from(x) * 32.0 - EDGE, EDGE - f32::from(y) * 32.0)),
        );
    let mut b: Option<(f32, f32, f32, f32)> = None;
    for (x, y) in spots {
        let (x0, y0, x1, y1) = b.unwrap_or((x, y, x, y));
        b = Some((x0.min(x), y0.min(y), x1.max(x), y1.max(y)));
    }
    let to = b.map_or(View::ALL, |(x0, y0, x1, y1)| View {
        x: (x0 + x1) / 2.0,
        y: (y0 + y1) / 2.0,
        m: ((x1 - x0) / (s.size.0 - 70.0))
            .max((y1 - y0) / (s.size.1 - 70.0))
            .max(1.6),
    });
    if at_once {
        s.views[s.at] = to.kept();
        s.to = None;
    } else {
        slide(s, to);
    }
}

/// The checklist's line changed: all of it shows, at once or sliding there.
pub(crate) fn show_line(at_once: bool) {
    let mut s = state();
    if s.at != CHECKLIST {
        return;
    }
    s.chosen[CHECKLIST] = None;
    s.large = None;
    fit(&mut s, at_once);
}

/// Chooses a place, and goes there.
pub(crate) fn go_to(place: usize, at_once: bool) {
    let p = &data().places[place];
    let mut s = state();
    let at = s.at;
    if s.chosen[at] == Some(place) && s.to.is_none() && !at_once {
        let v = s.views[at];
        if (v.x - p.x).hypot(v.y - p.y) < 2.0 {
            return;
        }
    }
    s.chosen[at] = Some(place);
    s.large = None;
    let to = View {
        x: p.x,
        y: p.y,
        m: s.views[at].m.min(2.6),
    };
    if at_once {
        s.views[at] = to.kept();
        s.to = None;
    } else {
        slide(&mut s, to);
    }
}

/// What is chosen in the checklist's right column shows on the map: a step
/// by its place, an animal or a vehicle by where it is met. True when the
/// lists are to be made anew.
pub(crate) fn follow(item: Option<&Item>, at_once: bool) -> bool {
    let (step, species) = match item {
        Some(Item::Step(step)) => (Some(step.place_key()), None),
        Some(Item::Map(Row::Species { species, .. })) => (None, Some(*species)),
        _ => (None, None),
    };
    let place = match item {
        Some(Item::Map(Row::Place { place, .. })) => Some(*place),
        _ => step.and_then(|k| data().by_step.get(k.as_str()).copied()),
    };
    let set = match item {
        Some(Item::Map(Row::Set { sub, .. })) => sub,
        Some(Item::Map(Row::Place { place, .. })) => {
            let p = &data().places[*place];
            if in_sets(p.layer) { p.sub } else { "" }
        }
        _ => "",
    };
    let changed = {
        let mut s = state();
        if s.at != CHECKLIST {
            return false;
        }
        let changed = std::mem::replace(&mut s.species, species) != species;
        let set = std::mem::replace(&mut s.set, set) != set;
        if changed || set {
            s.large = None;
        }
        if set {
            s.chosen[CHECKLIST] = None;
        }
        changed || set
    };
    if changed {
        if let Some(place) = place {
            go_to(place, at_once);
        }
        return true;
    }
    if let Some(place) = place {
        go_to(place, at_once);
    } else if item.is_some() {
        let mut s = state();
        s.chosen[CHECKLIST] = None;
        s.large = None;
    }
    false
}

/// After [`follow`] changed what is met, or which set: all of it shows.
pub(crate) fn show_met() {
    let mut s = state();
    if s.species.is_some() || s.chosen[CHECKLIST].is_none() && !met(s.line) {
        fit(&mut s, false);
    }
}

/// Into the map, or out of it; with `start` a place is chosen if none is.
pub(crate) fn focus(on: bool, start: bool) {
    let was = FOCUS.swap(on, Ordering::Relaxed);
    if on && !was {
        STICK_FREE.store(false, Ordering::Relaxed);
    }
    let mut s = state();
    if on != was {
        s.large = None;
    }
    if on && !was && start && s.chosen[s.at].is_none() {
        // Somewhere to start: the nearest one not done.
        let v = s.views[s.at];
        let near = |todo: bool| {
            let d = data();
            s.lists.as_ref().and_then(|l| {
                l.pins
                    .iter()
                    .filter(|p| !(todo && p.1))
                    .map(|&(p, _)| (p, (d.places[p].x - v.x).hypot(d.places[p].y - v.y)))
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|p| p.0)
            })
        };
        let start = near(true).or_else(|| near(false));
        drop(s);
        if let Some(p) = start {
            go_to(p, false);
        }
    }
}

/// To the next place that way (`dx`, `dy`: right and up); without one, the
/// map moves.
pub(crate) fn jump(dx: f32, dy: f32) {
    let d = data();
    let (from, next) = {
        let s = state();
        let v = s.to.unwrap_or(s.views[s.at]);
        let from = s.chosen[s.at].map_or((v.x, v.y), |c| (d.places[c].x, d.places[c].y));
        let next = s.lists.as_ref().and_then(|l| {
            l.pins
                .iter()
                .filter(|p| Some(p.0) != s.chosen[s.at])
                .filter_map(|&(p, _)| {
                    let (x, y) = (d.places[p].x - from.0, d.places[p].y - from.1);
                    let along = x * dx + y * dy;
                    let off = (x * dy - y * dx).abs();
                    (along > 0.5 && off <= along * 1.3).then_some((p, along + off * 2.0))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|p| p.0)
        });
        (v, next)
    };
    if let Some(p) = next {
        go_to(p, false);
    } else {
        let mut s = state();
        let to = View {
            x: from.x + dx * 120.0 * from.m,
            y: from.y + dy * 120.0 * from.m,
            m: from.m,
        };
        slide(&mut s, to);
    }
}

/// Nearer (below 1) or further, `by` as much, what is `(x, y)` units from
/// the map's middle staying where it is.
pub(crate) fn zoom(by: f32, (x, y): (f32, f32), at_once: bool) {
    let mut s = state();
    let at = s.at;
    let v = if at_once {
        s.views[at]
    } else {
        s.to.unwrap_or(s.views[at])
    };
    let m = (v.m * by).clamp(NEAR, FAR);
    let to = View {
        x: v.x + x * (v.m - m),
        y: v.y - y * (v.m - m),
        m,
    };
    if at_once {
        s.views[at] = to.kept();
        s.to = None;
    } else {
        slide(&mut s, to);
    }
}

/// Moves the map by so many units, as a hand drags it.
pub(crate) fn drag(dx: f32, dy: f32) {
    DRAGGED.store(true, Ordering::Relaxed);
    let mut s = state();
    let at = s.at;
    let v = s.views[at];
    s.views[at] = View {
        x: v.x - dx * v.m,
        y: v.y + dy * v.m,
        m: v.m,
    }
    .kept();
    s.to = None;
}

/// The pins' size, in units: smaller the further the map is, but always
/// enough for the sign in them.
pub(crate) fn pin_radius(m: f32) -> f32 {
    (18.5 * (3.0 / m).powf(0.12)).clamp(14.5, 19.5)
}

/// Pins as they show: one, or as many as would cover one another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Bunch {
    /// The place whose pin shows.
    pub(crate) place: usize,
    pub(crate) done: bool,
    pub(crate) count: u32,
}

/// The pins at `m` metres a unit. Which ones are together does not depend on
/// where the map is, so that moving it changes nothing.
pub(crate) fn bunches(lists: &Lists, m: f32) -> Vec<Bunch> {
    const NONE: u32 = u32::MAX;
    let d = data();
    // Closer than this one would cover most of the other: of one layer they
    // are together sooner, so that each layer's are seen.
    let near = pin_radius(m) * 1.45 * m;
    let other = near * 0.72;
    let cell = near.max(128.0);
    let across = (EDGE * 2.0 / cell) as usize + 1;
    // The last bunch of each cell, and the one before it in its cell.
    let mut last = vec![NONE; across * across];
    let mut before: Vec<u32> = Vec::new();
    let mut made: Vec<Bunch> = Vec::new();
    let of = |v: f32| (((v + EDGE) / cell).max(0.0) as usize).min(across - 1);
    for &(place, done) in &lists.pins {
        let p = &d.places[place];
        let (cx, cy) = (of(p.x), of(p.y));
        let mut best: Option<(bool, f32, usize)> = None;
        for y in cy.saturating_sub(1)..=(cy + 1).min(across - 1) {
            for x in cx.saturating_sub(1)..=(cx + 1).min(across - 1) {
                let mut i = last[y * across + x];
                while i != NONE {
                    let g = &made[i as usize];
                    let q = &d.places[g.place];
                    let far = (q.x - p.x).hypot(q.y - p.y);
                    let another = q.layer != p.layer;
                    let robbed = |p| lists.robbed.contains(p);
                    if g.done == done
                        && robbed(&g.place) == robbed(&place)
                        && far < if another { other } else { near }
                        && best.is_none_or(|b| (another, far) < (b.0, b.1))
                    {
                        best = Some((another, far, i as usize));
                    }
                    i = before[i as usize];
                }
            }
        }
        if let Some((.., i)) = best {
            made[i].count += 1;
        } else {
            let here = &mut last[cy * across + cx];
            before.push(*here);
            *here = made.len() as u32;
            made.push(Bunch {
                place,
                done,
                count: 1,
            });
        }
    }
    made
}

/// The nearest of `places` to `(x, y)` units from the map's middle, no more
/// than `reach` from it.
fn nearest(
    places: impl Iterator<Item = usize>,
    v: View,
    (x, y): (f32, f32),
    reach: f32,
) -> Option<usize> {
    let d = data();
    places
        .map(|p| {
            let p0 = &d.places[p];
            let (px, py) = ((p0.x - v.x) / v.m, (v.y - p0.y) / v.m);
            (p, (px - x).hypot(py - y))
        })
        .filter(|p| p.1 <= reach)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|p| p.0)
}

/// A click `(x, y)` units from the middle: the pin there is chosen, or none.
/// Where it stands for more than one the map comes nearer.
pub(crate) fn click(at: (f32, f32)) {
    let mut s = state();
    let look = s.at;
    let v = s.views[look];
    let bunches = s.lists.as_ref().map_or(Vec::new(), |l| bunches(l, v.m));
    let pin = nearest(
        bunches.iter().map(|g| g.place),
        v,
        at,
        pin_radius(v.m) + 4.0,
    );
    if s.chosen[look] != pin {
        s.large = None;
    }
    s.chosen[look] = pin;
    let many = bunches.iter().any(|g| Some(g.place) == pin && g.count > 1);
    if let Some(p) = pin.filter(|_| many && v.m > NEAR) {
        let p = &data().places[p];
        let to = View {
            x: p.x,
            y: p.y,
            m: (v.m / 2.5).max(NEAR),
        };
        slide(&mut s, to);
    }
}

/// The chosen place is ticked, or its tick taken back; false when it cannot
/// be.
pub(crate) fn tick() -> bool {
    let chosen = {
        let s = state();
        s.chosen[s.at]
    };
    let Some(place) = chosen else {
        return false;
    };
    let Some(on) = can_tick(place, checklist::place_had(place)) else {
        return false;
    };
    checklist::place_ticked(place, on);
    true
}

/// The chosen place's photo is shown large, then the next one, then small
/// again.
pub(crate) fn enlarge() -> bool {
    let mut s = state();
    let n = match s.chosen[s.at] {
        Some(p) => photos_of(p).len(),
        None => usize::from(photo_met(&s).is_some()),
    };
    if n == 0 {
        return false;
    }
    s.large = match s.large {
        None => Some(0),
        Some(i) if i + 1 < n => Some(i + 1),
        Some(_) => None,
    };
    true
}

/// Whether a photo is shown large.
pub(crate) fn large_open() -> bool {
    state().large.is_some()
}

/// Whether the large photo can be turned: it is one of several.
pub(crate) fn turns() -> bool {
    let s = state();
    s.large.is_some() && s.chosen[s.at].is_some_and(|p| photos_of(p).len() > 1)
}

/// The large photo, of several, one on or back, round the ends.
pub(crate) fn turn(on: bool) -> bool {
    let mut s = state();
    let n = s.chosen[s.at].map_or(0, |p| photos_of(p).len());
    let Some(i) = s.large.filter(|_| n > 1) else {
        return false;
    };
    s.large = Some(turned(i, n, on));
    true
}

/// The one after the `i`th of `n`, or before it.
pub(crate) fn turned(i: usize, n: usize, on: bool) -> usize {
    (i + if on { 1 } else { n - 1 }) % n
}

/// The photo of the animal or vehicle chosen beside the checklist.
fn photo_met(s: &State) -> Option<usize> {
    let of = &data().species[s.species.filter(|_| s.at == CHECKLIST)?];
    of.photo
        .filter(|_| of.what != WEAPONS && super::pack::has_pack())
}

/// Whether what is chosen beside the checklist has a photo, to be looked at
/// from the list as well.
pub(crate) fn has_photo() -> bool {
    let s = state();
    s.at == CHECKLIST
        && match s.chosen[s.at] {
            Some(p) => !photos_of(p).is_empty(),
            None => photo_met(&s).is_some(),
        }
}

/// Puts the large photo away; false when there was none.
pub(crate) fn shrink() -> bool {
    state().large.take().is_some()
}

/// A tick (some 16 ms) of the sticks and triggers, -1 to 1 and 0 to 1, as
/// they are while the map has them; and of what slides.
pub fn map_moves(left: (f32, f32), right: (f32, f32), triggers: (f32, f32)) {
    let focused = map_focused();
    if DRAGGED.swap(false, Ordering::Relaxed) {
        super::show_map();
    }
    // (They may walk on while the page shows.)
    let due = {
        let me = ME.lock().unwrap_or_else(PoisonError::into_inner);
        me.asked
            .is_none_or(|t| t.elapsed() > Duration::from_millis(250))
    };
    if due && super::on_a_map() && look_for_me() {
        super::show_map();
    }
    if !focused && !SLIDES.load(Ordering::Relaxed) {
        return;
    }
    let eased = |v: f32| {
        let over = ((v.abs() - 0.18) / 0.82).clamp(0.0, 1.0);
        over * over * v.signum()
    };
    if left.0.hypot(left.1) < 0.3 {
        STICK_FREE.store(true, Ordering::Relaxed);
    }
    let left = if STICK_FREE.load(Ordering::Relaxed) {
        left
    } else {
        (0.0, 0.0)
    };
    let (x, y) = (
        (eased(left.0) + eased(right.0)).clamp(-1.0, 1.0),
        (eased(left.1) + eased(right.1)).clamp(-1.0, 1.0),
    );
    let pull = eased(triggers.1) - eased(triggers.0);
    {
        let mut s = state();
        let now = Instant::now();
        let dt = s
            .moved_at
            .replace(now)
            .map_or(0.016, |t| (now - t).as_secs_f32())
            .min(0.05);
        let at = s.at;
        let v = s.views[at];
        if focused && s.large.is_none() && (x != 0.0 || y != 0.0 || pull != 0.0) {
            let speed = 950.0 * dt * v.m;
            s.views[at] = View {
                x: v.x + x * speed,
                y: v.y + y * speed,
                m: v.m * (-1.9 * dt * pull).exp(),
            }
            .kept();
            s.to = None;
            SLIDES.store(false, Ordering::Relaxed);
            if x != 0.0 || y != 0.0 {
                // What comes under the middle is chosen, as on the game's.
                let v = s.views[at];
                s.chosen[at] = s.lists.as_ref().and_then(|l| {
                    let all = l.pins.iter().map(|p| p.0);
                    nearest(all, v, (0.0, 0.0), pin_radius(v.m) + 14.0)
                });
            }
        } else if let Some(to) = s.to {
            let part = 1.0 - (-13.0 * dt).exp();
            let mut next = View {
                x: v.x + (to.x - v.x) * part,
                y: v.y + (to.y - v.y) * part,
                m: v.m * (to.m / v.m).powf(part),
            };
            let close = (to.x - next.x).hypot(to.y - next.y) < next.m * 0.6
                && (to.m / next.m - 1.0).abs() < 0.004;
            if close {
                next = to;
                s.to = None;
                SLIDES.store(false, Ordering::Relaxed);
            }
            s.views[at] = next;
        } else {
            SLIDES.store(false, Ordering::Relaxed);
            return;
        }
    }
    super::show_map();
}

// ------------------------------------------------------------ the rows

/// A row of the map's list.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Row {
    /// What is done is left out.
    HideDone(bool),
    /// All layers on or off at once: of the tab, or of a group.
    Whole {
        group: Option<usize>,
        on: bool,
    },
    /// Only what counts for the 100%.
    Counted,
    /// A heading over layers: how many of them are on.
    Group {
        group: usize,
        on: usize,
        open: bool,
    },
    Layer {
        layer: usize,
        on: bool,
        done: usize,
    },
    /// The heading over the animals' or the vehicles' kinds.
    Heats {
        animals: bool,
        on: usize,
        open: bool,
    },
    /// Beside the checklist none can be shown along with another.
    Kind {
        kind: usize,
        on: usize,
        open: bool,
    },
    Species {
        species: usize,
        on: bool,
        /// It is a switch (in the tab), not one to be ticked.
        switch: bool,
        done: bool,
    },
    /// A place that a search found.
    Spot(usize),
    /// One of the places of the checklist's line.
    Place {
        place: usize,
        done: bool,
    },
    /// The heading over a layer's, where the line has more than one.
    Under {
        layer: usize,
        done: usize,
        open: bool,
    },
    /// The heading over one set of a layer, or one kind of its places: how
    /// many are done of how many, and one of them.
    Set {
        sub: &'static str,
        place: usize,
        done: usize,
        n: usize,
        open: bool,
    },
}

const ANIMALS: &str = "@heat_animals";
const VEHICLES: &str = "@heat_vehicles";

impl Row {
    pub(crate) fn height(&self) -> f32 {
        match self {
            Row::HideDone(_) | Row::Whole { .. } | Row::Counted => 38.0,
            Row::Place { .. } => 50.0,
            Row::Under { .. } | Row::Set { .. } => 50.0,
            Row::Group { .. } | Row::Heats { .. } => 56.0,
            Row::Layer { .. } | Row::Spot(_) => 48.0,
            Row::Kind { .. } => 46.0,
            Row::Species { .. } => 40.0,
        }
    }

    /// The key it folds by.
    fn fold(&self) -> Option<&'static str> {
        match self {
            Row::Group { group, .. } => Some(data().groups[*group].key),
            Row::Heats { animals: true, .. } => Some(ANIMALS),
            Row::Heats { .. } => Some(VEHICLES),
            Row::Kind { kind, .. } => Some(data().kinds[*kind].key),
            Row::Under { layer, .. } => Some(data().layers[*layer].key),
            Row::Set { sub, .. } => Some(sub),
            _ => None,
        }
    }

    /// There is something left to find at it, or under it.
    pub(crate) fn to_do(&self) -> bool {
        match self {
            Row::Place { done, .. } => !done,
            Row::Set { done, n, .. } => done < n,
            Row::Under { layer, done, .. } => *done < things(*layer),
            _ => false,
        }
    }

    /// Whether what is under it shows; None when it has nothing under it.
    pub(crate) fn unfolded(&self) -> Option<bool> {
        match self {
            Row::Group { open, .. }
            | Row::Heats { open, .. }
            | Row::Kind { open, .. }
            | Row::Under { open, .. }
            | Row::Set { open, .. } => Some(*open),
            _ => None,
        }
    }
}

/// The heat maps' rows: the kinds, and the species of those unfolded.
fn heat_rows(
    what: &str,
    switch: bool,
    (on, open): (&BTreeSet<usize>, &BTreeSet<&'static str>),
    query: &str,
    lang: Lang,
    out: &mut Vec<Item>,
) {
    let d = data();
    let had = checklist::mets_had();
    for (at, k) in d.kinds.iter().enumerate() {
        if k.what != what {
            continue;
        }
        let found: Vec<usize> = k
            .species
            .clone()
            .filter(|&i| {
                query.is_empty()
                    || folded(heat_name(lang, d.species[i].key)).contains(query)
                    || folded(heat_name(lang, k.key)).contains(query)
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        let open = open.contains(k.key) || !query.is_empty();
        out.push(Item::Map(Row::Kind {
            kind: at,
            on: (k.species.clone())
                .filter(|&i| {
                    if switch {
                        on.contains(&i)
                    } else {
                        had[i].done()
                    }
                })
                .count(),
            open,
        }));
        if open {
            out.extend(found.into_iter().map(|species| {
                Item::Map(Row::Species {
                    species,
                    on: on.contains(&species),
                    switch,
                    done: had[species].done(),
                })
            }));
        }
    }
}

/// The species beside a line of the checklist, if it is of those.
pub(crate) fn met_rows(line: &str, query: &str, lang: Lang) -> Vec<Item> {
    let mut out = Vec::new();
    if met(line) {
        let (on, open) = {
            let s = state();
            (s.species.into_iter().collect(), s.open.clone())
        };
        heat_rows(line, false, (&on, &open), query, lang, &mut out);
    }
    out
}

/// The places of a line of the checklist, one by one; those of more than one
/// layer under headings.
pub(crate) fn place_rows(line: &str, query: &str, lang: Lang) -> Vec<Item> {
    let d = data();
    let had = checklist::places_had();
    let open = state().open.clone();
    let layers: Vec<_> = layers_of(line).collect();
    let mut out = Vec::new();
    for &(layer, sub) in &layers {
        let mut found: Vec<usize> = d.layers[layer]
            .places
            .clone()
            .filter(|&p| sub.is_empty() || d.places[p].sub == sub)
            // (Those that are steps are in the list as such.)
            .filter(|&p| {
                !matches!(line, "standout" | "variants") || d.places[p].steps().next().is_none()
            })
            .filter(|&p| {
                query.is_empty()
                    || folded(&place_name(lang, p)).contains(query)
                    || folded(district(d.places[p].x, d.places[p].y)).contains(query)
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        // (Sets by what is in them.)
        let set = |p: usize| {
            if d.layers[layer].sets {
                d.places[p].sub
            } else {
                ""
            }
        };
        found.sort_by_key(|&p| (set(p), d.places[p].n));
        if layers.len() > 1 {
            let key = d.layers[layer].key;
            let open = open.contains(key) || !query.is_empty();
            out.push(Item::Map(Row::Under {
                layer,
                done: (found.iter())
                    .filter(|&&p| is_first(p) && had[p].done())
                    .count(),
                open,
            }));
            if !open {
                continue;
            }
        }
        let row = |&place: &usize| {
            Item::Map(Row::Place {
                place,
                done: had[place].done(),
            })
        };
        if layers.len() > 1 || !sub.is_empty() || !in_sets(layer) {
            out.extend(found.iter().map(row));
            continue;
        }
        // Each set on its own: how many of it are done, then which.
        found.sort_by_key(|&p| (d.places[p].sub, d.places[p].n));
        for mine in found.chunk_by(|&a, &b| d.places[a].sub == d.places[b].sub) {
            let sub = d.places[mine[0]].sub;
            let open = open.contains(sub) || !query.is_empty();
            out.push(Item::Map(Row::Set {
                sub,
                place: mine[0],
                done: (mine.iter())
                    .filter(|&&p| is_first(p) && had[p].done())
                    .count(),
                n: mine.iter().filter(|&&p| is_first(p)).count(),
                open,
            }));
            if open {
                out.extend(mine.iter().map(row));
            }
        }
    }
    out
}

/// Whether the places of a layer are listed by sets, or by kinds: those that
/// are many and are all of some.
fn in_sets(layer: usize) -> bool {
    const MANY: usize = 40;
    let d = data();
    let places = &d.places[d.layers[layer].places.clone()];
    places.len() > MANY
        && places.iter().all(|p| !p.sub.is_empty())
        && places.iter().any(|p| p.sub != places[0].sub)
}

/// The most places a search lists.
const SPOTS: usize = 80;

/// The tab's list: what can be shown on the map.
pub(crate) fn rows(query: &str, lang: Lang) -> Vec<Item> {
    let query = folded(query.trim());
    let had = checklist::places_had();
    let d = data();
    let mut s = state();
    let (layers, species) = s.on().clone();
    let mut out = Vec::new();
    if query.is_empty() {
        for on in [true, false] {
            out.push(Item::Map(Row::Whole { group: None, on }));
        }
        out.push(Item::Map(Row::Counted));
        out.push(Item::Map(Row::HideDone(s.hide_done)));
    }
    for (at, g) in d.groups.iter().enumerate() {
        let found: Vec<usize> = g
            .layers
            .clone()
            .filter(|&i| {
                query.is_empty() || folded(layer_name(lang, &d.layers[i])).contains(&query)
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        let open = s.open.contains(g.key) || !query.is_empty();
        out.push(Item::Map(Row::Group {
            group: at,
            on: g.layers.clone().filter(|i| layers.contains(i)).count(),
            open,
        }));
        if open {
            if query.is_empty() {
                let all = g.layers.clone().all(|i| layers.contains(&i));
                out.push(Item::Map(Row::Whole {
                    group: Some(at),
                    on: !all,
                }));
            }
            out.extend(found.into_iter().map(|layer| {
                let places = d.layers[layer].places.clone();
                Item::Map(Row::Layer {
                    layer,
                    on: layers.contains(&layer),
                    done: places.filter(|&p| is_first(p) && had[p].done()).count(),
                })
            }));
        }
    }
    for animals in [true, false] {
        let mut kinds = Vec::new();
        let key = if animals { ANIMALS } else { VEHICLES };
        let open = s.open.contains(key) || !query.is_empty();
        let what = if animals { "animals" } else { "vehicles" };
        heat_rows(what, true, (&species, &s.open), &query, lang, &mut kinds);
        if kinds.is_empty() {
            continue;
        }
        out.push(Item::Map(Row::Heats {
            animals,
            on: d
                .kinds
                .iter()
                .filter(|k| k.what == what)
                .flat_map(|k| k.species.clone())
                .filter(|i| species.contains(i))
                .count(),
            open,
        }));
        if open {
            out.extend(kinds);
        }
    }
    if !query.is_empty() {
        out.extend(
            (0..d.places.len())
                .filter(|&i| {
                    let p = &d.places[i];
                    let (name, _) = named(lang, p.key);
                    folded(name).contains(&query)
                        || folded(sub_name(lang, p)) == query
                        || !p.step.is_empty()
                            && title(p).is_some_and(|t| folded(&t.0).contains(&query))
                })
                .take(SPOTS)
                .map(|i| Item::Map(Row::Spot(i))),
        );
    }
    if out.is_empty() {
        out.push(Item::NoMatch);
    }
    out
}

/// What choosing a row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Did {
    Nothing,
    /// The rows (and the map) are to be made anew.
    Changed,
    /// It unfolded or folded.
    Folded,
    /// The map is gone into.
    Entered,
}

pub(crate) fn choose(row: &Row) -> Did {
    if let Some(key) = row.fold() {
        let mut s = state();
        if !s.open.remove(key) {
            s.open.insert(key);
        }
        return Did::Folded;
    }
    match row {
        Row::HideDone(on) => {
            let mut s = state();
            s.hide_done = !on;
            s.keep();
        }
        Row::Whole { group, on } => {
            let d = data();
            let mut s = state();
            match group {
                Some(g) => {
                    let of = d.groups[*g].layers.clone();
                    let layers = &mut s.on().0;
                    if *on {
                        layers.extend(of);
                    } else {
                        layers.retain(|l| !of.contains(l));
                    }
                }
                None if *on => s.on().0 = (0..d.layers.len()).collect(),
                None => *s.on() = Default::default(),
            }
            s.keep();
        }
        Row::Counted => {
            let of = |l: &&(usize, &Layer)| l.1.ticks && !l.1.line.is_empty();
            let layers = data().layers.iter().enumerate();
            let layers = layers
                .collect::<Vec<_>>()
                .iter()
                .filter(of)
                .map(|l| l.0)
                .collect();
            let mut s = state();
            *s.on() = (layers, BTreeSet::new());
            s.keep();
        }
        Row::Place { place, .. } => {
            let Some(on) = can_tick_now(*place) else {
                return Did::Entered;
            };
            checklist::place_ticked(*place, on);
        }
        Row::Layer { layer, on, .. } => {
            let mut s = state();
            let layers = &mut s.on().0;
            if *on {
                layers.remove(layer);
            } else {
                layers.insert(*layer);
            }
            s.keep();
        }
        Row::Species {
            species,
            on,
            switch: true,
            ..
        } => {
            let mut s = state();
            let shown = &mut s.on().1;
            if *on {
                shown.remove(species);
            } else {
                shown.insert(*species);
            }
            s.keep();
        }
        Row::Species { species, .. } => {
            let Some(on) = can_tick_met(*species) else {
                return Did::Entered;
            };
            checklist::met_ticked(*species, on);
        }
        Row::Spot(place) => {
            let layer = data().places[*place].layer;
            {
                let mut s = state();
                if s.on().0.insert(layer) {
                    s.keep();
                }
                s.chosen[TAB] = Some(*place);
            }
            go_to(*place, false);
            return Did::Entered;
        }
        _ => return Did::Nothing,
    }
    Did::Changed
}

/// How many of the places that can be ticked are done, and how many there
/// are.
pub(crate) fn found() -> (u32, u32) {
    let had = checklist::places_had();
    data()
        .layers
        .iter()
        .filter(|l| l.ticks)
        .flat_map(|l| l.places.clone())
        .filter(|&p| is_first(p))
        .fold((0, 0), |(a, b), p| (a + u32::from(had[p].done()), b + 1))
}

#[cfg(test)]
pub(crate) fn set_for_tests(open: &[&'static str], layers: &[&str], species: &[&str]) {
    let d = data();
    let mut s = state();
    s.open = open.iter().copied().collect();
    let of = |keys: &[&str], all: Vec<&str>| {
        (0..all.len()).filter(|&i| keys.contains(&all[i])).collect()
    };
    s.on = Some((
        of(layers, d.layers.iter().map(|l| l.key).collect()),
        of(species, d.species.iter().map(|l| l.key).collect()),
    ));
    s.views = [View::ALL; 2];
    s.chosen = [None; 2];
    s.to = None;
    s.hide_done = false;
    s.large = None;
    FOCUS.store(false, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn choose_for_tests(place: usize) {
    let s = &mut *state();
    s.chosen[s.at] = Some(place);
}

#[cfg(test)]
pub(crate) fn look_for_tests(x: f32, y: f32, m: f32) {
    let mut s = state();
    let at = s.at;
    s.views[at] = View { x, y, m };
    s.to = None;
}

/// It is where it slides to.
#[cfg(test)]
pub(crate) fn settle_for_tests() {
    let mut s = state();
    if let Some(to) = s.to.take() {
        let at = s.at;
        s.views[at] = to;
    }
}

/// The player stands there.
#[cfg(test)]
pub(crate) fn me_for_tests(here: Option<Here>) {
    ME.lock().unwrap_or_else(PoisonError::into_inner).now = here;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card or a watch at one of several places, and a book's copies, are
    /// one thing each; a pin twice at one spot is no more.
    #[test]
    fn a_tick_is_offered_only_where_there_is_one() {
        // No place is chosen, or one that cannot be ticked: no prompt.
        assert_eq!(word_of(None), None);
        assert_eq!(word_of(Some(true)), Some("@tick"));
        assert_eq!(word_of(Some(false)), Some("@untick"));
        let d = data();
        let of = |key: &str| d.layers.iter().find(|l| l.key == key).unwrap().places.start;
        assert_eq!(word_of(can_tick(of("fuel"), Had::No)), None);
        assert_eq!(word_of(can_tick(of("flamingos"), Had::No)), Some("@tick"));
    }

    #[test]
    fn a_thing_at_several_places_counts_once() {
        let d = data();
        let layer = |key: &str| d.layers.iter().position(|l| l.key == key).unwrap();
        for (key, n) in [
            ("cards", 480),
            ("books", 34),
            ("watches", 34),
            ("hoops", 100),
        ] {
            assert_eq!(things(layer(key)), n, "{key}");
        }
        assert_eq!(d.layers[layer("books")].places.len(), 99);
        let (a, b) = (
            "card_top_hooker_chastity_standard",
            "card_top_hooker_chastity_standard_02",
        );
        assert_eq!(d.places[place_of(b).unwrap()].same, place_of(a).unwrap());
        assert!(is_first(place_of(a).unwrap()) && !is_first(place_of(b).unwrap()));
        // Its set is as whole with the card ticked at either place.
        let set = d.places[place_of(a).unwrap()].sub;
        let cards = &d.layers[layer("cards")];
        let all: Vec<&str> = (cards.places.clone())
            .map(|i| d.places[i].key)
            .filter(|&k| d.places[place_of(k).unwrap()].sub == set && k != b)
            .collect();
        assert_eq!(counted(all.iter().copied()).get(cards.line), Some(&1));
        let without = all.iter().copied().filter(|&k| k != a);
        assert_eq!(counted(without.chain([b])).get(cards.line), Some(&1));
        assert_eq!(
            counted(all.iter().copied().chain([b])).get(cards.line),
            Some(&1)
        );
    }

    #[test]
    fn the_places_are_whole() {
        let d = data();
        assert!(d.places.len() > 4_900, "{}", d.places.len());
        assert_eq!(d.kinds.iter().filter(|k| k.what == "animals").count(), 9);
        assert!(d.species.len() > 600);
        assert_eq!(d.districts.len(), 96);
        for p in &d.places {
            assert!(p.x.abs() < EDGE && p.y.abs() < EDGE, "{}", p.key);
            assert!(!p.key.contains(char::is_whitespace), "{}", p.key);
        }
        assert_eq!(d.by_key.len(), d.places.len());
        // As many as the checklist has of them.
        for (key, n) in [
            ("flamingos", 125),
            ("ahol", 112),
            ("doubloons", 99),
            ("bottles", 6),
        ] {
            let layer = d.layers.iter().find(|l| l.key == key).unwrap();
            assert_eq!(layer.places.len(), n, "{key}");
        }
        let standout = d.layers.iter().find(|l| l.key == "standout").unwrap();
        let first = standout.places.clone().filter(|&i| is_first(i));
        assert_eq!((first.count(), standout.places.len()), (262, 270));
        let stunts: usize = layers_of("stunts")
            .map(|(l, _)| d.layers[l].places.len())
            .sum();
        assert_eq!(stunts, 397);
        // Each mission with a place has it once; a venue has all of its
        // courses, and there is none the checklist does not have.
        // (What is learnt at one of two places is at both, and some of the
        // standout vehicles and the weapons are at more than one.)
        let one = |p: &&Place| {
            p.steps().count() == 1
                && p.step != "meditation/learn"
                && !p.step.starts_with("standout/")
                && !p.step.starts_with("variants/")
        };
        let once: BTreeSet<&str> = (d.places.iter().filter(one)).map(|p| p.step).collect();
        assert_eq!(once.len(), d.places.iter().filter(one).count());
        let known = checklist::titles();
        for step in d.places.iter().flat_map(Place::steps) {
            assert!(known.contains_key(step), "{step}");
        }
        assert!(
            d.places
                .iter()
                .any(|p| p.step == "story/gear-up" && !p.about)
        );
        // What the game keeps them under.
        let known = |layer: &str| {
            let l = d.layers.iter().find(|l| l.key == layer).unwrap();
            let of = &d.places[l.places.clone()];
            (of.iter().filter(|p| !p.game.is_empty()).count(), of.len())
        };
        assert!(d.places.iter().filter(|p| !p.game.is_empty()).count() > 2_000);
        for all in ["hoops", "flamingos", "ahol", "cards", "doubloons"] {
            let (some, n) = known(all);
            assert!(some + 1 >= n, "{all}: {some} of {n}");
        }
        let known = |what: &str| {
            let of = d.species.iter().filter(|s| s.what == what);
            of.filter(|s| !s.game.is_empty()).count()
        };
        assert!(known("vehicles") > 350);
        assert_eq!(known(WEAPONS), 70);
        let counted = |what: &str| {
            let of = d.species.iter().filter(|s| s.what == what && s.counts);
            of.count()
        };
        assert_eq!((counted("vehicles"), counted("animals")), (277, 255));
    }

    #[test]
    fn every_layer_and_heat_map_is_named() {
        let d = data();
        for (lang, _) in NAMES {
            for l in &d.layers {
                assert!(!layer_name(lang, l).is_empty(), "{lang:?} {}", l.key);
            }
            for k in &d.kinds {
                assert!(!heat_name(lang, k.key).is_empty(), "{lang:?} {}", k.key);
            }
            for s in &d.species {
                assert!(!heat_name(lang, s.key).is_empty(), "{lang:?} {}", s.key);
            }
            for i in 0..d.places.len() {
                assert!(!place_name(lang, i).is_empty(), "{lang:?} {i}");
            }
        }
    }

    #[test]
    fn places_count_for_their_line() {
        let d = data();
        let keys = |layer: &str| {
            let l = d.layers.iter().find(|l| l.key == layer).unwrap();
            d.places[l.places.clone()]
                .iter()
                .map(|p| (p.key, p.sub))
                .collect::<Vec<_>>()
        };
        let flamingos = keys("flamingos");
        let n = counted(flamingos[..7].iter().map(|p| p.0));
        assert_eq!(n.get("flamingos"), Some(&7));
        // A set of cards counts once it is whole.
        let cards = keys("cards");
        let set: Vec<_> = cards.iter().filter(|c| c.1 == cards[0].1).collect();
        let n = counted(set[1..].iter().map(|p| p.0));
        assert_eq!(n.get("cards"), None);
        let n = counted(set.iter().map(|p| p.0));
        assert_eq!(n.get("cards"), Some(&1));
        // A book's copies are one book; magazines and watches are styles.
        let books = keys("books");
        assert_eq!(counted(books.iter().map(|p| p.0)).get("books"), Some(&34));
        let styles = keys("styles").into_iter().chain(keys("watches"));
        // (As many as the game counts: the Crowex Octane 'Elite' and the
        // 'Bobby Ambrose' are one watch at two places.)
        assert_eq!(counted(styles.map(|p| p.0)).get("styles"), Some(&79));
    }

    #[test]
    fn what_is_under_the_cursor_stays_there() {
        let v = View {
            x: 100.0,
            y: 50.0,
            m: 4.0,
        };
        {
            let mut s = state();
            let at = s.at;
            s.views[at] = v;
        }
        // 60 units right and 20 down of the middle.
        let there = (v.x + 60.0 * v.m, v.y - 20.0 * v.m);
        zoom(0.5, (60.0, 20.0), true);
        let s = state();
        let w = s.views[s.at];
        assert_eq!(w.m, 2.0);
        assert!((w.x + 60.0 * w.m - there.0).abs() < 0.01);
        assert!((w.y - 20.0 * w.m - there.1).abs() < 0.01);
    }
}
