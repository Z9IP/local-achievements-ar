//! The checklist: what the game asks for on its way to 100%, what there is
//! in all (the "True 100%"), and how far it is. The counts come from the
//! running game when the program around can read them (`Host::read_counts`),
//! from the achievements' progress for the few lines that have one, and from
//! the user's own ticks (`checklist.txt`), which a reading never touches.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::{Config, Item, Lang, Progress, config, folded, host, map, progress, store};

mod recorder;

/// What the checklist asks the program around for.
#[derive(Debug, Clone, Copy)]
pub struct Wanted {
    /// The lines, as the game's own progress statistic tells them apart.
    pub lines: &'static [u32],
    /// Plain counters: a statistic's name and what of.
    pub counters: &'static [(u32, u32)],
    /// Yes or no, kept for a place or a course: a statistic's name and whose.
    pub marks: &'static [(u32, u32)],
    /// Of these statistics every thing they are of for which they are not
    /// nothing is told.
    pub any: &'static [u32],
    pub missions: Missions,
    /// The things to find, and the kinds to meet: what the game's lists of
    /// those have them under.
    pub found: &'static [u32],
    /// Single rows: a statistic's name, what of and whose, and how much it
    /// is when that is done.
    pub rows: &'static [(Single, u32)],
    /// The game's challenges, by their numbers.
    pub challenges: &'static [u32],
    /// The races, by the number the game has each of its contents under.
    pub races: &'static [u64],
    /// The places of which it is told whether they were completed, by their
    /// hashes; after them, the missions of [`ACTIVE`].
    pub places: &'static [u32],
}

/// A row of the statistics: its name, what of and whose.
pub type Single = (u32, u32, u32);

/// How the game's list of the missions done is known.
#[derive(Debug, Clone, Copy)]
pub struct Missions {
    /// Those every save has done first.
    pub first: &'static [u32],
    /// The kinds it tells apart, by the line each is in, and of how many the
    /// game counts that line's share.
    pub kinds: &'static [(u32, u32)],
}

/// What was read for it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    /// By line, its share done in percent (0: of the whole 100%).
    pub shares: HashMap<u32, f32>,
    pub counters: HashMap<(u32, u32), u32>,
    /// Those of the marks asked for that are set.
    pub marks: HashSet<(u32, u32)>,
    /// Those of the statistics in [`Wanted::any`]: a statistic's name and
    /// what of.
    pub any: HashSet<(u32, u32)>,
    /// The missions done, by their hashes; none when that was not found.
    pub missions: HashSet<u32>,
    /// Those of [`Wanted::found`] that were found.
    pub found: HashSet<u32>,
    /// All the vehicles, weapons and animals met are in `found`, as the game's
    /// own tables have them now: what is not in it was not met.
    pub met: bool,
    /// Those of [`Wanted::rows`] that are done.
    pub rows: HashSet<(Single, u32)>,
    /// Those of [`Wanted::challenges`] that are done.
    pub challenges: HashSet<u32>,
    /// Those of [`Wanted::races`] that were won.
    pub races: HashSet<u64>,
    /// Those of [`Wanted::places`] that were completed; None when the game's
    /// table of them was not found.
    pub completed: Option<HashSet<u32>>,
    /// Those of [`Wanted::places`] whose vault was emptied.
    pub vaults: HashSet<u32>,
}

/// The checklist's parts: the game's three, then what it does not count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Story,
    Explore,
    Discover,
    Beyond,
}

impl Part {
    const ALL: [Part; 4] = [Part::Story, Part::Explore, Part::Discover, Part::Beyond];

    /// What it is called, and the sentence about it.
    pub(crate) fn text(self, lang: Lang) -> (&'static str, &'static str) {
        text(
            lang,
            match self {
                Part::Story => "@story",
                Part::Explore => "@explore",
                Part::Discover => "@discover",
                Part::Beyond => "@beyond",
            },
        )
    }
}

/// What a line counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Things,
    Dollars,
}

/// A line: how many the game asks for, how many there are, and how much of
/// the 100% it is.
#[derive(Debug, PartialEq)]
pub(crate) struct Line {
    pub(crate) key: &'static str,
    part: Part,
    need: u32,
    all: u32,
    share: u32,
    unit: Unit,
    /// Its row in the game's progress statistic; 0: not counted there.
    row: u32,
    /// The game's plain counter of the same, which goes on past the need.
    counter: Option<(u32, u32)>,
    /// The achievement that counts the same, and its goal.
    achievement: Option<(u32, u32)>,
}

const fn line(
    key: &'static str,
    part: Part,
    need: u32,
    all: u32,
    share: u32,
    unit: Unit,
    row: u32,
) -> Line {
    Line {
        key,
        part,
        need,
        all,
        share,
        unit,
        row,
        counter: None,
        achievement: None,
    }
}

impl Line {
    const fn counter(mut self, name: u32, of: u32) -> Line {
        self.counter = Some((name, of));
        self
    }
    const fn achievement(mut self, id: u32, goal: u32) -> Line {
        self.achievement = Some((id, goal));
        self
    }
    /// The game has a share of its 100% for it.
    fn counted(&self) -> bool {
        self.row != 0
    }
    /// It is (also) counted by a number, not only by its steps.
    fn by_number(&self) -> bool {
        MIXED.contains(&self.key) || steps_of(self.key).is_empty()
    }
    /// How much a step of the arrows is.
    fn step(&self) -> u32 {
        match self.unit {
            Unit::Things => 1,
            Unit::Dollars => 5_000,
        }
    }
}

use Part::{Beyond, Discover, Explore, Story};
use Unit::{Dollars, Things};

static LINES: [Line; 42] = [
    line("story", Story, 97, 97, 50, Things, 0xae6e_9c22),
    line("tasks", Story, 101, 101, 6, Things, 0x9cf7_e52d),
    // (Among the 101 of the line above.)
    line("strangers", Story, 63, 63, 0, Things, 0),
    line("gangs", Story, 39, 39, 3, Things, 0x3361_65a1),
    line("banks", Story, 22, 22, 2, Things, 0xff8e_60ab),
    line("payday", Story, 7, 7, 2, Things, 0x394a_10cc),
    line("smash", Story, 34, 35, 2, Things, 0x03db_1ca3),
    line("stickups", Story, 50, 114, 2, Things, 0x9fd5_c77f),
    line("vaults", Story, 8, 8, 2, Things, 0x7aee_1fa5)
        .counter(0x0690_7d0c, 0)
        .achievement(39, 5),
    // (What is counted in dollars is last: there is no place to show.)
    line("drugs", Story, 100_000, 100_000, 2, Dollars, 0x986f_9d9b),
    line("jewelry", Story, 100_000, 100_000, 2, Dollars, 0x830d_57d1),
    line("bills", Story, 250_000, 250_000, 2, Dollars, 0xf210_0f6e).achievement(51, 250_000),
    line("cars", Story, 200_000, 200_000, 2, Dollars, 0x45d2_d4c4),
    line("kenton", Explore, 5, 7, 1, Things, 0x064b_814a),
    line("cards", Explore, 15, 18, 1, Things, 0x0905_5145).achievement(29, 3),
    line("waink", Explore, 100, 108, 1, Things, 0x3854_e2d1).achievement(30, 100),
    line("underwater", Explore, 33, 33, 1, Things, 0x3c1f_f692),
    line("books", Explore, 30, 34, 1, Things, 0xa224_761e),
    line("meditation", Explore, 15, 18, 1, Things, 0xe07d_ddc2)
        .counter(0xe07d_ddc2, 0)
        .achievement(27, 18),
    line("flamingos", Explore, 100, 125, 1, Things, 0x66d7_b9dd),
    line("playlists", Explore, 2, 2, 1, Things, 0x69ed_6abb),
    line("styles", Explore, 70, 79, 1, Things, 0x8b41_af94),
    line("races", Explore, 30, 40, 1, Things, 0xd70b_b3fc)
        .counter(0xd70b_b3fc, 0)
        .achievement(18, 20),
    line("medals", Explore, 10, 13, 1, Things, 0x785b_43aa),
    line("range", Explore, 42, 42, 1, Things, 0x3568_f5fe).achievement(16, 42),
    line("arcade", Explore, 4, 4, 1, Things, 0xe922_06e3),
    line("pool", Explore, 5, 7, 1, Things, 0xda95_6bab),
    line("golf", Explore, 2, 3, 1, Things, 0xef2d_00a2),
    line("hoops", Explore, 90, 100, 1, Things, 0x5768_2bab).counter(0x41f1_4d28, 0x5768_2bab),
    line("drones", Explore, 42, 42, 1, Things, 0xed95_c41d),
    line("stunts", Explore, 300, 397, 1, Things, 0x0a1a_8fe7)
        .counter(0x44c9_b543, 0x0a1a_8fe7)
        .achievement(14, 250),
    line("challenges", Explore, 70, 80, 1, Things, 0xa1a4_b648)
        .counter(0xa1a4_b648, 0)
        .achievement(31, 50),
    line("decks", Explore, 15, 15, 1, Things, 0xa49f_352b),
    line("vehicles", Discover, 200, 277, 1, Things, 0x7fda_f325)
        .counter(0x7afe_7032, 0x2b12_592f)
        .achievement(34, 100),
    line("weapons", Discover, 50, 66, 1, Things, 0x7f85_cc27).counter(0x7afe_7032, 0x8dc8_c123),
    line("animals", Discover, 100, 255, 1, Things, 0xe759_c3f0).counter(0x7afe_7032, 0x75fa_4d0c),
    line("ahol", Beyond, 112, 112, 0, Things, 0),
    line("murals", Beyond, 5, 5, 0, Things, 0),
    line("doubloons", Beyond, 99, 99, 0, Things, 0).counter(0x845a_cae3, 0x38cf_0a34),
    line("bottles", Beyond, 6, 6, 0, Things, 0).counter(0x61f9_7681, 0),
    // (262 of them have a place on the map, and six more are Wyman's; the
    // rest are given or only there in a mission. Both are counted as the game's menu
    // does: those met. It has two counters as well, of those collected, and
    // shows them nowhere: 31 and 18 where the menu has 41 and 35.)
    line("standout", Beyond, 281, 281, 0, Things, 0),
    line("variants", Beyond, 130, 130, 0, Things, 0),
];

/// The achievements for the story's chapters, in order, and the keys their
/// ticks had.
const CHAPTERS: [(u32, &str); 5] = [
    (2, "chapter1"),
    (3, "chapter2"),
    (4, "chapter3"),
    (5, "chapter4"),
    (6, "chapter5"),
];
/// The achievement for the game's 100%.
const WHOLE: u32 = 13;

fn wanted() -> Wanted {
    type Pairs = Vec<(u32, u32)>;
    static LISTS: OnceLock<(Vec<u32>, Pairs, Pairs, Vec<u32>)> = OnceLock::new();
    static SINGLE: OnceLock<(Vec<(Single, u32)>, Vec<u32>)> = OnceLock::new();
    static RACES: OnceLock<Vec<u64>> = OnceLock::new();
    static PLACES: OnceLock<Vec<u32>> = OnceLock::new();
    let places = PLACES.get_or_init(|| {
        let steps = COMPLETABLE
            .iter()
            .flat_map(|line| &listed().steps[steps_of(line)]);
        let places = steps.filter_map(|s| match s.mark {
            Some(Mark::Robbed(place)) => Some(place),
            _ => None,
        });
        let mut places: Vec<u32> = places.collect();
        // (After the places: the table is found by the first of them.)
        let steps = ACTIVE
            .iter()
            .flat_map(|line| &listed().steps[steps_of(line)]);
        for s in steps {
            if let Some(Mark::Mission(names) | Mark::Every(names)) = s.mark {
                for name in names {
                    if !places.contains(&name) {
                        places.push(name);
                    }
                }
            }
        }
        places
    });
    let races = RACES.get_or_init(|| {
        let marks = listed().steps.iter().filter_map(|s| s.mark);
        let races = marks.filter_map(|m| match m {
            Mark::Race { race, .. } => Some(race),
            _ => None,
        });
        races.collect()
    });
    let (rows, challenges) = SINGLE.get_or_init(|| {
        let marks = || listed().steps.iter().filter_map(|s| s.mark);
        // Of the races how many of a series were won, and for a few whether.
        let mut of: HashMap<u32, u32> = HashMap::new();
        let rows = marks().flat_map(|m| match m {
            Mark::Row(row, least) => [Some((row, least)), None],
            // (Each mission's name is asked for below.)
            Mark::Race { series, own, .. } => {
                let n = of.entry(series).or_default();
                *n += 1;
                let own = own.map(|own| ((RACE, own, THE_SAVE), 1));
                [Some(((RACES_WON, series, THE_SAVE), *n)), own]
            }
            _ => [None, None],
        });
        let mut rows = rows.flatten().collect::<Vec<_>>();
        let missions = marks().filter_map(|m| match m {
            Mark::Mission(names) | Mark::Every(names) => Some(names),
            _ => None,
        });
        let mut names: Vec<u32> = missions.flatten().collect();
        names.sort_unstable();
        names.dedup();
        rows.extend(names.into_iter().map(|name| (passed(name), 1)));
        rows.extend(watched().filter_map(|w| Some((w.row()?, 1))));
        rows.extend(listed().steps.iter().flat_map(beside));
        rows.sort_unstable();
        rows.dedup();
        let challenges = marks().filter_map(|m| match m {
            Mark::Challenge(number) => Some(number),
            _ => None,
        });
        (rows, challenges.collect())
    });
    let (lines, counters, marks, found) = LISTS.get_or_init(|| {
        let d = map::data();
        let mut found: Vec<u32> = (d.places.iter().flat_map(|p| &p.game))
            .chain(d.species.iter().flat_map(|s| &s.game))
            .copied()
            .chain(watched().filter(|w| w.kind == "thing").map(|w| w.hash))
            .chain(listed().steps.iter().filter_map(|s| match s.mark {
                Some(Mark::Met(kind)) => Some(kind),
                _ => None,
            }))
            .collect();
        found.sort_unstable();
        found.dedup();
        let robbed = listed().steps.iter().filter_map(|s| match s.mark {
            Some(Mark::Robbed(place)) => Some((ROBBED, place)),
            _ => None,
        });
        (
            LINES.iter().map(|l| l.row).filter(|&r| r != 0).collect(),
            LINES
                .iter()
                .filter_map(|l| l.counter)
                .chain(robbed)
                .collect(),
            listed()
                .steps
                .iter()
                .filter_map(|s| match s.mark {
                    Some(Mark::Set(name, whose)) => Some((name, whose)),
                    _ => None,
                })
                .collect(),
            found,
        )
    });
    Wanted {
        lines,
        counters,
        marks,
        any: &ANY,
        missions: Missions {
            // The prologue, under both of its names.
            first: &[0x6213_1f35, 0x98c8_5f2a],
            kinds: &[(0xae6e_9c22, 101), (0x9cf7_e52d, 101)],
        },
        found,
        rows,
        challenges,
        races,
        places,
    }
}

/// What the play recorder watches to learn what it is (`watched.txt`).
#[derive(Debug, Clone, Copy)]
struct Watched {
    kind: &'static str,
    hash: u32,
    name: &'static str,
}

impl Watched {
    /// Its row of the statistics, when it is one.
    fn row(&self) -> Option<Single> {
        Some(match self.kind {
            "kit" => (KIT, self.hash, THE_SAVE),
            "race" => (RACE, self.hash, THE_SAVE),
            "slot" => (TAKEN, self.hash, u32::from_str_radix(self.name, 16).ok()?),
            _ => return None,
        })
    }
}

/// What the recorder watches beside a step's own row: of a pool venue how
/// often was won there, of a race's medal the lesser ones too.
fn beside(step: &Step) -> Vec<(Single, u32)> {
    match (step.line, step.mark) {
        ("pool", Some(Mark::Row((_, of, whose), _))) => vec![((GAMES_WON, of, whose), 1)],
        ("medals", Some(Mark::Row(row, gold))) => (1..gold).map(|n| (row, n)).collect(),
        // Finished, in time or not.
        ("drones", Some(Mark::Row(row, _))) => vec![(row, 1)],
        _ => Vec::new(),
    }
}

fn watched() -> impl Iterator<Item = &'static Watched> {
    static READ: OnceLock<Vec<Watched>> = OnceLock::new();
    let all = READ.get_or_init(|| {
        let lines = include_str!("checklist/watched.txt").lines();
        let of = |l: &'static str| {
            let mut fields = l.split('|');
            let (kind, hash, name) = (fields.next()?, fields.next()?, fields.next()?);
            let hash = u32::from_str_radix(hash, 16).ok()?;
            Some(Watched { kind, hash, name })
        };
        lines
            .filter(|l| !l.starts_with('#'))
            .filter_map(of)
            .collect()
    });
    all.iter()
}

// ------------------------------------------------------------ the steps

/// Yes or no for each mission: whether it was passed. It also knows those
/// that are not in the game's list of the missions done, which has those of
/// its 100%.
const PASSED: u32 = 0x88b7_a27f;

/// The row that says so of `mission`.
const fn passed(mission: u32) -> Single {
    (PASSED, 0, mission)
}

/// How often a place was robbed, a gang's place cleared, a course of mini
/// golf finished.
const ROBBED: u32 = 0x3cc7_fbb1;
/// The lines whose places the game also has as completed or not. (Of the
/// others with robbed places it was not seen.)
const COMPLETABLE: [&str; 4] = ["stickups", "smash", "banks", "payday"];
/// The game counts these diners as they are held up and never flags them as
/// completed: Hank's Waffles and Marbles in Key Lento, and Frank's Waffles
/// and Pollo Diablo in Ocean Beach, which are of the same kind. (Its count of
/// hold-ups was that of its flags and of these robbed in all 74 loads of
/// saves not tampered with. It flags and counts places too that no checklist
/// has, such as Sipster: with those its count is more than the ticks.)
const NEVER_FLAGGED: [u32; 4] = [0x04ce_da3c, 0xbc29_1d78, 0xe943_67ce, 0xb11f_8471];
/// The lines whose missions the game's table of activities also has as
/// completed: in three saves each that its list has done was so there. (Not
/// so the story's: some done are not.)
const ACTIVE: [&str; 2] = ["tasks", "strangers"];
/// The lines with a number and steps too: the steps are only those that are
/// known for sure, or the number could be ticked before there were steps.
const MIXED: [&str; 4] = ["tasks", "vaults", "standout", "variants"];
/// Whether a kit (a standout vehicle, a weapon's unique variant) was
/// collected. (Only the play recorder asks: the game's menu shows those met,
/// and that is not the same.)
const KIT: u32 = 0xbb8d_6a51;
const CLEARED: u32 = 0x7b9f_9321;
const COURSE: u32 = 0x1a10_279d;

/// How many races were won, of each series, and whether one was; and whose
/// what is kept for the whole save is.
const RACES_WON: u32 = 0xd70b_b3fc;
const RACE: u32 = 0x2984_a514;
const THE_SAVE: u32 = 0x5b5e_effe;

/// What was taken at each place of a gang, by its slot there.
const TAKEN: u32 = 0x6112_a557;

/// How many games were won at a place to play.
const GAMES_WON: u32 = 0x2322_60d0;

/// How often a stunt was completed.
const COMPLETED: u32 = 0x6f7f_6305;
/// What is kept for each model of vehicle that was ever driven: how far, how
/// fast, and how often (and how far) it was stolen or the player's own.
const DRIVEN: [u32; 5] = [
    0xd27a_c355,
    0xea5d_9ff6,
    0x18a6_8431,
    0x99a5_dc9c,
    0x095d_24e4,
];
/// For each weapon: how often it was picked up.
const PICKED_UP: u32 = 0xda88_7430;
const ANY: [u32; 7] = {
    let [a, b, c, d, e] = DRIVEN;
    [COMPLETED, PICKED_UP, a, b, c, d, e]
};

/// The statistic of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// The place's row among those robbed.
    Robbed(u32),
    /// A yes or no: its name and whose.
    Set(u32, u32),
    /// The mission is among those done, under any of these names.
    Mission([u32; 5]),
    /// All of these are.
    Every([u32; 5]),
    /// A row, and how much it is when that is done.
    Row(Single, u32),
    /// The vault of this bank was emptied. (Of Fleeca's three and Lombank's
    /// two in a 100% save the game's counters by bank say the same.)
    Vault(u32),
    /// A kind of vehicle or weapon that was met, as the game's menu has it
    /// among those discovered.
    Met(u32),
    /// A challenge, by its number.
    Challenge(u32),
    /// A race that was won: its number among the game's contents, its
    /// series, and its own statistic where that is known.
    Race {
        race: u64,
        series: u32,
        own: Option<u32>,
    },
}

/// A single thing under a line.
#[derive(Debug, PartialEq)]
pub(crate) struct Step {
    key: &'static str,
    pub(crate) line: &'static str,
    /// Its heading, among `Steps::groups`.
    group: usize,
    /// Whom it is played as, when it is one of the two.
    pub(crate) who: Option<&'static str>,
    pub(crate) missable: bool,
    /// A large branch of a bank, or a small one.
    pub(crate) large: Option<bool>,
    english: &'static str,
    polish: &'static str,
    mark: Option<Mark>,
}

impl Step {
    /// What it is called, as the game has it.
    pub(crate) fn name(&self, lang: Lang) -> &'static str {
        if lang == Lang::Pl && !self.polish.is_empty() {
            self.polish
        } else {
            self.english
        }
    }

    /// What it is about, and when it has to be done where it can be missed.
    pub(crate) fn about(&self, lang: Lang) -> (&'static str, &'static str) {
        about(lang, &self.tick_key())
    }

    /// Its key among the user's ticks.
    fn tick_key(&self) -> String {
        format!("{}/{}", self.line, self.key)
    }
}

/// A heading with the steps under it.
#[derive(Debug)]
struct Group {
    title: &'static str,
    steps: Range<usize>,
}

impl Group {
    /// Which chapter of the story it is of.
    fn chapter(&self) -> Option<usize> {
        self.title.strip_prefix("@chapter ")?.parse().ok()
    }

    fn text(&self, lang: Lang) -> String {
        if let Some(n) = self.chapter() {
            word(lang, "@chapter").replace("{}", &n.to_string())
        } else if self.title.starts_with('@') {
            word(lang, self.title).to_owned()
        } else {
            self.title.to_owned()
        }
    }
}

struct Steps {
    steps: Vec<Step>,
    groups: Vec<Group>,
    lines: HashMap<&'static str, Range<usize>>,
}

/// The steps, read once from the list that is built in.
fn listed() -> &'static Steps {
    static READ: OnceLock<Steps> = OnceLock::new();
    READ.get_or_init(|| parse_steps(include_str!("checklist/steps.txt")))
}

fn parse_steps(text: &'static str) -> Steps {
    let mut out = Steps {
        steps: Vec::new(),
        groups: Vec::new(),
        lines: HashMap::new(),
    };
    let mut line = "";
    for l in text.lines().filter(|l| !l.starts_with('#')) {
        let at = out.steps.len();
        if let Some(key) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            line = key;
            out.lines.insert(line, at..at);
        } else if let Some(title) = l.strip_prefix('=') {
            out.groups.push(Group {
                title: title.trim(),
                steps: at..at,
            });
        } else {
            let mut fields = l.split('|');
            let mut next = || fields.next().unwrap_or_default();
            let (key, tag, english, polish, mark) = (next(), next(), next(), next(), next());
            let mark = mark.split_at_checked(1).and_then(|(kind, hash)| {
                if kind == "s" {
                    let (row, least) = hash.rsplit_once(':')?;
                    let mut row = row.split(':').map(|h| u32::from_str_radix(h, 16).ok());
                    let row = (row.next()??, row.next()??, row.next()??);
                    return Some(Mark::Row(row, least.parse().ok()?));
                }
                if kind == "w" {
                    let mut parts = hash.split(':');
                    let race = parts.next()?.parse().ok()?;
                    let mut more = parts.map(|h| u32::from_str_radix(h, 16).ok());
                    let (series, own) = (more.next()??, more.next().flatten());
                    return Some(Mark::Race { race, series, own });
                }
                let mut names = hash.split(',').map(|h| u32::from_str_radix(h, 16));
                let hash = names.next()?.ok()?;
                match kind {
                    "m" | "e" => {
                        let mut more = || names.next().map_or(Some(hash), Result::ok);
                        let all = [hash, more()?, more()?, more()?, more()?];
                        Some(if kind == "m" {
                            Mark::Mission(all)
                        } else {
                            Mark::Every(all)
                        })
                    }
                    "r" => Some(Mark::Robbed(hash)),
                    "v" => Some(Mark::Vault(hash)),
                    "f" => Some(Mark::Met(hash)),
                    "g" => Some(Mark::Set(CLEARED, hash)),
                    "c" => Some(Mark::Set(COURSE, hash)),
                    "h" => Some(Mark::Challenge(hash)),
                    _ => None,
                }
            });
            out.steps.push(Step {
                key,
                line,
                group: out.groups.len() - 1,
                who: if tag.contains('J') {
                    Some("Jason")
                } else {
                    tag.contains('L').then_some("Lucia")
                },
                missable: tag.contains('!'),
                large: if tag.contains('+') {
                    Some(true)
                } else {
                    tag.contains('-').then_some(false)
                },
                english,
                polish,
                mark,
            });
            if let Some(g) = out.groups.last_mut() {
                g.steps.end = at + 1;
            }
            if let Some(r) = out.lines.get_mut(line) {
                r.end = at + 1;
            }
        }
    }
    out
}

/// Where a line's steps are among all (none: an empty range).
fn steps_of(line: &str) -> Range<usize> {
    listed().lines.get(line).cloned().unwrap_or(0..0)
}

/// The headings of a line.
fn groups_of(line: &str) -> impl Iterator<Item = &'static Group> {
    let mine = steps_of(line);
    listed()
        .groups
        .iter()
        .filter(move |g| mine.contains(&g.steps.start))
}

/// How far a step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Had {
    No,
    /// Robbed, but the game has fewer of them done; a drone's route finished,
    /// but not in time.
    Tried,
    /// Ticked by the user.
    Own,
    /// The game has it.
    Game,
}

impl Had {
    pub(crate) fn done(self) -> bool {
        matches!(self, Had::Own | Had::Game)
    }
}

/// How far each step is.
fn standing(state: &State, got: &Progress, source: Source) -> Vec<Had> {
    let all = listed();
    let mut had: Vec<Had> = all
        .steps
        .iter()
        .map(|s| {
            let own = state.ticks.as_ref();
            if own.is_some_and(|t| t.contains_key(&s.tick_key())) {
                Had::Own
            } else {
                Had::No
            }
        })
        .collect();
    if source == Source::Hand {
        return had;
    }
    let mut told = vec![false; all.steps.len()];
    if let Some(counts) = &state.counts {
        // The game says of each mission, in its list of those done or in
        // the mission's own statistic.
        let done = |n: &u32| counts.missions.contains(n) || counts.rows.contains(&(passed(*n), 1));
        let completed = counts.completed.as_ref();
        for (told, step) in told.iter_mut().zip(&all.steps) {
            let active = completed.filter(|_| ACTIVE.contains(&step.line));
            let done = |n: &u32| done(n) || active.is_some_and(|c| c.contains(n));
            match step.mark {
                Some(Mark::Mission(names)) => *told = names.iter().any(done),
                Some(Mark::Every(names)) => *told = names.iter().all(done),
                _ => {}
            }
        }
    }
    if state.counts.as_ref().is_none_or(|c| c.missions.is_empty()) {
        tell_story(state, got, &mut told);
    } else {
        tell_left_behind(&mut told);
    }
    // The places: each by its own statistic, as long as the game does not
    // say that fewer are done.
    if let Some(counts) = &state.counts {
        for line in LINES.iter().filter(|l| l.key != "story") {
            // One the game has as completed is done, whatever the counts say.
            let done = counts.completed.as_ref();
            if let Some(done) = done.filter(|_| COMPLETABLE.contains(&line.key)) {
                for i in steps_of(line.key) {
                    if let Some(Mark::Robbed(place)) = all.steps[i].mark {
                        let robbed = NEVER_FLAGGED.contains(&place)
                            && counts
                                .counters
                                .get(&(ROBBED, place))
                                .is_some_and(|&n| n > 0);
                        told[i] |= done.contains(&place) || robbed;
                    }
                }
            }
            if COMPLETABLE.contains(&line.key)
                && let Some(ticks) = &state.ticks
            {
                for i in steps_counted(line, counts, ticks) {
                    told[i] = true;
                }
            }
            // When the game asks for every one of a line and has the line
            // done, each is: also one that nothing else tells of.
            if every_one_done(line, counts) {
                told[steps_of(line.key)].fill(true);
                continue;
            }
            let set: Vec<usize> = steps_of(line.key)
                .filter(|&i| match all.steps[i].mark {
                    Some(Mark::Robbed(place)) => counts
                        .counters
                        .get(&(ROBBED, place))
                        .is_some_and(|&n| n > 0),
                    Some(Mark::Set(name, whose)) => counts.marks.contains(&(name, whose)),
                    Some(Mark::Row(row, least)) => counts.rows.contains(&(row, least)),
                    Some(Mark::Challenge(number)) => counts.challenges.contains(&number),
                    Some(Mark::Vault(bank)) => counts.vaults.contains(&bank),
                    Some(Mark::Met(kind)) => counts.found.contains(&kind),
                    Some(Mark::Race { race, series, own }) => {
                        let own = own.is_some_and(|own| {
                            let row = ((RACE, own, THE_SAVE), 1);
                            counts.rows.contains(&row)
                        });
                        own || race_won(counts, race, series)
                    }
                    Some(Mark::Mission(_) | Mark::Every(_)) | None => false,
                })
                .collect();
            // (The state of a challenge is the game's own, and ahead of its
            // last save.)
            // A place robbed is not yet done with all its goals met: of that
            // only the game's own flag tells, where its table was read (a
            // 62% save: 6 jewelers held up, none hit; and the flags were as
            // many as its count of banks in all 76 loads).
            let flagged = COMPLETABLE.contains(&line.key) && counts.completed.is_some();
            let more = set.iter().filter(|&&i| !told[i]).count();
            let have = steps_of(line.key).filter(|&i| told[i]).count() + more;
            let sure = !flagged
                && (line.key == "challenges"
                    || in_game(line, counts).is_none_or(|n| have <= n as usize || n >= line.need));
            for i in set {
                if sure {
                    told[i] = true;
                } else if had[i] == Had::No {
                    had[i] = Had::Tried;
                }
            }
        }
    }
    // The game's count of the drones' routes is of those finished; its map
    // ticks one only when the time was beaten too (seen on one route, played
    // both ways: 1 once finished, 3 once the time was beaten).
    if let Some(counts) = &state.counts {
        for i in steps_of("drones") {
            if let Some(Mark::Row(row, least)) = all.steps[i].mark
                && counts.rows.contains(&(row, 1))
                && !counts.rows.contains(&(row, least))
            {
                told[i] = false;
                if had[i] == Had::No {
                    had[i] = Had::Tried;
                }
            }
        }
    }
    for (had, told) in had.iter_mut().zip(told) {
        if told {
            *had = Had::Game;
        }
    }
    had
}

/// Whether the game has all of `line` and asks for all of it, and the steps
/// are just those.
fn every_one_done(line: &Line, counts: &Counts) -> bool {
    line.need == line.all
        && steps_of(line.key).len() == line.all as usize
        && in_game(line, counts).is_some_and(|n| n >= line.all)
}

/// Whether `race` was won: what was read says so and has no more of its
/// `series` than the game counts, or all of the series was.
fn race_won(counts: &Counts, race: u64, series: u32) -> bool {
    let (mut all, mut mine) = (0, 0);
    for step in &listed().steps {
        if let Some(Mark::Race {
            race, series: of, ..
        }) = step.mark
            && of == series
        {
            all += 1;
            mine += u32::from(counts.races.contains(&race));
        }
    }
    let won = |n| {
        let row = ((RACES_WON, series, THE_SAVE), n);
        counts.rows.contains(&row)
    };
    won(all) || mine > 0 && won(mine) && counts.races.contains(&race)
}

/// The story without the game's list: the chapters by their achievements,
/// then as many of the next missions as the game has done (it tells how
/// many, not which).
fn tell_story(state: &State, got: &Progress, told: &mut [bool]) {
    let unlocked = |id: u32| got.get(&id).is_some_and(|g| g.unlocked());
    for g in groups_of("story") {
        let done = match g.chapter() {
            Some(n) => unlocked(CHAPTERS[n - 1].0),
            None => CHAPTERS.iter().any(|c| unlocked(c.0)),
        };
        if done {
            told[g.steps.clone()].fill(true);
        }
    }
    if let Some(n) = state.counts.as_ref().and_then(|c| in_game(&LINES[0], c)) {
        let mine = steps_of("story");
        let known = told[mine.clone()].iter().filter(|&&t| t).count();
        let rest = mine.filter(|&i| !told[i]).collect::<Vec<_>>();
        for i in rest.into_iter().take((n as usize).saturating_sub(known)) {
            told[i] = true;
        }
    }
}

/// The story's missions of the chapters behind: some the game has in no list
/// of those done, not even when the whole story is. (In 75 loads of nine
/// players' saves these were four missions, always the same; all the others
/// were there.) One that can be missed stays as the game has it, and so does
/// a chapter until the next is well on its way.
fn tell_left_behind(told: &mut [bool]) {
    const ON_ITS_WAY: usize = 5;
    let chapters: Vec<_> = groups_of("story").map(|g| g.steps.clone()).collect();
    let done = |steps: &Range<usize>, told: &[bool]| {
        let n = told[steps.clone()].iter().filter(|&&t| t).count();
        n >= ON_ITS_WAY
    };
    let Some(now) = chapters.iter().rposition(|steps| done(steps, told)) else {
        return;
    };
    for i in chapters[..now].iter().cloned().flatten() {
        told[i] |= !listed().steps[i].missable;
    }
}

/// Whether the names of the steps are to be kept back: in the story until
/// the mission before is done, among the strangers until the one before of
/// the same person is, and the optional missions until their chapter.
fn veiled(state: &State, had: &[Had], i: usize) -> bool {
    let all = listed();
    let step = &all.steps[i];
    if had[i].done() || state.shown.contains(&i) {
        return false;
    }
    let group = &all.groups[step.group];
    match step.line {
        "story" => i > steps_of("story").start && !had[i - 1].done(),
        "strangers" => i > group.steps.start && !had[i - 1].done(),
        "tasks" => {
            let chapter = group.chapter().unwrap_or(1);
            // (The prologue is before the first chapter.)
            let told = |n: usize| groups_of("story").nth(n).map(|g| &had[g.steps.clone()]);
            let ended = told(chapter - 1).is_some_and(|h| h.iter().all(|h| h.done()));
            let begun = told(chapter).is_some_and(|h| h.iter().any(|h| h.done()));
            chapter > 1 && !ended && !begun
        }
        _ => false,
    }
}

// ------------------------------------------------------------ the texts

const TEXTS: [(Lang, &str); 14] = [
    (Lang::En, include_str!("checklist/en.txt")),
    (Lang::Pl, include_str!("checklist/pl.txt")),
    (Lang::De, include_str!("checklist/de.txt")),
    (Lang::Fr, include_str!("checklist/fr.txt")),
    (Lang::It, include_str!("checklist/it.txt")),
    (Lang::Es, include_str!("checklist/es.txt")),
    (Lang::Pt, include_str!("checklist/pt.txt")),
    (Lang::Ru, include_str!("checklist/ru.txt")),
    (Lang::Ja, include_str!("checklist/ja.txt")),
    (Lang::Ko, include_str!("checklist/ko.txt")),
    (Lang::ZhHans, include_str!("checklist/zh-hans.txt")),
    (Lang::ZhHant, include_str!("checklist/zh-hant.txt")),
    (Lang::Tr, include_str!("checklist/tr.txt")),
    (Lang::Ar, include_str!("checklist/ar.txt")),
];

type Texts = HashMap<&'static str, (&'static str, &'static str)>;

/// What a step ("<line>/<step>") or a layer of the map ("l.<layer>") is
/// about, and when it has to be done where it can be
/// missed ("": nothing is told).
pub(crate) fn about(lang: Lang, key: &str) -> (&'static str, &'static str) {
    static READ: OnceLock<HashMap<&str, [&str; 4]>> = OnceLock::new();
    let all = READ.get_or_init(|| {
        include_str!("checklist/about.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let mut fields = l.split('|');
                let key = fields.next()?;
                let mut next = || fields.next().unwrap_or_default();
                Some((key, [next(), next(), next(), next()]))
            })
            .collect()
    });
    let Some(of) = all.get(key) else {
        return ("", "");
    };
    let own = usize::from(lang == Lang::Pl);
    if matches!(lang, Lang::En | Lang::Pl) {
        return (of[own], of[2 + own]);
    }
    let (what, when) = map::told(lang, key);
    (
        if what.is_empty() { of[0] } else { what },
        if when.is_empty() { of[2] } else { when },
    )
}

/// What `key` is called in `lang`, and the sentence about it.
pub(crate) fn text(lang: Lang, key: &str) -> (&'static str, &'static str) {
    static READ: OnceLock<Vec<Texts>> = OnceLock::new();
    let all = READ.get_or_init(|| {
        TEXTS
            .iter()
            .map(|(_, text)| {
                text.lines()
                    .filter_map(|l| {
                        let (key, rest) = l.trim_end().split_once('=')?;
                        Some((key, rest.split_once('|').unwrap_or((rest, ""))))
                    })
                    .collect()
            })
            .collect()
    });
    let at = TEXTS.iter().position(|(l, _)| *l == lang).unwrap_or(0);
    all[at]
        .get(key)
        .or_else(|| all[0].get(key))
        .copied()
        .unwrap_or_default()
}

/// A word or a heading (a text without its sentence).
pub(crate) fn word(lang: Lang, key: &str) -> &'static str {
    text(lang, key).0
}

/// `n` with its thousands apart, as `lang` writes them.
fn grouped(n: u32, lang: Lang) -> String {
    let apart = match lang {
        Lang::Pl | Lang::Fr | Lang::Ru => '\u{a0}',
        Lang::De | Lang::Es | Lang::It | Lang::Pt | Lang::Tr => '.',
        _ => ',',
    };
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(apart);
        }
        out.push(c);
    }
    out
}

// ------------------------------------------------------------ the counts

/// Where the checklist takes its counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// From the running game, whenever the list is opened.
    Auto,
    /// From the running game, when asked.
    Button,
    /// Only the user's ticks; nothing is read.
    Hand,
}

impl Source {
    pub(crate) const ALL: [Source; 3] = [Source::Auto, Source::Button, Source::Hand];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Source::Auto => "auto",
            Source::Button => "button",
            Source::Hand => "manual",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Source> {
        let value = value.to_ascii_lowercase();
        Source::ALL.into_iter().find(|s| s.name() == value)
    }

    pub(crate) fn label(self, lang: Lang) -> &'static str {
        word(
            lang,
            match self {
                Source::Auto => "@auto",
                Source::Button => "@button",
                Source::Hand => "@hand",
            },
        )
    }
}

/// How the last reading of the game went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reading {
    Never,
    Busy,
    Done,
    /// Not found this time; what was read before stays.
    Kept,
    Failed,
}

struct State {
    reading: Reading,
    at: Option<Instant>,
    counts: Option<Counts>,
    /// The places seen to be robbed in this save, and when.
    robbed: BTreeMap<u32, Instant>,
    /// The user's own, as in `checklist.txt`; None until it is read.
    ticks: Option<BTreeMap<String, u32>>,
    /// The ticks could not be read: they are not written this run, so that
    /// none of them is lost.
    ticks_frozen: bool,
    /// How far the game was (all its shares, in hundredths of a percent)
    /// when each of the user's ticks was made: it is of that save.
    bases: BTreeMap<String, u32>,
    /// The ticks of a save further on than the one loaded: kept, written,
    /// and not shown until such a save is loaded again.
    held: BTreeMap<String, u32>,
    /// Which parts are unfolded.
    open: [bool; 4],
    /// The steps whose names were asked for, though not their turn yet.
    shown: BTreeSet<usize>,
    /// The headings over steps that were folded or unfolded by hand, and to
    /// which.
    groups: BTreeMap<usize, bool>,
}

static STATE: Mutex<State> = Mutex::new(State {
    reading: Reading::Never,
    at: None,
    counts: None,
    robbed: BTreeMap::new(),
    ticks: None,
    ticks_frozen: false,
    bases: BTreeMap::new(),
    held: BTreeMap::new(),
    open: [true, false, false, false],
    shown: BTreeSet::new(),
    groups: BTreeMap::new(),
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The user's ticks: a line's key and how many of it, or a step's.
pub(crate) const FILE: &str = "checklist.txt";
const FILE_HEADER: &str =
    "# What you ticked on the checklist yourself, kept on this PC only: <what>\t<how many>\n";

fn parse_ticks(text: &str) -> BTreeMap<String, u32> {
    let all = listed();
    let mut out = BTreeMap::new();
    for l in text
        .trim_start_matches('\u{FEFF}')
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
    {
        let mut fields = l.split_whitespace();
        let (Some(key), Some(Ok(n))) = (fields.next(), fields.next().map(str::parse::<u32>)) else {
            continue;
        };
        if n == 0 {
            continue;
        }
        // A place on the map, and what else the map keeps.
        if let Some(place) = key.strip_prefix(PLACE) {
            if let Some(i) = map::place_of(place) {
                // (Some were places alone before they were steps: those are
                // their steps' ticks now, which can be taken back.)
                let steps = map::data().places[i].steps();
                let things = ["standout/", "variants/"];
                let mixed: Vec<&str> = steps
                    .filter(|s| things.iter().any(|t| s.starts_with(t)))
                    .collect();
                if mixed.is_empty() {
                    out.insert(key.to_owned(), 1);
                }
                out.extend(mixed.into_iter().map(|s| (s.to_owned(), 1)));
            }
            continue;
        }
        if key.starts_with('@') {
            let known = |k| map::met_of(k).is_some();
            if key.strip_prefix(MET).is_none_or(known) {
                out.insert(key.to_owned(), 1);
            }
            continue;
        }
        // Whole chapters, and whole lines that are steps now.
        let chapter = CHAPTERS.iter().position(|c| c.1 == key);
        let steps = match (chapter, key.split_once('/')) {
            (Some(at), _) => groups_of("story")
                .nth(at + 1)
                .map_or(0..0, |g| g.steps.clone()),
            (None, Some((line, step))) => steps_of(line)
                .find(|&i| all.steps[i].key == step)
                .map_or(0..0, |i| i..i + 1),
            (None, None) => {
                let Some(line) = LINES.iter().find(|l| l.key == key) else {
                    continue;
                };
                if line.by_number() {
                    out.insert(key.to_owned(), n.min(line.all));
                    continue;
                }
                if n < line.need {
                    continue;
                }
                steps_of(key)
            }
        };
        out.extend(steps.map(|i| (all.steps[i].tick_key(), 1)));
    }
    out
}

/// What a place's key has before it among the ticks.
const PLACE: &str = "@place/";

/// What the key of an animal, a vehicle or a weapon has before it.
const MET: &str = "@met/";

/// What a bottle's place has before it once the player was there as the
/// game counted one more: the game tells only how many were found.
const BESIDE: &str = "@beside/";

/// What a robbed place's step has before it once the game counted one more
/// of its line right after: it does not flag each of those it counts.
const COUNTED: &str = "@counted/";

/// Whether a key is a tick of the user's: not a choice of the map's.
fn is_tick(key: &str) -> bool {
    !key.starts_with('@') || key.starts_with(PLACE) || key.starts_with(MET)
}

/// The places ticked, by their keys.
fn places(ticks: &BTreeMap<String, u32>) -> impl Iterator<Item = &str> {
    ticks
        .range(PLACE.to_owned()..)
        .map_while(|(key, _)| key.strip_prefix(PLACE))
}

/// What the map keeps with the ticks: its choices, as keys.
pub(crate) fn flags() -> BTreeSet<String> {
    let mut s = state();
    ticks(&mut s)
        .keys()
        .filter(|k| !is_tick(k))
        .cloned()
        .collect()
}

/// The map's choices are `flags`, in place of those before.
pub(crate) fn set_flags(flags: &[String]) {
    change(|ticks| {
        let own = |k: &str| is_tick(k) || k.starts_with(BESIDE) || k.starts_with(COUNTED);
        ticks.retain(|k, _| own(k));
        ticks.extend(flags.iter().map(|k| (k.clone(), 1)));
    });
}

/// The bottles' places that were ticked by where the player was.
fn bottles_beside(ticks: &BTreeMap<String, u32>) -> BTreeSet<&str> {
    ticks
        .range(BESIDE.to_owned()..)
        .map_while(|(key, _)| key.strip_prefix(BESIDE))
        .collect()
}

/// How many bottles the game has counted.
fn bottles_in(counts: &Counts) -> Option<u32> {
    let line = LINES.iter().find(|l| l.key == "bottles")?;
    counts.counters.get(&line.counter?).copied()
}

/// The bottle found at `here`, when the game had counted `was` before it and
/// `known` are those found: the nearest of the others, and only one that the
/// player is beside. (They are 160 m and more from each other; the game is
/// read a moment after.)
fn bottle_at(here: (f32, f32), known: &BTreeSet<&str>) -> Option<&'static str> {
    const BY: f32 = 70.0;
    let d = map::data();
    let layer = d.layers.iter().find(|l| l.key == "bottles")?;
    d.places[layer.places.clone()]
        .iter()
        .map(|p| (p, (p.x - here.0).hypot(p.y - here.1)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .filter(|(p, far)| *far < BY && !known.contains(p.key))
        .map(|(p, _)| p.key)
}

/// The game counted one bottle more, after `was` of them.
fn bottle_found(was: u32) {
    let Some(here) = host().here() else {
        return;
    };
    // (More known than there were: those are of another save.)
    let mut s = state();
    let known = bottles_beside(ticks(&mut s));
    let anew = known.len() > was as usize;
    let known = if anew { BTreeSet::new() } else { known };
    let Some(key) = bottle_at((here.x, here.y), &known) else {
        return;
    };
    drop(s);
    change(|ticks| {
        ticks.retain(|k, _| !(anew && k.starts_with(BESIDE)));
        ticks.insert(format!("{BESIDE}{key}"), 1);
    });
}

/// How far each place on the map is: as its step, as the user ticked it, or
/// done along with all of its line.
pub(crate) fn places_had() -> Vec<Had> {
    let (goals, had) = goals();
    let all: HashSet<&str> = goals
        .iter()
        .filter(|g| g.all_done() && places_are_all(g.line))
        .map(|g| g.line.key)
        .collect();
    let steps: HashMap<String, Had> = listed()
        .steps
        .iter()
        .zip(had)
        .map(|(s, had)| (s.tick_key(), had))
        .collect();
    let source = config().checklist;
    let mut s = state();
    ticks(&mut s);
    let d = map::data();
    let game = places_found(&s, source);
    // (One of a thing's places ticked: so are the others.)
    // (The bottles known by where the player was, unless this save has fewer.)
    let beside = s.ticks.as_ref().map(bottles_beside).unwrap_or_default();
    let counted = s.counts.as_ref().and_then(bottles_in).unwrap_or(0);
    let fits = source != Source::Hand && beside.len() <= counted as usize;
    let own: HashSet<usize> = (s.ticks.iter().flat_map(places))
        .chain(beside.into_iter().filter(|_| fits))
        .filter_map(map::place_of)
        .map(|i| d.places[i].same)
        .collect();
    d.places
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mine: Vec<Had> = (p.steps())
                .filter_map(|step| steps.get(step).copied())
                .collect();
            if !mine.is_empty() {
                all_of(&mine)
            } else if game.contains(&i) {
                Had::Game
            } else if own.contains(&p.same) {
                Had::Own
            } else if filled(p, &all) {
                Had::Game
            } else {
                Had::No
            }
        })
        .collect()
}

/// Whether a place is done along with all of its line: not one of a line of
/// steps that is none of them (a pool table where no one is played against).
fn filled(p: &map::Place, all: &HashSet<&str>) -> bool {
    let layer = &map::data().layers[p.layer];
    layer.ticks && all.contains(layer.line) && steps_of(layer.line).is_empty()
}

/// Whether a line done whole has each of its places: not when it is a
/// counter its places are not counted for.
fn places_are_all(line: &Line) -> bool {
    let d = map::data();
    let mut mine = d.layers.iter().filter(|l| l.line == line.key);
    line.counter.is_none() || mine.all(|l| l.each || l.sets)
}

/// How far a place is that has all of these steps.
fn all_of(steps: &[Had]) -> Had {
    if !steps.iter().all(|h| h.done()) {
        match steps {
            [one] => *one,
            _ => Had::No,
        }
    } else if steps.contains(&Had::Own) {
        Had::Own
    } else {
        Had::Game
    }
}

/// The places the game has: what lies there is in its list of the things
/// found (all of it, where there is more), or its statistics tell.
fn places_found(state: &State, source: Source) -> HashSet<usize> {
    let Some(counts) = state.counts.as_ref().filter(|_| source != Source::Hand) else {
        return HashSet::new();
    };
    let d = map::data();
    let known = || (d.places.iter().enumerate()).filter(|(_, p)| !p.game.is_empty());
    let mut out = told_one_by_one(
        counts,
        known().map(|(i, p)| (i, d.layers[p.layer].line)),
        |i| {
            let done = |of: &u32| counts.any.contains(&(COMPLETED, *of));
            d.places[i].game.iter().all(done)
        },
    );
    let found = |p: &map::Place| {
        if d.layers[p.layer].key == "jobs" {
            // A car somebody wants: one of its missions is enough.
            let done =
                |of: &u32| counts.missions.contains(of) || counts.rows.contains(&(passed(*of), 1));
            return p.game.iter().any(done);
        }
        p.game.iter().all(|of| counts.found.contains(of))
    };
    out.extend(known().filter(|(_, p)| found(p)).map(|(i, _)| i));
    out
}

/// Which of the things with statistics of their own the game has: `of` are
/// those things and the line each is of, `is` tells of one. None of a line
/// when that is more than the game counts of it. (Of a line done the share
/// tells no more how many: only its counter.)
fn told_one_by_one(
    counts: &Counts,
    of: impl Iterator<Item = (usize, &'static str)>,
    is: impl Fn(usize) -> bool,
) -> HashSet<usize> {
    let mut by_line: HashMap<&'static str, Vec<usize>> = HashMap::new();
    for (i, line) in of.filter(|&(i, _)| is(i)) {
        by_line.entry(line).or_default().push(i);
    }
    by_line
        .into_iter()
        .filter(|(line, all)| {
            let line = LINES.iter().find(|l| l.key == *line);
            let n = line.and_then(|l| Some((l, in_game(l, counts)?)));
            n.is_some_and(|(l, n)| {
                let exact = l.counter.and_then(|c| counts.counters.get(&c)) == Some(&n);
                all.len() <= n as usize || n >= l.need && !exact
            })
        })
        .flat_map(|(_, all)| all)
        .collect()
}

/// How far each animal, vehicle and weapon is: as the user ticked it, as the
/// game's own tables of those met have it, or (without those) the lists it
/// saves and its statistics.
fn mets(state: &State, source: Source) -> Vec<Had> {
    let all = &map::data().species;
    let game = match &state.counts {
        Some(counts) if source != Source::Hand => {
            let met = |s: &map::Species| s.game.iter().any(|of| counts.found.contains(of));
            // What is driven or picked up and not in the lists is more than
            // the game counts, unless a list was not all there. (Those it
            // does not count are not among them.)
            let counted = all.iter().enumerate().filter(|(_, s)| s.counts);
            told_one_by_one(counts, counted.map(|(i, s)| (i, s.what)), |i| {
                let s = &all[i];
                let names = if s.what == map::WEAPONS {
                    &[PICKED_UP][..]
                } else {
                    &DRIVEN
                };
                // (The game's own tables leave nothing to guess: a flare gun
                // once picked up took the tick of a rifle just bought.)
                let told = |of| !counts.met && names.iter().any(|&n| counts.any.contains(&(n, of)));
                met(s) || s.game.iter().any(|&of| told(of))
            })
            .into_iter()
            .chain((all.iter().enumerate()).filter_map(|(i, s)| met(s).then_some(i)))
            .collect()
        }
        _ => HashSet::new(),
    };
    let own = |key: &str| {
        let ticks = state.ticks.as_ref();
        ticks.is_some_and(|t| t.contains_key(&format!("{MET}{key}")))
    };
    (all.iter().enumerate())
        .map(|(i, s)| {
            if game.contains(&i) {
                Had::Game
            } else if own(s.key) {
                Had::Own
            } else {
                Had::No
            }
        })
        .collect()
}

pub(crate) fn mets_had() -> Vec<Had> {
    let source = config().checklist;
    let mut s = state();
    ticks(&mut s);
    mets(&s, source)
}

/// Ticks an animal, a vehicle or a weapon, or takes the tick back.
pub(crate) fn met_ticked(species: usize, on: bool) {
    let key = format!("{MET}{}", map::data().species[species].key);
    change(|ticks| {
        if on {
            ticks.insert(key, 1);
        } else {
            ticks.remove(&key);
        }
    });
}

/// What the steps are called, by what the map knows them by, and whether
/// that is kept back: then only which of its line it is.
pub(crate) fn titles() -> HashMap<String, (String, bool)> {
    let config = config();
    let (_, had) = goals();
    let s = state();
    listed()
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let secret = config.veil && veiled(&s, &had, i);
            let name = if secret {
                let n = i - steps_of(step.line).start + 1;
                format!("{} #{n}", word(config.lang, step.line))
            } else {
                step.name(config.lang).to_owned()
            };
            (step.tick_key(), (name, secret))
        })
        .collect()
}

pub(crate) fn place_had(place: usize) -> Had {
    places_had()[place]
}

/// Ticks a place on the map, or takes the tick back.
pub(crate) fn place_ticked(place: usize, on: bool) {
    let p = &map::data().places[place];
    let step = |step: &str| {
        let (line, step) = step.split_once('/')?;
        steps_of(line).find(|&i| listed().steps[i].key == step)
    };
    let steps: Vec<usize> = p.steps().filter_map(step).collect();
    if !steps.is_empty() {
        for step in steps {
            tick_steps(step..step + 1, on);
        }
        return;
    }
    change(|ticks| {
        if on {
            ticks.insert(format!("{PLACE}{}", p.key), 1);
            return;
        }
        // (Whichever of its places it was ticked at.)
        let d = map::data();
        for q in d.places.iter().filter(|q| q.same == p.same) {
            ticks.remove(&format!("{PLACE}{}", q.key));
            ticks.remove(&format!("{BESIDE}{}", q.key));
        }
    });
}

#[cfg(test)]
fn ticks_text(ticks: &BTreeMap<String, u32>) -> String {
    let mut out = FILE_HEADER.to_owned();
    for (key, n) in ticks {
        out.push_str(&format!("{key}\t{n}\n"));
    }
    out
}

fn ticks(state: &mut State) -> &mut BTreeMap<String, u32> {
    if state.ticks.is_none() {
        let (read, frozen) = ticks_from(store::read(FILE));
        state.ticks = Some(read);
        state.ticks_frozen = frozen;
        state.bases = store::read(FILE)
            .map(|b| bases_of(&super::decode(&b)))
            .unwrap_or_default();
    }
    state.ticks.get_or_insert_default()
}

/// How far a save is: all the game's shares together, in hundredths of a
/// percent. It only grows as one plays on.
fn how_far(counts: &Counts) -> u32 {
    let all: f64 = counts.shares.values().map(|&v| f64::from(v)).sum();
    (all * 100.0).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// Whether a key is of a save, not a choice of the map's that is the same
/// for all of them.
fn of_a_save(key: &str) -> bool {
    is_tick(key) || key.starts_with(BESIDE) || key.starts_with(COUNTED)
}

/// The third field of each line, how far the game was when it was ticked,
/// for every key that line gives.
fn bases_of(text: &str) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    for l in text.trim_start_matches('\u{FEFF}').lines() {
        let Some(base) = l
            .split_whitespace()
            .nth(2)
            .and_then(|b| b.parse::<u32>().ok())
        else {
            continue;
        };
        for key in parse_ticks(l).into_keys() {
            out.insert(key, base);
        }
    }
    out
}

/// The ticks as they are written: those shown and those held, each with
/// how far the game was when it was made.
fn file_text(state: &State) -> String {
    let mut all = state.held.clone();
    all.extend(state.ticks.iter().flatten().map(|(k, n)| (k.clone(), *n)));
    let mut out = FILE_HEADER.to_owned();
    for (key, n) in &all {
        match state.bases.get(key) {
            Some(base) if of_a_save(key) => out.push_str(&format!("{key}\t{n}\t{base}\n")),
            _ => out.push_str(&format!("{key}\t{n}\n")),
        }
    }
    out
}

/// The game tells how far the loaded save is: the user's ticks of a save
/// further on are held back, and those of this one or one before are shown.
/// Ticks of before this was known are taken as this save's. Whether the file
/// is to be written again.
fn sort_out(state: &mut State) -> bool {
    let Some(far) = state.counts.as_ref().map(how_far) else {
        return false;
    };
    ticks(state);
    let ticks = state.ticks.get_or_insert_default();
    let mut new = false;
    for key in ticks.keys().filter(|k| of_a_save(k)) {
        if !state.bases.contains_key(key) {
            state.bases.insert(key.clone(), far);
            new = true;
        }
    }
    // (A little leeway: what is read of the same save can differ a hair.)
    let further = |key: &String| state.bases.get(key).is_some_and(|&b| b > far + 5);
    let hold: Vec<String> = ticks
        .keys()
        .filter(|k| of_a_save(k) && further(k))
        .cloned()
        .collect();
    for key in hold {
        if let Some(n) = ticks.remove(&key) {
            state.held.insert(key, n);
        }
    }
    let back: Vec<String> = state.held.keys().filter(|k| !further(k)).cloned().collect();
    for key in back {
        if let Some(n) = state.held.remove(&key) {
            ticks.insert(key, n);
        }
    }
    new
}

/// The ticks in what was read, and whether they must not be written: only
/// a missing file means there are none.
fn ticks_from(read: std::io::Result<Vec<u8>>) -> (BTreeMap<String, u32>, bool) {
    match read {
        Ok(bytes) => (parse_ticks(&super::decode(&bytes)), false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (BTreeMap::new(), false),
        Err(e) => {
            tracing::warn!("checklist: ticks not read ({e}); not written this run");
            (BTreeMap::new(), true)
        }
    }
}

/// Reads the counts from the running game: with `again` whenever asked,
/// else when the settings have it by itself and it was not just done.
pub(crate) fn read(config: &Config, again: bool) {
    const FRESH: Duration = Duration::from_secs(2);
    if config.checklist == Source::Hand || (!again && config.checklist != Source::Auto) {
        return;
    }
    {
        let mut s = state();
        // (Once there are counts, the next come by themselves: `follow`.)
        let fresh = s.counts.is_some() || s.at.is_some_and(|at| at.elapsed() < FRESH);
        if s.reading == Reading::Busy || !again && fresh {
            return;
        }
        s.reading = Reading::Busy;
    }
    if !host().read_counts(wanted()) {
        state().reading = Reading::Failed;
    }
}

/// The title reported how far its achievements are, as it does when a save
/// is loaded: what it has of that save is there to be read, only then.
pub(crate) fn follow(config: &Config) {
    if config.checklist == Source::Auto {
        let first = state().counts.is_none();
        host().follow_counts(wanted(), first);
    }
}

/// Another save is loaded: what was read of the one before is not its.
pub fn counts_gone() {
    {
        let mut s = state();
        s.counts = None;
        s.robbed.clear();
        s.reading = Reading::Never;
    }
    super::refresh_board();
}

/// The running game's counts, as `Host::read_counts` was asked for (`None`:
/// they were not found, and what was read before stays).
pub fn counts_read(found: Option<Counts>) {
    let (bottle, counted) = {
        let mut s = state();
        let at = Instant::now();
        let mut counted = Vec::new();
        let s_ = &mut *s;
        if let (Some(was), Some(now)) = (&s_.counts, &found) {
            let robbed = &mut s_.robbed;
            let many = |c: &Counts, place: u32| c.counters.get(&(ROBBED, place)).copied();
            robbed.extend(
                (places_robbed())
                    .filter(|&p| many(was, p).unwrap_or(0) < many(now, p).unwrap_or(0))
                    .map(|p| (p, at)),
            );
            counted.extend((COMPLETABLE.iter()).filter_map(|l| counted_one(l, was, now, robbed)));
        }
        let was = s.counts.as_ref().and_then(bottles_in);
        let now = found.as_ref().and_then(bottles_in);
        s.at = Some(at);
        s.reading = match (&found, &s.counts) {
            (Some(_), _) => Reading::Done,
            (None, Some(_)) => Reading::Kept,
            (None, None) => Reading::Failed,
        };
        if found.is_some() {
            s.counts = found;
        }
        if sort_out(&mut s) && !s.ticks_frozen {
            let text = file_text(&s);
            if let Err(e) = store::write(FILE, &text) {
                tracing::warn!("checklist: ticks not written: {e}");
            }
        }
        (was.filter(|&was| now == Some(was + 1)), counted)
    };
    if !counted.is_empty() {
        change(|ticks| {
            for step in counted {
                ticks.insert(format!("{COUNTED}{}", listed().steps[step].tick_key()), 1);
            }
        });
    }
    if let Some(was) = bottle {
        bottle_found(was);
    }
    recorder::counts_read();
    super::refresh_board();
}

fn places_robbed() -> impl Iterator<Item = u32> {
    (listed().steps.iter()).filter_map(|s| match s.mark {
        Some(Mark::Robbed(place)) => Some(place),
        _ => None,
    })
}

/// The step of `line` that the game counted from `was` to `now` though it has
/// no flag for it: the one robbed last, and only just. (Seen: a shop held up,
/// ten seconds later the game had one more, and 15 minutes later still no
/// flag.)
fn counted_one(
    line: &str,
    was: &Counts,
    now: &Counts,
    robbed: &BTreeMap<u32, Instant>,
) -> Option<usize> {
    const JUST: Duration = Duration::from_secs(60);
    let of = LINES.iter().find(|l| l.key == line)?;
    (in_game(of, now)? == in_game(of, was)? + 1).then_some(())?;
    let (had, has) = (was.completed.as_ref()?, now.completed.as_ref()?);
    let latest = robbed.values().max()?;
    let mut all = steps_of(line).filter_map(|i| match listed().steps[i].mark {
        Some(Mark::Robbed(place)) => Some((i, place)),
        _ => None,
    });
    // (One with a new flag is the one that was counted.)
    if all
        .clone()
        .any(|(_, p)| has.contains(&p) && !had.contains(&p))
    {
        return None;
    }
    let mut just = all.by_ref().filter(|(_, p)| {
        let at = robbed.get(p);
        at.is_some_and(|at| at == latest && at.elapsed() < JUST)
            && !has.contains(p)
            && !NEVER_FLAGGED.contains(p)
    });
    just.next().filter(|_| just.next().is_none()).map(|f| f.0)
}

/// The steps of `line` that the game was seen to count, unless with them
/// there were more than it has: then they are of another save.
fn steps_counted(line: &Line, counts: &Counts, ticks: &BTreeMap<String, u32>) -> Vec<usize> {
    let Some(done) = &counts.completed else {
        return Vec::new();
    };
    let place = |i: usize| match listed().steps[i].mark {
        Some(Mark::Robbed(place)) => Some(place),
        _ => None,
    };
    let robbed = |p: &u32| counts.counters.get(&(ROBBED, *p)).is_some_and(|&n| n > 0);
    let sure = (steps_of(line.key).filter_map(place))
        .filter(|p| done.contains(p) || NEVER_FLAGGED.contains(p) && robbed(p))
        .count();
    let seen: Vec<usize> = steps_of(line.key)
        .filter(|&i| ticks.contains_key(&format!("{COUNTED}{}", listed().steps[i].tick_key())))
        .filter(|&i| place(i).is_some_and(|p| robbed(&p) && !done.contains(&p)))
        .collect();
    if in_game(line, counts).is_some_and(|n| sure + seen.len() <= n as usize) {
        seen
    } else {
        Vec::new()
    }
}

/// How many of `line` the running game has, by its counts.
fn in_game(line: &Line, counts: &Counts) -> Option<u32> {
    if line.row == 0 {
        // Not in the 100%: only its own counter tells, where it has one.
        let n = counts.counters.get(&line.counter?).copied()?;
        return Some(n.min(line.all));
    }
    let share = *counts.shares.get(&line.row).filter(|_| line.row != 0)?;
    if share < 99.99 {
        let have = (f64::from(line.need) * f64::from(share) / 100.0).round() as u32;
        return Some(have.min(line.need - 1));
    }
    // Done; the plain counter goes on past the need, when it makes sense.
    let more = line
        .counter
        .and_then(|c| counts.counters.get(&c).copied())
        .filter(|n| (line.need..=line.all).contains(n));
    Some(more.unwrap_or(line.need))
}

/// How many of it the achievements' progress tells of.
fn in_achievements(line: &Line, got: &Progress) -> Option<u32> {
    let (id, goal) = line.achievement?;
    let percent = got.get(&id).map_or(0, |g| g.percent);
    Some((u64::from(goal) * u64::from(percent) / 100) as u32)
}

/// How many of each line.
type ByLine = HashMap<&'static str, u32>;

/// A line as it stands.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Goal {
    pub(crate) line: &'static Line,
    pub(crate) have: u32,
    /// How many without the user's own ticks.
    found: u32,
    /// What its own count cannot go under: what was found, or its steps
    /// ticked.
    floor: u32,
}

/// What choosing a line does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tick {
    /// As many as the game asks for.
    Need,
    /// All there are.
    All,
    /// The user's tick taken back.
    Off,
}

impl Goal {
    fn of(
        line: &'static Line,
        state: &State,
        got: &Progress,
        source: Source,
        had: &[Had],
        // Of its places and kinds: those the game has, and all done.
        (told, done): &(ByLine, ByLine),
    ) -> Goal {
        let of = |by_line: &ByLine| by_line.get(line.key).map_or(0, |&n| n.min(line.all));
        let ticked = (state.ticks.as_ref())
            .and_then(|t| t.get(line.key))
            .copied();
        // Its steps: those the game has, and those done at all. (The
        // strangers are among the optional tasks.)
        let steps = |done: fn(&Had) -> bool| {
            let more = if line.key == "tasks" { "strangers" } else { "" };
            let n = |key: &str| had[steps_of(key)].iter().filter(|h| done(h)).count();
            (n(line.key) + n(more)) as u32
        };
        // (The game's share of the story has a few small missions in it that no
        // checklist names: with its list of those done the steps are exact.)
        let listed = |c: &&Counts| {
            let begun = c.shares.get(&line.row).is_none_or(|&n| n < 99.99);
            line.key == "story" && begun && !c.missions.is_empty()
        };
        let found = if source == Source::Hand {
            0
        } else if state.counts.as_ref().filter(listed).is_some() {
            steps(|h| *h == Had::Game)
        } else {
            state
                .counts
                .as_ref()
                .and_then(|c| in_game(line, c))
                .or_else(|| in_achievements(line, got))
                .unwrap_or(0)
                .max(steps(|h| *h == Had::Game))
                .max(of(told))
        };
        let floor = found.max(steps(|h| h.done())).max(of(done));
        Goal {
            line,
            have: floor.max(ticked.unwrap_or(0)).min(line.all),
            found,
            floor,
        }
    }

    /// The game's need is met.
    pub(crate) fn done(&self) -> bool {
        self.have >= self.line.need
    }

    /// All there are.
    pub(crate) fn all_done(&self) -> bool {
        self.have >= self.line.all
    }

    pub(crate) fn by_hand(&self) -> bool {
        self.have > self.found
    }

    pub(crate) fn tick(&self) -> Option<Tick> {
        if !self.done() {
            Some(Tick::Need)
        } else if !self.all_done() {
            Some(Tick::All)
        } else {
            (self.have > self.floor).then_some(Tick::Off)
        }
    }

    /// Of the game's need, how much.
    pub(crate) fn need_part(&self) -> f32 {
        (self.have as f32 / self.line.need as f32).min(1.0)
    }

    /// Of all there are, how much.
    pub(crate) fn part(&self) -> f32 {
        self.have as f32 / self.line.all as f32
    }

    fn number(&self, n: u32, lang: Lang) -> String {
        match self.line.unit {
            Unit::Things => grouped(n, lang),
            Unit::Dollars => format!("${}", grouped(n, lang)),
        }
    }

    /// "37 / 100": of the need until it is met, then of all there are.
    pub(crate) fn count(&self, lang: Lang) -> String {
        let of = if self.done() {
            self.line.all
        } else {
            self.line.need
        };
        let have = self.number(self.have, lang);
        format!("{have} / {}", self.number(of, lang))
    }

    /// What its "True 100%" is: how many, or that it is only for that.
    pub(crate) fn beyond(&self, lang: Lang) -> Option<String> {
        if self.line.part == Part::Beyond {
            Some("True 100%".to_owned())
        } else if self.line.need < self.line.all {
            Some(format!("True 100%: {}", self.number(self.line.all, lang)))
        } else {
            None
        }
    }
}

/// The lines as they stand, and each step.
fn goals() -> (Vec<Goal>, Vec<Had>) {
    let got = progress();
    let source = config().checklist;
    let mut s = state();
    ticks(&mut s);
    let had = standing(&s, &got, source);
    // Those the game has and those ticked by the user, each once.
    let d = map::data();
    let mut keys: BTreeSet<&str> = (places_found(&s, source).into_iter())
        .map(|i| d.places[i].key)
        .collect();
    let mut told = map::counted(keys.iter().copied());
    keys.extend(places(ticks(&mut s)));
    let mut done = map::counted(keys.into_iter());
    for (of, had) in d.species.iter().zip(mets(&s, source)) {
        if of.counts {
            *told.entry(of.what).or_default() += u32::from(had == Had::Game);
            *done.entry(of.what).or_default() += u32::from(had.done());
        }
    }
    let by_line = (told, done);
    let goals = LINES
        .iter()
        .map(|l| Goal::of(l, &s, &got, source, &had, &by_line))
        .collect();
    (goals, had)
}

/// A step as the page shows it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shown {
    pub(crate) step: &'static Step,
    at: usize,
    /// Its number in its line, from 1.
    pub(crate) n: usize,
    pub(crate) had: Had,
    /// Its name is kept back.
    pub(crate) veiled: bool,
    /// The story goes on with it.
    pub(crate) next: bool,
}

/// What to say of a step or a place of `line` that is `Had::Tried`, in short
/// or in full.
pub(crate) fn tried(line: &str, short: bool) -> &'static str {
    match line {
        "drones" => "@late",
        _ if short => "@robbed",
        _ => "@tried",
    }
}

impl Shown {
    /// What the map knows it by.
    pub(crate) fn place_key(&self) -> String {
        self.step.tick_key()
    }

    pub(crate) fn tick(&self) -> Option<Tick> {
        match self.had {
            Had::No | Had::Tried => Some(Tick::Need),
            Had::Own => Some(Tick::Off),
            Had::Game => None,
        }
    }
}

/// A heading as the page shows it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Head {
    pub(crate) title: String,
    /// Which heading it is.
    group: usize,
    /// Whether its steps show; None when they always do.
    pub(crate) open: Option<bool>,
    steps: Range<usize>,
    pub(crate) done: usize,
    /// Those ticked by the user.
    own: usize,
}

impl Head {
    pub(crate) fn n(&self) -> usize {
        self.steps.len()
    }
    pub(crate) fn tick(&self) -> Option<Tick> {
        if self.done < self.n() {
            Some(Tick::Need)
        } else {
            (self.own > 0).then_some(Tick::Off)
        }
    }
}

/// Whether `query` (folded) is in the line's own texts.
fn in_texts(line: &Line, query: &str, lang: Lang) -> bool {
    let (name, about) = text(lang, line.key);
    folded(name).contains(query) || folded(about).contains(query)
}

/// Whether `query` is in the name of a step that shows it.
fn in_step(i: usize, query: &str, config: &Config, had: &[Had]) -> bool {
    !(config.veil && veiled(&state(), had, i))
        && folded(listed().steps[i].name(config.lang)).contains(query)
}

/// The left column: the parts and their lines, those that have `query` in
/// them (all without one).
pub(crate) fn items(config: &Config, query: &str) -> Vec<Item> {
    let query = folded(query.trim());
    let mut out = Vec::new();
    let open = state().open;
    if query.is_empty() {
        if config.checklist != Source::Hand {
            out.push(Item::Reading(state().reading));
        }
        out.push(Item::Unfold(open.contains(&false)));
    }
    let (goals, had) = goals();
    for (at, part) in Part::ALL.into_iter().enumerate() {
        let mine: Vec<&Goal> = goals
            .iter()
            .filter(|g| g.line.part == part)
            .filter(|g| {
                query.is_empty()
                    || in_texts(g.line, &query, config.lang)
                    || steps_of(g.line.key).any(|i| in_step(i, &query, config, &had))
            })
            .collect();
        if mine.is_empty() {
            continue;
        }
        // How far it is, each line as much as the game has it.
        let weight = |g: &Goal| match g.line.part {
            Part::Beyond => 1.0,
            _ => g.line.share as f32,
        };
        let far: f32 = mine.iter().map(|g| g.need_part() * weight(g)).sum();
        // A search shows what it finds.
        let open = open[at] || !query.is_empty();
        out.push(Item::Part {
            part,
            done: mine.iter().filter(|g| g.done()).count(),
            n: mine.len(),
            far: far / mine.iter().map(|g| weight(g)).sum::<f32>().max(1.0),
            open,
        });
        if open {
            out.extend(mine.into_iter().cloned().map(Item::Goal));
        }
    }
    if out.is_empty() {
        out.push(Item::NoMatch);
    }
    out
}

/// The line `key` as it stands.
pub(crate) fn goal(key: &str) -> Option<Goal> {
    goals().0.into_iter().find(|g| g.line.key == key)
}

/// So many steps are all shown: more of them fold under their headings.
const SHORT: usize = 24;

/// The right column: the line `key`, and what is in it.
pub(crate) fn steps(config: &Config, query: &str, key: &str) -> (Option<Goal>, Vec<Item>) {
    let (goals, had) = goals();
    let Some(goal) = goals.into_iter().find(|g| g.line.key == key) else {
        return (None, Vec::new());
    };
    let query = folded(query.trim());
    // A line found by its own name shows whole.
    let query = if in_texts(goal.line, &query, config.lang) {
        String::new()
    } else {
        query
    };
    let mut out = Vec::new();
    if goal.line.by_number() {
        out.push(Item::Count(goal.clone()));
        out.extend(map::met_rows(key, &query, config.lang));
        if steps_of(key).is_empty() || key == "standout" {
            out.extend(map::place_rows(key, &query, config.lang));
        }
        // (The map beside shows them one by one.)
        if goal.line.unit == Unit::Things && steps_of(key).is_empty() && !map::has(key) {
            out.push(Item::Dots {
                have: goal.have,
                need: goal.line.need,
                all: goal.line.all,
            });
        }
    }
    let mine = steps_of(key);
    // The story goes on after the last mission done.
    let next = (key == "story")
        .then(|| {
            let last = mine.clone().rev().find(|&i| had[i].done());
            let from = last.map_or(mine.start, |i| i + 1);
            (from..mine.end)
                .chain(mine.clone())
                .find(|&i| !had[i].done())
        })
        .flatten();
    let folds = mine.len() > SHORT && groups_of(key).count() > 1;
    for g in groups_of(key) {
        let found: Vec<usize> = g
            .steps
            .clone()
            .filter(|&i| query.is_empty() || in_step(i, &query, config, &had))
            .collect();
        if found.is_empty() {
            continue;
        }
        if !g.title.is_empty() {
            let mine = &had[g.steps.clone()];
            let group = listed().steps[g.steps.start].group;
            // Folded at first, but for where the story is; what a search
            // finds is all shown (a line found by its name folds as ever).
            let open = (folds && query.is_empty()).then(|| {
                let mut s = state();
                if next.is_some_and(|n| g.steps.contains(&n)) {
                    s.groups.entry(group).or_insert(true);
                }
                s.groups.get(&group) == Some(&true)
            });
            let head = Head {
                title: g.text(config.lang),
                group,
                open,
                steps: g.steps.clone(),
                done: mine.iter().filter(|h| h.done()).count(),
                own: mine.iter().filter(|h| **h == Had::Own).count(),
            };
            let every = config.checklist == Source::Hand && open == Some(true);
            let every = every.then(|| head.clone()).filter(|h| h.tick().is_some());
            out.push(Item::Head(head));
            if open == Some(false) {
                continue;
            }
            out.extend(every.map(Item::Every));
        }
        let s = state();
        out.extend(found.into_iter().map(|i| {
            Item::Step(Shown {
                step: &listed().steps[i],
                at: i,
                n: i - mine.start + 1,
                had: had[i],
                veiled: config.veil && veiled(&s, &had, i),
                next: next == Some(i),
            })
        }));
    }
    (Some(goal), out)
}

/// The name of the mission is asked for before its turn.
pub(crate) fn unveil(shown: &Shown) {
    state().shown.insert(shown.at);
}

/// Ticks steps, or takes the ticks back.
fn tick_steps(steps: Range<usize>, on: bool) {
    change(|ticks| {
        for s in &listed().steps[steps] {
            if on {
                ticks.insert(s.tick_key(), 1);
            } else {
                ticks.remove(&s.tick_key());
            }
        }
    });
}

pub(crate) fn step_ticked(shown: &Shown, tick: Tick) {
    tick_steps(shown.at..shown.at + 1, tick != Tick::Off);
}

/// Folds what is under a heading, or unfolds it; false when it does not fold.
pub(crate) fn head_folded(head: &Head) -> bool {
    if let Some(open) = head.open {
        state().groups.insert(head.group, !open);
    }
    head.open.is_some()
}

pub(crate) fn head_ticked(head: &Head, tick: Tick) {
    tick_steps(head.steps.clone(), tick != Tick::Off);
}

/// How far the whole list is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Whole {
    /// The game's 100%, in percent.
    pub(crate) percent: f32,
    /// The game's lines done, and how many there are.
    pub(crate) done: (usize, usize),
    /// The lines done to the last one, and how many there are.
    pub(crate) all: (usize, usize),
    /// The single things of the game's lines done, and how many it asks for
    /// (a line of money is one).
    pub(crate) things: (u32, u32),
}

pub(crate) fn whole() -> Whole {
    let (goals, _) = goals();
    let s = state();
    let counts = s
        .counts
        .as_ref()
        .filter(|_| config().checklist != Source::Hand);
    let mut percent = 0f32;
    for g in goals.iter().filter(|g| g.line.counted()) {
        let exact = counts
            .and_then(|c| c.shares.get(&g.line.row))
            .map_or(0.0, |s| s / 100.0);
        let part = (g.have as f32 / g.line.need as f32).min(1.0);
        // The game's own share is finer than the count made of it.
        let part = if g.by_hand() || exact == 0.0 {
            part
        } else {
            exact
        };
        percent += part * g.line.share as f32;
    }
    // The game's own sum, unless the user ticked more.
    if let Some(&own) = counts.and_then(|c| c.shares.get(&0)) {
        percent = percent.max(own);
    } else if config().checklist != Source::Hand {
        // The achievement for the 100% tells it too.
        percent = percent.max(progress().get(&WHOLE).map_or(0.0, |g| f32::from(g.percent)));
    }
    Whole {
        percent: percent.min(100.0),
        done: (
            goals
                .iter()
                .filter(|g| g.line.counted() && g.done())
                .count(),
            goals.iter().filter(|g| g.line.counted()).count(),
        ),
        all: (goals.iter().filter(|g| g.all_done()).count(), goals.len()),
        things: goals
            .iter()
            .filter(|g| g.line.counted())
            .map(|g| match g.line.unit {
                Unit::Things => (g.have.min(g.line.need), g.line.need),
                Unit::Dollars => (u32::from(g.done()), 1),
            })
            .fold((0, 0), |(a, b), (have, need)| (a + have, b + need)),
    }
}

/// "312 / 1,214".
pub(crate) fn of(lang: Lang, (have, all): (u32, u32)) -> String {
    format!("{} / {}", grouped(have, lang), grouped(all, lang))
}

/// Folds or unfolds a part.
pub(crate) fn fold(part: Part) {
    let mut s = state();
    for (at, p) in Part::ALL.into_iter().enumerate() {
        if p == part {
            s.open[at] = !s.open[at];
        }
    }
}

/// Unfolds every part, or folds them all.
pub(crate) fn fold_all(open: bool) {
    state().open = [open; 4];
}

/// Keeps `n` of `line` as the user's own (no more than its `floor`: none).
fn keep(line: &'static Line, n: u32, floor: u32) {
    change(|ticks| {
        if n > floor {
            ticks.insert(line.key.to_owned(), n.min(line.all));
        } else {
            ticks.remove(line.key);
        }
    });
}

/// Changes the user's ticks, and writes them down.
fn change(how: impl FnOnce(&mut BTreeMap<String, u32>)) {
    let text = {
        let mut s = state();
        how(ticks(&mut s));
        let s_ = &mut *s;
        let far = s_.counts.as_ref().map(how_far);
        let ticks = s_.ticks.get_or_insert_default();
        // (A tick taken back and made again is of the save loaded then.)
        s_.bases
            .retain(|k, _| ticks.contains_key(k) || s_.held.contains_key(k));
        if let Some(far) = far {
            for key in ticks.keys().filter(|k| of_a_save(k)) {
                s_.bases.entry(key.clone()).or_insert(far);
            }
        }
        let text = file_text(&s);
        if s.ticks_frozen {
            return;
        }
        text
    };
    super::guide::ticked();
    if let Err(e) = store::write(FILE, &text) {
        tracing::warn!("checklist: ticks not written: {e}");
    }
}

/// Does `tick` to the line.
pub(crate) fn ticked(goal: &Goal, tick: Tick) {
    let n = match tick {
        Tick::Need => goal.line.need,
        Tick::All => goal.line.all,
        Tick::Off => 0,
    };
    keep(goal.line, n, goal.floor);
}

/// One more of the line, or one less; false when it cannot be.
pub(crate) fn stepped(goal: &Goal, more: bool) -> bool {
    let step = goal.line.step();
    let n = if more {
        // To the next whole step.
        ((goal.have / step + 1) * step).min(goal.line.all)
    } else {
        (goal.have.div_ceil(step).saturating_sub(1) * step).max(goal.floor)
    };
    if n == goal.have {
        return false;
    }
    keep(goal.line, n, goal.floor);
    true
}

#[cfg(test)]
pub(crate) fn set_for_tests(counts: Option<Counts>, own: &[(&str, u32)], reading: Reading) {
    let mut s = state();
    s.counts = counts;
    s.reading = reading;
    s.ticks = Some(own.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect());
}

/// What the game has of these lines, in percent.
#[cfg(test)]
pub(crate) fn shares_for_tests(pairs: &[(&str, f32)]) -> Counts {
    let row = |key: &str| LINES.iter().find(|l| l.key == key).unwrap().row;
    Counts {
        shares: pairs.iter().map(|(k, s)| (row(k), *s)).collect(),
        ..Counts::default()
    }
}

/// Which parts are unfolded; no name was asked for.
#[cfg(test)]
pub(crate) fn unfold_for_tests(open: [bool; 4]) {
    let mut s = state();
    s.open = open;
    s.shown.clear();
    s.groups.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_of(key: &str) -> &'static Line {
        LINES.iter().find(|l| l.key == key).unwrap()
    }

    fn goal(key: &str, counts: Option<Counts>, own: Option<u32>, source: Source) -> Goal {
        let own = own.map(|n| (key.to_owned(), n)).into_iter().collect();
        let s = with(counts, own);
        let had = standing(&s, &Progress::new(), source);
        Goal::of(
            line_of(key),
            &s,
            &Progress::new(),
            source,
            &had,
            &Default::default(),
        )
    }

    fn with(counts: Option<Counts>, ticks: BTreeMap<String, u32>) -> State {
        State {
            reading: Reading::Done,
            at: None,
            counts,
            robbed: BTreeMap::new(),
            ticks: Some(ticks),
            ticks_frozen: false,
            bases: BTreeMap::new(),
            held: BTreeMap::new(),
            open: [false; 4],
            shown: BTreeSet::new(),
            groups: BTreeMap::new(),
        }
    }

    fn shares(pairs: &[(&str, f32)]) -> Option<Counts> {
        Some(shares_for_tests(pairs))
    }

    #[test]
    fn the_lines_are_whole() {
        let share: u32 = LINES.iter().map(|l| l.share).sum();
        assert_eq!(share, 100);
        let counted = LINES.iter().filter(|l| l.counted()).count();
        assert_eq!(counted, 35);
        let mut rows = wanted().lines.to_vec();
        assert_eq!(rows.len(), counted);
        rows.sort_unstable();
        rows.dedup();
        assert_eq!(rows.len(), counted);
        for l in &LINES {
            assert!(l.need > 0 && l.need <= l.all, "{}", l.key);
            assert_eq!(l.counted(), l.share > 0, "{}", l.key);
            let steps = steps_of(l.key).len() as u32;
            let (none, some) = (steps == 0, MIXED.contains(&l.key));
            assert!(none || some || steps == l.all, "{}: {steps}", l.key);
            assert_eq!(none || some, l.by_number(), "{}", l.key);
        }
    }

    #[test]
    fn every_language_has_every_text() {
        let keys = |text: &str| -> Vec<String> {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, _)| k.to_owned())
                .collect()
        };
        let english = keys(TEXTS[0].1);
        for l in &LINES {
            assert!(english.iter().any(|k| k == l.key), "{}", l.key);
        }
        assert_eq!(TEXTS.len(), Lang::ALL.len());
        for (lang, file) in TEXTS {
            assert_eq!(keys(file), english, "{lang:?}");
            for key in &english {
                let (name, about) = text(lang, key);
                assert!(!name.is_empty(), "{lang:?} {key}");
                let wants = !key.starts_with('@')
                    || matches!(
                        key.as_str(),
                        "@read"
                            | "@reading"
                            | "@read_ok"
                            | "@read_fail"
                            | "@read_kept"
                            | "@pause"
                            | "@set"
                            | "@tutorial"
                            | "@credits_loc"
                            | "@credits_ai"
                            | "@support_z9ip"
                            | "@sound_style"
                            | "@map_pack"
                            | "@story"
                            | "@explore"
                            | "@discover"
                            | "@beyond"
                            | "@veil"
                            | "@map_title"
                            | "@all_lines"
                    );
                assert_eq!(wants, !about.is_empty(), "{lang:?} {key}");
            }
            assert!(word(lang, "@chapter").contains("{}"), "{lang:?}");
        }
    }

    #[test]
    fn the_games_shares_are_counts() {
        let g = goal("stunts", shares(&[("stunts", 2.0)]), None, Source::Auto);
        assert_eq!((g.have, g.done(), g.by_hand()), (6, false, false));
        assert_eq!(g.count(Lang::En), "6 / 300");
        assert_eq!(g.beyond(Lang::En).as_deref(), Some("True 100%: 397"));
        let g = goal("drugs", shares(&[("drugs", 89.72)]), None, Source::Auto);
        assert_eq!(g.count(Lang::Pl), "$89\u{a0}720 / $100\u{a0}000");
        assert_eq!(g.beyond(Lang::En), None);
        // Never whole before it is.
        let g = goal("story", shares(&[("story", 99.8)]), None, Source::Auto);
        assert_eq!((g.have, g.done()), (96, false));
        // Done, and how many past it only from a counter that fits.
        for (counter, have) in [(None, 90), (Some(95), 95), (Some(12), 90), (Some(900), 90)] {
            let mut c = shares(&[("hoops", 100.0)]).unwrap();
            if let Some(n) = counter {
                c.counters.insert(line_of("hoops").counter.unwrap(), n);
            }
            let g = goal("hoops", Some(c), None, Source::Auto);
            assert_eq!((g.have, g.done(), g.all_done()), (have, true, false));
            assert_eq!(g.tick(), Some(Tick::All));
        }
        assert_eq!(
            goal("banks", None, None, Source::Auto).count(Lang::En),
            "0 / 22"
        );
        assert_eq!(
            goal("banks", None, None, Source::Hand).count(Lang::En),
            "0 / 22"
        );
    }

    #[test]
    fn lines_beyond_the_100_are_their_counters() {
        for (key, n, have) in [("doubloons", 5, 5), ("bottles", 0, 0), ("bottles", 900, 6)] {
            let mut c = shares(&[]).unwrap();
            c.counters.insert(line_of(key).counter.unwrap(), n);
            let g = goal(key, Some(c), None, Source::Auto);
            assert_eq!(g.have, have, "{key}");
        }
        // Not read: nothing.
        assert_eq!(goal("standout", shares(&[]), None, Source::Auto).have, 0);
        assert_eq!(goal("murals", shares(&[]), None, Source::Auto).have, 0);
    }

    #[test]
    fn ticks_stay_with_their_save() {
        // Ticked by hand in a save far on (waink 60 %, vehicles 60 by hand).
        let far_on = shares(&[("waink", 60.0), ("vehicles", 30.0)]);
        let own: BTreeMap<String, u32> =
            [("vehicles".to_owned(), 60), ("@layer/atms".to_owned(), 1)].into();
        let mut s = with(far_on.clone(), own);
        assert!(sort_out(&mut s), "ticks of before are taken as this save's");
        assert_eq!(s.bases.get("vehicles"), Some(&9000));
        assert!(!s.bases.contains_key("@layer/atms"));
        // An older save is loaded: the tick is held, the map's choice is not.
        s.counts = shares(&[("waink", 20.0), ("vehicles", 5.0)]);
        assert!(!sort_out(&mut s));
        let shown = s.ticks.as_ref().unwrap();
        assert!(!shown.contains_key("vehicles") && shown.contains_key("@layer/atms"));
        assert_eq!(s.held.get("vehicles"), Some(&60));
        // Held ones are written all the same, and read back with their save.
        let text = file_text(&s);
        assert!(text.contains("vehicles\t60\t9000"), "{text}");
        assert!(text.contains("@layer/atms\t1\n"), "{text}");
        assert_eq!(bases_of(&text).get("vehicles"), Some(&9000));
        assert_eq!(parse_ticks(&text).get("vehicles"), Some(&60));
        // The same save again, or one further on: shown again.
        s.counts = far_on;
        sort_out(&mut s);
        assert_eq!(s.ticks.as_ref().unwrap().get("vehicles"), Some(&60));
        assert!(s.held.is_empty());
        // Nothing read (ticked by hand only): all of them are shown.
        let mut s = with(None, [("vehicles".to_owned(), 60)].into());
        assert!(!sort_out(&mut s));
        assert_eq!(s.ticks.as_ref().unwrap().get("vehicles"), Some(&60));
    }

    #[test]
    fn ticks_add_to_what_the_game_says() {
        let read = || shares(&[("waink", 37.0)]);
        let g = goal("waink", read(), Some(100), Source::Auto);
        assert_eq!(
            (g.have, g.by_hand(), g.tick()),
            (100, true, Some(Tick::All))
        );
        let g = goal("waink", read(), Some(108), Source::Auto);
        assert_eq!(g.tick(), Some(Tick::Off));
        // Fewer than the game has: the game's.
        let g = goal("waink", read(), Some(5), Source::Auto);
        assert_eq!(
            (g.have, g.by_hand(), g.tick()),
            (37, false, Some(Tick::Need))
        );
        // Only the ticks.
        let g = goal("waink", read(), Some(5), Source::Hand);
        assert_eq!((g.have, g.by_hand()), (5, true));
        // All of it from the game: nothing to take back.
        let g = goal("banks", shares(&[("banks", 100.0)]), None, Source::Auto);
        assert_eq!(g.tick(), None);
    }

    fn step(line: &str, key: &str) -> usize {
        steps_of(line)
            .find(|&i| listed().steps[i].key == key)
            .unwrap_or_else(|| panic!("{line}/{key}"))
    }

    #[test]
    fn the_steps_are_whole() {
        let all = listed();
        let mut keys: Vec<String> = all.steps.iter().map(Step::tick_key).collect();
        keys.sort_unstable();
        let n = keys.len();
        keys.dedup();
        assert_eq!(
            (keys.len(), n),
            (n, 413 + 224 + 4 + 17 + 18 + 6 + 281 + 130)
        );
        for s in &all.steps {
            assert!(!s.english.is_empty() && !s.key.is_empty());
            assert!(!s.key.contains(char::is_whitespace));
        }
        for g in &all.groups {
            assert!(!g.steps.is_empty(), "{}", g.title);
            for (lang, _) in TEXTS {
                assert_eq!(g.text(lang).is_empty(), g.title.is_empty());
            }
        }
        let chapters: Vec<_> = groups_of("story").map(Group::chapter).collect();
        assert_eq!(
            chapters,
            [None, Some(1), Some(2), Some(3), Some(4), Some(5)]
        );
        // Every place to rob or clear has its statistic, each its own.
        let mut marks = Vec::new();
        for line in ["gangs", "banks", "payday", "smash", "stickups", "golf"] {
            for i in steps_of(line) {
                marks.push(format!("{:?}", all.steps[i].mark.unwrap()));
            }
        }
        let n = marks.len();
        marks.sort_unstable();
        marks.dedup();
        assert_eq!((marks.len(), n), (n, 39 + 22 + 7 + 35 + 114 + 3));
        assert_eq!(wanted().counters.len(), 11 + 178);
        assert_eq!(wanted().marks.len(), 42);
        // All of what is done one by one, each with its own row.
        for (line, n) in [
            ("races", 40),
            ("meditation", 18),
            ("medals", 13),
            ("range", 42),
            ("arcade", 4),
            ("pool", 7),
            ("drones", 42),
            ("challenges", 80),
        ] {
            let line = LINES.iter().find(|l| l.key == line).unwrap();
            assert_eq!((steps_of(line.key).len(), line.all), (n, n as u32));
        }
        // (Three races have one of their own too.)
        // (And two of the missions: an impounded car paid for, and a second
        // vault, which only a security van leads to.)
        let passed_rows = |r: &&(Single, u32)| r.0.0 == PASSED && r.0.1 == 0;
        let missions = wanted().rows.iter().filter(passed_rows).count();
        assert_eq!(
            wanted().rows.len() - missions,
            40 + 3 + 18 + 13 + 42 + 4 + 7 + 42 * 2 + 2 + 303 + (50 - 3) + 32 + 7 + 13 * 3
        );
        // (Three that are no missions out, two from the saves in, and five
        // that the game has in place of another or after it, and three more
        // ways to have settled with the motel's manager.)
        assert_eq!(missions, 253);
        assert_eq!(wanted().challenges.len(), 80);
        let rows: HashSet<_> = wanted().rows.iter().collect();
        assert_eq!(rows.len(), wanted().rows.len());
        let challenges: HashSet<_> = wanted().challenges.iter().collect();
        assert_eq!(challenges.len(), 80);
    }

    #[test]
    fn both_of_them_meditate() {
        let d = map::data();
        let place = |key: &str| d.places.iter().position(|p| p.key == key).unwrap();
        let house = place("meditation_jasons_house");
        // Learnt at his house, or later where it can be caught up on.
        let later = place("meditation_learn_together");
        assert_eq!(d.places[house].steps().count(), 1);
        assert!(d.places[house].steps().eq(d.places[later].steps()));
        let swamp: Vec<&str> = d.places[place("meditation_swamp")].steps().collect();
        assert_eq!(swamp, ["meditation/swamp-jason", "meditation/swamp-lucia"]);
        let row = |key: &str| match listed().steps[step("meditation", key)].mark {
            Some(Mark::Row(row, least)) => (row, least),
            _ => panic!("{key}"),
        };
        let mut counts = shares(&[("meditation", 200.0 / 15.0)]).unwrap();
        counts.rows.extend([row("learn"), row("swamp-lucia")]);
        let s = with(Some(counts), BTreeMap::new());
        let had = standing(&s, &Progress::new(), Source::Auto);
        let done: Vec<&str> = (steps_of("meditation").filter(|&i| had[i].done()))
            .map(|i| listed().steps[i].key)
            .collect();
        assert_eq!(done, ["learn", "swamp-lucia"]);
    }

    #[test]
    fn two_missions_are_told_by_what_they_lead_to() {
        for (key, row) in [
            ("impounded-vehicle", (0x348d_8fa4, 0xda9f_6448, THE_SAVE)),
            ("tail-the-security-van", (0x0690_7d0c, 0, THE_SAVE)),
        ] {
            let done = |least: u32| {
                let mut counts = shares(&[("tasks", 50.0)]).unwrap();
                counts.rows.insert((row, least));
                let s = with(Some(counts), BTreeMap::new());
                let at = step("tasks", key);
                standing(&s, &Progress::new(), Source::Auto)[at].done()
            };
            // (The first vault is the one of the mission before.)
            assert_eq!(
                (done(1), done(2)),
                (key == "impounded-vehicle", key != "impounded-vehicle")
            );
        }
    }

    #[test]
    fn a_wanted_car_is_told_by_its_mission() {
        let d = map::data();
        let jobs = d.layers.iter().find(|l| l.key == "jobs").unwrap();
        assert!(jobs.places.clone().all(|i| !d.places[i].game.is_empty()));
        let car = (jobs.places.clone())
            .find(|&i| d.places[i].game.len() == 2)
            .unwrap();
        for of in &d.places[car].game {
            let mut counts = shares(&[("tasks", 50.0)]).unwrap();
            counts.missions.insert(*of);
            let s = with(Some(counts), BTreeMap::new());
            assert_eq!(places_found(&s, Source::Auto), [car].into());
            assert!(places_found(&s, Source::Hand).is_empty());
        }
    }

    #[test]
    fn every_list_of_brets_is_told_by_the_game() {
        let lists = steps_of("decks");
        assert_eq!(lists.len(), 15);
        for i in lists.clone() {
            let Some(Mark::Mission(names)) = &listed().steps[i].mark else {
                panic!("{}", listed().steps[i].key)
            };
            let mut counts = shares(&[("decks", 100.0 / 15.0)]).unwrap();
            counts.missions.insert(names[0]);
            let s = with(Some(counts), BTreeMap::new());
            let had = standing(&s, &Progress::new(), Source::Auto);
            let done: Vec<_> = lists.clone().filter(|&n| had[n].done()).collect();
            assert_eq!(done, [i]);
        }
    }

    #[test]
    fn a_venue_is_done_with_all_of_it() {
        use Had::{Game, No, Own, Tried};
        assert_eq!(all_of(&[Game, Game]), Game);
        assert_eq!(all_of(&[Game, Own]), Own);
        assert_eq!(all_of(&[Game, No]), No);
        assert_eq!(all_of(&[Tried, Game]), No);
        assert_eq!(all_of(&[Tried]), Tried);
        // What the game has of it, as far as its own count goes.
        let mut counts = shares(&[("drones", 100.0 / 42.0)]).unwrap();
        let of: Vec<_> = (steps_of("drones"))
            .filter_map(|i| match listed().steps[i].mark {
                Some(Mark::Row(row, least)) => Some((row, least)),
                _ => None,
            })
            .collect();
        counts.rows.insert(of[4]);
        let had = |counts: &Counts| {
            let s = with(Some(counts.clone()), BTreeMap::new());
            standing(&s, &Progress::new(), Source::Auto)[steps_of("drones")].to_vec()
        };
        let one = had(&counts);
        assert_eq!(one.iter().filter(|h| **h == Game).count(), 1);
        assert_eq!(one[4], Game);
        counts.rows.insert(of[5]);
        assert!(!had(&counts).contains(&Game));
    }

    #[test]
    fn a_drones_route_is_done_once_its_time_is_beaten() {
        use Had::{Game, No, Own, Tried};
        let at = steps_of("drones").start;
        let Some(Mark::Row(row, least)) = listed().steps[at].mark else {
            panic!("a row")
        };
        assert!(least > 1 && wanted().rows.contains(&(row, 1)));
        let had = |routes: f32, rows: &[u32], own: bool| {
            let mut counts = shares(&[("drones", routes * 100.0 / 42.0)]).unwrap();
            counts.rows.extend(rows.iter().map(|&n| (row, n)));
            let key = listed().steps[at].tick_key();
            let ticks = own.then_some((key, 1)).into_iter().collect();
            let s = with(Some(counts), ticks);
            let had = standing(&s, &Progress::new(), Source::Auto);
            (had[at], had[at + 1])
        };
        assert_eq!(had(0.0, &[], false), (No, No));
        assert_eq!(had(1.0, &[1], false), (Tried, No));
        assert_eq!(had(1.0, &[1], true), (Own, No));
        assert_eq!(had(1.0, &[1, least], false), (Game, No));
        // All are finished, of one it is known that its time still stands.
        assert_eq!(had(42.0, &[1], false), (Tried, Game));
    }

    #[test]
    fn races_are_ticked_by_their_numbers() {
        let races = wanted().races;
        assert_eq!(races.len(), 40);
        assert_eq!(steps_of("races").len(), 40);
        let vc = groups_of("races").next().unwrap().steps.clone();
        assert_eq!(vc.len(), 9);
        let Some(Mark::Race { race, series, own }) = listed().steps[vc.start].mark else {
            panic!("no race");
        };
        assert_eq!((race, series), (566_092_368_577_751_366, 0x5d32_a699));
        let won = |n| ((RACES_WON, series, THE_SAVE), n);
        let had = |counts: &Counts| {
            let s = with(Some(counts.clone()), BTreeMap::new());
            let had = standing(&s, &Progress::new(), Source::Auto);
            let mine = steps_of("races").filter(|&i| had[i].done());
            mine.map(|i| i - vc.start).collect::<Vec<_>>()
        };
        let mut counts = shares(&[("races", 100.0 / 30.0)]).unwrap();
        // What was read of one is believed as far as the game counts any.
        counts.races.insert(race);
        assert!(had(&counts).is_empty());
        counts.rows.insert(won(1));
        assert_eq!(had(&counts), [0]);
        counts.races.insert(races[3]);
        assert!(had(&counts).is_empty());
        counts = shares(&[("races", 200.0 / 30.0)]).unwrap();
        counts.races.extend([race, races[3]]);
        counts.rows.extend([won(1), won(2)]);
        assert_eq!(had(&counts), [0, 3]);
        // Its own statistic does too, and all of a series is each of them.
        counts.races.clear();
        counts.rows.insert(((RACE, own.unwrap(), THE_SAVE), 1));
        assert_eq!(had(&counts), [0]);
        counts = shares(&[("races", 30.0)]).unwrap();
        counts.rows.extend((1..=9).map(won));
        assert_eq!(had(&counts), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn the_story_is_ticked_in_order() {
        let none = BTreeMap::new();
        let mut got = Progress::new();
        let done = |s: &State, got: &Progress| -> Vec<usize> {
            let had = standing(s, got, Source::Auto);
            groups_of("story")
                .map(|g| had[g.steps.clone()].iter().filter(|h| h.done()).count())
                .collect()
        };
        assert_eq!(done(&with(None, none.clone()), &got), [0; 6]);
        // 20 of the game's 101.
        let s = with(shares(&[("story", 19.8)]), none.clone());
        assert_eq!(done(&s, &got), [1, 18, 0, 0, 0, 0]);
        // A chapter's achievement: all of it, whatever the count says.
        let unlocked = super::super::Got {
            percent: 100,
            when: 1,
        };
        got.insert(2, unlocked);
        assert_eq!(done(&s, &got), [1, 22, 0, 0, 0, 0]);
        let s = with(shares(&[("story", 25.0)]), none.clone());
        assert_eq!(done(&s, &got), [1, 22, 1, 0, 0, 0]);
        // Nothing of the game's when it is all by hand.
        assert!(
            standing(&s, &got, Source::Hand)
                .iter()
                .all(|h| *h == Had::No)
        );
        let s = with(shares(&[("story", 100.0)]), none);
        assert_eq!(done(&s, &got), [1, 22, 14, 25, 27, 8]);
    }

    #[test]
    fn missions_are_ticked_by_the_games_list() {
        let read = |missions: &[u32]| {
            let mut c = shares(&[("story", 19.8)]).unwrap();
            c.missions = missions.iter().copied().collect();
            let s = with(Some(c), BTreeMap::new());
            let had = standing(&s, &Progress::new(), Source::Auto);
            let done = |i: &usize| had[*i].done();
            (0..had.len())
                .filter(done)
                .map(|i| listed().steps[i].key)
                .collect::<Vec<_>>()
        };
        // Which of them, in whatever order they were played; one of the
        // names of a mission is enough, and one not listed here is nothing.
        let list = [
            0x6213_1f35,
            0x21d0_3e4f,
            0xcc35_fe30,
            0x30d5_13e9,
            0x1234_5678,
        ];
        assert_eq!(
            read(&list),
            [
                "prologue",
                "hey-arnold",
                "pick-up-groceries",
                "skunk-apeology-101"
            ]
        );
        // All of the story's are known.
        let known = |i: usize| matches!(listed().steps[i].mark, Some(Mark::Mission(_)));
        assert!(steps_of("story").all(known));
        // Without the list: as many as the game says.
        assert_eq!(read(&[]).len(), 19);
        // Each mission has names of its own.
        let mut had = HashSet::new();
        for s in &listed().steps {
            if let Some(Mark::Mission(names)) = s.mark {
                let own: HashSet<u32> = names.into();
                // (Moses' present comes after his vehicles, and two of Pete's
                // flights are on the checklist under two names.)
                // What comes after one the game does not tell of ticks it too.
                let twice = [
                    0xd6fc_db62,
                    0xee5f_e964,
                    0x8d14_cfe4,
                    0x4118_3694,
                    0x8037_df2a,
                    0xd1d6_19dd,
                    0xab1b_9db3,
                    0x512b_aeb5,
                    0xec6a_d8fd,
                ];
                let new = |n: &u32| had.insert(*n) || twice.contains(n);
                assert!(own.iter().all(new), "{}", s.key);
            }
        }
    }

    /// The game's list has the missions of its 100%: each mission's own
    /// statistic tells of the others, with the list or without.
    #[test]
    fn missions_are_ticked_by_their_own_statistic() {
        // Play Nurse, and one of the two names of Daily Driver.
        for names in [[0xa3e6_2b5f, 0xbcb7_12d0], [0x43449fd5, 0x8c6f_add2]] {
            for listed_too in [false, true] {
                let mut c = shares(&[("story", 19.8)]).unwrap();
                c.rows = names.iter().map(|&n| (passed(n), 1)).collect();
                if listed_too {
                    c.missions = [0x6213_1f35].into();
                }
                let s = with(Some(c), BTreeMap::new());
                let had = standing(&s, &Progress::new(), Source::Auto);
                for name in names {
                    let mine = |s: &Step| matches!(s.mark, Some(Mark::Mission(all)) if all.contains(&name));
                    let i = listed().steps.iter().position(mine).unwrap();
                    assert_eq!(had[i], Had::Game);
                }
                // So is the map's car of a story mission.
                let car = "native_contact_vehicle_c834c95a";
                let car = map::data().places.iter().position(|p| p.key == car);
                let found = places_found(&s, Source::Auto);
                assert_eq!(found.contains(&car.unwrap()), names.contains(&0xbcb7_12d0));
                // The game is asked about each.
                let asked = wanted().rows;
                assert!(names.iter().all(|&n| asked.contains(&(passed(n), 1))));
            }
        }
    }

    /// A line the game asks every one of and has done: each of its places
    /// is, whether or not the game still says so of the place.
    #[test]
    fn a_whole_line_ticks_each_of_its_steps() {
        let had_of = |share: f32, line: &str| {
            let c = shares(&[(line, share)]).unwrap();
            let s = with(Some(c), BTreeMap::new());
            let had = standing(&s, &Progress::new(), Source::Auto);
            steps_of(line).filter(|&i| had[i].done()).count()
        };
        assert_eq!(had_of(100.0, "banks"), 22);
        assert_eq!(had_of(95.0, "banks"), 0);
        // Of the stores 50 are asked for, not all: which is not told.
        assert_eq!(had_of(100.0, "stickups"), 0);
    }

    #[test]
    fn places_are_ticked_by_their_own_statistics() {
        let (a, b) = (steps_of("banks").start, steps_of("gangs").start);
        let Some(Mark::Robbed(bank)) = listed().steps[a].mark else {
            panic!()
        };
        let Some(Mark::Set(name, whose)) = listed().steps[b].mark else {
            panic!()
        };
        let read = |share: f32| {
            let mut c = shares(&[("banks", share), ("gangs", 100.0 / 39.0)]).unwrap();
            c.counters.insert((ROBBED, bank), 3);
            c.marks.insert((name, whose));
            with(Some(c), BTreeMap::new())
        };
        let got = Progress::new();
        let had = standing(&read(100.0 / 22.0), &got, Source::Auto);
        assert_eq!((had[a], had[b]), (Had::Game, Had::Game));
        assert_eq!(had.iter().filter(|h| h.done()).count(), 2);
        // Robbed, but the game has none done: not ticked.
        let had = standing(&read(0.0), &got, Source::Auto);
        assert_eq!((had[a], had[b]), (Had::Tried, Had::Game));
    }

    #[test]
    fn completed_places_are_ticked() {
        let place = |i: usize| match listed().steps[i].mark {
            Some(Mark::Robbed(place)) => place,
            _ => panic!(),
        };
        let banks = steps_of("banks");
        let (a, b, c) = (banks.start, banks.start + 1, banks.start + 2);
        let read = |share: f32, completed: Option<&[u32]>| {
            let mut counts = shares(&[("banks", share)]).unwrap();
            counts.counters.insert((ROBBED, place(a)), 1);
            counts.counters.insert((ROBBED, place(b)), 1);
            counts.completed = completed.map(|c| c.iter().copied().collect());
            let had = standing(
                &with(Some(counts), BTreeMap::new()),
                &Progress::new(),
                Source::Auto,
            );
            (had[a], had[b], had[c])
        };
        use Had::{Game, No, Tried};
        let one = 100.0 / 22.0;
        // Two tried and one done: which, the counts do not tell.
        assert_eq!(read(one, None), (Tried, Tried, No));
        let done = [place(b)];
        assert_eq!(read(one, Some(&done)), (Tried, Game, No));
        // Also one of which there is no statistic.
        assert_eq!(read(one, Some(&[place(c)])), (Tried, Tried, Game));
        // As many robbed as the game counts done are not for that the same.
        assert_eq!(read(2.0 * one, Some(&[place(a)])), (Game, Tried, No));
        assert_eq!(read(2.0 * one, None), (Game, Game, No));
        // The places first, the table is found by them; then the missions.
        let robbed = 114 + 35 + 22 + 7;
        let places = wanted().places;
        assert_eq!(places.len(), robbed + 110);
        let is_robbed = |p: &u32| {
            listed()
                .steps
                .iter()
                .any(|s| s.mark == Some(Mark::Robbed(*p)))
        };
        assert!(places[..robbed].iter().all(is_robbed));
    }

    /// Outside the story a mission the game's table has as completed is done,
    /// also when its list does not have it.
    #[test]
    fn completed_missions_are_ticked_outside_the_story() {
        let first = |line: &str, key: &str| {
            let i = step(line, key);
            match listed().steps[i].mark {
                Some(Mark::Mission(names) | Mark::Every(names)) => (i, names),
                _ => panic!("{key}"),
            }
        };
        let (jewels, names) = first("tasks", "yasmanis-jewelry-jobs");
        let (dive, all) = first("strangers", "search-the-dive-sites");
        let (prologue, story) = first("story", "prologue");
        let mut counts = Counts::default();
        // (The game's list has none of them.)
        counts.missions.insert(1);
        counts.completed = Some([names[0], all[0], story[0]].into());
        let s = with(Some(counts.clone()), BTreeMap::new());
        let had = standing(&s, &Progress::new(), Source::Auto);
        assert_eq!(
            (had[jewels], had[dive], had[prologue]),
            (Had::Game, Had::No, Had::No)
        );
        // Both dive sites, as in the saves where it was done.
        counts.completed.as_mut().unwrap().insert(all[1]);
        let had = standing(
            &with(Some(counts), BTreeMap::new()),
            &Progress::new(),
            Source::Auto,
        );
        assert_eq!(had[dive], Had::Game);
        assert!(wanted().places.contains(&names[0]) && !wanted().places.contains(&story[0]));
    }

    /// Of the ids the saves prove wrong: none is asked for.
    #[test]
    fn ids_that_are_not_missions_are_gone() {
        let names = |line: &str| {
            steps_of(line).flat_map(|i| match listed().steps[i].mark {
                Some(Mark::Mission(names) | Mark::Every(names)) => names.to_vec(),
                _ => Vec::new(),
            })
        };
        let all: HashSet<u32> = names("tasks").chain(names("strangers")).collect();
        for wrong in [0x8321_a1b0, 0x833f_3384, 0xcf99_4383] {
            assert!(!all.contains(&wrong), "{wrong:x}");
        }
        assert!(all.contains(&0x17a0_e182) && all.contains(&0x4fcf_beed));
    }

    /// A store robbed is yellow (robbed) as soon as the game counts it once,
    /// and green (done) when the game has it as completed; the line counts
    /// what the game counts.
    #[test]
    fn robbed_places_show_two_states() {
        let stores = steps_of("stickups");
        let (a, b) = (stores.start + 3, stores.start + 7);
        let place = |i: usize| match listed().steps[i].mark {
            Some(Mark::Robbed(place)) => place,
            _ => panic!(),
        };
        let read = |share: f32, completed: &[usize]| {
            let mut counts = shares(&[("stickups", share)]).unwrap();
            counts.counters.insert((ROBBED, place(a)), 1);
            counts.counters.insert((ROBBED, place(b)), 2);
            counts.completed = Some(completed.iter().map(|&i| place(i)).collect());
            with(Some(counts), BTreeMap::new())
        };
        use Had::{Game, No, Tried};
        let had = |s: &State| {
            let had = standing(s, &Progress::new(), Source::Auto);
            (had[a], had[b], had[stores.start])
        };
        // Robbed twice, the game counts one done: which, only its flag says.
        assert_eq!(had(&read(2.0, &[])), (Tried, Tried, No));
        assert_eq!(had(&read(2.0, &[b])), (Tried, Game, No));
        // None done by the game's count: both only robbed.
        assert_eq!(had(&read(0.0, &[])), (Tried, Tried, No));
        // The count says two, which may be of no checklist: only the flags.
        assert_eq!(had(&read(4.0, &[])), (Tried, Tried, No));
        assert_eq!(had(&read(4.0, &[a, b])), (Game, Game, No));
        // The line has the game's own count.
        let line = LINES.iter().find(|l| l.key == "stickups").unwrap();
        let s = read(2.0, &[b]);
        assert_eq!(in_game(line, s.counts.as_ref().unwrap()), Some(1));
        // On the map a place of the store alone is as the store.
        assert_eq!(all_of(&[had(&s).0]), Tried);
    }

    #[test]
    fn a_jeweller_held_up_is_not_hit() {
        for line in ["smash", "payday"] {
            let stores = steps_of(line);
            let (a, b) = (stores.start, stores.start + 1);
            let place = |i: usize| match listed().steps[i].mark {
                Some(Mark::Robbed(place)) => place,
                _ => panic!(),
            };
            let read = |completed: Option<&[usize]>| {
                let mut counts = shares(&[(line, 100.0 / 34.0)]).unwrap();
                counts.counters.insert((ROBBED, place(a)), 1);
                counts.counters.insert((ROBBED, place(b)), 1);
                counts.completed = completed.map(|c| c.iter().map(|&i| place(i)).collect());
                with(Some(counts), BTreeMap::new())
            };
            let had = |s: &State| {
                let had = standing(s, &Progress::new(), Source::Auto);
                (had[a], had[b])
            };
            // Both held up, one fully hit (the game counts one): that one.
            assert_eq!(had(&read(Some(&[b]))), (Had::Tried, Had::Game), "{line}");
            // Without the game's flags: as many as it counts, as before.
            assert_eq!(had(&read(None)).1, Had::Tried, "{line}");
        }
    }

    /// As in a save of 49.5% (the game counts 9, of which 8 are flagged) and
    /// one of 62%, where more were robbed than counted.
    #[test]
    fn a_store_never_flagged_is_ticked_as_robbed() {
        let hank = step("stickups", "hanks-waffles");
        let others: Vec<usize> = steps_of("stickups")
            .filter(|&i| i != hank)
            .take(9)
            .collect();
        let place = |i: usize| match listed().steps[i].mark {
            Some(Mark::Robbed(place)) => place,
            _ => panic!(),
        };
        assert_eq!(place(hank), NEVER_FLAGGED[0]);
        let read = |robbed: &[usize]| {
            let mut counts = shares(&[("stickups", 4.0)]).unwrap();
            for &i in robbed {
                counts.counters.insert((ROBBED, place(i)), 1);
            }
            counts.completed = Some([place(others[0])].into());
            standing(
                &with(Some(counts), BTreeMap::new()),
                &Progress::new(),
                Source::Auto,
            )
        };
        let had = read(&[&others[..], &[hank]].concat());
        assert_eq!((had[others[0]], had[hank]), (Had::Game, Had::Game));
        assert!(others[1..].iter().all(|&i| had[i] == Had::Tried));
        assert_eq!(read(&others)[hank], Had::No);
    }

    /// As in four players' saves: stores robbed that the game neither flags
    /// nor counts, also when it counts more than it flags of those known.
    #[test]
    fn a_store_not_counted_is_not_ticked() {
        let [hank, marbles, emerald, globe, other] = [
            "hanks-waffles",
            "marbles-key-lento",
            "247-emerald-springs",
            "globe-oil-food-center-hamlet",
            "247-port-gellhorn",
        ]
        .map(|key| step("stickups", key));
        let place = |i: usize| match listed().steps[i].mark {
            Some(Mark::Robbed(place)) => place,
            _ => panic!(),
        };
        let read = |share: f32, flagged: &[usize], robbed: &[usize]| {
            let mut counts = shares(&[("stickups", share)]).unwrap();
            for &i in robbed {
                counts.counters.insert((ROBBED, place(i)), 1);
            }
            counts.completed = Some(flagged.iter().map(|&i| place(i)).collect());
            let had = standing(
                &with(Some(counts), BTreeMap::new()),
                &Progress::new(),
                Source::Auto,
            );
            [hank, marbles, emerald, globe, other].map(|i| had[i])
        };
        use Had::{Game, No, Tried};
        let flagged = [globe, other];
        // Three counted: the two flagged, and the one that never is.
        let had = read(6.0, &flagged, &[hank, emerald, other]);
        assert_eq!(had, [Game, No, Tried, Game, Game]);
        let had = read(8.0, &flagged, &[hank, marbles, emerald, other]);
        assert_eq!(had, [Game, Game, Tried, Game, Game]);
        // One counted is of a place that no checklist has.
        let had = read(8.0, &flagged, &[hank, emerald, other]);
        assert_eq!(had, [Game, No, Tried, Game, Game]);
    }

    /// As in three players' saves: past the 50 asked for, a weapon picked up
    /// that is not among those met is one more than the game counts.
    #[test]
    fn past_the_need_the_counter_tells_of_weapons() {
        let all = &map::data().species;
        let of: Vec<usize> = (0..all.len())
            .filter(|&i| all[i].what == map::WEAPONS && all[i].counts)
            .collect();
        let read = |counted: u32| {
            let mut counts = shares(&[("weapons", 100.0)]).unwrap();
            let line = LINES.iter().find(|l| l.key == "weapons").unwrap();
            counts.counters.insert(line.counter.unwrap(), counted);
            counts
                .found
                .extend(of[..58].iter().map(|&i| all[i].game[0]));
            counts.any.insert((PICKED_UP, all[of[58]].game[0]));
            let had = mets(&with(Some(counts), BTreeMap::new()), Source::Auto);
            (had[of[57]], had[of[58]])
        };
        assert_eq!(read(58), (Had::Game, Had::No));
        assert_eq!(read(59), (Had::Game, Had::Game));
    }

    /// As in a save of 69%: a rifle bought made the count one more, and the
    /// flare gun that was once picked up, and does not count, had the tick.
    #[test]
    fn the_games_own_tables_leave_nothing_to_guess() {
        let of = |key: &str| map::met_of(key).unwrap();
        let (knife, rifle, flare) = (of("g.knife"), of("g.sms-01"), of("g.arras-flasher"));
        let all = &map::data().species;
        let read = |met: bool| {
            let mut counts = shares(&[("weapons", 4.0)]).unwrap();
            counts.met = met;
            counts.found.insert(all[knife].game[0]);
            if met {
                counts.found.insert(all[rifle].game[0]);
            }
            counts.any.insert((PICKED_UP, all[flare].game[0]));
            let had = mets(&with(Some(counts), BTreeMap::new()), Source::Auto);
            [knife, rifle, flare].map(|i| had[i].done())
        };
        assert_eq!(read(true), [true, true, false]);
        assert_eq!(read(false), [true, false, true]);
    }

    #[test]
    fn vehicles_and_weapons_are_ticked_one_by_one() {
        let all = &map::data().species;
        let of = |key: &str| map::met_of(key).unwrap();
        let car = all
            .iter()
            .position(|s| s.what == "vehicles" && !s.game.is_empty());
        let (car, knife, gun) = (car.unwrap(), of("g.knife"), of("g.klose-k17"));
        let read = |vehicles: f32, weapons: f32| {
            let mut c = shares(&[("vehicles", vehicles), ("weapons", weapons)]).unwrap();
            c.any.insert((DRIVEN[0], all[car].game[0]));
            c.any.insert((PICKED_UP, all[knife].game[0]));
            let own = parse_ticks("@met/g.klose-k17 1\n@met/g.no-such-gun 1\n@veil 1\n");
            assert_eq!(own.len(), 2);
            with(Some(c), own)
        };
        let had = mets(&read(1.0, 10.0), Source::Auto);
        assert_eq!(
            (had[car], had[knife], had[gun]),
            (Had::Game, Had::Game, Had::Own)
        );
        assert_eq!(had.iter().filter(|h| h.done()).count(), 3);
        // More than the game has counted: they tell something else.
        let had = mets(&read(0.0, 0.0), Source::Auto);
        assert_eq!(
            (had[car], had[knife], had[gun]),
            (Had::No, Had::No, Had::Own)
        );
        let had = mets(&read(1.0, 10.0), Source::Hand);
        assert_eq!(
            (had[car], had[knife], had[gun]),
            (Had::No, Had::No, Had::Own)
        );
    }

    #[test]
    fn what_the_games_lists_have_is_ticked() {
        let d = map::data();
        let layer = |key: &str| d.layers.iter().find(|l| l.key == key).unwrap();
        let of = |l: &map::Layer| l.places.clone().filter(|&i| !d.places[i].game.is_empty());
        let hoops: Vec<usize> = of(layer("hoops")).take(3).collect();
        // Where more than one thing lies, all of them.
        let wreck = of(layer("kenton")).find(|&i| d.places[i].game.len() > 1);
        let wreck = wreck.unwrap();
        let of_met = |key: &str| map::met_of(key).unwrap();
        let (knife, gun) = (of_met("g.knife"), of_met("g.klose-k17"));
        let extra = (d.species.iter()).position(|s| !s.counts && !s.game.is_empty());
        let extra = extra.unwrap();
        // (The shares say less: what the lists have is so all the same.)
        let mut c = shares(&[("hoops", 0.0), ("weapons", 0.0), ("vehicles", 0.0)]).unwrap();
        c.met = true;
        c.found
            .extend(hoops.iter().flat_map(|&i| &d.places[i].game));
        c.found.extend(&d.places[wreck].game[1..]);
        c.found.insert(d.species[knife].game[0]);
        c.found.extend(&d.species[extra].game);
        let whole = d.places[wreck].game[0];
        let mut s = with(Some(c), parse_ticks("@met/g.klose-k17 1\n"));
        let found = places_found(&s, Source::Auto);
        assert!(hoops.iter().all(|i| found.contains(i)) && !found.contains(&wreck));
        assert!(places_found(&s, Source::Hand).is_empty());
        let had = mets(&s, Source::Auto);
        assert_eq!(
            (had[knife], had[gun], had[extra]),
            (Had::Game, Had::Own, Had::Game)
        );
        s.counts.as_mut().unwrap().found.insert(whole);
        assert!(places_found(&s, Source::Auto).contains(&wreck));
    }

    #[test]
    fn every_mission_is_told_about() {
        let told = include_str!("checklist/about.txt");
        let keys: Vec<&str> = told
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split('|').next().unwrap())
            .collect();
        let all = listed();
        for key in &keys {
            let known = match key.strip_prefix("l.") {
                Some(layer) => map::data().layers.iter().any(|l| l.key == layer),
                None => all.steps.iter().any(|s| s.tick_key() == *key),
            };
            assert!(known, "{key}: nothing is called so");
            assert_eq!(keys.iter().filter(|k| *k == key).count(), 1, "{key}");
        }
        for s in &all.steps {
            for lang in Lang::ALL {
                let (about, until) = s.about(lang);
                let key = s.tick_key();
                if ["story", "tasks", "strangers", "decks"].contains(&s.line) {
                    assert!(!about.is_empty(), "{key} in {lang:?}");
                }
                // What can be missed says until when.
                assert_eq!(s.missable, !until.is_empty(), "{key} in {lang:?}");
            }
        }
        // A layer without a line of its own has no other words either.
        for l in map::data().layers.iter().filter(|l| l.line.is_empty()) {
            let key = format!("l.{}", l.key);
            assert!(!about(Lang::Pl, &key).0.is_empty(), "{key}");
        }
    }

    #[test]
    fn names_wait_for_their_turn() {
        let names = |s: &State, line: &str| -> Vec<bool> {
            let had = standing(s, &Progress::new(), Source::Auto);
            steps_of(line).map(|i| veiled(s, &had, i)).collect()
        };
        let mut s = with(None, BTreeMap::new());
        assert_eq!(names(&s, "story")[..3], [false, true, true]);
        s.ticks.as_mut().unwrap().insert("story/prologue".into(), 1);
        assert_eq!(names(&s, "story")[..4], [false, false, true, true]);
        // One asked for.
        s.shown.insert(steps_of("story").start + 3);
        assert_eq!(names(&s, "story")[..4], [false, false, true, false]);
        // A person's first shows, their next ones wait.
        let hidden = names(&s, "strangers");
        assert!(!hidden[0] && hidden[1] && !hidden[2]);
        // The optional missions come with their chapter.
        let shown = |s: &State| names(s, "tasks").iter().filter(|v| !**v).count();
        assert_eq!(shown(&s), 17);
        let s = with(None, parse_ticks("chapter1 1"));
        assert_eq!(shown(&s), 20);
        // Places have no story to tell.
        assert!(!names(&s, "banks").contains(&true));
    }

    #[test]
    fn steps_count_for_their_line() {
        let s = with(
            shares(&[("banks", 9.1), ("tasks", 2.0)]),
            parse_ticks("strangers/buddy 1\ntasks/clock-out 1\nstrangers/peach 1\n"),
        );
        let got = Progress::new();
        let had = standing(&s, &got, Source::Auto);
        let of = |key| {
            Goal::of(
                line_of(key),
                &s,
                &got,
                Source::Auto,
                &had,
                &Default::default(),
            )
        };
        assert_eq!((of("strangers").have, of("tasks").have), (2, 3));
        assert!(of("tasks").by_hand() && !of("banks").by_hand());
        // The game has two done and no place tells which: the count stays.
        assert_eq!(of("banks").have, 2);
        assert_eq!(had[step("strangers", "buddy")], Had::Own);
    }

    #[test]
    fn the_ticks_file_round_trips() {
        let t = parse_ticks(
            "\u{FEFF}# x\nwaink\t12\nnothing 3\nbanks 900\nhoops x\ncards 0\nchapter2 4\n",
        );
        assert_eq!(t.get("waink"), Some(&12));
        // A whole line and a chapter, as they were kept: their steps.
        assert_eq!(t.keys().filter(|k| k.starts_with("banks/")).count(), 22);
        assert_eq!(t.get("story/whats-in-the-bag"), Some(&1));
        assert_eq!(t.len(), 1 + 22 + 14);
        assert_eq!(parse_ticks(&ticks_text(&t)), t);
    }

    #[test]
    fn a_count_kept_by_hand_stays() {
        // Of the 281 standout vehicles, as kept since test14.
        let s = with(None, parse_ticks("standout\t40\n"));
        let had = standing(&s, &Progress::new(), Source::Auto);
        let g = Goal::of(
            line_of("standout"),
            &s,
            &Progress::new(),
            Source::Auto,
            &had,
            &Default::default(),
        );
        assert_eq!((g.have, g.done()), (40, false));
        assert_eq!(parse_ticks("standout\t900\n").get("standout"), Some(&281));
    }

    #[test]
    fn standout_things_met_are_ticked_one_by_one() {
        // As the game's menu counts them: those met, not those collected.
        let mut c = shares(&[]).unwrap();
        c.found.insert(0x77b5_18f2);
        c.rows.insert(((KIT, 0x05ce_c17e, THE_SAVE), 1));
        let mine: Vec<_> = steps_of("variants").take(2).collect();
        let wanted = wanted();
        for i in steps_of("standout").chain(steps_of("variants")) {
            let Some(Mark::Met(kind)) = listed().steps[i].mark else {
                panic!()
            };
            assert!(wanted.found.contains(&kind));
            if mine.contains(&i) {
                c.found.insert(kind);
            }
        }
        for (line, n) in [("standout", 1), ("variants", 2)] {
            assert_eq!(steps_of(line).len(), line_of(line).all as usize);
            assert_eq!(goal(line, Some(c.clone()), None, Source::Auto).have, n);
        }
        let s = with(Some(c), BTreeMap::new());
        let had = standing(&s, &Progress::new(), Source::Auto);
        let of = |line: &str| -> Vec<usize> { steps_of(line).filter(|&i| had[i].done()).collect() };
        assert_eq!(of("standout"), [step("standout", "twinstripe-vigero")]);
        assert_eq!(of("variants"), mine);
    }

    #[test]
    fn the_places_of_standout_things_are_steps() {
        let d = map::data();
        let of = |key: &str| d.layers.iter().find(|l| l.key == key).unwrap();
        let (layer, weapons) = (of("standout"), of("weapons"));
        // Each of the same thing as its step.
        let mark = |key: &str| {
            let (line, name) = key.split_once('/').unwrap();
            listed().steps[step(line, name)].mark
        };
        for i in layer.places.clone().chain(weapons.places.clone()) {
            let p = &d.places[i];
            let steps: Vec<_> = p.steps().map(mark).collect();
            assert_eq!(steps, [Some(Mark::Met(p.game[0]))], "{}", p.key);
        }
        // A tick of the place is one of the step.
        let p = &d.places[layer.places.start];
        let ticks = parse_ticks(&format!("{PLACE}{}\t1\n", p.key));
        assert!(p.steps().all(|s| ticks.contains_key(s)));
        // All but five of the weapons have a place.
        let first = weapons.places.clone().filter(|&i| map::is_first(i));
        assert_eq!((first.count(), weapons.places.len()), (125, 129));
    }

    #[test]
    fn vaults_are_ticked_by_bank() {
        let mut c = shares(&[("vaults", 25.0)]).unwrap();
        // Of the two the game counts one is of a bank whose vault is not
        // among its goals: that counts too, but no step is of it.
        c.vaults.extend([0x22c7_ce5a, 0x7e8e_1a62]);
        let s = with(Some(c.clone()), BTreeMap::new());
        let had = standing(&s, &Progress::new(), Source::Auto);
        let done: Vec<usize> = steps_of("vaults").filter(|&i| had[i].done()).collect();
        assert_eq!(done, [step("vaults", "fleeca-tequesta-small")]);
        assert_eq!(goal("vaults", Some(c), None, Source::Auto).have, 2);
        // The bank itself is another thing.
        assert!(!had[step("banks", "fleeca-tequesta-small")].done());
    }

    #[test]
    fn a_line_of_steps_done_marks_only_their_places() {
        let d = map::data();
        let all: HashSet<&str> = ["pool", "flamingos"].into();
        let pool = d.layers.iter().find(|l| l.key == "pool").unwrap();
        let (mine, other): (Vec<_>, Vec<_>) = pool
            .places
            .clone()
            .map(|i| &d.places[i])
            .partition(|p| p.steps().next().is_some());
        // The 7 places of its opponents are as their steps; the other 42
        // tables are not done with it.
        assert_eq!((mine.len(), other.len()), (7, 42));
        assert!(other.iter().all(|p| !filled(p, &all)));
        let flamingos = d.layers.iter().find(|l| l.key == "flamingos").unwrap();
        assert!(filled(&d.places[flamingos.places.start], &all));
    }

    #[test]
    fn what_the_game_leaves_out_of_the_story_is_told() {
        let mission = |i: usize| match listed().steps[i].mark {
            Some(Mark::Mission(names) | Mark::Every(names)) => names,
            _ => panic!("{}", listed().steps[i].key),
        };
        let missed = [
            "caught-slipping",
            "pool-day",
            "overnight-charges",
            "south-leonida-real-estate",
        ];
        let left = |i: usize| missed.contains(&listed().steps[i].key);
        let chapters: Vec<_> = groups_of("story").map(|g| g.steps.clone()).collect();
        // All of the story before `chapter` but those, and `n` of it.
        let had = |chapter: usize, n: usize| {
            let before = chapters[..chapter].iter().cloned().flatten();
            let now = chapters[chapter].clone().take(n);
            let missions = (before.chain(now).filter(|&i| !left(i)))
                .flat_map(mission)
                .collect();
            let counts = Counts {
                missions,
                ..Counts::default()
            };
            let s = with(Some(counts), BTreeMap::new());
            standing(&s, &Progress::new(), Source::Auto)
        };
        let (slipping, estate) = (
            step("story", "caught-slipping"),
            step("story", "south-leonida-real-estate"),
        );
        let in_chapter = |i: usize| chapters.iter().position(|c| c.contains(&i)).unwrap();
        let next = in_chapter(estate) + 1;
        // The line is as many as its steps, not the game's share of it.
        let mut counts = shares(&[("story", 50.49)]).unwrap();
        counts.missions = chapters[..2]
            .iter()
            .cloned()
            .flatten()
            .flat_map(mission)
            .collect();
        assert_eq!(goal("story", Some(counts), None, Source::Auto).have, 23);
        // Just begun, the next chapter tells nothing of the one before.
        let early = had(next, 3);
        assert!(!early[slipping].done() && !early[estate].done());
        let later = had(next, 6);
        assert!(later[slipping].done() && later[estate].done());
        // Nothing of the chapter one is in, and nothing that can be missed.
        assert!(!later[chapters[next].end - 1].done());
        let missable = (steps_of("story"))
            .find(|&i| listed().steps[i].missable && in_chapter(i) > 0)
            .unwrap();
        let mut told = vec![false; listed().steps.len()];
        told[chapters[in_chapter(missable) + 1].clone()].fill(true);
        tell_left_behind(&mut told);
        assert!(!told[missable]);
    }

    #[test]
    fn a_bottle_is_known_by_where_the_player_is() {
        let none = BTreeSet::new();
        // Where a player was when the game's counter was seen to rise.
        let found = [
            ((-3738.0, -5878.0), Some("bottle_1")),
            ((-3143.0, -5949.0), Some("bottle_2")),
            ((-2869.0, -5643.0), Some("bottle_3")),
            ((-2539.0, -5102.0), Some("bottle_5")),
            ((-1973.0, -4659.0), Some("bottle_6")),
            // (Gone from there by then.)
            ((-2177.0, -5280.0), None),
        ];
        for (here, key) in found {
            assert_eq!(bottle_at(here, &none), key, "{here:?}");
        }
        assert_eq!(bottle_at((-3738.0, -5878.0), &["bottle_1"].into()), None);
        // Kept as it is written, and no tick of the user's.
        let kept = parse_ticks(&format!("{BESIDE}bottle_1\t1\n{PLACE}bottle_2\t1\n"));
        assert_eq!(bottles_beside(&kept), ["bottle_1"].into());
        assert_eq!(places(&kept).collect::<Vec<_>>(), ["bottle_2"]);
        assert_eq!(parse_ticks(&ticks_text(&kept)), kept);
    }

    #[test]
    fn a_shop_is_done_when_the_game_counts_it_without_a_flag() {
        let line = LINES.iter().find(|l| l.key == "stickups").unwrap();
        let (ron, xero) = (
            step("stickups", "ron-stopnsnack-balsero-2"),
            step("stickups", "xero-food-mart-crosstown"),
        );
        let place = |i: usize| match listed().steps[i].mark {
            Some(Mark::Robbed(place)) => place,
            _ => panic!("no place"),
        };
        let counts = |have: f32, robbed: &[usize], flags: &[u32]| {
            let share = have * 100.0 / line.need as f32;
            let mut c = shares(&[("stickups", share)]).unwrap();
            let robbed = robbed.iter().map(|&i| ((ROBBED, place(i)), 1));
            c.counters.extend(robbed);
            c.completed = Some(flags.iter().copied().collect());
            c
        };
        let now = Instant::now();
        let long_ago = now.checked_sub(Duration::from_secs(440)).unwrap();
        let when = BTreeMap::from([(place(ron), long_ago), (place(xero), now)]);
        let was = counts(2.0, &[ron, xero], &[]);
        let one = |now: &Counts, when| counted_one("stickups", &was, now, when);
        assert_eq!(one(&counts(3.0, &[ron, xero], &[]), &when), Some(xero));
        // Nothing more counted, or a flag that says which it was.
        assert_eq!(one(&counts(2.0, &[ron, xero], &[]), &when), None);
        assert_eq!(one(&counts(3.0, &[ron, xero], &[place(ron)]), &when), None);
        // None was robbed just now, or two at once.
        let old = BTreeMap::from([(place(ron), long_ago)]);
        assert_eq!(one(&counts(3.0, &[ron, xero], &[]), &old), None);
        let two = BTreeMap::from([(place(ron), now), (place(xero), now)]);
        assert_eq!(one(&counts(3.0, &[ron, xero], &[]), &two), None);

        let ticks = parse_ticks(&format!(
            "{COUNTED}{}\t1\n",
            listed().steps[xero].tick_key()
        ));
        assert_eq!(ticks.len(), 1);
        assert_eq!(parse_ticks(&ticks_text(&ticks)), ticks);
        let had = |c: Counts| {
            let s = with(Some(c), ticks.clone());
            let had = standing(&s, &Progress::new(), Source::Auto);
            (had[ron], had[xero])
        };
        assert_eq!(had(counts(3.0, &[ron, xero], &[])), (Had::Tried, Had::Game));
        // Another save: it was not robbed there, or there are too few.
        assert_eq!(had(counts(3.0, &[ron], &[])), (Had::Tried, Had::No));
        assert_eq!(
            had(counts(0.0, &[ron, xero], &[])),
            (Had::Tried, Had::Tried)
        );
    }

    #[test]
    fn a_counter_done_does_not_mark_every_place() {
        let not: Vec<_> = LINES
            .iter()
            .filter(|l| !places_are_all(l))
            .map(|l| l.key)
            .collect();
        assert_eq!(not, ["meditation", "races"]);
        for key in [
            "stunts",
            "hoops",
            "doubloons",
            "bottles",
            "flamingos",
            "waink",
            "cards",
            "playlists",
        ] {
            assert!(places_are_all(line_of(key)), "{key}");
        }
    }

    #[test]
    fn ticks_that_cannot_be_read_are_not_written_over() {
        use std::io::{Error, ErrorKind};
        let (t, frozen) = ticks_from(Ok(b"waink\t12\n".to_vec()));
        assert_eq!((t.get("waink"), frozen), (Some(&12), false));
        // No file yet: nothing ticked, and the first tick is written.
        let (t, frozen) = ticks_from(Err(Error::from(ErrorKind::NotFound)));
        assert!(t.is_empty() && !frozen);
        // Locked for a moment: what is in the file must stay there.
        let (t, frozen) = ticks_from(Err(Error::from(ErrorKind::PermissionDenied)));
        assert!(t.is_empty() && frozen);
    }
}
