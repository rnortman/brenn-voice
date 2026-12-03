A turn replay whose recording stops short (a read that fails, a series
refused, or a last file whose tail is corrupt) still hands, at its finish,
the recorded inputs up to the place reached and reads the rest of the turn
record. A refusal it meets there, the turn pipeline's or a record line that
cannot be read, is returned by the consumer's `finish` and then stated
nowhere: `aec_beams_front_end::replay_with` uses that result only of a walk
that reached the recording's end, because an input taken past the place
reached is expected of a recording that stopped short. The replay ends
naming the recording's fault alone, and why its own record stops early is
lost. Done when such a refusal is stated in `replay_ended`'s detail beside
the walk's, an input past the place reached still is not, and a test holds
both on a recording with a corrupt tail and a turn record with a broken
`turn_input` before the cut.
