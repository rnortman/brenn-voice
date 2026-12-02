//! `brain_probe`: attach to brenn's bus as a remote and run the brain link
//! over the attachment, by hand, against a real server.
//!
//! ```text
//! brain_probe --url <URL> --token-file <PATH> --ident <IDENT> --first-attach-ms <MS>
//!             [--ca-file <PATH>] <MODE>
//! ```
//!
//! The token file is read as owner-only and refused, before anything is
//! dialled, if any other account may read it. `--ca-file` names PEM
//! certificates to trust for `wss://`; absent, the machine's trust store is
//! trusted. `--first-attach-ms` bounds the wait for the first attachment.
//!
//! Modes, exactly one:
//!
//! - `--attach-only`: attach, write the `brenn_attached` line with the
//!   attachment's facts, close.
//! - `--say <TEXT>` with `--route`, `--utterances`, `--replies`, optional
//!   `--wake` and `--contract`, `--pod`, `--room`, `--turn <TOKEN>` and
//!   `--wait-ms`: run the brain link for the one route, pump until the
//!   replies channel is listening, send a wake if `--wake` is given and an
//!   utterance of `TEXT` for turn `TOKEN`, then pump and write every line
//!   until a reply that is not continued. Any reply on the replies channel
//!   counts, whatever turn it names: which turn a reply answers is in its
//!   line. `--wait-ms` bounds the wait for the channel to listen, for the
//!   first reply after the utterance is sent, and for each reply after a
//!   continued one; the contract document promises its whole seconds as the
//!   wait for a continuation. The wake and the utterance are sent back to
//!   back and each publish runs on its own thread, so the server may read
//!   the utterance first; no line says which it read first.
//! - `--publish <CHANNEL> --text <BODY> --urgency <U>`: one text publish
//!   through the attachment, as this remote, at `very-low`, `low`, `normal`
//!   or `high`; writes `brenn_attached` and then `published` with the
//!   channel. It stands in for a brain on a test server.
//!
//! Every channel flag is checked for a channel's shape, `<scheme>:<name>`
//! with a scheme other than `local`. Lines are written on stdout in the
//! envelope of `//io/event_lines`, through `//io/brain_lines` for what the
//! link says.
//!
//! Exit status 0 when the mode did what it says: attached, the final reply
//! read, or the publish accepted. 1 otherwise, with the reason on stderr: a
//! command line this does not understand, a refused token file, no
//! attachment, a failed utterance publish, a wait that ran out, the
//! attachment ending, or the stop signal (`SIGINT`, `SIGTERM`, `SIGHUP`),
//! which is said as such.
//!
//! Clocks: every wait is a duration on the host's monotonic clock. Nothing
//! here is handed a frame, a frame index or a stream key.

mod cli;

#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use brain_bus::{Budgets, Carrier};
use brain_codec::ContractTerms;
use brain_link::{Link, Outbound, Said};
use bus::{CallFailure, Publish, RecvFailure};
use bus_attachment::{AttachFailure, Attachment, Params};
use event_lines::Lines;
use secret_file::{Posture, Secret};
use serde::Serialize;

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const PROGRAM: &str = "brain_probe";
const STOPPED: &str = "stopped by the stop signal";
/// The longest one pump waits for an event; the deadlines are checked
/// between pumps.
const PUMP: Duration = Duration::from_millis(100);

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let stop = stop_signal::install();
    let code = run(
        &args,
        io::stdout().lock(),
        &mut io::stderr().lock(),
        &mut || stop.load(Ordering::SeqCst),
    );
    ExitCode::from(code)
}

/// Run what `args` asks for, writing lines on `out` and a failure or a
/// command line not understood on `err`; `interrupted` answers whether the
/// stop signal came. Returns the exit status.
fn run(
    args: &[OsString],
    out: impl Write,
    err: &mut impl Write,
    interrupted: &mut dyn FnMut() -> bool,
) -> u8 {
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(e) => {
            // Nothing is left to report a failed write of the usage on.
            let _ = writeln!(err, "{PROGRAM}: {e}\n{}", cli::USAGE);
            return EXIT_FAILED;
        }
    };
    let mut lines = Lines::new(PROGRAM, out);
    match probe(&args, &mut lines, interrupted) {
        Ok(()) => EXIT_OK,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: {e}");
            EXIT_FAILED
        }
    }
}

fn probe<W: Write>(
    args: &cli::Args,
    lines: &mut Lines<W>,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    let attachment = Arc::new(attach(&args.common, interrupted)?);
    let result = match &args.mode {
        cli::Mode::AttachOnly => {
            brain_lines::emit(lines, &Said::Attached(attachment.facts()));
            Ok(())
        }
        cli::Mode::Say(say) => self::say(say, &attachment, lines, interrupted),
        cli::Mode::Publish(publish) => self::publish(publish, &attachment, lines, interrupted),
    };
    attachment.close();
    result
}

fn attach(
    common: &cli::Common,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<Attachment, String> {
    let token = Secret::read(&common.token_file, "token file", Posture::OwnerOnly)
        .map_err(|e| e.to_string())?;
    let ca_pem = match &common.ca_file {
        None => None,
        Some(path) => Some(
            std::fs::read(path)
                .map_err(|e| format!("failed to read CA file {}: {e}", path.display()))?,
        ),
    };
    let params = Params {
        url: common.url.clone(),
        token,
        ident: common.ident.clone(),
        ca_pem,
        first_attach: common.first_attach,
    };
    Attachment::attach(params, interrupted).map_err(|failure| match failure {
        AttachFailure::Interrupted => STOPPED.to_owned(),
        other => format!("attaching to {}: {other}", common.url),
    })
}

/// The fields of the `published` line.
#[derive(Serialize)]
struct Published<'a> {
    channel: &'a str,
}

fn publish<W: Write>(
    publish: &Publish,
    attachment: &Attachment,
    lines: &mut Lines<W>,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    brain_lines::emit(lines, &Said::Attached(attachment.facts()));
    match attachment.publish(publish, Budgets::default().publish, interrupted) {
        Ok(()) => {
            lines.emit(
                "published",
                &Published {
                    channel: &publish.channel,
                },
            );
            Ok(())
        }
        Err(CallFailure::Interrupted) => Err(format!("{STOPPED}; the publish may have landed")),
        Err(failure) => Err(format!(
            "the publish on {} failed: {failure}; it {}",
            publish.channel,
            if failure.may_have_landed() {
                "may have landed"
            } else {
                "did not land"
            }
        )),
    }
}

fn say<W: Write>(
    say: &cli::Say,
    attachment: &Arc<Attachment>,
    lines: &mut Lines<W>,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    let terms = ContractTerms {
        poses: Vec::new(),
        motions: Vec::new(),
        continued_wait_s: say.wait.as_secs(),
        volume: None,
    };
    let replies = say
        .routes
        .iter()
        .next()
        .map(|(_, channels)| channels.replies.clone())
        .expect("a route table holds a route");
    let mut carrier = Carrier::new(
        Link::new(say.routes.clone(), &terms),
        Arc::clone(attachment),
        Budgets::default(),
    );
    let wait_ms = say.wait.as_millis();

    let deadline = Instant::now() + say.wait;
    'listening: loop {
        if Instant::now() >= deadline {
            return Err(format!("{replies} was not listening within {wait_ms} ms"));
        }
        for said in pump(&mut carrier, lines, interrupted)? {
            if matches!(&said, Said::Listening { channel, .. } if *channel == replies) {
                break 'listening;
            }
        }
    }

    // The route is the table's own, so neither send is refused.
    if let Some(wake) = &say.wake {
        carrier
            .send(&say.route, Outbound::Wake(wake))
            .expect("the probe's route is in its table");
    }
    carrier
        .send(&say.route, Outbound::Utterance(&say.utterance))
        .expect("the probe's route is in its table");

    let mut deadline = Instant::now() + say.wait;
    loop {
        if Instant::now() >= deadline {
            return Err(format!(
                "no reply that is not continued within {wait_ms} ms of the last"
            ));
        }
        for said in pump(&mut carrier, lines, interrupted)? {
            match said {
                Said::Reply { reply, .. } if reply.continued() => {
                    deadline = Instant::now() + say.wait;
                }
                Said::Reply { .. } => return Ok(()),
                Said::SendFailed { failure, .. } => {
                    return Err(format!("the utterance's publish failed: {failure}"));
                }
                _ => {}
            }
        }
    }
}

/// One pump, every `Said` written as its line and handed back.
fn pump<W: Write>(
    carrier: &mut Carrier,
    lines: &mut Lines<W>,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<Vec<Said>, String> {
    let mut said = Vec::new();
    let result = carrier.pump(PUMP, interrupted, &mut |s| said.push(s));
    for s in &said {
        brain_lines::emit(lines, s);
    }
    match result {
        Ok(()) => Ok(said),
        Err(RecvFailure::Interrupted) => Err(STOPPED.to_owned()),
        Err(RecvFailure::Ended(end)) => Err(format!("the attachment ended: {end}")),
    }
}
