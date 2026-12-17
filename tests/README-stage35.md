# Stage 3.5 isolated adblock fixture

From the repository root, launch the fixture using Python 3's standard library:

```sh
python3 tests/stage35_fixture.py --port 0
```

Use the origin printed as `RUSTLE_STAGE35_FIXTURE=http://127.0.0.1:<port>`.
The same IPv4 server is accessible via `http://localhost:<port>`; these are
distinct fixture host keys. Stop it with Ctrl+C. Requests are confined to
fixed, in-memory routes. No filesystem serving, external calls, media or
credentials are involved.

| Path | What it proves |
| --- | --- |
| `/probe` (or `/`) | Loads three same-origin scripts, displays a cosmetic target and reports synthetic DocumentStart ordering. |
| `/aclib.js` | Matches the EasyList script pattern `/aclib.js$script`. Sets the local aclib marker if executed. |
| `/rustle-blocked.js` | Covered by the custom fixture rule `/rustle-blocked.js$script`. Sets the targeted marker if executed. |
| `/rustle-positive.js` | Always expected to execute; a negative control for overblocking or a failed page load. |
| `/redirect-other` | HTTP 302 to the other exact loopback hostname’s `/probe`; repeat in both directions. |
| `/status` | JSON `by_host` counters for known routes (per exact host/path), and `total_pages`. Status requests do not affect counters. |
| `/lists/fixture.txt` | Combined deterministic ABP-formatted QA rules, including the test-only marker rule. |
| `/lists/easylist.txt`, `/lists/custom.txt` | Separately serve the baseline test subset and added targeted rule/marker. |
| `/lists/fail.txt` | Always responds HTTP 503. |
| `/lists/one-good-then-fail.txt` | First GET on each hostname waits 1.2 seconds (to expose pending UI) then succeeds; remaining GETs on that host return 503. Restart the server for a fresh sequence. |

Wait for `afterLoad=true` in the JSON rendered in `#network`, or call
`window.rustleStage35Observation()` (local fixture only). It reports `href`,
`generation`, `aclibRan`, `targetedRan`, `positiveRan`, `cosmeticHidden`,
`scriptletEarly` and `afterLoad`. Each new fixture document has a different
generation. Network, CSS and scriptlet results are independent assertions:

- Network: count a GET plus its execution marker for each script in an off
  baseline; then expect the ad scripts' markers absent and request counters
  unchanged with the corresponding rules on. The positive marker and GET
  must still be present.
- Cosmetic: `#ad.ADBAR` is normally visible; CSS checks its computed display.
- Scriptlet: the very first inline script reads the existing
  `window.rustleStage35DocStart === true` into a separate value. Only the
  trusted QA marker (`127.0.0.1##+js(rustle-stage35-marker)`) should make it
  true; a later injection cannot retroactively satisfy the check. Test it
  separately from blocked requests and do not add remote script bodies.

Use a dedicated app launch with a fresh `RUSTLE_STATE_KEY`, never the default
profile. For exact-host exception checks, toggle `127.0.0.1` while
`localhost` remains under the global default, and check persistence in a
separate process with only the dedicated key. For failed refresh, use the
app's supported QA/offline hook (the local HTTP 503 routes are available to a
test adapter, not a production subscription URL). Confirm that the previous
rules still block the baseline request after the failure. These counts
describe this fixture only; the UI counter is an estimate, not a measurement
of all blocked HTTP requests.

## Native check on Mac

Keep one fixture server running for both processes and use a fresh profile key:

```sh
key="qa-adblock-c-$(date +%s)"
origin="http://127.0.0.1:PORT" # use the emitted port
RUSTLE_STATE_KEY="$key" ./target/debug/rustle --adblock-smoke "$origin" write
RUSTLE_STATE_KEY="$key" ./target/debug/rustle --adblock-smoke "$origin" restore
```

The native replay drives real WKWebViews programmatically, not via manual clicks.
Use a fresh fixture (the delayed list is intentionally stateful) and a fresh key
for a new write run. The restore run should reuse both and use the same binary.
