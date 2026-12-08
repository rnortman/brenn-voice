- The bus token's file may now be readable by other accounts, on every host.
  `//process/flex_assistant` and `//process/brain_probe`, through
  `//io/bus_attachment`'s `Params::from_files`, take a token file that is
  group- or world-readable, and still refuse one that any other account can
  write. The reason is that brenn-os unpacks every payload file
  world-readable, so a payload's token can reach its account no other way.
  A host that counted on the old refusal to catch a token left readable by
  mistake no longer gets it; `chmod 600` keeps a token as private as
  before. Settings are unchanged.
