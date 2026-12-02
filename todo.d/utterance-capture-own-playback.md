Utterance capture knows nothing of what its own source is playing: speech heard over the source's own playback, or shortly after it, opens and extends utterances like any other. The rules need a statement of when playback was audible, on the clock of the stream listened on: the reference's block messages that `//process/aec_beams_pipeline` says (`Said::Reference`, one per block of the captured reference, active or not, on the capture's clock). Done when `//sansio/utterance_capture` takes that statement, each rule below is built or stated as dropped with its reason, and tests hold them.

The legacy listener's tests held the following:

- Under its mute mode, speech over the reply and its tail was scored as silence and opened no utterance; one chunk past the tail it did.
- Under its mute mode, an utterance in progress when a reply started was released and carved, marked as overlapped.
- Speech that the source's own voice overlapped was not a follow-up inside a listen window, and was not reported as heard.
- A reply starting closed an open listen window, with its line; a reply that answered the turn a window was spent on took it silently.
- Speech resuming over the source's own playback was not reported as heard.
