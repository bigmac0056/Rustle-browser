# Stage 2 acceptance fixtures (macOS)

Run from the repository root using the Python 3 standard library:

```sh
python3 tests/stage2_fixture.py --port 0
```

Read the origin from the `RUSTLE_STAGE2_FIXTURE=` line (port 0 lets the OS pick
a free port). Open that origin with a path below in Rustle. Stop the server
with Ctrl+C. The server only listens on IPv4 loopback, serves in-memory
responses, and never reads files. It requires no Internet connection.

| Path | Check |
| --- | --- |
| `/first` | First history entry, focusable input, two case-sensitive matches of `rustle-stage2-needle`. |
| `/second` | Second history entry, one match of the same term. |
| `/redirect` | HTTP 302 to `/second`; confirm resulting URL in the address bar. |
| `/popup` | Open via **Open target blank** on `/first`; confirm the popup marker. |
| `/download/one/fixture.txt` | Attachment named `fixture.txt`, bytes `Rustle stage 2 download one.\n`. |
| `/download/two/fixture.txt` | Attachment named `fixture.txt`, bytes `Rustle stage 2 download two.\n`. |
| `/status` | JSON GET counts for known routes; requests to `/status` do not increment counts. |

On both pages, the **Visit** number increments on a fresh network GET for that
path. Browser history can restore a document without more network traffic; use
reload to assert an increment rather than requiring a new GET on Back/Forward.
For the file navigation check, open `tests/stage2_local.html` (a local file;
not a route on the fixture server). No test here uses logins, media or real
downloads. The two attachment payloads are different; ensure neither is
overwritten and both match byte-for-byte, not merely that two paths exist.
