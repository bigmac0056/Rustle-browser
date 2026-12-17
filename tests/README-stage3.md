# Stage 3 Mac acceptance fixture

Run from the repository root. Only Python 3's standard library is needed:

```sh
python3 tests/stage3_fixture.py --port 0
```

The server prints `RUSTLE_STAGE3_FIXTURE=http://127.0.0.1:<port>`. It binds
only IPv4 loopback; for exact-host comparison use the same port on
`http://localhost:<port>`. Press Ctrl+C to stop. It serves only fixed,
in-memory content, with no arbitrary file routes, login, media, or
external network. No input field submits values anywhere.

| Path | Intended acceptance signal |
| --- | --- |
| `/first` | `Rustle Stage 3 First` title, 16×16 green data PNG, typed-value probe. |
| `/second` | `Rustle Stage 3 Second` title, 16×16 blue same-origin `/favicon.png`, typed-value probe. |
| `/spa` | Push state to `/spa/pushed` (title `Rustle Stage 3 SPA Pushed`), then set `#stage3-hash` (title `Rustle Stage 3 SPA Hash`). Both change the live URL/title without changing the generation; check URL and tab title after each action. |
| `/long` | 3600px spacer, top input and distinct bottom marker/input. Record typed text and scroll position, then check after actual tab eviction and after an in-memory switch as a control. |
| `/popup` | Target of the **Open new tab** link (`target=_blank`); distinguish new-tab creation vs current-tab navigation. |
| `/status` | JSON counters with top-level `by_host` and `total_pages`. Path counters are exact per `127.0.0.1` and `localhost`; status and icon requests are excluded. |

Each page GET sends `Cache-Control: no-store` and an increasing **Generation**
(global for the server process), plus a **Visit** count specific to its path
and hostname. A higher generation shows a fresh fixture request; a tab
selection alone should not require one. An unchanged value is not by itself
evidence of continued residency: use the application's sleep/residency
indicator and compare inputs/scroll as well. A clean test uses a dedicated
project-local configuration and session SQLite file, not existing browser
data. Leave the fixture running across the application restart.

For the native app, select a fresh project-local profile before running the
binary, and reuse that key only when you intentionally test this session's
restart. For example:

```sh
key="qa-stage3-$(date +%s)"
mkdir -p ".stage3-local/state/$key"
printf '%s\n' '{"inactivity_seconds":2,"placement":"top"}' \
  > ".stage3-local/state/$key/config.json"
RUSTLE_STATE_KEY="$key" ./target/debug/rustle
```

A two-second interval is only for the eviction check. Use zero for an
in-memory-switch control or default timings for normal use; do not edit an
existing user's profile to run these tests.
