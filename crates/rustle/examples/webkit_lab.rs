#[cfg(target_os = "macos")]
#[allow(dead_code)]
#[path = "../src/extensions.rs"]
mod extensions;
fn main() {
    #[cfg(target_os = "macos")]
    extensions::run(false, false)
}
