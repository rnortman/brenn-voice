The wake policy has no mute rule: a claim made while the source's own playback is audible, or shortly after, is acted on like any other. The rule needs a statement of when playback was audible, on the claims' clock, and a decision on who owns the tail after it. The statement is the reference's block messages that `//process/aec_beams_pipeline` says (`Said::Reference`, one per block of the captured reference, active or not, on the capture's clock); the decision is not made. Done when `//sansio/wake_policy` takes that statement, drops a claim inside it with a reason of its own, and a test holds both.

The legacy listener's tests of its mute mode held the following, and each is kept or listed as dropped when the rule is built:

- A wake whose end falls while playback is audible, or within the tail after it, is discarded whole: nothing is armed and nothing is cut. One scoring chunk past the tail's end, a wake is acted on.
- A discarded wake is reported as an event of its own, with its score and where the wake ended, so that "the word did nothing during the reply" can be told from "it never fired". It moves no count of wakes.
- The tail runs from the capture position at the moment playback stops being audible, for a fixed length (400 ms as compiled in).
- Where the capture stream has no position yet when playback stops, the tail runs from the first position it gets.
- A tail not yet given a position is dropped by playback starting again or by a reconnect; a reconnect clears a running tail.
- The mute is a mode and is not the default; with it off, a wake over playback is acted on.

The same mode fed the endpointer silence over playback and its tail. That is not a rule about claims and is not this library's.
