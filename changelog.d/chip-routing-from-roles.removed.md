- The `card.op_all` setting. Settings that still carry it are refused at
  start, as any unknown key is; delete the line.
- Library API: `xvf_routing::channels::check_roles` and the
  `RoleError::NoRole` and `RoleError::Mismatch` variants, replaced by
  `routing_for` and `RoleError::Unroutable`; `route_lines::check` and
  `route_lines::apply`, replaced by `route_lines::settle`, whose result
  `route_lines::restore` now takes.
