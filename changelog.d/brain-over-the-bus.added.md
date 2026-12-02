- Building now needs a brenn checkout beside this one, at `../brenn`, and
  every module that depends on this one states an override for `brenn` and
  restates brenn's `git_override` for `fltk`, whichever library it uses.
- Speaking to brenn's brain over brenn's bus (its message bus), as
  libraries and a probe process.
- The bus attachment: `//io/bus_attachment` attaches to brenn's bus as a
  remote, over brenn's blocking client (`brenn-attach-blocking`), with TLS
  on rustls and no OpenSSL. It holds the attachment up and reconnects,
  subscribes, publishes text, and hands over deliveries and its state:
  every attachment (the first included), every detachment, and why it
  ended. It raises no operator alert, because brenn's blocking client has
  no call for one. Its interface values are `//sansio/bus`, which names no
  type of brenn's. `//io/secret_file` reads the token, refusing a file
  other accounts can read.
- The brain codec, `//sansio/brain_codec`: the wake, utterance and
  interruption bodies, the contract document, and the reader of a reply's
  speech and marks. A turn is named by a token of up to 32 letters, digits,
  `.`, `_` and `-`, sent as a JSON string; an utterance's volume state is
  optional, and the contract document's volume section with it.
- The brain link: `//sansio/brain_link` holds what a route's channels mean,
  the replies subscription and when it is asked for again, the contract
  document's publish, and what each delivery and outcome becomes;
  `//io/brain_bus` carries it over an attachment, each call on a thread of
  its own; `//io/brain_lines` writes what it says as event lines.
- `//process/brain_probe`, a process run by hand against a real server:
  `--attach-only`, `--say` (one utterance and its reply) and `--publish`.
