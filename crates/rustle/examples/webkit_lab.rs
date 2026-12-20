#[cfg(target_os = "macos")]
#[allow(dead_code)]
#[path = "../src/extensions.rs"]
mod extensions;
#[cfg(target_os = "macos")]
#[path = "../src/private_file.rs"]
mod storage;
fn main() {
    #[cfg(target_os = "macos")]
    extensions::run(false, false)
}
