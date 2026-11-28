//! What `AUDIO_MGR_OP_ALL` says each capture channel of the reSpeaker Flex's
//! six-channel USB image carries.
//!
//! Two channels are decided by the routing, as measured: channel 0 by slot 0
//! (`AUDIO_MGR_OP_L_PK0`) and channel 1 by slot 3 (`AUDIO_MGR_OP_R_PK0`). What
//! decides channels 2 to 5 is not established, so [`check_roles`] compares
//! channels 0 and 1 only, and roles given for the others are taken on trust.
//!
//! The map was measured with packing off, `AUDIO_MGR_OP_PACKED` reading 0, 0,
//! and is known only then: with packing on, the other four slots are further
//! sources of a side and what every channel carries is not known.
//! [`check_roles`] takes the packing as read and refuses unless it is
//! [`PACKING_OFF`].
//!
//! A role belongs to the source a slot routes, not to the channel:
//! [`source_role`] knows three (category, source) pairs, and every other pair
//! has no role.

use std::fmt;

use audio_input::ChannelRole;
use xvf3800_ctrl::{AUDIO_MGR_OP_PACKED_LABEL, OP_ALL_SLOTS, OpSlot};

use crate::{OpAll, PACKING_OFF, Packing, bytes};

/// The capture channels a slot of `AUDIO_MGR_OP_ALL` decides, each with the
/// index of its slot in [`OP_ALL_SLOTS`]: channel 0 by slot 0
/// (`AUDIO_MGR_OP_L_PK0`), channel 1 by slot 3 (`AUDIO_MGR_OP_R_PK0`).
/// Measured with packing off (`AUDIO_MGR_OP_PACKED` reading 0, 0), and known
/// only then.
pub const DECIDED: [(usize, usize); 2] = [(0, 0), (1, 3)];

/// The role of a (category, source) pair, for the pairs whose content is
/// known: (8, 0) is the chip's conference beam, `beam0`; (7, 3) its
/// speech-recognition beam, `beam1`; (12, 0) the reference passed to its echo
/// canceller, the stream played to the board.
///
/// (12, 0) is measured to carry the stream played to the board's USB playback
/// interface, after both `PCM Playback Volume` controls. Band-limited noise at
/// −20 dBFS RMS played to it, with both controls at 40 of 60, was found in
/// capture channels 2 to 5 by correlation with the played signal, and those
/// channels' levels rose too little to pass the level test (more than 3.0 dB
/// in all four channels in three plays in a row). With both controls raised to
/// 44 of 60 the level test passed: the reference read about −52.5 dBFS RMS and
/// those channels' ten-second levels during a play were −65.9 to −67.5 dBFS,
/// 3.6 to 5.6 dB above the intervals around it.
///
/// TODO(flex-usb-playback-acoustic-path-not-established): whether the stream
/// reaches the microphones through the air is not established. Neither a
/// level nor a correlation tells sound in the room from a signal path inside
/// the board.
pub fn source_role(category: u8, source: u8) -> Option<ChannelRole> {
    match (category, source) {
        (8, 0) => Some(ChannelRole::Beam { index: 0 }),
        (7, 3) => Some(ChannelRole::Beam { index: 1 }),
        (12, 0) => Some(ChannelRole::PlaybackReference),
        _ => None,
    }
}

/// A capture channel the routing decides, and what the routing puts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decided {
    /// The capture channel.
    pub channel: usize,
    /// The slot of `AUDIO_MGR_OP_ALL` that decides it.
    pub slot: OpSlot,
    /// The slot's category.
    pub category: u8,
    /// The slot's source within the category.
    pub source: u8,
    /// The pair's role, if [`source_role`] knows it.
    pub role: Option<ChannelRole>,
}

/// What `op_all` puts on each channel of [`DECIDED`], in that order. Says
/// nothing of packing; [`check_roles`] does.
pub fn decided(op_all: &OpAll) -> [Decided; 2] {
    DECIDED.map(|(channel, index)| {
        let (category, source) = (op_all[2 * index], op_all[2 * index + 1]);
        Decided {
            channel,
            slot: OP_ALL_SLOTS[index],
            category,
            source,
            role: source_role(category, source),
        }
    })
}

/// Why [`check_roles`] refused a set of roles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleError {
    /// Packing is on, on either side: what a slot decides is then not known.
    Packed { packing: Packing },
    /// The roles given are fewer than the channels the routing decides.
    NoChannel { channel: usize, given: usize },
    /// The routing puts a pair on the channel that has no known role.
    NoRole {
        channel: usize,
        slot: &'static str,
        category: u8,
        source: u8,
    },
    /// The routing's role for the channel is not the one given.
    Mismatch {
        channel: usize,
        slot: &'static str,
        category: u8,
        source: u8,
        routed: ChannelRole,
        given: ChannelRole,
    },
}

impl fmt::Display for RoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Packed { packing } => write!(
                f,
                "{AUDIO_MGR_OP_PACKED_LABEL} reads {}: with packing on, what a channel carries \
                 is not known, so no role can be checked",
                bytes(packing)
            ),
            Self::NoChannel { channel, given } => write!(
                f,
                "roles were given for {given} channel(s); the routing decides channel {channel}"
            ),
            Self::NoRole {
                channel,
                slot,
                category,
                source,
            } => write!(
                f,
                "channel {channel}: {slot} routes category {category} source {source}, whose \
                 content is not known, so no role can be checked"
            ),
            Self::Mismatch {
                channel,
                slot,
                category,
                source,
                routed,
                given,
            } => write!(
                f,
                "channel {channel}: {slot} routes category {category} source {source}, which is \
                 {routed}; the role given is {given}"
            ),
        }
    }
}

impl std::error::Error for RoleError {}

/// Check the roles given for a capture's channels, `roles[n]` for channel
/// `n`, against `op_all` and the packing read from the board.
///
/// Refuses, before comparing anything, unless `packing` is [`PACKING_OFF`].
/// Then, for each channel of [`DECIDED`] in order, refuses a channel with no
/// role given, a routed pair with no known role, and a role that is not the
/// routed pair's. Channels 2 to 5 are not compared.
pub fn check_roles(
    op_all: &OpAll,
    packing: &Packing,
    roles: &[ChannelRole],
) -> Result<(), RoleError> {
    if *packing != PACKING_OFF {
        return Err(RoleError::Packed { packing: *packing });
    }
    for d in decided(op_all) {
        let given = *roles.get(d.channel).ok_or(RoleError::NoChannel {
            channel: d.channel,
            given: roles.len(),
        })?;
        let routed = d.role.ok_or(RoleError::NoRole {
            channel: d.channel,
            slot: d.slot.name,
            category: d.category,
            source: d.source,
        })?;
        if routed != given {
            return Err(RoleError::Mismatch {
                channel: d.channel,
                slot: d.slot.name,
                category: d.category,
                source: d.source,
                routed,
                given,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AS_FOUND: OpAll = [8, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3];
    const REFERENCE_ON_CHANNEL_0: OpAll = [12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3];

    fn roles(text: &str) -> Vec<ChannelRole> {
        text.split(',')
            .map(|r| r.parse().expect("a role"))
            .collect()
    }

    #[test]
    fn three_pairs_have_a_role_and_no_other_does() {
        assert_eq!(source_role(8, 0), Some(ChannelRole::Beam { index: 0 }));
        assert_eq!(source_role(7, 3), Some(ChannelRole::Beam { index: 1 }));
        assert_eq!(source_role(12, 0), Some(ChannelRole::PlaybackReference));
        let mut known = 0;
        for category in 0..=crate::MAX_CATEGORY {
            for source in 0..=crate::MAX_SOURCE {
                known += usize::from(source_role(category, source).is_some());
            }
        }
        assert_eq!(known, 3);
        for (category, source) in [(0, 0), (1, 0), (1, 3), (5, 0), (4, 0), (10, 0), (10, 1)] {
            assert_eq!(
                source_role(category, source),
                None,
                "({category}, {source})"
            );
        }
    }

    #[test]
    fn the_routing_as_found_puts_the_two_beams_on_channels_0_and_1() {
        let [zero, one] = decided(&AS_FOUND);
        assert_eq!(
            zero,
            Decided {
                channel: 0,
                slot: OP_ALL_SLOTS[0],
                category: 8,
                source: 0,
                role: Some(ChannelRole::Beam { index: 0 }),
            }
        );
        assert_eq!(zero.slot.name, "AUDIO_MGR_OP_L_PK0");
        assert_eq!(
            one,
            Decided {
                channel: 1,
                slot: OP_ALL_SLOTS[3],
                category: 7,
                source: 3,
                role: Some(ChannelRole::Beam { index: 1 }),
            }
        );
        assert_eq!(one.slot.name, "AUDIO_MGR_OP_R_PK0");
    }

    #[test]
    fn the_reference_routing_puts_the_reference_on_channel_0() {
        let [zero, one] = decided(&REFERENCE_ON_CHANNEL_0);
        assert_eq!((zero.category, zero.source), (12, 0));
        assert_eq!(zero.role, Some(ChannelRole::PlaybackReference));
        assert_eq!(one.role, Some(ChannelRole::Beam { index: 1 }));
    }

    #[test]
    fn matching_roles_pass_with_packing_off() {
        assert_eq!(
            check_roles(
                &AS_FOUND,
                &PACKING_OFF,
                &roles("beam0,beam1,mic0,mic1,mic2,mic3")
            ),
            Ok(())
        );
        assert_eq!(
            check_roles(
                &REFERENCE_ON_CHANNEL_0,
                &PACKING_OFF,
                &roles("reference,beam1,mic0,mic1,mic2,mic3")
            ),
            Ok(())
        );
    }

    #[test]
    fn packing_on_either_side_is_refused_whatever_the_roles() {
        for packing in [[1, 0], [0, 1], [1, 1], [2, 0]] {
            for (op_all, given) in [
                (AS_FOUND, "beam0,beam1,mic0,mic1,mic2,mic3"),
                (
                    REFERENCE_ON_CHANNEL_0,
                    "reference,beam1,mic0,mic1,mic2,mic3",
                ),
                (AS_FOUND, "mic0"),
            ] {
                assert_eq!(
                    check_roles(&op_all, &packing, &roles(given)),
                    Err(RoleError::Packed { packing }),
                    "{packing:?} {given}"
                );
            }
        }
        assert_eq!(
            RoleError::Packed { packing: [0, 1] }.to_string(),
            "AUDIO_MGR_OP_PACKED (resid 35 cmd 13) reads 0,1: with packing on, what a channel \
             carries is not known, so no role can be checked"
        );
    }

    #[test]
    fn a_role_the_routing_disagrees_with_is_refused_on_either_channel() {
        let err = check_roles(
            &AS_FOUND,
            &PACKING_OFF,
            &roles("reference,beam1,mic0,mic1,mic2,mic3"),
        )
        .expect_err("channel 0 is the conference beam");
        assert_eq!(
            err,
            RoleError::Mismatch {
                channel: 0,
                slot: "AUDIO_MGR_OP_L_PK0",
                category: 8,
                source: 0,
                routed: ChannelRole::Beam { index: 0 },
                given: ChannelRole::PlaybackReference,
            }
        );
        assert_eq!(
            err.to_string(),
            "channel 0: AUDIO_MGR_OP_L_PK0 routes category 8 source 0, which is beam0; \
             the role given is reference"
        );

        let err = check_roles(
            &REFERENCE_ON_CHANNEL_0,
            &PACKING_OFF,
            &roles("reference,beam0,mic0,mic1,mic2,mic3"),
        )
        .expect_err("channel 1 is the speech-recognition beam");
        assert_eq!(
            err,
            RoleError::Mismatch {
                channel: 1,
                slot: "AUDIO_MGR_OP_R_PK0",
                category: 7,
                source: 3,
                routed: ChannelRole::Beam { index: 1 },
                given: ChannelRole::Beam { index: 0 },
            }
        );
    }

    #[test]
    fn a_routed_pair_with_no_role_is_refused() {
        let mut op_all = AS_FOUND;
        op_all[6] = 1;
        op_all[7] = 0;
        let err = check_roles(
            &op_all,
            &PACKING_OFF,
            &roles("beam0,mic0,mic0,mic1,mic2,mic3"),
        )
        .expect_err("a raw microphone on channel 1");
        assert_eq!(
            err,
            RoleError::NoRole {
                channel: 1,
                slot: "AUDIO_MGR_OP_R_PK0",
                category: 1,
                source: 0,
            }
        );
        assert_eq!(
            err.to_string(),
            "channel 1: AUDIO_MGR_OP_R_PK0 routes category 1 source 0, whose content is not \
             known, so no role can be checked"
        );

        let mut silent = AS_FOUND;
        silent[0] = 0;
        assert!(matches!(
            check_roles(
                &silent,
                &PACKING_OFF,
                &roles("beam0,beam1,mic0,mic1,mic2,mic3")
            ),
            Err(RoleError::NoRole { channel: 0, .. })
        ));
    }

    #[test]
    fn fewer_than_two_roles_are_refused() {
        assert_eq!(
            check_roles(&AS_FOUND, &PACKING_OFF, &[]),
            Err(RoleError::NoChannel {
                channel: 0,
                given: 0
            })
        );
        let err = check_roles(&AS_FOUND, &PACKING_OFF, &roles("beam0"))
            .expect_err("no role for channel 1");
        assert_eq!(
            err,
            RoleError::NoChannel {
                channel: 1,
                given: 1
            }
        );
        assert_eq!(
            err.to_string(),
            "roles were given for 1 channel(s); the routing decides channel 1"
        );
        assert_eq!(
            check_roles(&AS_FOUND, &PACKING_OFF, &roles("beam0,beam1")),
            Ok(())
        );
    }

    #[test]
    fn channels_2_to_5_are_not_compared() {
        for given in [
            "beam0,beam1,reference,reference,reference,reference",
            "beam0,beam1,beam0,beam1,mic7,mic9",
            "beam0,beam1,mic0",
        ] {
            assert_eq!(
                check_roles(&AS_FOUND, &PACKING_OFF, &roles(given)),
                Ok(()),
                "{given}"
            );
        }
        let mut other_slots = AS_FOUND;
        for i in [2, 3, 4, 5, 8, 9, 10, 11] {
            other_slots[i] = 0;
        }
        assert_eq!(
            check_roles(
                &other_slots,
                &PACKING_OFF,
                &roles("beam0,beam1,mic0,mic1,mic2,mic3")
            ),
            Ok(())
        );
    }
}
