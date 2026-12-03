`//io/line_series` deletes a series' oldest files to hold its budget and
reports no deletion, where the recorder beside it hands each one to its
caller and a `capture_pruned` line records it. A replay refused for a
missing turn-record file then cannot tell a file pruned by the budget from
one deleted by another writer or by hand. Report each deletion (the file and
its length) to the caller, through a form `Write::flush` can carry, and
decide which line records it and in which file, with the process that first
writes a turn record. Done when a deletion by `LineSeries` reaches its
caller and a test holds it.
