# Stage 7: reviewed actions smoke on macOS

Use two terminals from the Rustle checkout. The fixture uses only Python's
standard library, binds two separate IPv4 loopback origins, and prints the
primary origin. It launches no browser and reads no user files.

Terminal 1:

```sh
python3 -B tests/stage7_fixture.py --port 0
```

Terminal 2, replacing the example origin with Terminal 1's output:

```sh
origin=http://127.0.0.1:12345
export CARGO_HOME="$PWD/.stage1-local/cargo" TMPDIR="$PWD/.stage1-local/tmp"
mkdir -p "$CARGO_HOME" "$TMPDIR"
export RUSTLE_STATE_KEY="qa-ai-s7-$(date +%s)"
cargo run --locked --offline -p rustle -- --agent-smoke "$origin"
curl --noproxy '*' --fail --silent "$origin/status"
```

The debug-only smoke exercises real WKWebViews and trusted Rustle controls.
It is not a test of a public website or a real provider. Use a fresh fixture
process for each run to reset counters. Stop Terminal 1 with Ctrl+C when done.

- `/probe` exposes a disclosure button (click count), a plain filter input
  (input event count), and a local destination link. A fourth button replaces
  the disclosure with a different node that has the same visible label and ID.
- `/sensitive` has synthetic login, password and card controls and an inert
  button. The page cannot submit its form and never stores or transmits values.
- `/destination` has an otherwise local link to `/cross-redirect`, which 302s
  to the second origin. `/status` exposes redacted route counts: observe
  `cross_redirect` increment while `foreign` remains zero when evaluating the
  approved same-origin navigation guard.
- The fake OpenAI endpoint is `/v1/chat/completions`. It only accepts the
  fixed Stage 4 QA dummy placeholder, never logs body or header contents, and
  returns deterministic SSE or non-streaming JSON. The `rustle-ok` profile
  chooses a response using `RUSTLE_STAGE7_CASE=click TARGET=1` in the user's
  instruction; `type` returns the fixed text `rustle-smoke`. Cases include
  `navigate`, `invalid`, `duplicate`, `no-action`, `slow-click`,
  `nonterminal`, `login`, and `pay`. The provider counter must not change
  just because the preview is shown. In a fresh native run `metadata_only`
  should match `provider`; absence of `non_metadata_context`,
  `unexpected_message_sequence`, and `excluded_marker_seen` means their
  counts are zero. These are aggregate indicators only, not request logs.
