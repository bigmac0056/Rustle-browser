//! Opt-in test for a disposable compositor. Uses production WryEngine parents,
//! permissions, contexts and callbacks; bypasses neither native geometry nor
//! WebKit storage. The release browser entry point is tested separately.
use super::*;
use crate::{
    Routed,
    backend::{WryEngine, WryView},
    downloads::Downloads,
    tabs::ViewKey,
    view::NavigationView,
};
use rustle_core::{Bounds, BrowserEngine, SplitBounds, Surface, TabLayout, TabPlacement, TabView};
use std::{
    cell::RefCell,
    io::{Read, Write},
    net::TcpListener,
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tao::{
    dpi::LogicalSize, event_loop::EventLoopBuilder, platform::unix::EventLoopBuilderExtUnix,
    window::WindowBuilder,
};
use webkit2gtk::WebViewExt;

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
            if stream.read(&mut [0u8; 4096]).unwrap_or(0) > 0 {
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
    v.load_url(url).unwrap();
    wait_for("loopback fixture", || {
        v.web.url().is_ok_and(|current| current == url) && !v.web.webview().is_loading()
    });
    truth(
        v,
        "document.body?.id === 'gtk-fixture' && typeof window.ipc === 'undefined'",
    );
}

#[test]
#[ignore = "requires dedicated Linux display, WebKit sandbox and isolated HOME/XDG directories"]
fn gtk_split_children_stay_live() {
    let mut builder = EventLoopBuilder::<Routed>::with_user_event();
    let events = builder.with_any_thread(true).build();
    let window = WindowBuilder::new()
        .with_title("Rustle GTK fixture")
        .with_inner_size(LogicalSize::new(920., 540.))
        .build(&events)
        .unwrap();
    let proxy = WindowProxy::profile(events.create_proxy()).for_window(1);
    let host = GtkHost::new(&window).unwrap();
    let make = |id: u64, private: bool| {
        let engine = WryEngine {
            gtk_host: &host,
            proxy: proxy.clone(),
            files: Default::default(),
            // The synthetic pages have no downloads.
            downloads: Rc::new(RefCell::new(Downloads::new(std::env::temp_dir()))),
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
    let shell = make(0, false);
    let left = make(1, false);
    let right = make(2, false);
    for v in [&shell, &left, &right] {
        v.set_visible(true).unwrap();
    }
    let (url, _guard) = fixture();
    navigate(&left, &url);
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
    let private = make(3, true);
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
    drop(private);
    let reopened = make(4, true);
    navigate(&reopened, &url);
    truth(
        &reopened,
        "localStorage.length === 0 && document.cookie === ''",
    );
    println!(
        "PASS GTK private native ephemeral readback and same-origin cookie/localStorage isolation, including reopened private"
    );
}
