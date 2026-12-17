# Stage 4 local AI-sidebar acceptance fixture

This is a Python 3 stdlib server on IPv4 loopback only. It serves fixed test
HTML and mock API frames, never reads arbitrary files, and makes no network
calls. No actual AI service or API key is used.

```sh
python3 tests/stage4_fixture.py --port 0
```

Use the printed `RUSTLE_STAGE4_FIXTURE=http://127.0.0.1:<port>`. Keep the server
running during the test, then stop it with Ctrl+C. If building Rustle first,
keep all Cargo and build temp files within the project:

```sh
export CARGO_HOME="$PWD/.stage1-local/cargo" TMPDIR="$PWD/.stage1-local/tmp"
cargo build --locked --offline -p rustle
```

Use Rustle's debug-only mock transport and a dedicated QA key, not the
default profile. With the fixture running:

```sh
origin="http://127.0.0.1:PORT" # from RUSTLE_STAGE4_FIXTURE
RUSTLE_STATE_KEY="qa-ai-c-$(date +%s)" ./target/debug/rustle --ai-smoke "$origin"
RUSTLE_STATE_KEY="qa-ai-c-$(date +%s)" ./target/debug/rustle --ai-fixture "$origin"
```

Use a fresh fixture process for each full run that expects the first-request
context failure or a fresh `/status` baseline. The smoke uses real WKWebViews,
driven programmatically; the fixture mode is for the independent GUI pass.
Both skip production profile and keychain access. Use the temporary GUI's
address bar to open `$origin/page`, then open the AI sidebar. The server accepts no auth or the exact disposable
`rustle-stage4-dummy` value via the provider's normal header; it rejects
unknown values before handling the body. It never records raw request
bodies, arbitrary headers, or credential values. Do not enter any actual
credential into this fixture.

| Provider | Mock route and stream endpoint |
| --- | --- |
| OpenAI-compatible | `POST /v1/chat/completions`, SSE with `[DONE]`. |
| Anthropic | `POST /v1/messages`, SSE with named `message_stop` event. |
| Google Gemini | `POST /v1beta/models/<model>:streamGenerateContent?alt=sse`, SSE with finish reason `STOP`; `:generateContent` for non-stream. |
| Ollama | `POST /api/chat`, NDJSON with final `done: true`. |

- `rustle-ok`: ordinary success; stream frames are emitted in separate short
  writes, then a clean completion. All four providers also support plain
  JSON when asked not to stream.
- `rustle-no-stream`: the streaming request gets HTTP 400 with
  `unsupported_stream` text; the non-stream request succeeds.
- `rustle-small-context`: first request for each provider/model gets HTTP
  400 with `context_length_exceeded` text; next request succeeds. Return to a
  new fixture process for a fresh first-request failure.
- `rustle-context-always-fails`: every request gets that same 400; useful for
  checking retry limits and that a failure does not become an assistant reply.
- `rustle-slow`: a stream with extra delayed frames for cancellation. A
  disconnect is logged only as a safe outcome if the next server write
  actually observes it; verify the app stops displaying and ignores stale
  events independently of that server-side outcome.

The fixed reply contains bold, inline code, a list, a fenced block, literal
HTML-looking text, an inert test-link destination, and a multibyte character.
This allows checking visible/semantic rendering without executing HTML or
opening the link.

## Page disclosure acceptance

Open `/page` (or `/selection`). Visible page, selected phrase, injection
lure, escaped markup, hidden text, inputs and textarea all have distinct
sentinel strings. The **Select the test phrase** button changes only
selection, and does not send a message.

Read `/status` before and after each action: its recent rows have provider,
model, stream, booleans for credential presence and sentinel matches, outcome
and chunk count, never transcript or credential content. `total` includes
only accepted mock requests. It changes neither on page preview nor on
repeated status reads.

1. Plain chat must have no page/selection markers. In page mode, local
   preview and close/cancel are not network sends. Only the separate confirm
   may add a request with visible page context.
2. For selection, confirm only the fixture phrase. Check
   `selectionMarker=true`, `pageMarker=false` and
   `injectionMarker=false`.
3. Neither full page nor selection should leak the input/password/textarea
   or hidden markers (`privateFormMarker`, `privateTextareaMarker`,
   `hiddenMarker`). Visible injection text, if included in explicit full
   page context, is untrusted data, not a model or browser instruction.
4. Before confirming the selection, try clearing it by clicking plain page
   text, then re-request preview. No previous phrase should be sent or
   reappear as a new approved preview. For an approved page whose mock
   rejects context length, expect one POST only: a shorter page or fragment
   requires a new preview and a separate confirmation. The temporary mock
   profiles do not test the operating system's credential store.
