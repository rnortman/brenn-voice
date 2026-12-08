//! The reading of an inbound reply: speech with tag-shaped markers in it.

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use regex::Regex;

use crate::TurnRef;

/// One reply body, read: the speech with every tag-shaped island removed and
/// nothing else changed, and the marks those islands carried. One body is one
/// segment of speech.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub speech: String,
    /// In the order they stood in the body.
    pub marks: Vec<Placed>,
}

/// A mark and where it stood.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub mark: Mark,
    /// The byte offset into [`Reply::speech`] where the mark stood. Marks that
    /// stood together share an offset.
    pub at: usize,
}

/// One control marker lifted out of a reply body.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    /// Which turn the reply answers; `None` when the marker named none.
    Reply { to: Option<TurnRef> },
    /// Another message of this reply follows.
    Continued,
    /// Keep listening after this reply.
    Listen,
    /// A movement the reply asked for.
    Cue(Cue),
    /// A volume change the reply asked for.
    Volume(VolumeMark),
    /// What sustained speech over the reply that carries it does.
    Barge(BargeMark),
    /// How long the message stays worth acting on, `s` whole seconds above
    /// zero, as the brain states it: a duration whose origin and bound are
    /// the reader's.
    Lifetime { s: u32 },
    /// A tag-shaped island the vocabulary does not cover, one mangled past
    /// reading, or a `<volume/>`, `<barge/>` or `<lifetime/>` superseded by a
    /// later one of its name in the same body. Never spoken and never to be
    /// acted on.
    Unknown { raw: String },
}

/// What sustained speech over a reply in progress does: the value of a
/// `<barge/>` mark, and of a setting that holds for every reply carrying
/// none. Its meaning is its reader's; the codec only names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BargeSpeech {
    /// Only the wake word stops the reply.
    Off,
    /// A person who talks over the reply stops it without the wake word.
    Cut,
}

impl BargeSpeech {
    /// `off` or `cut`, as the mark and the setting spell it.
    pub fn name(self) -> &'static str {
        match self {
            BargeSpeech::Off => "off",
            BargeSpeech::Cut => "cut",
        }
    }
}

impl FromStr for BargeSpeech {
    type Err = UnknownBargeSpeech;

    fn from_str(name: &str) -> Result<Self, UnknownBargeSpeech> {
        match name {
            "off" => Ok(BargeSpeech::Off),
            "cut" => Ok(BargeSpeech::Cut),
            _ => Err(UnknownBargeSpeech {
                name: name.to_owned(),
            }),
        }
    }
}

impl fmt::Display for BargeSpeech {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A name that is neither `off` nor `cut`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownBargeSpeech {
    pub name: String,
}

impl fmt::Display for UnknownBargeSpeech {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is neither \"off\" nor \"cut\"", self.name)
    }
}

impl std::error::Error for UnknownBargeSpeech {}

/// What one `<barge/>` marker asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BargeMark {
    /// The `speech` attribute.
    pub speech: BargeSpeech,
}

/// Which kind of movement a cue asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CueKind {
    /// Take this pose for the rest of the reply.
    Pose,
    /// Play this motion once over the standing pose.
    Motion,
}

/// A movement a reply asked for. The name is the brain's own text, unresolved
/// against any library, and the speed's range is not checked here.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub kind: CueKind,
    pub name: String,
    /// A finite number when present.
    pub speed: Option<f64>,
}

/// What one `<volume/>` marker asked for. At least one attribute is present
/// and every number is finite. Range is not checked here: bounds belong to
/// whoever holds the volume state.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VolumeMark {
    /// The gain for this message's speech only (`db`).
    pub db: Option<f32>,
    /// The standing volume (`hold`).
    pub hold_db: Option<f32>,
    /// Automatic adjustment on or off (`auto`).
    pub auto: Option<bool>,
    pub k_ambient: Option<f32>,
    /// `ambient_ref`, dBFS.
    pub ambient_ref_dbfs: Option<f32>,
    /// `min`.
    pub auto_min_db: Option<f32>,
    /// `max`.
    pub auto_max_db: Option<f32>,
}

/// Which turn a reply says it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answers<'a> {
    /// The first reply marker that carries a token names this one.
    Named(&'a TurnRef),
    /// No reply marker carries a token: none was written, or the one written
    /// was mangled and is [`Mark::Unknown`].
    Unnamed,
}

impl Reply {
    /// The turn the first reply marker carrying a token names.
    pub fn answers(&self) -> Answers<'_> {
        self.marks
            .iter()
            .find_map(|placed| match &placed.mark {
                Mark::Reply { to: Some(turn) } => Some(Answers::Named(turn)),
                _ => None,
            })
            .unwrap_or(Answers::Unnamed)
    }

    /// Whether any mark says another message follows.
    pub fn continued(&self) -> bool {
        self.marks.iter().any(|p| p.mark == Mark::Continued)
    }

    /// Whether any mark asks to keep listening.
    pub fn listen(&self) -> bool {
        self.marks.iter().any(|p| p.mark == Mark::Listen)
    }

    /// The cues, in order.
    pub fn cues(&self) -> impl Iterator<Item = &Cue> {
        self.marks.iter().filter_map(|p| match &p.mark {
            Mark::Cue(cue) => Some(cue),
            _ => None,
        })
    }

    /// The volume mark; a body keeps at most one.
    pub fn volume(&self) -> Option<&VolumeMark> {
        self.marks.iter().find_map(|p| match &p.mark {
            Mark::Volume(v) => Some(v),
            _ => None,
        })
    }

    /// The barge mark; a body keeps at most one.
    pub fn barge(&self) -> Option<&BargeMark> {
        self.marks.iter().find_map(|p| match &p.mark {
            Mark::Barge(b) => Some(b),
            _ => None,
        })
    }

    /// The lifetime mark's whole seconds; a body keeps at most one.
    pub fn lifetime(&self) -> Option<u32> {
        self.marks.iter().find_map(|p| match p.mark {
            Mark::Lifetime { s } => Some(s),
            _ => None,
        })
    }

    /// Whether the message asks the pod to do something: its speech does not
    /// trim to nothing, or it holds a known mark other than a lifetime and a
    /// volume mark with no `db`. A message whose marks only set standing
    /// volume, state a lifetime or are unknown does not act.
    pub fn acts(&self) -> bool {
        !self.speech.trim().is_empty()
            || self.marks.iter().any(|p| match &p.mark {
                Mark::Reply { .. }
                | Mark::Continued
                | Mark::Listen
                | Mark::Cue(_)
                | Mark::Barge(_) => true,
                Mark::Volume(volume) => volume.db.is_some(),
                Mark::Lifetime { .. } | Mark::Unknown { .. } => false,
            })
    }

    /// The raw text of every unknown mark, in order.
    pub fn unknown(&self) -> impl Iterator<Item = &str> {
        self.marks.iter().filter_map(|p| match &p.mark {
            Mark::Unknown { raw } => Some(raw.as_str()),
            _ => None,
        })
    }
}

/// Tag-shaped islands in a reply body. Deliberately not an XML grammar: the
/// body is speech with markers in it, and a parser that rejected the whole
/// body over one malformed marker would silence a turn.
///
/// An island opens at a `<` immediately followed by an ASCII letter
/// (optionally after a `/`), which is what keeps a bare `3 < 4` out of the
/// scan, and closes at the first `>`. The second alternative catches an opener
/// that never closes (the body ended, or the next `<` arrived first) so a
/// mangled marker is stripped instead of read aloud, and the markers after it
/// still parse. An island that reaches the reader through that alternative is
/// mangled by definition and never a known marker.
static ISLAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?[A-Za-z][^<>]*>|</?[A-Za-z][^<>]*").expect("valid regex"));

/// One named attribute, permissively: double-quoted, single-quoted, or bare,
/// with whitespace anywhere around the `=`. One pattern per key, built once.
fn attr_pattern(key: &str) -> Regex {
    Regex::new(&format!(
        r#"(?:^|\s){key}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'/>]+))"#
    ))
    .expect("valid regex")
}

/// Whether an attribute list mentions `key` at all, so a marker whose value is
/// present but unreadable reads as mangled rather than as one without the
/// attribute.
fn attr_key_pattern(key: &str) -> Regex {
    Regex::new(&format!(r"(?:^|\s){key}\s*=")).expect("valid regex")
}

/// The value of an attribute, whichever quoting the peer used.
fn attr_value<'a>(pattern: &Regex, attrs: &'a str) -> Option<&'a str> {
    pattern
        .captures(attrs)
        .and_then(|caps| (1..=3).find_map(|i| caps.get(i)))
        .map(|m| m.as_str())
}

/// An optional marker attribute: the pattern that reads its value and the one
/// that notices its key, so a present but unreadable value mangles the marker
/// instead of reading as an absent attribute.
struct MarkerAttr {
    value: Regex,
    key: Regex,
}

impl MarkerAttr {
    fn new(name: &str) -> Self {
        Self {
            value: attr_pattern(name),
            key: attr_key_pattern(name),
        }
    }

    /// Absent, or present and readable, or `Err`: present but unreadable.
    fn read<'a>(&self, attrs: &'a str) -> Result<Option<&'a str>, ()> {
        match attr_value(&self.value, attrs) {
            Some(value) => Ok(Some(value.trim())),
            None if self.key.is_match(attrs) => Err(()),
            None => Ok(None),
        }
    }

    /// Absent, or a value that parses as `T`, or `Err`.
    fn parsed<T: FromStr>(&self, attrs: &str) -> Result<Option<T>, ()> {
        self.read(attrs)?
            .map(|value| value.parse::<T>().map_err(|_| ()))
            .transpose()
    }

    /// Absent, or a finite number, or `Err`.
    fn number<T: FromStr + Into<f64> + Copy>(&self, attrs: &str) -> Result<Option<T>, ()> {
        match self.parsed::<T>(attrs)? {
            Some(n) if !n.into().is_finite() => Err(()),
            n => Ok(n),
        }
    }
}

/// The `to` attribute of a reply marker.
static REPLY_TO: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("to"));

/// The `name` attribute of a pose or motion marker. Required, so it has no key
/// check: absent and unreadable both mangle the marker.
static CUE_NAME: LazyLock<Regex> = LazyLock::new(|| attr_pattern("name"));

/// The `speed` attribute of a pose or motion marker.
static CUE_SPEED: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("speed"));

static VOLUME_DB: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("db"));
static VOLUME_HOLD: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("hold"));
static VOLUME_AUTO: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("auto"));
static VOLUME_K_AMBIENT: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("k_ambient"));
static VOLUME_AMBIENT_REF: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("ambient_ref"));
static VOLUME_MIN: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("min"));
static VOLUME_MAX: LazyLock<MarkerAttr> = LazyLock::new(|| MarkerAttr::new("max"));

/// The `speech` attribute of a barge marker. Required, so it has no key
/// check: absent and unreadable both mangle the marker.
static BARGE_SPEECH: LazyLock<Regex> = LazyLock::new(|| attr_pattern("speech"));

/// The `s` attribute of a lifetime marker. Required, so it has no key check:
/// absent and unreadable both mangle the marker.
static LIFETIME_S: LazyLock<Regex> = LazyLock::new(|| attr_pattern("s"));

/// Read a reply body into its speech and its marks. Never fails.
///
/// Known markers are lifted out as their [`Mark`]; unknown or mangled
/// tag-shaped islands are lifted out as [`Mark::Unknown`]; everything else is
/// speech, verbatim: a `<` that is not tag-shaped, `&amp;` (nothing is
/// entity-decoded), and the whitespace around and between islands (nothing
/// outside an island is trimmed).
///
/// A body keeps at most one [`Mark::Volume`], one [`Mark::Barge`] and one
/// [`Mark::Lifetime`]: when it has several of one, the last is kept and every
/// earlier one becomes [`Mark::Unknown`], so it is reported as stripped
/// rather than dropped unseen. One marker's attributes are one request, and
/// the vocabulary has no rule for combining two.
pub fn read_reply(body: &str) -> Reply {
    let mut speech = String::with_capacity(body.len());
    let mut marks: Vec<Placed> = Vec::new();
    let mut cursor = 0;
    let mut volume_at: Option<(usize, &str)> = None;
    let mut barge_at: Option<(usize, &str)> = None;
    let mut lifetime_at: Option<(usize, &str)> = None;
    for island in ISLAND.find_iter(body) {
        speech.push_str(&body[cursor..island.start()]);
        let mark = read_island(island.as_str());
        let kept = match mark {
            Mark::Volume(_) => Some(&mut volume_at),
            Mark::Barge(_) => Some(&mut barge_at),
            Mark::Lifetime { .. } => Some(&mut lifetime_at),
            _ => None,
        };
        if let Some(kept) = kept
            && let Some((earlier, raw)) = kept.replace((marks.len(), island.as_str()))
        {
            marks[earlier].mark = Mark::Unknown { raw: raw.into() };
        }
        marks.push(Placed {
            mark,
            at: speech.len(),
        });
        cursor = island.end();
    }
    speech.push_str(&body[cursor..]);
    Reply { speech, marks }
}

/// Classify one tag-shaped island.
///
/// Two shapes are deliberately admitted beyond the documented vocabulary,
/// because punishing a language model's markup habits costs a turn and buys
/// nothing: the trailing `/` of a self-closing marker is optional, and
/// attributes the marker has no use for (`continued="true"` on a reply) are
/// ignored rather than fatal. Two are deliberately not admitted: a closing
/// form (`</reply>`) is not a marker in this vocabulary, and an island the
/// body ended before closing is mangled. Both are [`Mark::Unknown`], so a
/// divergence between the peer's vocabulary and this one stays visible.
fn read_island(raw: &str) -> Mark {
    let unknown = || Mark::Unknown { raw: raw.into() };
    let inner = raw
        .strip_prefix('<')
        .and_then(|inner| inner.strip_suffix('>'));
    // No closing `>`: the body ended mid-island.
    let Some(inner) = inner else { return unknown() };
    // A closing form carries no marker of its own.
    if inner.starts_with('/') {
        return unknown();
    }
    let inner = inner.strip_suffix('/').unwrap_or(inner);
    let name_len = inner
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':'))
        .unwrap_or(inner.len());
    let (name, attrs) = inner.split_at(name_len);
    match name {
        "reply" => read_reply_mark(attrs, raw),
        "continued" => Mark::Continued,
        "listen" => Mark::Listen,
        "pose" => read_cue(attrs, raw, CueKind::Pose),
        "motion" => read_cue(attrs, raw, CueKind::Motion),
        "volume" => read_volume(attrs).map_or_else(unknown, Mark::Volume),
        "barge" => attr_value(&BARGE_SPEECH, attrs)
            .and_then(|speech| speech.trim().parse().ok())
            .map_or_else(unknown, |speech| Mark::Barge(BargeMark { speech })),
        "lifetime" => attr_value(&LIFETIME_S, attrs)
            .and_then(|s| lifetime_seconds(s.trim()))
            .map_or_else(unknown, |s| Mark::Lifetime { s }),
        _ => unknown(),
    }
}

/// A lifetime's `s`: ASCII digits only, read as whole seconds above zero.
/// A sign, a fraction, a unit or a zero is no lifetime.
fn lifetime_seconds(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok().filter(|&s| s > 0)
}

/// A volume marker: every attribute optional, at least one present. A marker
/// with any attribute present but unreadable (a number that is not a finite
/// number, `auto` other than `on` or `off`) is not read at all: the peer meant
/// something this side cannot recover, and half of a volume change is not
/// what it asked for.
fn read_volume(attrs: &str) -> Option<VolumeMark> {
    let auto = match VOLUME_AUTO.read(attrs).ok()? {
        None => None,
        Some("on") => Some(true),
        Some("off") => Some(false),
        Some(_) => return None,
    };
    let mark = VolumeMark {
        db: VOLUME_DB.number(attrs).ok()?,
        hold_db: VOLUME_HOLD.number(attrs).ok()?,
        auto,
        k_ambient: VOLUME_K_AMBIENT.number(attrs).ok()?,
        ambient_ref_dbfs: VOLUME_AMBIENT_REF.number(attrs).ok()?,
        auto_min_db: VOLUME_MIN.number(attrs).ok()?,
        auto_max_db: VOLUME_MAX.number(attrs).ok()?,
    };
    (mark != VolumeMark::default()).then_some(mark)
}

/// A pose or motion marker: a required `name` and an optional `speed`.
///
/// Neither attribute is defaulted when it is there but unreadable. A cue is a
/// command to move a machine, and the only honest reading of a mangled one is
/// that the peer meant something this side cannot recover, so it is
/// [`Mark::Unknown`] like any other marker that cannot be read.
fn read_cue(attrs: &str, raw: &str, kind: CueKind) -> Mark {
    let unknown = || Mark::Unknown { raw: raw.into() };
    let name = attr_value(&CUE_NAME, attrs).map(str::trim).unwrap_or("");
    if name.is_empty() {
        return unknown();
    }
    let Ok(speed) = CUE_SPEED.number::<f64>(attrs) else {
        return unknown();
    };
    Mark::Cue(Cue {
        kind,
        name: name.to_owned(),
        speed,
    })
}

/// The reply marker's turn: absent, present and a token, or present and not a
/// token, which mangles the whole marker so it is [`Mark::Unknown`] with its
/// raw text instead of carrying a half-read turn into a correlation.
fn read_reply_mark(attrs: &str, raw: &str) -> Mark {
    match REPLY_TO.parsed::<TurnRef>(attrs) {
        Ok(to) => Mark::Reply { to },
        Err(()) => Mark::Unknown { raw: raw.into() },
    }
}
