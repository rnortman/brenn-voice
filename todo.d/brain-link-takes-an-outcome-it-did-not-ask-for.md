`//sansio/brain_link` keeps no table of the publishes it has asked for, so
`Link::published` takes any outcome whose purpose names a route and channel
its table holds as the answer to an ask it made: an utterance's outcome
naming a turn the link never published for is said `sent` or `send_failed`
like any other, and an outcome handed back twice is taken twice. A live
process that hands the wrong outcome is told nothing. Two consequences in
`//process/turn_front_end`'s `replay`: a replay whose pipeline is built
under a tag other than its record's is not refused and ends whole, its
record differing from the run's from the first minted token on; and a
replay under a changed configuration, handed the recorded outcome of a
publish the changed pipeline never made, is not refused at that input
either. Where the knowledge of what is in flight belongs (the link, the
turn ledger or the pipeline between them) is not decided. Done when an
outcome for which no publish with that purpose is outstanding is refused
through `turn_pipeline::Pipeline::take`, saying nothing and changing
nothing, with a test of an utterance's outcome for a turn never published
for, of an outcome handed back twice and of a wake's outcome never asked
for; and when the turn replay's test under another tag holds that the
replay ends refused at the first publish's outcome. Closing it also rewrites
the **The tag** paragraph of `replay`'s documentation, which states today's
behaviour: that a replay under another tag, or one handed the outcome of a
publish its pipeline did not make, is not refused. The entry
`replay-stops-at-moved-announcement` asks the other way of the same replay
for a recorded end of an announcement's play its pipeline does not have in
progress: that it be taken and the replay carry on, the live refusal
unchanged. A replay under settings that move a publish as well as an
announcement meets both, so what a replay under changed settings does with
a recorded input its pipeline did not cause is one question for the two.
