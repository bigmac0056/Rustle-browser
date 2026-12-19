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
    /// Wry rounds the position and size independently on Windows. Snap the
    /// shared endpoints first so adjacent children agree at fractional DPI.
    pub fn snap_edges(b: Bounds, scale: f64) -> Bounds {
        let snap = |n: f64| (n * scale).round() / scale;
        let x = snap(b.x);
        let y = snap(b.y);
        Bounds {
            x,
            y,
            width: snap(b.x + b.width) - x,
            height: snap(b.y + b.height) - y,
        }
    }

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
    /// Temporarily reserve space in the horizontal Chrome child, not an overlay.
    /// Vertical tab bars already use the full height.
    pub fn with_library(self, placement: TabPlacement, open: bool) -> Self {
        let size = if open {
            (self.content.height - 125.).clamp(0., 245.)
        } else {
            0.
        };
        match placement {
            TabPlacement::Top => Self {
                shell: Bounds {
                    height: self.shell.height + size,
                    ..self.shell
                },
                content: Bounds {
                    y: self.content.y + size,
                    height: self.content.height - size,
                    ..self.content
                },
            },
            TabPlacement::Bottom => Self {
                shell: Bounds {
                    y: self.shell.y - size,
                    height: self.shell.height + size,
                    ..self.shell
                },
                content: Bounds {
                    height: self.content.height - size,
                    ..self.content
                },
            },
            _ => self,
        }
    }

    pub fn with_bookmark_bar(mut self, placement: TabPlacement) -> Self {
        let delta = self.content.height.min(30.);
        match placement {
            TabPlacement::Top => self.content.y += delta,
            TabPlacement::Bottom => self.shell.y -= delta,
            _ => return self,
        }
        self.shell.height += delta;
        self.content.height -= delta;
        self
    }
    /// While editing, the existing shell extends behind the content child.
    /// Keep the toolbar at its normal position and reserve a right-hand drawer.
    pub fn appearance(self) -> (Bounds, Bounds, Bounds) {
        let c = self.content;
        let width = if c.width < 480. {
            c.width
        } else {
            338_f64.min(c.width - 210.)
        };
        let page = Bounds {
            width: c.width - width,
            ..c
        };
        let drawer = Bounds {
            x: c.x + page.width,
            width,
            ..c
        };
        let shell = Bounds {
            x: 0.,
            y: 0.,
            width: (self.shell.x + self.shell.width).max(c.x + c.width),
            height: (self.shell.y + self.shell.height).max(c.y + c.height),
        };
        (shell, page, drawer)
    }

    /// The adjacent AI child takes part of the content area, not the tab strip.
    /// Keep at least 125 points for the page; a very narrow window hides the side.
    pub fn with_sidebar(self, open: bool) -> (Bounds, Bounds) {
        let c = self.content;
        let remaining = (c.width - 125.).max(0.);
        let width = if open && remaining >= 180. {
            (c.width * 0.40).clamp(265., 420.).min(remaining)
        } else {
            0.
        };
        (
            Bounds {
                width: c.width - width,
                ..c
            },
            Bounds {
                x: c.x + c.width - width,
                width,
                ..c
            },
        )
    }
}

pub const SPLIT_MIN: u16 = 200;
pub const SPLIT_MAX: u16 = 800;
const SPLIT_PANE_MIN: f64 = 220.;
const SPLIT_GUTTER: f64 = 12.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitBounds {
    pub left: Bounds,
    pub gutter: Bounds,
    pub right: Bounds,
    pub permille: u16,
    pub min: u16,
    pub max: u16,
}

impl SplitBounds {
    /// The Mac child backend quantizes sizes to integer logical points.
    /// Derive all child frames from shared rounded edges before splitting.
    pub fn new(page: Bounds, preferred: u16) -> Option<Self> {
        if ![page.x, page.y, page.width, page.height]
            .iter()
            .all(|n| n.is_finite())
            || !page.has_area()
        {
            return None;
        }
        let x = page.x.round();
        let y = page.y.round();
        let width = (page.x + page.width).round() - x - SPLIT_GUTTER;
        let height = (page.y + page.height).round() - y;
        if !width.is_finite() || !height.is_finite() || width < 2. * SPLIT_PANE_MIN || height <= 0.
        {
            return None;
        }
        let min = ((1000. * SPLIT_PANE_MIN / width).ceil() as u16).max(SPLIT_MIN);
        let max = (1000 - min).min(SPLIT_MAX);
        let permille = preferred.clamp(min, max);
        let left = (width * f64::from(permille) / 1000.).round();
        Some(Self {
            left: Bounds {
                x,
                y,
                width: left,
                height,
            },
            gutter: Bounds {
                x: x + left,
                y,
                width: SPLIT_GUTTER,
                height,
            },
            right: Bounds {
                x: x + left + SPLIT_GUTTER,
                y,
                width: width - left,
                height,
            },
            permille,
            min,
            max,
        })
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
    fn drawer_keeps_the_toolbar_and_fits_all_placements() {
        for placement in PLACEMENTS {
            for w in [0., 210., 700., 932.5, 1500.] {
                let layout = TabLayout::new(w, 560., placement);
                let (shell, page, drawer) = layout.appearance();
                assert_eq!(shell.width, w);
                assert_eq!(shell.height, 560.);
                assert_eq!(page.x + page.width, drawer.x);
                assert_eq!(drawer.y, layout.content.y);
                assert_eq!(drawer.width + page.width, layout.content.width);
                assert!(drawer.x + drawer.width <= w && drawer.width <= 480.);
            }
        }
    }

    #[test]
    fn library_reserves_no_overlay_and_keeps_the_page() {
        for p in PLACEMENTS {
            let closed = TabLayout::new(800., 560., p);
            assert_eq!(closed.with_library(p, false), closed);
            let open = closed.with_library(p, true);
            assert!(open.content.height >= 125.);
            match p {
                TabPlacement::Top => assert_eq!(open.shell.height, open.content.y),
                TabPlacement::Bottom => assert_eq!(open.content.height, open.shell.y),
                _ => assert_eq!(open, closed),
            }
        }
    }

    #[test]
    fn sidebar_uses_only_content_and_is_hidden_when_closed_or_too_narrow() {
        for p in PLACEMENTS {
            let l = TabLayout::new(920., 580., p);
            let (page, ai) = l.with_sidebar(true);
            assert!(page.has_area() && ai.has_area());
            assert_eq!(page.x + page.width, ai.x);
            assert_eq!(ai.x + ai.width, l.content.x + l.content.width);
            assert_eq!((page.y, page.height), (ai.y, ai.height));
            let (page, ai) = l.with_sidebar(false);
            assert_eq!(page, l.content);
            assert!(!ai.has_area());
        }
        let (page, ai) = TabLayout::new(320., 220., TabPlacement::Left).with_sidebar(true);
        assert!(page.has_area());
        assert!(!ai.has_area());
    }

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
    fn two_panes_share_retina_edges_and_never_overlap_sidebar_in_all_placements() {
        for placement in PLACEMENTS {
            let (page, ai) = TabLayout::new(1224.5, 627.5, placement).with_sidebar(true);
            for ratio in [0, 200, 500, 800, u16::MAX] {
                let split = SplitBounds::new(page, ratio).unwrap();
                assert_eq!(split.left.x, page.x.round());
                assert_eq!(split.left.x + split.left.width, split.gutter.x);
                assert_eq!(split.gutter.x + split.gutter.width, split.right.x);
                assert_eq!(split.right.x + split.right.width, ai.x.round());
                assert_eq!(
                    split.right.y + split.right.height,
                    (page.y + page.height).round()
                );
                assert!(split.left.width >= 220. && split.right.width >= 220.);
                assert!((split.min..=split.max).contains(&split.permille));
            }
        }
    }

    #[test]
    fn split_children_share_physical_edges_at_windows_display_scales() {
        for placement in PLACEMENTS {
            let page = TabLayout::new(1365., 769., placement).content;
            for ratio in [350, 499, 600] {
                let pair = SplitBounds::new(page, ratio).unwrap();
                for scale in [1., 1.25, 1.5, 1.75, 2.] {
                    let physical = |v: f64| (v * scale).round() as i32;
                    let [left, gap, right] = [pair.left, pair.gutter, pair.right]
                        .map(|b| TabLayout::snap_edges(b, scale));
                    assert_eq!(physical(left.x) + physical(left.width), physical(gap.x));
                    assert_eq!(physical(gap.x) + physical(gap.width), physical(right.x));
                    assert_eq!(
                        physical(right.x) + physical(right.width),
                        physical(page.x + page.width)
                    );
                    assert_eq!(
                        physical(right.y) + physical(right.height),
                        physical(page.y + page.height)
                    );
                }
            }
        }
    }

    #[test]
    fn pane_constraints_suspend_narrow_or_degenerate_page() {
        let page = Bounds {
            x: 0.,
            y: 0.,
            width: 452.,
            height: 330.,
        };
        let equal = SplitBounds::new(page, 800).unwrap();
        assert_eq!((equal.min, equal.permille, equal.max), (500, 500, 500));
        assert!(
            SplitBounds::new(
                Bounds {
                    width: 451.4,
                    ..page
                },
                500
            )
            .is_none()
        );
        assert!(
            SplitBounds::new(
                Bounds {
                    height: 0.1,
                    ..page
                },
                500
            )
            .is_none()
        );
        assert!(
            SplitBounds::new(
                Bounds {
                    x: f64::INFINITY,
                    ..page
                },
                500
            )
            .is_none()
        );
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
