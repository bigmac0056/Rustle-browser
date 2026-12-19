//! Opt-in test for a disposable compositor. Uses production WryEngine parents,
//! permissions, contexts and callbacks; bypasses neither native geometry nor
//! WebKit storage. The release browser entry point is tested separately.
use super::*;
use crate::{
    Routed,
    backend::{WryEngine, WryView},
    downloads::{DownloadSummary, Downloads},
    tabs::ViewKey,
    view::NavigationView,
};
use rustle_core::{Bounds, BrowserEngine, SplitBounds, Surface, TabLayout, TabPlacement, TabView};
use std::{
    cell::RefCell,
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tao::{dpi::LogicalSize, event_loop::EventLoopBuilder, window::WindowBuilder};
use webkit2gtk::{DownloadExt, WebContextExt, WebViewExt};

fn wait_for(label: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !ready() {
        assert!(Instant::now() < deadline, "Timed out: {label}");
        if gtk::events_pending() {
            gtk::main_iteration();
        } else {
            thread::sleep(Duration::from_millis(4));
        }
    }
}

fn truth(v: &WryView, script: &str) {
    let (send, recv) = mpsc::channel();
    v.evaluate_script_with_callback(script, move |s| {
        let _ = send.send(s);
    })
    .unwrap();
    let mut answer = None;
    wait_for("fixture JS", || {
        answer = recv.try_recv().ok();
        answer.is_some()
    });
    assert_eq!(
        answer.as_deref(),
        Some("true"),
        "fixture assertion: {script}"
    );
}

const PAYLOAD: &str = "Rustle GTK download QA\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let dir = root.join(format!(
            "rustle-gtk-fixture-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn journal(&self) -> Rc<RefCell<Downloads>> {
        Rc::new(RefCell::new(Downloads::new(self.0.clone())))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// A loopback-only, stateless fixture. Short requests, no credentials or logs;
// dropping the sole guard stops the thread, including when an assertion fails.
fn fixture() -> (String, mpsc::Sender<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let (guard, quit) = mpsc::channel::<()>();
    thread::spawn(move || {
        let body = "<!doctype html><meta charset=utf-8><body id=gtk-fixture><input id=d>";
        while let Err(mpsc::TryRecvError::Empty) = quit.try_recv() {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(4));
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let mut request = [0u8; 4096];
            let n = stream.read(&mut request).unwrap_or(0);
            if request[..n].starts_with(b"GET /download.txt ") {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=ignored.txt\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAYLOAD}",
                    PAYLOAD.len()
                );
            } else if n > 0 {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        }
    });
    (format!("http://127.0.0.1:{port}/fixture"), guard)
}

fn navigate(v: &WryView, url: &str) {
    // The provisional URI can change while the previous document is still current.
    let web = v.web.webview();
    let expected = url.to_owned();
    let committed = Rc::new(Cell::new(false));
    let seen = committed.clone();
    let signal = web.connect_load_changed(move |view, event| {
        if event == webkit2gtk::LoadEvent::Committed {
            seen.set(view.uri().as_deref() == Some(expected.as_str()));
        }
    });
    v.load_url(url).unwrap();
    wait_for("loopback fixture commit", || committed.get());
    wait_for("loopback fixture finish", || !web.is_loading());
    web.disconnect(signal);
    assert_eq!(web.uri().as_deref(), Some(url));
    truth(v, "document.body?.id === 'gtk-fixture'");
    truth(v, "typeof window.ipc === 'undefined'");
    truth(
        v,
        "typeof window.webkit?.messageHandlers?.ipc === 'undefined'",
    );
}

// WebKit must initialize and tear down on the process main thread. Even
// --test-threads=1 runs this libtest case on a worker, so delegate to the
// sibling debug executable built from this same checkout.
#[test]
#[ignore = "requires dedicated Linux display, WebKit sandbox and isolated HOME/XDG directories"]
fn gtk_split_children_stay_live() {
    let exe = std::env::current_exe().unwrap();
    // Cargo's build directory layout varies by toolchain. The Weston
    // driver already resolved the matching binary before changing HOME.
    let debug = std::env::var_os("RUSTLE_GTK_TEST_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| exe.parent().unwrap().parent().unwrap().join("rustle"));
    assert!(
        debug.is_absolute() && debug.is_file(),
        "missing GTK debug binary"
    );
    let status = std::process::Command::new(debug)
        .arg("--gtk-split-fixture")
        .env("RUSTLE_STATE_KEY", format!("qa-gtk-{}", std::process::id()))
        .status()
        .expect("build the debug rustle executable first");
    assert!(status.success(), "GTK fixture child failed: {status}");
}

#[cfg_attr(test, allow(dead_code))]
pub(crate) fn split_fixture() {
    let events = EventLoopBuilder::<Routed>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Rustle GTK fixture")
        .with_inner_size(LogicalSize::new(920., 540.))
        .build(&events)
        .unwrap();
    let proxy = WindowProxy::profile(events.create_proxy()).for_window(1);
    let host = GtkHost::new(&window).unwrap();
    let scratch = Scratch::new();
    let left_downloads = scratch.journal();
    let right_downloads = scratch.journal();
    let blocked_downloads = scratch.journal();
    let make = |id: u64, private: bool, downloads: Rc<RefCell<Downloads>>| {
        let engine = WryEngine {
            gtk_host: &host,
            proxy: proxy.clone(),
            files: Default::default(),
            downloads,
            initial: (id > 0).then_some(ViewKey { id, generation: 1 }),
            private,
            start_html: None,
            memory_url: None,
        };
        engine
            .create_view(
                if id == 0 {
                    Surface::Shell
                } else {
                    Surface::Content
                },
                Bounds {
                    x: 0.,
                    y: 0.,
                    width: 1.,
                    height: 1.,
                },
            )
            .unwrap()
    };
    let shell = make(0, false, blocked_downloads.clone());
    let left = make(1, false, left_downloads.clone());
    let right = make(2, false, right_downloads.clone());
    if std::env::var("RUSTLE_QA_PUBLIC_LISTS").as_deref() == Ok("1") {
        verify_public_lists(&scratch, &left);
    }
    let left_context = left.web.webview().context().unwrap();
    let right_context = right.web.webview().context().unwrap();
    assert!(left_context.is_sandbox_enabled() && right_context.is_sandbox_enabled());
    assert_ne!(left_context, right_context);
    for v in [&shell, &left, &right] {
        v.set_visible(true).unwrap();
    }
    let (url, _guard) = fixture();
    navigate(&left, &url);
    wait_for("trusted Shell load", || !shell.web.webview().is_loading());
    truth(&shell, "typeof window.ipc?.postMessage === 'function'");
    truth(
        &shell,
        "typeof window.webkit?.messageHandlers?.ipc?.postMessage === 'function'",
    );
    navigate(&right, &url);
    truth(
        &left,
        "(document.querySelector('#d').value = 'левая', true)",
    );
    truth(
        &right,
        "(document.querySelector('#d').value = 'правая', true)",
    );
    wait_for("mapped GTK viewport", || {
        host.viewport.is_mapped() && host.viewport.allocated_width() > 700
    });
    let (width, height) = host.extent(&window);
    for placement in [
        TabPlacement::Top,
        TabPlacement::Bottom,
        TabPlacement::Left,
        TabPlacement::Right,
    ] {
        let layout = TabLayout::new(width, height, placement);
        let s = SplitBounds::new(layout.content, 560).expect("both actual panes must fit");
        // Match production: Shell behind the two disjoint panes, with a real
        // gutter left uncovered. Exercise the same Wry layout entry points.
        let whole = Bounds {
            x: 0.,
            y: 0.,
            width,
            height,
        };
        shell.set_bounds(whole).unwrap();
        left.set_bounds(s.left).unwrap();
        right.set_bounds(s.right).unwrap();
        wait_for("GTK allocated both panes and shell", || {
            allocated(&shell.web, whole)
                && allocated(&left.web, s.left)
                && allocated(&right.web, s.right)
        });
        assert_eq!(s.right.x - (s.left.x + s.left.width), s.gutter.width);
    }
    right.focus().unwrap();
    wait_for("GTK focus assigned to correct WebView", || {
        window.gtk_window().focused_widget().is_some_and(|f| {
            f == *right.web.webview().upcast_ref::<gtk::Widget>()
                || f.is_ancestor(&right.web.webview())
        })
    });
    right.set_visible(false).unwrap();
    wait_for("hidden page unmapped", || !right.web.webview().is_mapped());
    right.set_visible(true).unwrap();
    wait_for("hidden page restored", || right.web.webview().is_mapped());
    truth(&left, "document.querySelector('#d').value === 'левая'");
    truth(&right, "document.querySelector('#d').value === 'правая'");
    let download = url.replace("/fixture", "/download.txt");
    let a = left.web.webview().download_uri(&download).unwrap();
    let b = right.web.webview().download_uri(&download).unwrap();
    let done = |journal: &Rc<RefCell<Downloads>>| {
        let journal = journal.borrow();
        journal.summary()
            == DownloadSummary {
                done: 1,
                ..Default::default()
            }
            && journal.matches_file(&download, PAYLOAD.as_bytes())
    };
    wait_for("two same-URL downloads in distinct journals", || {
        done(&left_downloads) && done(&right_downloads)
    });
    assert_ne!(a.destination(), b.destination());
    let path_a = url::Url::parse(a.destination().as_ref().unwrap())
        .unwrap()
        .to_file_path()
        .unwrap();
    let path_b = url::Url::parse(b.destination().as_ref().unwrap())
        .unwrap()
        .to_file_path()
        .unwrap();
    assert!(
        path_a.starts_with(scratch.0.join("downloads"))
            && path_b.starts_with(scratch.0.join("downloads"))
    );
    assert_eq!(path_a.file_name(), path_b.file_name());
    assert_eq!(path_a.file_name().unwrap(), "download.txt");

    let before = host.fixed.children().len();
    drop(right);
    wait_for("closed child removed from GTK", || {
        host.fixed.children().len() + 1 == before
    });
    window.gtk_window().resize(700, 420);
    wait_for("host shrinks despite old WebView requisitions", || {
        let (w, h) = host.extent(&window);
        w < width && h < height
    });
    println!(
        "PASS GTK actual allocations: four Split layouts, focus assignment, hide/show with live DOM, resize, child detach"
    );

    // Same-origin normal -> private -> newly created private, using the real
    // production WryEngine. Recording URL/title history is a separate App gate.
    truth(
        &left,
        "(localStorage.setItem('normal','yes'), document.cookie='normal=yes; Path=/', document.cookie.includes('normal=yes'))",
    );
    let private = make(3, true, blocked_downloads.clone());
    assert!(ephemeral(&private.web));
    navigate(&private, &url);
    truth(
        &private,
        "!localStorage.getItem('normal') && !document.cookie.includes('normal=yes')",
    );
    truth(
        &private,
        "(localStorage.setItem('private','yes'), document.cookie='private=yes; Path=/', document.cookie.includes('private=yes'))",
    );
    truth(
        &left,
        "localStorage.getItem('normal') === 'yes' && !localStorage.getItem('private') && !document.cookie.includes('private=yes')",
    );
    let rejected = private.web.webview().download_uri(&download).unwrap();
    let cancelled = Rc::new(Cell::new(false));
    let completed = cancelled.clone();
    rejected.connect_failed(move |_, _| completed.set(true));
    wait_for("private native download cancelled", || cancelled.get());
    assert!(rejected.destination().is_none());
    assert_eq!(
        blocked_downloads.borrow().summary(),
        DownloadSummary::default()
    );
    println!(
        "PASS GTK sandboxed native downloads: duplicate URL, separate journals, no overwrite, private cancelled"
    );
    drop(private);
    let reopened = make(4, true, blocked_downloads.clone());
    navigate(&reopened, &url);
    truth(
        &reopened,
        "localStorage.length === 0 && document.cookie === ''",
    );
    println!(
        "PASS GTK private native ephemeral readback and same-origin cookie/localStorage isolation, including reopened private"
    );
}

// The small loopback list tests behavior. This separate opt-in check catches
// real-world WebKit rule syntax, shard size, and subscription download errors.
fn verify_public_lists(scratch: &Scratch, child: &WryView) {
    use crate::{
        adblock_engine::{self, Source, WorkerEvent},
        adblock_native::{GtkAttachment, GtkBlocker},
        storage::Config,
    };
    let (tx, rx) = mpsc::channel();
    let _worker = adblock_engine::start(
        scratch.0.join("engine"),
        Default::default(),
        Source::Public,
        move |event| {
            let _ = tx.send(event);
        },
    );
    let rules = match rx
        .recv_timeout(Duration::from_secs(110))
        .expect("public lists timeout")
    {
        WorkerEvent::Ready(rules) => rules,
        WorkerEvent::Failed(e) => panic!("public lists: {e}"),
    };
    assert!(!rules.network.is_empty() && !rules.cosmetic.is_empty());
    let store = GtkBlocker::new(&scratch.0.join("gtk")).unwrap();
    let (tx, rx) = mpsc::channel();
    store
        .stage(1, rules.clone(), move |_, result| {
            let _ = tx.send(result);
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(100);
    loop {
        if let Ok(done) = rx.try_recv() {
            done.expect("public lists: native compilation");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "public lists: compilation timeout"
        );
        if gtk::events_pending() {
            gtk::main_iteration();
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(store.publish(1));
    let mut attachment = GtkAttachment::default();
    let config = Config::default();
    assert!(
        store
            .apply(
                &child.web,
                &mut attachment,
                Some(&rules),
                &config,
                rules.allowlist()
            )
            .unwrap()
    );
    assert!(attachment.youtube_registered());
    assert!(
        !store
            .apply(
                &child.web,
                &mut attachment,
                None,
                &config,
                rules.allowlist()
            )
            .unwrap()
    );
    // Removing subscription filters must leave the built-in filter active.
    assert!(attachment.youtube_registered());
    println!(
        "PASS GTK public EasyList and EasyPrivacy attached and detached ({} network and {} cosmetic shards)",
        rules.network.len(),
        rules.cosmetic.len()
    );
}
