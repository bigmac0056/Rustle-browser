"""Create an isolated release binary. No benchmark commands in the shipped app."""

import io
import tarfile
import pathlib
import plistlib
import shutil
import subprocess
import sys

here = pathlib.Path(__file__).resolve().parent
repo = here.parents[2]
qa = repo / ".stage1-local/experiment"
qa.mkdir(parents=True, exist_ok=True)
name = sys.argv[1]
if not name.isalnum():
    raise SystemExit("Use an alphanumeric build name")
src = qa / name / "src"
src.mkdir(parents=True)
integrated = sys.argv[2:] == ["integrated"]
if integrated:
    for f in ("Cargo.toml", "Cargo.lock"):
        shutil.copy2(repo / f, src / f)
    shutil.copytree(repo / "crates", src / "crates")
else:
    baseline = "186fc453d968b216aa1b8f9ce772215348d2fde6"
    archive = subprocess.check_output(
        ["git", "archive", baseline, "Cargo.toml", "Cargo.lock", "crates"], cwd=repo
    )
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(src, filter="data")
shutil.copy2(here / "public.txt", src / "crates/rustle/assets")
for variant in ([] if integrated else sys.argv[2:]):
    full = variant == "full"
    if full:
        variant = "shell"
    if variant not in ("cap", "shell", "events", "guard", "epoch"):
        raise SystemExit("Unknown variant")
    subprocess.run(
        ["git", "apply", "--no-index", here / (variant + ".patch")],
        cwd=src,
        check=True,
    )
    if full:
        import full as theme

        theme.install(src)
    if variant == "cap":
        shutil.copy2(here / "cold-safe.js", src / "crates/rustle/assets")
code = src / "crates/rustle/src"


def edit(file, a, b):
    path = code / file
    s = path.read_text()
    if s.count(a) != 1:
        raise ValueError(a)
    path.write_text(s.replace(a, b))


edit(
    "main.rs", ".with_focused(focused);", ".with_focused(focused).with_visible(false);"
)
edit(
    "main.rs",
    "    let release_state = match args.as_slice()",
    """    if !matches!(args.as_slice(),[a,_] if a=="--release-smoke"){return Err("isolated profile required".into())}
    let release_state = match args.as_slice()""",
)
# Keep the isolated directory validation but let the perf driver own the replay.
edit(
    "main.rs",
    '[a,_] if a=="--release-smoke" => (true,None),',
    '[a,_] if a=="--release-smoke" => (false,None),',
)
edit(
    "main.rs",
    "        if release_test {\n            app.check_release_smoke()?;",
    "        if release_test && smoke_mode {\n            app.check_release_smoke()?;",
)
edit("main.rs", "    let mut wake =", "    let mut seq=0;\n    let mut wake =")
edit(
    "main.rs",
    "\n                    if let Some(r) = &mut memory {",
    """\n                    if app.perf_tick(&mut seq)? { *flow=ControlFlow::Exit; return Ok(()); }
                    if let Some(r) = &mut memory {""",
)
edit(
    "app.rs",
    'self.shell_js(&format!("window.rustleUi?.tabs({msg})"))?;',
    'SNAPS.fetch_add(1,std::sync::atomic::Ordering::Relaxed); self.shell_js(&format!("window.rustleUi?.tabs({msg})"))?;',
)
with (code / "app.rs").open("a") as f:
    f.write(f"\nconst QA_INTEGRATED: bool = {str(integrated).lower()};\n")
    f.write("\n" + (here / "driver.rs").read_text())
target = qa / "target"
subprocess.run(
    [
        "cargo",
        "build",
        "--release",
        "--offline",
        "--locked",
        "--target-dir",
        target,
        "-p",
        "rustle",
    ],
    cwd=src,
    check=True,
)
bundle = src.parent / "Tabs.app"
binary = bundle / "Contents/MacOS/Rustle"
binary.parent.mkdir(parents=True)
shutil.copy2(target / "release/rustle", binary)
(bundle / "Contents/Info.plist").write_bytes(
    plistlib.dumps(
        {
            "CFBundleIdentifier": "org.rustle.tabperf." + name,
            "CFBundleName": "Rustle Perf",
            "CFBundleExecutable": "Rustle",
            "CFBundlePackageType": "APPL",
            "CFBundleVersion": "1",
            "LSUIElement": True,
        }
    )
)
subprocess.run(
    ["codesign", "--force", "--sign", "-", "--timestamp=none", bundle], check=True
)
subprocess.run(
    [
        "clang",
        "-std=c17",
        "-O2",
        here.parent / "memprobe.c",
        "-o",
        src.parent / "probe",
    ],
    check=True,
)
