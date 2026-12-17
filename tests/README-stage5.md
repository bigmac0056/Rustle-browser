# Stage 5 loopback acceptance fixture

Run from the repository root on macOS. Only the Python 3 standard library is needed.

```sh
python3 tests/stage5_fixture.py --port 0
```

The printed origin is `RUSTLE_STAGE5_FIXTURE=http://127.0.0.1:<port>`.
The same IPv4 process is reachable through `http://localhost:<port>` as a
different web origin. Only fixed in-memory routes are served and no real
files, private values, remote hosts, accounts or media are accessed.

| Route | Check |
| --- | --- |
| `/normal` and `/normal/second` | Distinct ordinary-window titles, read only, for history and library tests. `/` aliases `/normal`. |
| `/normal/write`, `/normal/read` | Write or read the synthetic cookie and localStorage keys with value `normal-fixture`. |
| `/private` and `/private/read` | Read only. Distinct URLs from the ordinary test for SQLite no-footprint assertions. |
| `/private/write` | Writes the same two fixture keys with value `private-fixture`; should not change the ordinary context. |
| `/private/popup` | Read-only destination of `#popup` (target=_blank) from a parent private page, same host/port. |
| `/status` | Per-host fixed-route counters and counts of known incoming fixture cookie classes. This endpoint itself does not increment counters. |

The JSON rendered in `#observation` (or returned by
`window.rustleStage5Observation()`) describes the loaded page, generation,
localStorage/cookie values and the cookie seen with its incoming HTTP
request. Only the two synthetic values, `null` (absent) or `other`
(unexpected) are returned. Check availability flags rather than treating a
storage API error as evidence of empty storage. Writes use Set-Cookie for the
cookie and inline JS for localStorage. Verify the cookie persists by reading
the next page, not only by looking at the write response.

Use a new app QA profile and a new server. On the same hostname: load a
normal write then read; open a private read and verify nothing is inherited;
private write then read; check ordinary storage is still normal; try a
private popup and verify its window context does not expose ordinary storage;
close all private windows/tabs, open a new private context and verify both
values are absent. Keep normal and private-only fixture URL paths distinct
when looking for history, session or other storage rows. Closing private
tabs should leave no private navigation rows in any persisted QA database.
Run a normal session restart separately. Do not inspect the default profile.

## Inert Netscape bookmark input

`tests/stage5_bookmarks.html` contains exactly two unique accepted HTTPS URLs
in the reserved `.invalid` namespace, one normalized duplicate, one
`javascript:` and one `file:` URL. Do not navigate the import rows. Expected
first accepted URL ends with `?x=1&y=2`, its title is
`Закладка — Café & чай`, and the second is `Second <literal> — 日本語`.
The import/export logic must not execute the file as a website; inspect the
round trip in a QA profile/database and new project-local export file only.

## Running Rustle against this fixture

Use an isolated `qa-library-…` key and the printed origin. For an interactive
Mac run and actual native Open/Save dialog checks:

```sh
export CARGO_HOME="$PWD/.stage1-local/cargo" TMPDIR="$PWD/.stage1-local/tmp"
export RUSTLE_STATE_KEY="qa-library-c-$(date +%s)"
origin="http://127.0.0.1:PORT" # use the emitted port
cargo run --locked --offline -p rustle -- --library-fixture "$origin"
```

Keep the fixture running across an interactive quit/restart with the same
key; the browser-state SQLite is in `.stage3-local/state/$RUSTLE_STATE_KEY/`.
Save any exported HTML in that QA directory and inspect/import it there.
The native replay alternative uses `--library-smoke "$origin" write`, then
`--library-smoke "$origin" restore` as a separate process, with one fresh key
for the pair. It drives real WebViews, but is not a manual UI/chooser test.
