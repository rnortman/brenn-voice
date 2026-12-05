- `settings::Section::count_above_zero` reads a count as `Section::count`
  does and refuses zero, naming the key: "`<section>.<key>` 0 is not above
  zero". `//process/wake_scoring_front_end` and `//process/turn_front_end`
  read their counts that must be above zero with it.
