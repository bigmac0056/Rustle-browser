//! Browser chrome and content geometry, independent of the native drawing backend.
use super::Bounds;
use std::str::FromStr;

pub const HORIZONTAL_CHROME_HEIGHT: f64 = 92.0;
pub const VERTICAL_CHROME_WIDTH: f64 = 240.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TabPlacement {
    #[default]
    Top,
    Left,
    Right,
    Bottom,
}

impl TabPlacement {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Left => "left",
            Self::Right => "right",
            Self::Bottom => "bottom",
        }
    }
}

impl FromStr for TabPlacement {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "top" => Ok(Self::Top),
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "bottom" => Ok(Self::Bottom),
            _ => Err(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabLayout {
    pub shell: Bounds,
    pub content: Bounds,
}

impl TabLayout {
    /// Split the window in logical points with a top-left origin, without overlap or gaps.
    pub fn new(width: f64, height: f64, placement: TabPlacement) -> Self {
        let extent = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        let (width, height) = (extent(width), extent(height));
        let bounds = |x, y, width, height| Bounds {
            x,
            y,
            width,
            height,
        };
        let bar_width = width.min(VERTICAL_CHROME_WIDTH);
        let bar_height = height.min(HORIZONTAL_CHROME_HEIGHT);
        let (content_width, content_height) = (width - bar_width, height - bar_height);
        let (shell, content) = match placement {
            TabPlacement::Top => (
                bounds(0.0, 0.0, width, bar_height),
                bounds(0.0, bar_height, width, content_height),
            ),
            TabPlacement::Bottom => (
                bounds(0.0, content_height, width, bar_height),
                bounds(0.0, 0.0, width, content_height),
            ),
            TabPlacement::Left => (
                bounds(0.0, 0.0, bar_width, height),
                bounds(bar_width, 0.0, content_width, height),
            ),
            TabPlacement::Right => (
                bounds(content_width, 0.0, bar_width, height),
                bounds(0.0, 0.0, content_width, height),
            ),
        };
        Self { shell, content }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACEMENTS: [TabPlacement; 4] = [
        TabPlacement::Top,
        TabPlacement::Left,
        TabPlacement::Right,
        TabPlacement::Bottom,
    ];

    #[test]
    fn split_geometry_abuts_each_edge_with_fractional_logical_size() {
        let w = 855.5;
        let h = 465.5;
        for p in PLACEMENTS {
            let TabLayout {
                shell: s,
                content: c,
            } = TabLayout::new(w, h, p);
            match p {
                TabPlacement::Top | TabPlacement::Bottom => {
                    assert_eq!((s.x, c.x, s.width, c.width), (0.0, 0.0, w, w));
                    assert_eq!(s.height, 92.0);
                    assert_eq!(s.height + c.height, h);
                    if p == TabPlacement::Top {
                        assert_eq!((s.y, c.y), (0.0, s.height));
                    } else {
                        assert_eq!((c.y, s.y), (0.0, c.height));
                    }
                }
                TabPlacement::Left | TabPlacement::Right => {
                    assert_eq!((s.y, c.y, s.height, c.height), (0.0, 0.0, h, h));
                    assert_eq!(s.width, 240.0);
                    assert_eq!(s.width + c.width, w);
                    if p == TabPlacement::Left {
                        assert_eq!((s.x, c.x), (0.0, s.width));
                    } else {
                        assert_eq!((c.x, s.x), (0.0, c.width));
                    }
                }
            }
        }
    }

    #[test]
    fn short_window_clamps_geometry_without_negative_or_infinite_bounds() {
        for p in PLACEMENTS {
            let l = TabLayout::new(16.0, 11.0, p);
            assert_eq!(
                l.shell,
                Bounds {
                    x: 0.0,
                    y: 0.0,
                    width: 16.0,
                    height: 11.0
                }
            );
            assert!(!l.content.has_area());
            for v in [0.0, -2.0, f64::NAN, f64::INFINITY] {
                let l = TabLayout::new(v, v, p);
                assert!(!l.shell.has_area() && !l.content.has_area());
                assert!(l.shell.width.is_finite() && l.content.height.is_finite());
            }
        }
    }

    #[test]
    fn placement_wire_values_roundtrip() {
        assert_eq!(TabPlacement::default(), TabPlacement::Top);
        for p in PLACEMENTS {
            assert_eq!(p.as_str().parse(), Ok(p));
        }
        assert!("corner".parse::<TabPlacement>().is_err());
    }
}
