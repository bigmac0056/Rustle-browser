"""Build isolated, instrumented copies. Never modify the input checkout."""
import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def edit(path, old, new):
    data = path.read_text()
    if data.count(old) != 1:
        raise ValueError(f"Unexpected source shape in {path.name}: {old}")
    path.write_text(data.replace(old, new))


def control(src):
    # WebKit may suspend setInterval in hidden children. Ask the same document
    # to report its original boot token and buffer without relaxing freshness.
    work = src / "memory_benchmark.rs"
    edit(work, "    reported: bool,", "    reported: bool,\n    last: Instant,")
    edit(work, "            reported: false,", "            reported: false,\n            last: Instant::now(),")
    edit(work, "        if self.reported {", """        if self.reported {
            if self.last.elapsed() >= Duration::from_secs(7) {
                app.check_documents(&self.urls)?;
                self.last = Instant::now();
            }""")
    app = src / "app.rs"
    marker = "    pub(crate) fn memory_ready"
    edit(app, marker, """    pub(crate) fn check_documents(&self, urls: &[String]) -> AppResult<()> {
        if !self.memory_ready(urls)? { return Err("Control lost a view".into()); }
        for t in &self.tabs {
            t.view.as_ref().unwrap().evaluate_script("window.__rustleBenchReport?.();void 0")?;
        }
        Ok(())
    }
""" + marker)


def driver(src, timed):
    app = src / "app.rs"
    shutil.copy(HERE / "sites.rs", src)
    edit(app, "pub struct Launch", '#[path = "sites.rs"] pub(crate) mod sites;\n\npub struct Launch')
    main = src / "main.rs"
    edit(main, "    let mut wake =", """    let mut sites = app::sites::Run::new(&args)?;
    let mut wake =""")
    if "host.windows.get_mut(&primary)" in main.read_text():
        edit(src / "sites.rs", "app.blocker.usable()", "app.blocker.borrow().usable()")
        # Route the probe only to the primary window in multi-window builds.
        marker = "                    if let Some(r) = &mut ad_probe {"
        edit(main, marker, "                    sites.pulse(app)?;\n" + marker)
        guard = "                    if std::mem::take(&mut app.exit_requested) {"
        edit(main, guard, """                    if id == primary && sites.event(app, &m)? {
                        *flow = ControlFlow::Exit;
                        return Ok(());
                    }
""" + guard)
    else:
        edit(main, "                wake = Instant", """                sites.pulse(&mut app)?;
                    wake = Instant""")
        edit(main, "                    if app.exit_requested {",
             """                    if sites.event(&mut app, &m)? || app.exit_requested {""")
    if timed:
        for file, names in {
            "app": ["tabs_ui", "metadata", "sample_blocker", "save", "apply_blocker", "tick"],
            "backend": ["create_view", "url", "evaluate_script", "evaluate_script_with_callback",
                        "set_visible", "set_bounds", "can_go_back", "can_go_forward", "load_url", "focus"],
            "adblock_engine": ["build", "snapshot"],
        }.items():
            path = src / (file + ".rs")
            for name in names:
                data = path.read_text()
                marker = f"fn {name}("
                if name == "save" and "fn save_changes(" in data:
                    marker = "fn save_changes("
                if data.count(marker) != 1:
                    raise ValueError(marker)
                pos = data.index("{", data.index(marker)) + 1
                path.write_text(data[:pos] + f'\nlet _span = crate::app::sites::Span::new("{name}");' + data[pos:])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["control", "sites", "bare"])
    parser.add_argument("output", type=Path)
    parser.add_argument("--source", type=Path, default=ROOT)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    src = Path(tempfile.mkdtemp(dir=out, prefix="source-"))
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copy(args.source / name, src)
    shutil.copytree(args.source / "crates", src / "crates")
    code = src / "crates/rustle/src"
    release = args.mode == "control"
    if release:
        control(code)
    else:
        driver(code, args.mode == "sites")
    # Never replace target/{debug,release}/rustle in the checkout. Cargo can
    # otherwise reuse the instrumented executable on a subsequent normal build.
    target = ROOT / ".stage1-local" / "site-bench-target"
    cmd = ["cargo", "build", "--locked", "--offline", "-p", "rustle",
           "--target-dir", str(target)]
    subprocess.run(cmd + (["--release"] if release else []), cwd=src, check=True)
    binary = target / ("release" if release else "debug") / "rustle"
    app = out / "Rustle.app"
    contents = app / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    shutil.copy(binary, contents / "MacOS/Rustle")
    plist = contents / "Info.plist"
    shutil.copy(ROOT / "packaging/macos/Info.plist", plist)
    version = subprocess.check_output([binary, "--version"], text=True).split()[1]
    for key in ("CFBundleShortVersionString", "CFBundleVersion"):
        subprocess.run(["plutil", "-replace", key, "-string", version, plist], check=True)
    subprocess.run(["codesign", "--force", "--sign", "-", "--timestamp=none", app], check=True)


if __name__ == "__main__":
    main()
