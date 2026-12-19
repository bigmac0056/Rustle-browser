//! Backend-independent surface roles, layout in logical points, and shell messages.
#![forbid(unsafe_code)]

mod address;
pub use address::{
    AddressError, SearchEngine, parse_address, parse_address_with_engine, safe_download_name,
};
mod tab_layout;
pub use tab_layout::{
    HORIZONTAL_CHROME_HEIGHT, SPLIT_MAX, SPLIT_MIN, SplitBounds, TabLayout, TabPlacement,
    VERTICAL_CHROME_WIDTH,
};

pub const SHELL_HEIGHT: f64 = 56.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Shell,
    Content,
    Ai,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    pub fn has_area(self) -> bool {
        self.width > 0.0 && self.height > 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub shell: Bounds,
    pub content: Bounds,
}

impl Layout {
    /// Top-left origin. Empty surfaces are hidden, never forced beyond the window.
    pub fn new(width: f64, height: f64) -> Self {
        let extent = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        let width = extent(width);
        let height = extent(height);
        let top = height.min(SHELL_HEIGHT);
        Self {
            shell: Bounds {
                x: 0.,
                y: 0.,
                width,
                height: top,
            },
            content: Bounds {
                x: 0.,
                y: top,
                width,
                height: height - top,
            },
        }
    }
}

pub trait BrowserEngine {
    type Error;
    type View: TabView<Error = Self::Error>;
    fn create_view(&self, surface: Surface, initial: Bounds) -> Result<Self::View, Self::Error>;
}

pub trait TabView {
    type Error;
    fn set_bounds(&self, bounds: Bounds) -> Result<(), Self::Error>;
    fn set_visible(&self, visible: bool) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCommand {
    Ready,
}

/// The native creator supplies the surface identity; message text cannot choose it.
pub fn command_from(sender: Surface, body: &str) -> Option<ShellCommand> {
    match (sender, body) {
        (Surface::Shell, "ready") => Some(ShellCommand::Ready),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_layout_is_contiguous_at_fractional_sizes() {
        let l = Layout::new(701.5, 411.5);
        assert_eq!(
            l.shell,
            Bounds {
                x: 0.,
                y: 0.,
                width: 701.5,
                height: 56.
            }
        );
        assert_eq!(
            l.content,
            Bounds {
                x: 0.,
                y: 56.,
                width: 701.5,
                height: 355.5
            }
        );
        assert_eq!(l.shell.height + l.content.height, 411.5);
    }

    #[test]
    fn tiny_window_does_not_overrun_the_viewport() {
        let l = Layout::new(40., 10.);
        assert_eq!(l.shell.height, 10.);
        assert_eq!(l.content.y, 10.);
        assert!(!l.content.has_area());
    }

    #[test]
    fn invalid_or_zero_extent_is_hidden() {
        for x in [0., -1., f64::NAN, f64::INFINITY] {
            let l = Layout::new(x, 100.);
            assert!(!l.shell.has_area() && !l.content.has_area());
            assert!(!Layout::new(100., x).shell.has_area());
        }
    }

    #[test]
    fn content_has_no_shell_authority() {
        assert_eq!(command_from(Surface::Content, "ready"), None);
        assert_eq!(command_from(Surface::Content, "Shell:ready"), None);
        assert_eq!(
            command_from(Surface::Shell, "ready"),
            Some(ShellCommand::Ready)
        );
        assert_eq!(command_from(Surface::Shell, "ready\n"), None);
        assert_eq!(command_from(Surface::Shell, "unknown"), None);
    }
}
