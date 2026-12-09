- API: `//sansio/alert_policy`'s `Policy::take` answers a `Told` for every
  trouble it takes, with `not_raised: Option<NotRaised>`, where it answered
  a `Raise` only for a trouble raised; `Raise` is removed. `Kind` gains
  `FrontEnd` and `Capture` and `class()`, one of `Class::HeldDown`,
  `OncePerRun` and `Always`; `Trouble` gains `FrontEndDropped` and
  `CaptureGaps`. A first `Trouble::BusDetached` is told, titled
  `the bus was lost`, as `NotRaised::AtNextAttach`.
- API: `//io/alert_bus`'s `Outcome::handed: Result<(), AlertFailure>` is
  `raised: Raised`, one of `HandedOff`, `NotHandedOff(AlertFailure)` and
  `NotRaised(NotRaised)`; the thread hands back an outcome for every
  trouble the policy tells, and `line` writes `alert_not_raised` for one
  not raised.
