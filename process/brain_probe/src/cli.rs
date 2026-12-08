//! The command line: the common flags, exactly one mode, and the flags of that
//! mode, each flag at most once, in any order.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use brain_codec::{TurnRef, Utterance, Wake};
use brain_link::{Lifetimes, RouteChannels, Routes};
use bus::{Publish, Urgency};

pub const USAGE: &str = "usage: brain_probe --url <URL> --token-file <PATH> --ident <IDENT> \
     --first-attach-ms <MS> [--ca-file <PATH>] <MODE>
  modes:
    --attach-only
    --say <TEXT> --route <NAME> --utterances <CHANNEL> --replies <CHANNEL> \
     [--wake <CHANNEL>] [--contract <CHANNEL>] --pod <NAME> --room <NAME> --turn <TOKEN> \
     --wait-ms <MS>
    --publish <CHANNEL> --text <BODY> --urgency <very-low|low|normal|high>";

/// Flags every mode takes.
const COMMON: &[&str] = &[
    "--url",
    "--token-file",
    "--ident",
    "--ca-file",
    "--first-attach-ms",
];
/// The flags only `--say` takes.
const SAY: &[&str] = &[
    "--route",
    "--utterances",
    "--replies",
    "--wake",
    "--contract",
    "--pod",
    "--room",
    "--turn",
    "--wait-ms",
];
/// The flags only `--publish` takes.
const PUBLISH: &[&str] = &["--text", "--urgency"];
/// The flags that choose a mode; `--attach-only` is the one that takes no
/// value.
const MODES: &[&str] = &["--attach-only", "--say", "--publish"];
const SWITCH: &str = "--attach-only";

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub common: Common,
    pub mode: Mode,
}

/// What every mode needs to attach.
#[derive(Debug, Clone, PartialEq)]
pub struct Common {
    /// The server's `ws://` or `wss://` URL for this remote.
    pub url: String,
    /// The bearer token's file, refused if any other account may write it.
    pub token_file: PathBuf,
    /// A build identifier for the server's logs.
    pub ident: String,
    /// PEM certificates to trust for `wss://`; `None` trusts the machine's
    /// trust store.
    pub ca_file: Option<PathBuf>,
    /// How long to wait for the first attachment, on the host's monotonic
    /// clock.
    pub first_attach: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// Attach, write the attached line, close.
    AttachOnly,
    /// Say one utterance on one route and wait for a reply to it that counts.
    Say(Box<Say>),
    /// One raw publish through the attachment.
    Publish(Publish),
}

/// `--say`'s one route and what is sent on it.
#[derive(Debug, Clone, PartialEq)]
pub struct Say {
    /// The route's name, the one entry of `routes`.
    pub route: String,
    pub routes: Routes,
    /// The wake nudge, sent ahead of the utterance when `--wake` is given.
    pub wake: Option<Wake>,
    pub utterance: Utterance,
    /// How long to wait, on the host's monotonic clock, for the replies
    /// channel to listen, for the first reply that counts after the utterance
    /// is sent, and for each reply that counts after a continued one.
    pub wait: Duration,
    /// The link's lifetimes: `wait`, default and most alike, compared with a
    /// difference of the bus server's and this host's wall clocks.
    pub lifetimes: Lifetimes,
}

/// The flags given, by name, each with its value; the switch has an empty
/// one.
struct Given(BTreeMap<&'static str, OsString>);

impl Given {
    fn take(&mut self, flag: &str) -> Option<OsString> {
        self.0.remove(flag)
    }

    /// The flag's value as text, refused if it is not UTF-8 or is empty.
    fn text(&mut self, flag: &str) -> Result<Option<String>, String> {
        let Some(value) = self.take(flag) else {
            return Ok(None);
        };
        let value = value
            .into_string()
            .map_err(|v| format!("{flag} {v:?} is not UTF-8"))?;
        if value.is_empty() {
            return Err(format!("{flag} is empty"));
        }
        Ok(Some(value))
    }

    fn required(&mut self, flag: &str) -> Result<String, String> {
        self.text(flag)?
            .ok_or_else(|| format!("{flag} is required"))
    }

    fn channel(&mut self, flag: &str) -> Result<Option<String>, String> {
        let Some(channel) = self.text(flag)? else {
            return Ok(None);
        };
        bus::check_channel(&channel).map_err(|e| format!("{flag}: {e}"))?;
        Ok(Some(channel))
    }

    fn required_channel(&mut self, flag: &str) -> Result<String, String> {
        self.channel(flag)?
            .ok_or_else(|| format!("{flag} is required"))
    }

    fn millis(&mut self, flag: &str) -> Result<Duration, String> {
        let value = self.required(flag)?;
        match value.parse::<u64>() {
            Ok(ms) if ms > 0 => Ok(Duration::from_millis(ms)),
            _ => Err(format!(
                "{flag} {value:?} is not a whole number of milliseconds above zero"
            )),
        }
    }
}

/// Read the flags out of the arguments, which the caller has already stripped
/// of the program name. `Err` says what was not understood.
///
/// Each flag but `--attach-only` takes the next word as its value, which must
/// not itself start with `--`; `--flag=value` is not a spelling this accepts.
/// A flag that belongs to a mode other than the one chosen is refused.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut given = scan(args)?;
    let chosen: Vec<&str> = MODES
        .iter()
        .copied()
        .filter(|mode| given.0.contains_key(mode))
        .collect();
    let (mode, own): (&str, &[&str]) = match chosen.as_slice() {
        [] => return Err("one of --attach-only, --say or --publish is required".to_owned()),
        [mode] => (
            mode,
            match *mode {
                "--say" => SAY,
                "--publish" => PUBLISH,
                _ => &[],
            },
        ),
        [first, second, ..] => {
            return Err(format!("{first} and {second} cannot be given together"));
        }
    };
    if let Some(stray) = given
        .0
        .keys()
        .find(|flag| !COMMON.contains(flag) && **flag != mode && !own.contains(flag))
    {
        return Err(format!("{stray} does not go with {mode}"));
    }

    let common = Common {
        url: given.required("--url")?,
        token_file: PathBuf::from(given.required("--token-file")?),
        ident: given.required("--ident")?,
        ca_file: given.text("--ca-file")?.map(PathBuf::from),
        first_attach: given.millis("--first-attach-ms")?,
    };
    let mode = match mode {
        "--attach-only" => Mode::AttachOnly,
        "--say" => Mode::Say(Box::new(say(&mut given)?)),
        _ => Mode::Publish(publish(&mut given)?),
    };
    Ok(Args { common, mode })
}

/// Every flag given, each once, with its value.
fn scan(args: &[OsString]) -> Result<Given, String> {
    let mut given = BTreeMap::new();
    let mut words = args.iter();
    // TODO(reuse-flag-scanning-loop-copied-from-flex-capture): this loop and
    // its refusal texts repeat flag_words' scan, with a flag of no value.
    while let Some(word) = words.next() {
        let flag = word
            .to_str()
            .and_then(|w| {
                COMMON
                    .iter()
                    .chain(SAY)
                    .chain(PUBLISH)
                    .chain(MODES)
                    .find(|known| **known == w)
            })
            .copied()
            .ok_or_else(|| format!("{word:?} is not a flag this understands"))?;
        if given.contains_key(flag) {
            return Err(format!("{flag} is given more than once"));
        }
        let value = if flag == SWITCH {
            OsString::new()
        } else {
            words
                .next()
                .filter(|v| !v.to_string_lossy().starts_with("--"))
                .ok_or_else(|| format!("{flag} needs a value"))?
                .clone()
        };
        given.insert(flag, value);
    }
    Ok(Given(given))
}

fn say(given: &mut Given) -> Result<Say, String> {
    let text = given.required("--say")?;
    let route = given.required("--route")?;
    let channels = RouteChannels {
        utterances: given.required_channel("--utterances")?,
        replies: given.required_channel("--replies")?,
        wake: given.channel("--wake")?,
        contract: given.channel("--contract")?,
        announcements: None,
    };
    let wakes = channels.wake.is_some();
    let routes =
        Routes::new(vec![(route.clone(), channels)], Vec::new()).map_err(|e| e.to_string())?;
    let pod = given.required("--pod")?;
    let room = given.required("--room")?;
    let token = given.required("--turn")?;
    let turn = TurnRef::new(&token).map_err(|e| format!("--turn {token:?}: {e}"))?;
    let utterance =
        Utterance::new(turn, pod.clone(), room, text).map_err(|e| format!("--say: {e}"))?;
    let wait = given.millis("--wait-ms")?;
    let lifetimes = Lifetimes::new(wait, wait).map_err(|e| format!("--wait-ms: {e}"))?;
    Ok(Say {
        route,
        routes,
        wake: wakes.then_some(Wake { pod }),
        utterance,
        wait,
        lifetimes,
    })
}

fn publish(given: &mut Given) -> Result<Publish, String> {
    let channel = given.required_channel("--publish")?;
    let text = given.required("--text")?;
    let urgency = given.required("--urgency")?;
    let urgency = match urgency.as_str() {
        "very-low" => Urgency::VeryLow,
        "low" => Urgency::Low,
        "normal" => Urgency::Normal,
        "high" => Urgency::High,
        _ => {
            return Err(format!(
                "--urgency {urgency:?} is not one of very-low, low, normal, high"
            ));
        }
    };
    Ok(Publish {
        channel,
        text,
        urgency,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    const COMMON_FLAGS: &str =
        "--url ws://127.0.0.1:1/ws --token-file tok --ident probe --first-attach-ms 2000";
    const SAY_FLAGS: &str = "--say hello --route pod --utterances brenn:pod.utterances \
         --replies brenn:pod.replies --pod pod0 --room kitchen --turn t1 --wait-ms 5000";
    const PUBLISH_FLAGS: &str = "--publish brenn:pod.replies --text hi --urgency low";

    fn parse_line(line: &str) -> Result<Args, String> {
        parse(&words(line))
    }

    fn with(mode: &str, extra: &str) -> String {
        format!("{COMMON_FLAGS} {mode} {extra}")
    }

    fn common() -> Common {
        Common {
            url: "ws://127.0.0.1:1/ws".to_owned(),
            token_file: PathBuf::from("tok"),
            ident: "probe".to_owned(),
            ca_file: None,
            first_attach: Duration::from_millis(2000),
        }
    }

    #[test]
    fn attach_only_takes_the_common_flags_in_any_order() {
        let want = Args {
            common: common(),
            mode: Mode::AttachOnly,
        };
        assert_eq!(parse_line(&with("--attach-only", "")), Ok(want.clone()));
        assert_eq!(
            parse_line(
                "--attach-only --first-attach-ms 2000 --ident probe --token-file tok \
                 --url ws://127.0.0.1:1/ws"
            ),
            Ok(want)
        );
        let with_ca = parse_line(&with("--attach-only", "--ca-file ca.pem")).unwrap();
        assert_eq!(with_ca.common.ca_file, Some(PathBuf::from("ca.pem")));
    }

    #[test]
    fn say_builds_its_route_and_its_utterance() {
        let args = parse_line(&format!("{COMMON_FLAGS} {SAY_FLAGS}")).unwrap();
        let Mode::Say(say) = args.mode else {
            panic!("not --say: {:?}", args.mode);
        };
        assert_eq!(say.route, "pod");
        let (name, channels) = say.routes.iter().next().unwrap();
        assert_eq!(name, "pod");
        assert_eq!(
            channels,
            &RouteChannels {
                utterances: "brenn:pod.utterances".to_owned(),
                replies: "brenn:pod.replies".to_owned(),
                wake: None,
                contract: None,
                announcements: None,
            }
        );
        assert_eq!(say.wake, None);
        assert_eq!(
            say.utterance,
            Utterance::new(TurnRef::new("t1").unwrap(), "pod0", "kitchen", "hello").unwrap()
        );
        assert_eq!(say.wait, Duration::from_millis(5000));

        let args = parse_line(&format!(
            "{COMMON_FLAGS} {SAY_FLAGS} --wake brenn:pod.wake --contract brenn:pod.help"
        ))
        .unwrap();
        let Mode::Say(say) = args.mode else {
            panic!("not --say");
        };
        let (_, channels) = say.routes.iter().next().unwrap();
        assert_eq!(channels.wake.as_deref(), Some("brenn:pod.wake"));
        assert_eq!(channels.contract.as_deref(), Some("brenn:pod.help"));
        assert_eq!(
            say.wake,
            Some(Wake {
                pod: "pod0".to_owned()
            })
        );
    }

    #[test]
    fn publish_reads_its_channel_text_and_urgency() {
        let args = parse_line(&format!("{COMMON_FLAGS} {PUBLISH_FLAGS}")).unwrap();
        assert_eq!(
            args.mode,
            Mode::Publish(Publish {
                channel: "brenn:pod.replies".to_owned(),
                text: "hi".to_owned(),
                urgency: Urgency::Low,
            })
        );
    }

    #[test]
    fn urgency_is_read_in_the_wire_spelling() {
        for (spelling, urgency) in [
            ("very-low", Urgency::VeryLow),
            ("low", Urgency::Low),
            ("normal", Urgency::Normal),
            ("high", Urgency::High),
        ] {
            let line = format!("{COMMON_FLAGS} {}", PUBLISH_FLAGS.replace("low", spelling));
            let Mode::Publish(publish) = parse_line(&line).unwrap().mode else {
                panic!("not --publish");
            };
            assert_eq!(publish.urgency, urgency, "{spelling}");
        }
        for spelling in ["Low", "very_low", "VeryLow", "urgent", "0"] {
            let line = format!("{COMMON_FLAGS} {}", PUBLISH_FLAGS.replace("low", spelling));
            assert_eq!(
                parse_line(&line).unwrap_err(),
                format!("--urgency {spelling:?} is not one of very-low, low, normal, high"),
                "{spelling}"
            );
        }
    }

    #[test]
    fn a_mode_is_required_and_only_one() {
        assert_eq!(
            parse_line(COMMON_FLAGS).unwrap_err(),
            "one of --attach-only, --say or --publish is required"
        );
        assert_eq!(
            parse_line(&with("--attach-only", PUBLISH_FLAGS)).unwrap_err(),
            "--attach-only and --publish cannot be given together"
        );
        assert_eq!(
            parse_line(&format!("{COMMON_FLAGS} {SAY_FLAGS} {PUBLISH_FLAGS}")).unwrap_err(),
            "--say and --publish cannot be given together"
        );
    }

    #[test]
    fn a_flag_of_another_mode_is_refused() {
        assert_eq!(
            parse_line(&with("--attach-only", "--route pod")).unwrap_err(),
            "--route does not go with --attach-only"
        );
        assert_eq!(
            parse_line(&format!("{COMMON_FLAGS} {SAY_FLAGS} --text hi")).unwrap_err(),
            "--text does not go with --say"
        );
        assert_eq!(
            parse_line(&format!("{COMMON_FLAGS} {PUBLISH_FLAGS} --wait-ms 10")).unwrap_err(),
            "--wait-ms does not go with --publish"
        );
    }

    #[test]
    fn each_required_flag_is_required() {
        let full = format!("{COMMON_FLAGS} {SAY_FLAGS}");
        for flag in [
            "--url",
            "--token-file",
            "--ident",
            "--first-attach-ms",
            "--route",
            "--utterances",
            "--replies",
            "--pod",
            "--room",
            "--turn",
            "--wait-ms",
        ] {
            let mut w = words(&full);
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            assert_eq!(parse(&w).unwrap_err(), format!("{flag} is required"));
        }
        let full = format!("{COMMON_FLAGS} {PUBLISH_FLAGS}");
        for flag in ["--text", "--urgency"] {
            let mut w = words(&full);
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            assert_eq!(parse(&w).unwrap_err(), format!("{flag} is required"));
        }
    }

    #[test]
    fn no_flag_is_repeated_and_each_needs_a_value() {
        assert_eq!(
            parse_line(&with("--attach-only", "--ident again")).unwrap_err(),
            "--ident is given more than once"
        );
        assert_eq!(
            parse_line(&with("--attach-only", "--attach-only")).unwrap_err(),
            "--attach-only is given more than once"
        );
        assert_eq!(
            parse_line(&with("--attach-only", "--ca-file")).unwrap_err(),
            "--ca-file needs a value"
        );
        assert_eq!(
            parse_line(&with("--say", "--route pod")).unwrap_err(),
            "--say needs a value"
        );
        assert_eq!(
            parse_line(&with("--attach-only", "--bogus 1")).unwrap_err(),
            "\"--bogus\" is not a flag this understands"
        );
        assert_eq!(
            parse_line(&with("--attach-only", "stray")).unwrap_err(),
            "\"stray\" is not a flag this understands"
        );
    }

    #[test]
    fn an_empty_channel_is_refused_at_the_flag() {
        for flag in ["--utterances", "--replies", "--wake", "--contract"] {
            let mut w = words(&format!(
                "{COMMON_FLAGS} {SAY_FLAGS} --wake brenn:pod.wake --contract brenn:pod.help"
            ));
            let at = w.iter().position(|x| x == flag).unwrap();
            w[at + 1] = OsString::new();
            assert_eq!(parse(&w).unwrap_err(), format!("{flag} is empty"));
        }
        let mut w = words(&format!("{COMMON_FLAGS} {PUBLISH_FLAGS}"));
        let at = w.iter().position(|x| x == "--publish").unwrap();
        w[at + 1] = OsString::new();
        assert_eq!(parse(&w).unwrap_err(), "--publish is empty");
    }

    #[test]
    fn a_malformed_channel_is_refused_at_the_flag() {
        for (flag, channel, rule) in [
            ("--utterances", "pod.utterances", "has no scheme"),
            ("--replies", "local:x", "is a local: channel"),
            ("--wake", "brenn:", "names nothing after its scheme"),
            ("--contract", ":help", "has an empty scheme"),
            ("--publish", "Brenn:x", "has scheme \"Brenn\""),
        ] {
            let mode = if flag == "--publish" {
                PUBLISH_FLAGS
            } else {
                SAY_FLAGS
            };
            let mut w = words(&format!("{COMMON_FLAGS} {mode}"));
            match w.iter().position(|x| x == flag) {
                Some(at) => w[at + 1] = OsString::from(channel),
                None => w.extend([OsString::from(flag), OsString::from(channel)]),
            }
            let error = parse(&w).unwrap_err();
            assert!(
                error.starts_with(&format!("{flag}: channel {channel:?} {rule}")),
                "{flag} {channel}: {error}"
            );
        }
    }

    #[test]
    fn one_channel_named_twice_on_the_route_is_refused() {
        let line = format!("{COMMON_FLAGS} {SAY_FLAGS} --wake brenn:pod.replies");
        let error = parse_line(&line).unwrap_err();
        assert!(
            error.contains("brenn:pod.replies")
                && error.contains("replies")
                && error.contains("wake"),
            "{error}"
        );
    }

    #[test]
    fn a_turn_an_utterance_text_or_a_wait_that_is_not_valid_is_refused() {
        let full = format!("{COMMON_FLAGS} {SAY_FLAGS}");
        let error = parse_line(&full.replace("--turn t1", "--turn a/b")).unwrap_err();
        assert!(error.starts_with("--turn \"a/b\": "), "{error}");
        let mut w = words(&full);
        let at = w.iter().position(|x| x == "--say").unwrap();
        w[at + 1] = OsString::from("   ");
        let error = parse(&w).unwrap_err();
        assert!(error.starts_with("--say: "), "{error}");
        for ms in ["0", "-1", "1.5", "soon"] {
            assert_eq!(
                parse_line(&full.replace("--wait-ms 5000", &format!("--wait-ms {ms}")))
                    .unwrap_err(),
                format!("--wait-ms {ms:?} is not a whole number of milliseconds above zero")
            );
        }
        assert_eq!(
            parse_line(&with("--attach-only", "").replace("2000", "0")).unwrap_err(),
            "--first-attach-ms \"0\" is not a whole number of milliseconds above zero"
        );
    }
}
