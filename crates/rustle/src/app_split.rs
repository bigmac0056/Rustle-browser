use super::*;
use crate::split_view::{Command, Envelope, LayoutState, Pair};

impl App {
    pub(super) fn can_split_with(&self, tab: &Tab) -> bool {
        !self.memory
            && !self.in_private()
            && tab.manager.is_none()
            && !tab.private
            && tab.space == self.spaces.active
            && tab.view.as_ref().and_then(WryView::native_content_key) == Some(tab.key())
    }

    fn split_pair_live(&self, pair: &Pair) -> bool {
        pair.space == self.spaces.active
            && [pair.left, pair.right].into_iter().all(|key| {
                self.key_index(key)
                    .is_some_and(|i| self.can_split_with(&self.tabs[i]))
            })
    }

    pub(super) fn split_protects(&self, key: ViewKey) -> bool {
        self.split.borrow().as_ref().is_some_and(|p| p.holds(key))
    }

    fn split_envelope(&self, layout: TabLayout) -> Envelope {
        Envelope {
            chrome: layout.shell,
            page: if self.appearance {
                layout.appearance().1
            } else {
                layout.with_sidebar(self.ai.open).0
            },
            suspended: self.appearance || self.library.visible.is_some(),
        }
    }

    pub(super) fn split_layout_for(&self, layout: TabLayout) -> Option<LayoutState> {
        let mut state = self.split.borrow_mut();
        let pair = state.as_mut()?;
        if !self.split_pair_live(pair) || !pair.holds(self.tabs[self.current()].key()) {
            *state = None;
            return None;
        }
        pair.layout(self.split_envelope(layout), self.tabs[self.current()].key())
    }

    pub(crate) fn split_shell_frame(layout: TabLayout) -> rustle_core::Bounds {
        rustle_core::Bounds {
            x: 0.,
            y: 0.,
            width: (layout.shell.x + layout.shell.width)
                .max(layout.content.x + layout.content.width)
                .round(),
            height: (layout.shell.y + layout.shell.height)
                .max(layout.content.y + layout.content.height)
                .round(),
        }
    }

    /// Resolve each original renderer, not just whichever tab is active.
    pub(crate) fn split_renderers(&self) -> Option<[&WryView; 2]> {
        let split = self.split.borrow();
        let pair = split.as_ref()?;
        if !self.split_pair_live(pair) {
            return None;
        }
        let at = |key| self.tabs[self.key_index(key)?].view.as_ref();
        Some([at(pair.left)?, at(pair.right)?])
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn split_native_order(&self, panes: [&WryView; 2]) -> AppResult<bool> {
        windows_split::panes_above_shell(&self.window, &self.shell, panes)
    }

    pub(crate) fn split_layout(&self) -> Option<LayoutState> {
        self.split_layout_for(self.layout())
    }

    pub(super) fn publish_split_layout(&self, state: Option<LayoutState>) -> AppResult<()> {
        if self.shell_ready && *self.split_published.borrow() != state {
            self.shell_js(&format!("window.rustleUi?.splitLayout?.({})", json!(state)))?;
            *self.split_published.borrow_mut() = state;
        }
        Ok(())
    }

    pub(super) fn retire_split(&mut self) -> bool {
        let Some(pair) = self.split.get_mut().take() else {
            return false;
        };
        self.compare_invalidate();
        let now = Instant::now();
        // Time spent displayed alongside the active pane is not idle time.
        // After leaving, ordinary offload policy starts from this transition.
        for tab in &mut self.tabs {
            if pair.holds(tab.key()) {
                tab.inactive_since = now;
            }
        }
        true
    }

    pub(super) fn retire_invisible_split(&mut self) -> bool {
        let stale = self
            .split
            .borrow()
            .as_ref()
            .is_some_and(|p| !self.split_pair_live(p));
        stale && self.retire_split()
    }

    pub(super) fn split_peer(&self, id: u64) -> Option<u64> {
        self.split.borrow().as_ref()?.peer(id)
    }

    pub(super) fn split_command(&mut self, command: Command) -> AppResult<()> {
        if self.memory || self.in_private() || !self.shell_ready {
            return Ok(());
        }
        match command {
            Command::Open { left, right } => {
                if left != self.active || left == right {
                    return Ok(());
                }
                let (Some(l), Some(r)) = (self.idx_visible(left), self.idx_visible(right)) else {
                    return Ok(());
                };
                if !self.can_split_with(&self.tabs[l]) || !self.can_split_with(&self.tabs[r]) {
                    return Ok(());
                }
                self.retire_split();
                self.start_check = None;
                self.opening_start = None;
                // Invalidate an idle snapshot already queued for either pane.
                self.tabs[l].pending = None;
                self.tabs[r].pending = None;
                let pair = Pair::new(self.tabs[l].key(), self.tabs[r].key(), self.spaces.active);
                *self.split.borrow_mut() = Some(pair);
            }
            Command::Resize { receipt, permille } => {
                let Some(current) = self.split_layout() else {
                    return Ok(());
                };
                if current.suspended {
                    return Ok(());
                }
                let envelope = self.split_envelope(self.layout());
                if !self
                    .split
                    .borrow_mut()
                    .as_mut()
                    .is_some_and(|p| p.resize(receipt, permille, envelope))
                {
                    return Ok(());
                }
                return self.resize();
            }
            Command::Close { receipt } => {
                if self.split_layout().is_none()
                    || !self
                        .split
                        .borrow()
                        .as_ref()
                        .is_some_and(|p| p.current_receipt(receipt))
                {
                    return Ok(());
                }
                self.retire_split();
            }
        }
        self.resize()?;
        self.tabs_ui()
    }

    fn adopt_split_pane(&mut self, id: u64) -> AppResult<bool> {
        let Some(i) = self.idx_visible(id) else {
            return Ok(false);
        };
        let key = self.tabs[i].key();
        if !self.can_split_with(&self.tabs[i]) || !self.split_protects(key) {
            return Ok(false);
        }
        if self.active == id {
            return Ok(true);
        }

        self.permission_authority.borrow_mut().clear();
        self.cancel_palette_focus();
        self.ai_invalidate("Активная область изменилась. Сформируйте предпросмотр заново.");
        let previous = self.current();
        self.tabs[previous].inactive_since = Instant::now();
        self.tabs[i].pending = None;
        self.active = id;
        self.active_normal = id;
        self.dirty = true;
        self.find_revision = self.find_revision.wrapping_add(1);
        self.shell_js("window.rustleUi?.closeFind(); window.rustleUi?.matches('')")?;
        if self.split_layout().is_some_and(|s| s.suspended) {
            self.resize()?;
        }
        self.page()?;
        self.tabs_ui()?;
        self.library_rows()?;
        Ok(true)
    }

    pub(super) fn select_split_pane(&mut self, id: u64, address: bool) -> AppResult<bool> {
        if !self.adopt_split_pane(id)? {
            return Ok(false);
        }
        if address {
            if self.accept_focus {
                self.shell.focus()?;
                self.shell_js("window.rustleUi?.focus('address')")?;
            }
        } else {
            self.focus_content()?;
        }
        Ok(true)
    }

    /// Adopt native focus without ever setting the responder ourselves. When
    /// Shell/AI/another window owns focus, keep the last selected pane.
    pub(crate) fn split_focus_from_responder(&mut self) -> AppResult<()> {
        let Some(candidate) = self.split_peer(self.active) else {
            return Ok(());
        };
        if self.accept_focus
            && self.idx_visible(candidate).is_some_and(|i| {
                self.tabs[i]
                    .view
                    .as_ref()
                    .is_some_and(|v| v.owns_window_responder(&self.window))
            })
            && self.split_layout().is_some_and(|state| !state.suspended)
        {
            self.adopt_split_pane(candidate)?;
        }
        Ok(())
    }
}
