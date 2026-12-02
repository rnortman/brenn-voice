- The front-end pipeline (`//process/aec_beams_pipeline`) now reports the
  capture index it expects next (`Pipeline::expected`) and whether it can
  still take calls after an error (`Pipeline::usable`).
