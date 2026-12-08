//! What `AUDIO_MGR_OP_ALL` says each capture channel of the reSpeaker Flex's
//! six-channel USB image, and of Pollen's Reachy Mini six-channel USB image,
//! carries, and the routing that puts given roles on them. On both images slot
//! 0 and slot 3 were measured to decide channels 0 and 1.
//!
//! With packing off (`AUDIO_MGR_OP_PACKED` reading 0, 0), channel 0 is decided
//! by slot 0 (`AUDIO_MGR_OP_L_PK0`) and channel 1 by slot 3
//! (`AUDIO_MGR_OP_R_PK0`). [`routing_for`] works a routing out from the roles
//! of channels 0 and 1 only; roles given for channels 2 to 5 are not read, and
//! the slots that do not decide channel 0 or 1 are kept as the board holds
//! them. It takes the packing as read and refuses unless it is
//! [`PACKING_OFF`]. [`decided_pairs`] makes its refusals that depend on the
//! roles alone, so a reader of roles can make them before any board is read.
//!
//! A role belongs to the source a slot routes, not to the channel:
//! [`source_role`] knows three (category, source) pairs, and every other pair
//! has no role; [`role_source`] gives the pair of each of those three roles.

use std::fmt;

use audio_input::ChannelRole;
use xvf3800_ctrl::{AUDIO_MGR_OP_PACKED_LABEL, OP_ALL_SLOTS, OpSlot};

use crate::{OpAll, PACKING_OFF, Packing, bytes};

/// The capture channels a slot of `AUDIO_MGR_OP_ALL` decides, each with the
/// index of its slot in [`OP_ALL_SLOTS`]: channel 0 by slot 0
/// (`AUDIO_MGR_OP_L_PK0`), channel 1 by slot 3 (`AUDIO_MGR_OP_R_PK0`), with
/// packing off.
pub const DECIDED: [(usize, usize); 2] = [(0, 0), (1, 3)];

/// The (category, source) pairs whose content is known, each with its role:
/// (8, 0) is the chip's conference beam, `beam0`; (7, 3) its
/// speech-recognition beam, `beam1`; (12, 0) the reference passed to its echo
/// canceller: the stream played to the board's USB playback interface, after
/// both `PCM Playback Volume` controls.
const ROLES: [((u8, u8), ChannelRole); 3] = [
    ((8, 0), ChannelRole::Beam { index: 0 }),
    ((7, 3), ChannelRole::Beam { index: 1 }),
    ((12, 0), ChannelRole::PlaybackReference),
];

/// The role of a (category, source) pair, for the pairs whose content is
/// known: (8, 0) `beam0`, (7, 3) `beam1`, (12, 0) `reference`.
pub fn source_role(category: u8, source: u8) -> Option<ChannelRole> {
    ROLES
        .iter()
        .find(|(pair, _)| *pair == (category, source))
        .map(|&(_, role)| role)
}

/// The (category, source) pair that carries `role`, for the three roles
/// [`source_role`] knows; `None` for every other role.
pub fn role_source(role: ChannelRole) -> Option<(u8, u8)> {
    ROLES
        .iter()
        .find(|(_, r)| *r == role)
        .map(|&(pair, _)| pair)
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
/// nothing of packing; [`routing_for`] does.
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

/// Why [`routing_for`] could work out no routing for a set of roles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleError {
    /// Packing is on, on either side: what a slot decides is then not known.
    Packed { packing: Packing },
    /// The roles given are fewer than the channels the routing decides.
    NoChannel { channel: usize, given: usize },
    /// The role given for the channel is carried by no pair the routing can
    /// put on it.
    Unroutable {
        channel: usize,
        slot: &'static str,
        given: ChannelRole,
    },
}

impl fmt::Display for RoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Packed { packing } => write!(
                f,
                "{AUDIO_MGR_OP_PACKED_LABEL} reads {}: with packing on, what a channel carries \
                 is not known, so no routing can be worked out",
                bytes(packing)
            ),
            Self::NoChannel { channel, given } => write!(
                f,
                "roles were given for {given} channel(s); the routing decides channel {channel}"
            ),
            Self::Unroutable {
                channel,
                slot,
                given,
            } => {
                write!(f, "channel {channel}: {slot} can be routed to carry ")?;
                for (i, (_, role)) in ROLES.iter().enumerate() {
                    let sep = match i {
                        0 => "",
                        i if i + 1 == ROLES.len() => " or ",
                        _ => ", ",
                    };
                    write!(f, "{sep}{role}")?;
                }
                write!(f, "; the role given is {given}")
            }
        }
    }
}

impl std::error::Error for RoleError {}

/// The (category, source) pair that carries the role given for each channel
/// of [`DECIDED`], in that order: what the roles alone decide, with no board
/// read. Refuses, channel by channel, a channel with no role given and a role
/// [`role_source`] has no pair for. Roles for channels 2 to 5 are not read.
pub fn decided_pairs(roles: &[ChannelRole]) -> Result<[(u8, u8); 2], RoleError> {
    let mut pairs = [(0, 0); 2];
    for (pair, (channel, index)) in pairs.iter_mut().zip(DECIDED) {
        let given = *roles.get(channel).ok_or(RoleError::NoChannel {
            channel,
            given: roles.len(),
        })?;
        *pair = role_source(given).ok_or(RoleError::Unroutable {
            channel,
            slot: OP_ALL_SLOTS[index].name,
            given,
        })?;
    }
    Ok(pairs)
}

/// The routing that puts `roles[0]` on channel 0 and `roles[1]` on channel 1,
/// with every other slot as `held` has it. `held` and `packing` are the
/// routing and the packing read from the board.
///
/// Refuses, before anything else, unless `packing` is [`PACKING_OFF`]; then
/// as [`decided_pairs`] does. `held` is not validated: a pair outside the
/// vendor's range in a slot kept comes out in the routing returned.
pub fn routing_for(
    held: &OpAll,
    packing: &Packing,
    roles: &[ChannelRole],
) -> Result<OpAll, RoleError> {
    if *packing != PACKING_OFF {
        return Err(RoleError::Packed { packing: *packing });
    }
    let mut wanted = *held;
    for ((category, source), (_, index)) in decided_pairs(roles)?.into_iter().zip(DECIDED) {
        wanted[2 * index] = category;
        wanted[2 * index + 1] = source;
    }
    Ok(wanted)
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
    fn role_source_is_source_role_read_the_other_way() {
        for category in 0..=crate::MAX_CATEGORY {
            for source in 0..=crate::MAX_SOURCE {
                if let Some(role) = source_role(category, source) {
                    assert_eq!(role_source(role), Some((category, source)), "{role}");
                }
            }
        }
        for role in roles("beam0,beam1,reference") {
            let (category, source) = role_source(role).expect("a pair");
            assert_eq!(source_role(category, source), Some(role));
        }
        for role in roles("mic0,mic3,beam2") {
            assert_eq!(role_source(role), None, "{role}");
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
    fn the_routing_wanted_is_the_routing_held_when_the_roles_agree() {
        assert_eq!(
            routing_for(
                &AS_FOUND,
                &PACKING_OFF,
                &roles("beam0,beam1,mic0,mic1,mic2,mic3")
            ),
            Ok(AS_FOUND)
        );
        assert_eq!(
            routing_for(
                &REFERENCE_ON_CHANNEL_0,
                &PACKING_OFF,
                &roles("reference,beam1,mic0,mic1,mic2,mic3")
            ),
            Ok(REFERENCE_ON_CHANNEL_0)
        );
    }

    #[test]
    fn the_roles_given_replace_slots_0_and_3() {
        assert_eq!(
            routing_for(
                &AS_FOUND,
                &PACKING_OFF,
                &roles("reference,beam1,mic0,mic1,mic2,mic3")
            ),
            Ok([12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3])
        );
        assert_eq!(
            routing_for(
                &AS_FOUND,
                &PACKING_OFF,
                &roles("beam1,reference,mic0,mic1,mic2,mic3")
            ),
            Ok([7, 3, 1, 0, 1, 2, 12, 0, 1, 1, 1, 3])
        );
        let mut unknown = AS_FOUND;
        unknown[0] = 0;
        unknown[6] = 1;
        unknown[7] = 0;
        assert_eq!(
            routing_for(&unknown, &PACKING_OFF, &roles("beam0,beam1")),
            Ok(AS_FOUND)
        );
    }

    #[test]
    fn slots_1_2_4_and_5_come_out_as_held() {
        let held = [8, 0, 13, 9, 0, 0, 7, 3, 255, 6, 4, 4];
        assert_eq!(
            routing_for(&held, &PACKING_OFF, &roles("reference,beam0")),
            Ok([12, 0, 13, 9, 0, 0, 8, 0, 255, 6, 4, 4])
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
                    routing_for(&op_all, &packing, &roles(given)),
                    Err(RoleError::Packed { packing }),
                    "{packing:?} {given}"
                );
            }
        }
        assert_eq!(
            RoleError::Packed { packing: [0, 1] }.to_string(),
            "AUDIO_MGR_OP_PACKED (resid 35 cmd 13) reads 0,1: with packing on, what a channel \
             carries is not known, so no routing can be worked out"
        );
    }

    #[test]
    fn a_role_with_no_pair_is_unroutable_on_either_channel() {
        let err = routing_for(
            &AS_FOUND,
            &PACKING_OFF,
            &roles("mic0,beam1,mic0,mic1,mic2,mic3"),
        )
        .expect_err("no pair carries a raw microphone");
        assert_eq!(
            err,
            RoleError::Unroutable {
                channel: 0,
                slot: "AUDIO_MGR_OP_L_PK0",
                given: ChannelRole::Microphone { index: 0 },
            }
        );
        assert_eq!(
            err.to_string(),
            "channel 0: AUDIO_MGR_OP_L_PK0 can be routed to carry beam0, beam1 or reference; \
             the role given is mic0"
        );

        let err = routing_for(&AS_FOUND, &PACKING_OFF, &roles("beam0,beam2"))
            .expect_err("no pair carries a third beam");
        assert_eq!(
            err,
            RoleError::Unroutable {
                channel: 1,
                slot: "AUDIO_MGR_OP_R_PK0",
                given: ChannelRole::Beam { index: 2 },
            }
        );
        assert_eq!(
            err.to_string(),
            "channel 1: AUDIO_MGR_OP_R_PK0 can be routed to carry beam0, beam1 or reference; \
             the role given is beam2"
        );
    }

    #[test]
    fn the_roles_alone_decide_the_pairs_of_channels_0_and_1() {
        assert_eq!(
            decided_pairs(&roles("reference,beam1,mic0,mic1,mic2,mic3")),
            Ok([(12, 0), (7, 3)])
        );
        assert_eq!(decided_pairs(&roles("beam1,beam0")), Ok([(7, 3), (8, 0)]));
        for given in ["mic0,beam1", "beam0,beam2", "beam0", ""] {
            let given = if given.is_empty() {
                Vec::new()
            } else {
                roles(given)
            };
            assert_eq!(
                decided_pairs(&given).map(|_| ()),
                routing_for(&AS_FOUND, &PACKING_OFF, &given).map(|_| ()),
                "{given:?}"
            );
            assert!(decided_pairs(&given).is_err(), "{given:?}");
        }
    }

    #[test]
    fn fewer_than_two_roles_are_refused() {
        assert_eq!(
            routing_for(&AS_FOUND, &PACKING_OFF, &[]),
            Err(RoleError::NoChannel {
                channel: 0,
                given: 0
            })
        );
        let err = routing_for(&AS_FOUND, &PACKING_OFF, &roles("beam0"))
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
            routing_for(&AS_FOUND, &PACKING_OFF, &roles("beam0,beam1")),
            Ok(AS_FOUND)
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
                routing_for(&AS_FOUND, &PACKING_OFF, &roles(given)),
                Ok(AS_FOUND),
                "{given}"
            );
        }
        let mut other_slots = AS_FOUND;
        for i in [2, 3, 4, 5, 8, 9, 10, 11] {
            other_slots[i] = 0;
        }
        assert_eq!(
            routing_for(
                &other_slots,
                &PACKING_OFF,
                &roles("beam0,beam1,mic0,mic1,mic2,mic3")
            ),
            Ok(other_slots)
        );
    }
}
