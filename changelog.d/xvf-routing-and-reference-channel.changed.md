- `//process/flex_capture` now captures only from a reSpeaker Flex on its
  six-channel USB image (`2886:0022`), and needs its account to be able to
  open that device's USB node, `/dev/bus/usb/<bus>/<address>`, read-write.
  With the capture's device open and not started it reads the chip's routing
  and reports it as `routing_read`, then checks the roles of channels 0 and 1
  against it; the roles of channels 2 to 5 are taken as given. A card that is
  not the Flex, a node that will not open, a read that fails, roles that
  cannot be checked or disagree with the routing, and a routing write that
  does not take each end the process with one `routing_refused` line and exit
  status 1, before anything is captured.
- `//process/flex_capture` takes an optional `card.op_all`, an array
  of twelve bytes: a routing to write to the chip for the capture, for
  example `[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]` to put the playback reference on channel
  0. The roles are checked against it before it is written; the write is read
  back (`routing_written`), and after the capture the routing found at start
  is put back (`routing_restored`, or `routing_restore_failed` and exit
  status 1). A routing that was not put back is also told on stderr. The
  write is volatile: a power cycle returns the board to its stored routing.
- `//process/flex_capture` and `//io/stop_signal`: SIGHUP now stops the
  capture as SIGINT and SIGTERM do, so a run whose terminal goes away puts
  the routing back. A SIGHUP ignored at start, as under `nohup`, stays
  ignored.
