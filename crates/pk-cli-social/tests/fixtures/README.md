# social/v1 fixtures

Each file is one `social/v1` document as a CLI emits it: the contract the
shape tests read back and write out unchanged. They are written by hand from
the profile (DESIGN.md §1.8), not captured: every name, id and address is a
dummy (`Example Studio`, `Commenter A`, ids like `900001` and `dummyVid001`).
Extras beyond the profile's fields (`privacy`, `duration_seconds`, `views` on
an account, `publish_id`) are there to show they pass through.
