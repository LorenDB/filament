use super::*;
use super::EditorPointer;
use super::drawer_folders::DRAWER_ROW_HEIGHT;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SafeInsets {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
    pub ime_bottom: f32,
}

impl SafeInsets {
    pub fn current() -> Self {
        #[cfg(target_os = "android")]
        {
            let i = gpui::android_bridge::current_insets();
            Self {
                top: i.top,
                bottom: i.bottom,
                left: i.left,
                right: i.right,
                ime_bottom: i.ime_bottom,
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            Self::default()
        }
    }

    pub fn effective_bottom(self) -> f32 {
        self.bottom.max(self.ime_bottom)
    }
}

pub(super) fn sync_soft_keyboard(visible: bool) {
    #[cfg(target_os = "android")]
    {
        gpui::android_bridge::set_soft_keyboard_visible(visible);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = visible;
    }
}

pub(super) fn sync_system_bars(dark: bool) {
    #[cfg(target_os = "android")]
    {
        gpui::android_bridge::set_system_bars_dark(dark);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = dark;
    }
}

pub(super) fn trigger_haptic() {
    #[cfg(target_os = "android")]
    {
        gpui::android_bridge::haptic_feedback();
    }
}

/// Width threshold below which the app switches from the multi-pane desktop
/// layout to the single-pane mobile navigation layout.
pub(super) const MOBILE_BREAKPOINT_WIDTH: f32 = 720.0;
pub(super) const MOBILE_TOP_BAR_HEIGHT: f32 = 52.0;
/// Width of each window control in the phone top bar: a full touch target.
pub(super) const MOBILE_WINDOW_CONTROL_WIDTH: f32 = 44.0;
/// Narrower than this the phone top bar keeps only Close of the window controls,
/// leaving its own buttons room; the window menu (right-click or long press on
/// the bar) and a double-click still minimize and maximize.
pub(super) const MOBILE_ALL_WINDOW_CONTROLS_WIDTH: f32 = 480.0;
/// The Compose button floating over the phone's list: its height and its gap
/// to the window's corner.
const FAB_HEIGHT: f32 = 46.0;
const FAB_MARGIN: f32 = 16.0;
pub(super) const PULL_REFRESH_THRESHOLD_PX: f32 = 56.0;
pub(super) const PULL_REFRESH_MAX_PX: f32 = 88.0;
const DRAWER_OPEN_DURATION: Duration = Duration::from_millis(210);
const DRAWER_CLOSE_DURATION: Duration = Duration::from_millis(180);
const PULL_SNAP_DURATION: Duration = Duration::from_millis(180);
const READER_SLIDE_DURATION: Duration = Duration::from_millis(170);
const UI_ANIM_STEP: Duration = Duration::from_millis(8);

/// Lightweight ease-out cubic scalar transition for crisp mobile UI motion.
#[derive(Debug, Clone, Copy)]
pub(super) struct UiTransition {
    start: f32,
    target: f32,
    current: f32,
    started_at: Instant,
    duration: Duration,
}

impl UiTransition {
    pub fn settled(value: f32) -> Self {
        Self {
            start: value,
            target: value,
            current: value,
            started_at: Instant::now(),
            duration: Duration::ZERO,
        }
    }

    pub fn value(&self) -> f32 {
        self.current
    }

    pub fn is_active(&self) -> bool {
        (self.current - self.target).abs() > 0.001
    }

    pub fn jump_to(&mut self, value: f32) {
        self.start = value;
        self.target = value;
        self.current = value;
        self.duration = Duration::ZERO;
    }

    /// Ends the transition where it was going.
    pub fn finish(&mut self) {
        self.jump_to(self.target);
    }

    pub fn animate_to(&mut self, target: f32, duration: Duration) {
        self.animate_to_at(target, duration, Instant::now());
    }

    pub fn animate_to_at(&mut self, target: f32, duration: Duration, now: Instant) {
        if (self.current - target).abs() <= 0.001 || duration.is_zero() {
            self.jump_to(target);
            return;
        }
        self.start = self.current;
        self.target = target;
        self.started_at = now;
        self.duration = duration;
    }

    /// Advances the transition to `now`; returns `true` while still in motion.
    pub fn step(&mut self, now: Instant) -> bool {
        if !self.is_active() {
            self.current = self.target;
            return false;
        }
        let dur_s = self.duration.as_secs_f32();
        if dur_s <= 0.0 {
            self.current = self.target;
            return false;
        }
        let t = (now.saturating_duration_since(self.started_at).as_secs_f32() / dur_s)
            .clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        self.current = self.start + (self.target - self.start) * eased;
        if t >= 1.0 {
            self.current = self.target;
            false
        } else {
            true
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PullOutcome {
    Idle,
    Pulling,
    ArmedJustNow,
    TriggerSync,
    Released,
}

/// Pure step function for mobile pull-to-refresh overscroll.
pub(super) fn pull_refresh_step(
    current_px: &mut f32,
    armed: &mut bool,
    at_top: bool,
    dy: f32,
    ended: bool,
    is_syncing: bool,
) -> PullOutcome {
    if ended {
        if *current_px <= 0.0 {
            *armed = false;
            return PullOutcome::Idle;
        }
        let should_sync = *current_px >= PULL_REFRESH_THRESHOLD_PX && !is_syncing;
        *current_px = 0.0;
        *armed = false;
        return if should_sync {
            PullOutcome::TriggerSync
        } else {
            PullOutcome::Released
        };
    }

    if at_top && dy > 0.0 {
        let ratio = (*current_px / PULL_REFRESH_MAX_PX).clamp(0.0, 1.0);
        let resistance = 0.58 * (1.0 - ratio * 0.55);
        *current_px = (*current_px + dy * resistance).clamp(0.0, PULL_REFRESH_MAX_PX);
        if *current_px >= PULL_REFRESH_THRESHOLD_PX && !*armed {
            *armed = true;
            return PullOutcome::ArmedJustNow;
        }
        return PullOutcome::Pulling;
    }

    if *current_px > 0.0 && dy < 0.0 {
        *current_px = (*current_px + dy * 0.75).max(0.0);
        if *current_px < PULL_REFRESH_THRESHOLD_PX {
            *armed = false;
        }
        return PullOutcome::Pulling;
    }

    PullOutcome::Idle
}

pub(super) fn responsive_modal_width(viewport_w: f32, desktop_w: f32) -> Pixels {
    px(desktop_w.min((viewport_w - 16.0).max(280.0)))
}

/// Where a menu opened from the phone top bar's button at `x` starts: just
/// under the bar, so it doesn't cover the button.
pub(super) fn below_top_bar(window: &Window, x: Pixels) -> Point<Pixels> {
    let frame = app_frame_bounds(window.viewport_size(), window.window_decorations());
    point(x, frame.top() + px(SafeInsets::current().top + MOBILE_TOP_BAR_HEIGHT))
}

/// How far above the window's bottom edge toasts sit: on a phone, clear of the
/// system's bottom inset (navigation bar, on-screen keyboard) and of the Compose
/// button (`fab_height`, when it shows), or of the reply box.
pub(super) fn toast_bottom_offset(mobile: bool, fab_height: Option<f32>, inset_bottom: f32) -> f32 {
    if !mobile {
        return 20.0;
    }
    let above = match fab_height {
        Some(height) => FAB_MARGIN + height + 12.0,
        None => 76.0,
    };
    inset_bottom + above
}

impl MailApp {
    /// Where toasts sit (see [`toast_bottom_offset`]).
    pub(super) fn toast_bottom(&self, mobile: bool, theme: &FilamentTheme) -> f32 {
        let fab_shown =
            mobile && !self.show_onboarding && !self.compose_open && self.selected_thread_id.is_none();
        let fab_height = fab_shown.then(|| f32::from(theme.sp(FAB_HEIGHT)));
        toast_bottom_offset(mobile, fab_height, SafeInsets::current().effective_bottom())
    }

    pub(super) fn mobile_drawer_visible(&self) -> bool {
        self.mobile_drawer_open || self.mobile_drawer_anim.value() > 0.005
    }

    pub(super) fn set_mobile_drawer(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.mobile_drawer_open == open
            && ((open && self.mobile_drawer_anim.value() >= 0.999)
                || (!open && self.mobile_drawer_anim.value() <= 0.001))
        {
            return;
        }
        self.mobile_drawer_open = open;
        if open {
            self.active_input = ActiveInput::None;
            self.mobile_drawer_anim.animate_to(1.0, DRAWER_OPEN_DURATION);
        } else {
            self.mobile_drawer_anim.animate_to(0.0, DRAWER_CLOSE_DURATION);
        }
        self.ensure_ui_anim_loop(cx);
        cx.notify();
    }

    pub(super) fn animate_mobile_reader_in(&mut self, cx: &mut Context<Self>) {
        self.mobile_reader_anim.jump_to(0.0);
        self.mobile_reader_anim.animate_to(1.0, READER_SLIDE_DURATION);
        self.ensure_ui_anim_loop(cx);
    }

    pub(super) fn ensure_ui_anim_loop(&mut self, cx: &mut Context<Self>) {
        if filament_ui::reduced_motion(cx) {
            // Reduced motion: every transition jumps to its end, and a row swiped
            // away runs its action at once.
            self.mobile_drawer_anim.finish();
            self.pull_refresh_anim.finish();
            self.mobile_reader_anim.finish();
            self.swipe.anim.finish();
            self.step_swipe_anim(Instant::now(), cx);
            cx.notify();
            return;
        }
        if self.ui_anim_running {
            return;
        }
        let any_active = self.mobile_drawer_anim.is_active()
            || self.pull_refresh_anim.is_active()
            || self.mobile_reader_anim.is_active()
            || self.swipe.anim.is_active();
        if !any_active {
            return;
        }
        self.ui_anim_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(UI_ANIM_STEP).await;
                let keep_going = this.update(cx, |app, cx| {
                    let now = Instant::now();
                    let a = app.mobile_drawer_anim.step(now);
                    let b = app.pull_refresh_anim.step(now);
                    let c = app.mobile_reader_anim.step(now);
                    let d = app.step_swipe_anim(now, cx);
                    let still_active = a || b || c || d;
                    if !still_active {
                        app.ui_anim_running = false;
                    }
                    cx.notify();
                    still_active
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn enter_demo_mode(&mut self, cx: &mut Context<Self>) {
        self.demo_mode = true;
        self.show_onboarding = false;
        self.add_account_open = false;
        self.active_input = ActiveInput::None;
        self.store = mock::seed_store();
        self.selected_thread_id = None;
        self.folder_selection = FolderSelection::Role(FolderRole::Inbox);
        self.active_account = None;
        self.filter_mode = FilterMode::All;
        self.search_query.clear();
        self.fts_hits = None;
        if let Some(first) = self.store.accounts.first() {
            self.compose_account_id = first.id.clone();
        }
        self.set_status("Sample inbox loaded — open Settings anytime to connect an account");
        self.sync_braille_state(cx);
        cx.notify();
    }

    /// The phone top bar. When the app draws the window's decorations (a narrow
    /// desktop window, a Linux phone), the bar also moves the window and ends in
    /// its controls, as the desktop title bar does.
    pub(super) fn render_mobile_top_bar(
        &self,
        theme: &FilamentTheme,
        visible_count: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport_w = f32::from(window.viewport_size().width);
        let client_drawn = matches!(window.window_decorations(), Decorations::Client { .. });
        let bar = if self.selection_bar_visible()
            && self.selected_thread_id.is_none()
            && !self.show_onboarding
        {
            // Room left beside the window controls.
            let controls = match (client_drawn, viewport_w >= MOBILE_ALL_WINDOW_CONTROLS_WIDTH) {
                (false, _) => 0.0,
                (true, false) => MOBILE_WINDOW_CONTROL_WIDTH,
                (true, true) => 3.0 * MOBILE_WINDOW_CONTROL_WIDTH,
            };
            self.render_mobile_selection_bar(theme, viewport_w - controls, cx)
        } else {
            self.render_mobile_bar_content(theme, visible_count, cx)
        };
        if !client_drawn {
            return bar;
        }
        div()
            .id("mobile-titlebar")
            .h(px(MOBILE_TOP_BAR_HEIGHT))
            .w_full()
            .flex()
            .flex_row()
            // Touch drags on a window-drag area move the window.
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |e, window, cx| {
                cx.stop_propagation();
                if e.click_count >= 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .on_mouse_down(MouseButton::Right, |e, window, cx| {
                cx.stop_propagation();
                window.show_window_menu(e.position);
            })
            .child(div().flex_1().min_w_0().h_full().child(bar))
            .child(
                div()
                    .h_full()
                    .flex_shrink_0()
                    .bg(theme.surf)
                    .border_b_1()
                    .border_color(theme.line)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.render_window_controls(
                        theme,
                        window.is_maximized(),
                        Some(viewport_w),
                        cx,
                    )),
            )
            .into_any_element()
    }

    fn render_mobile_bar_content(
        &self,
        theme: &FilamentTheme,
        visible_count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.show_onboarding {
            let toggle_icon = match theme.mode.toggle() {
                ThemeMode::Light => Icon::Sun,
                ThemeMode::Dark => Icon::Moon,
            };
            return div()
                .id("mobile-top-bar-onboard")
                .h(px(MOBILE_TOP_BAR_HEIGHT))
                .w_full()
                .px(px(14.0))
                .bg(theme.surf)
                .border_b_1()
                .border_color(theme.line)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_color(theme.ink)
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Filament Mail"),
                )
                .child(
                    fl_button_with_icon(
                        "mobile-btn-theme-onboard",
                        toggle_icon,
                        theme.mode.toggle().label(),
                        None,
                        ButtonVariant::Ghost,
                        theme,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
                )
                .into_any_element();
        }

        // Writing a message: the composer's own bar.
        if self.compose_open {
            return self.render_phone_compose_bar(theme, cx);
        }

        // Reading a thread: back arrow + quick triage actions.
        if let Some(idx) = self.selected_thread_index() {
            let thread = &self.store.threads[idx];
            let flagged = thread.flagged;
            let unread = thread.unread;
            let is_trash = self.folder_selection == FolderSelection::Role(FolderRole::Trash);
            // The latest message's menu, with what the reader's header holds.
            let more = thread.messages.last().map(|m| ContextTarget::MessageMenu(m.id.clone()));
            let more_open = more
                .as_ref()
                .is_some_and(|t| {
                    self.context_menu
                        .as_ref()
                        .is_some_and(|m| m.in_top_bar() && m.target() == t)
                });

            return div()
                .id("mobile-top-bar-reader")
                .h(px(MOBILE_TOP_BAR_HEIGHT))
                .w_full()
                .px(px(8.0))
                .bg(theme.surf)
                .border_b_1()
                .border_color(theme.line)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(4.0))
                .child(
                    fl_icon_button_untipped(
                        "mobile-btn-back-thread",
                        Icon::ArrowLeft,
                        ButtonVariant::Ghost,
                        None,
                        theme,
                    )
                    .w(px(44.0))
                    .h(px(44.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.close_selected_thread(cx))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            fl_icon_button_untipped(
                                "mobile-act-archive",
                                Icon::Archive,
                                ButtonVariant::Ghost,
                                None,
                                theme,
                            )
                            .w(px(44.0))
                            .h(px(44.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.archive_selected(cx);
                                this.close_selected_thread(cx);
                            })),
                        )
                        .child(
                            fl_icon_button_untipped(
                                "mobile-act-flag",
                                if flagged {
                                    Icon::FlagFilled
                                } else {
                                    Icon::Flag
                                },
                                ButtonVariant::Ghost,
                                flagged.then_some(theme.warn),
                                theme,
                            )
                            .w(px(44.0))
                            .h(px(44.0))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_flag_selected(cx))),
                        )
                        .child(
                            fl_icon_button_untipped(
                                "mobile-act-read",
                                if unread {
                                    Icon::MailOpen
                                } else {
                                    Icon::MailUnread
                                },
                                ButtonVariant::Ghost,
                                None,
                                theme,
                            )
                            .w(px(44.0))
                            .h(px(44.0))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.toggle_unread_selected(cx)),
                            ),
                        )
                        .child(
                            fl_icon_button_untipped_hover(
                                "mobile-act-delete",
                                Icon::Trash,
                                ButtonVariant::Ghost,
                                Some(theme.mute),
                                theme.danger,
                                Some(theme.danger.opacity(0.12)),
                                None,
                                theme,
                            )
                            .w(px(44.0))
                            .h(px(44.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_selected(cx);
                                if !is_trash {
                                    this.close_selected_thread(cx);
                                }
                            })),
                        )
                        .when_some(more, |row, target| {
                            row.child(
                                fl_icon_button_untipped(
                                    "mobile-act-more",
                                    Icon::More,
                                    ButtonVariant::Ghost,
                                    None,
                                    theme,
                                )
                                .w(px(44.0))
                                .h(px(44.0))
                                .when(more_open, |b| b.bg(theme.selected))
                                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                    let at = below_top_bar(window, ev.position().x);
                                    this.open_top_bar_menu(at, target.clone(), cx);
                                })),
                            )
                        }),
                )
                .into_any_element();
        }

        // Inline search mode in the mobile top bar.
        if self.mobile_search_open {
            let search_focused = self.active_input == ActiveInput::Search;
            return div()
                .id("mobile-top-bar-search")
                .h(px(MOBILE_TOP_BAR_HEIGHT))
                .w_full()
                .px(px(8.0))
                .bg(theme.surf)
                .border_b_1()
                .border_color(theme.line)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    fl_icon_button_untipped(
                        "mobile-btn-close-search",
                        Icon::ArrowLeft,
                        ButtonVariant::Ghost,
                        None,
                        theme,
                    )
                    .w(px(44.0))
                    .h(px(44.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.mobile_search_open = false;
                        this.clear_search(cx);
                    })),
                )
                .child(
                    div()
                        .id("mobile-search-input")
                        .flex_1()
                        .min_w_0()
                        .h(theme.sp(36.0))
                        .px(px(10.0))
                        .bg(theme.bg)
                        .border_1()
                        .fl_field_edge(FieldState::focused(search_focused), theme)
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .editor_pointer(ActiveInput::Search, cx)
                        .child(self.search_query.render_content(
                            "Search messages…",
                            search_focused,
                            false,
                            false,
                            14.0,
                            20.0,
                            theme,
                        )),
                )
                .when(!self.search_query.is_empty(), |bar| {
                    bar.child(
                        fl_icon_button_untipped(
                            "mobile-btn-clear-search",
                            Icon::Close,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .w(px(36.0))
                        .h(px(36.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.search_query.clear();
                            this.fts_hits = None;
                            this.server_search = None;
                            this.active_input = ActiveInput::Search;
                            cx.notify();
                        })),
                    )
                })
                .into_any_element();
        }

        // Default mobile folder header: Menu + folder title + count + Search/Sync/Settings.
        let folder_label = match &self.folder_selection {
            FolderSelection::Role(r) => r.display_name().to_string(),
            FolderSelection::Custom { mailbox_name, .. } => mailbox_name.clone(),
        };
        let account_sub = self
            .active_account
            .as_deref()
            .and_then(|id| self.store.account_by_id(id))
            .map(|a| a.label.clone());

        let sync_leading = if self.is_syncing {
            fl_spinner(self.spinner_frame, BUTTON_LINE_HEIGHT, theme).into_any_element()
        } else {
            fl_icon(Icon::Sync, ICON_SIZE, theme.mute)
        };

        div()
            .id("mobile-top-bar-list")
            .h(px(MOBILE_TOP_BAR_HEIGHT))
            .w_full()
            .px(px(8.0))
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        fl_icon_button_untipped(
                            "mobile-btn-drawer",
                            Icon::Menu,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .w(px(44.0))
                        .h(px(44.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_mobile_drawer(true, cx);
                        })),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_color(theme.ink)
                                            .text_size(px(16.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(folder_label),
                                    )
                                    .child(
                                        fl_chip(visible_count.to_string(), false, theme)
                                            .flex_shrink_0(),
                                    ),
                            )
                            .when_some(account_sub, |col, acc| {
                                col.child(
                                    div()
                                        .text_color(theme.mute)
                                        .text_size(theme.text(filament_ui::TextStep::Value))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(acc),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        fl_icon_button_untipped(
                            "mobile-btn-open-search",
                            Icon::Search,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .w(px(44.0))
                        .h(px(44.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mobile_search_open = true;
                            this.active_input = ActiveInput::Search;
                            cx.notify();
                        })),
                    )
                    .child(
                        fl_square_button("mobile-btn-sync", sync_leading, ButtonVariant::Ghost, theme)
                            .w(px(44.0))
                            .h(px(44.0))
                            .on_click(cx.listener(|this, _, _, cx| this.trigger_sync(cx))),
                    )
                    .child(
                        fl_icon_button_untipped(
                            "mobile-btn-settings",
                            Icon::Settings,
                            ButtonVariant::Ghost,
                            None,
                            theme,
                        )
                        .w(px(44.0))
                        .h(px(44.0))
                        .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_mobile_filter_bar(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut bar = div()
            .id("mobile-filter-bar")
            .h(theme.target(38.0))
            .w_full()
            .px(px(8.0))
            .bg(theme.bg)
            .border_b_1()
            .border_color(theme.line.opacity(0.45))
            .flex()
            .flex_row()
            .gap(px(4.0));

        for mode in FilterMode::ALL {
            let active = self.filter_mode == mode;
            let group = SharedString::from(format!("mobile-seg-{}", mode.label()));
            bar = bar.child(
                div()
                    .id(group.clone())
                    .group(group.clone())
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter_mode = mode;
                        this.ensure_valid_selection(cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id(SharedString::from(format!("{group}-pill")))
                            .w_full()
                            .h(theme.sp(30.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if active {
                                theme.surf2
                            } else {
                                gpui::transparent_black()
                            })
                            .when(!active, |pill| {
                                pill.group_hover(group.clone(), |s| s.bg(theme.hover))
                                    .group_active(group.clone(), |s| s.bg(theme.pressed))
                            })
                            .text_color(if active { theme.ink } else { theme.mute })
                            .text_size(theme.sz(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .child(mode.label()),
                    ),
            );
        }

        bar.into_any_element()
    }

    pub(super) fn render_mobile_status_banner(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let status = self
            .error_in(ErrorScope::List)
            .or_else(|| self.error_in(ErrorScope::App))?;
        let is_err = true;
        Some(
            div()
                .id("mobile-status-banner")
                .w_full()
                .px(px(14.0))
                .py(px(8.0))
                .bg(theme.surf)
                .border_b_1()
                .border_color(if is_err { theme.danger } else { theme.line })
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(if is_err { theme.danger } else { theme.mute })
                        .text_size(theme.sz(12.0))
                        .child(status.to_string()),
                )
                .child(
                    fl_icon_button_untipped(
                        "mobile-dismiss-status",
                        Icon::Close,
                        ButtonVariant::Ghost,
                        None,
                        theme,
                    )
                    .w(px(44.0))
                    .h(px(44.0))
                    .my(px(-10.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismiss_error(ErrorScope::List, cx);
                        this.dismiss_error(ErrorScope::App, cx);
                    })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_mobile_fab(
        &self,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("mobile-fab-compose")
            .absolute()
            .bottom(px(FAB_MARGIN))
            .right(px(FAB_MARGIN))
            .h(theme.sp(FAB_HEIGHT))
            // A tap here is not also a tap on the conversation under it.
            .occlude()
            .px(px(18.0))
            .bg(theme.sig)
            .border_1()
            .border_color(theme.sig)
            .text_color(theme.on_sig)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .cursor_pointer()
            .active(|s| s.bg(theme.sig.opacity(0.78)))
            .on_click(cx.listener(|this, _, _, cx| this.open_compose(cx)))
            .child(fl_icon(Icon::Compose, theme.sf(16.0), theme.on_sig))
            .child(
                div()
                    .text_size(theme.sz(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Compose"),
            )
            .into_any_element()
    }

    pub(super) fn render_mobile_drawer(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let drawer_w = (viewport_w - 56.0).clamp(240.0, 308.0);
        let hover_bg = theme.hover;
        let pressed_bg = theme.pressed;

        let mut folder_list = div().flex().flex_col();
        for role in self.rail_roles() {
            let active = self.folder_selection == FolderSelection::Role(role);
            let unread = self
                .store
                .unread_count(self.active_account.as_deref(), role);
            folder_list = folder_list.child(
                div()
                    .id(SharedString::from(format!(
                        "drawer-folder-{}",
                        role.display_name()
                    )))
                    .h(theme.sp(DRAWER_ROW_HEIGHT))
                    .pr(px(16.0))
                    .bg(if active {
                        theme.selected
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(!active, |row| {
                        row.hover(move |s| s.bg(hover_bg))
                            .active(move |s| s.bg(pressed_bg))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_mobile_drawer(false, cx);
                        this.selected_thread_id = None;
                        this.open_folder(FolderSelection::Role(role), cx);
                    }))
                    .context_menu(ContextTarget::Folder(FolderSelection::Role(role)), cx)
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(13.0))
                            .child(div().w(px(3.0)).h_full().bg(if active {
                                theme.sig
                            } else {
                                gpui::transparent_black()
                            }))
                            .child(
                                div()
                                    .text_color(if active { theme.ink } else { theme.mute })
                                    .text_size(theme.sz(14.0))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .child(role.display_name()),
                            ),
                    )
                    .when(unread > 0, |row| {
                        row.child(
                            div()
                                .text_color(if active { theme.ink } else { theme.mute })
                                .text_size(theme.sz(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(unread.to_string()),
                        )
                    }),
            );
        }

        let all_active = self.active_account.is_none();
        let mut account_list = div().flex().flex_col().child(
            div()
                .id("drawer-acc-all")
                .h(theme.sp(DRAWER_ROW_HEIGHT))
                .pr(px(16.0))
                .bg(if all_active {
                    theme.selected
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .flex_row()
                .items_center()
                .gap(px(13.0))
                .cursor_pointer()
                .when(!all_active, |row| {
                    row.hover(move |s| s.bg(hover_bg))
                        .active(move |s| s.bg(pressed_bg))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_mobile_drawer(false, cx);
                    this.selected_thread_id = None;
                    this.open_account(None, cx);
                }))
                .child(div().w(px(3.0)).h_full().bg(if all_active {
                    theme.sig
                } else {
                    gpui::transparent_black()
                }))
                .child(
                    div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .bg(if all_active {
                            theme.ink
                        } else {
                            theme.line2
                        }),
                )
                .child(
                    div()
                        .text_color(if all_active { theme.ink } else { theme.mute })
                        .text_size(theme.sz(14.0))
                        .font_weight(if all_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .child("All accounts"),
                ),
        );

        for (acc_idx, acc) in self.store.accounts.iter().enumerate() {
            let acc_id = acc.id.clone();
            let active = self.active_account.as_deref() == Some(acc.id.as_str());
            let unread = self.store.unread_count(Some(&acc.id), FolderRole::Inbox);
            let acc_color = theme.account_color(acc_idx);
            let dot_color = match &acc.status {
                AccountStatus::Connected | AccountStatus::Syncing => acc_color,
                AccountStatus::NeedsAuth(_) => theme.warn,
                AccountStatus::Error(_) => theme.danger,
            };
            let problem_badge = account_problems::badge_word(&acc.status, acc.provider.oauth_only());
            let badge_acc_id = acc.id.clone();
            let (badge_text, badge_color) = match problem_badge {
                Some((word, true)) => (Some(word.to_string()), theme.warn),
                Some((word, false)) => (Some(word.to_string()), theme.danger),
                _ if unread > 0 => (Some(unread.to_string()), theme.mute),
                _ => (None, theme.mute),
            };

            account_list = account_list.child(
                div()
                    .id(SharedString::from(format!("drawer-acc-{}", acc.id)))
                    .h(theme.sp(46.0))
                    .pr(px(16.0))
                    .bg(if active {
                        theme.selected
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .when(!active, |row| {
                        row.hover(move |s| s.bg(hover_bg))
                            .active(move |s| s.bg(pressed_bg))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_mobile_drawer(false, cx);
                        this.selected_thread_id = None;
                        this.open_account(Some(acc_id.clone()), cx);
                    }))
                    .child(
                        div()
                            .h_full()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(13.0))
                            .child(div().w(px(3.0)).h_full().flex_shrink_0().bg(if active {
                                theme.sig
                            } else {
                                gpui::transparent_black()
                            }))
                            .child(
                                div()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .flex_shrink_0()
                                    .bg(dot_color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_color(if active { theme.ink } else { theme.mute })
                                            .text_size(theme.sz(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(acc.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.mute)
                                            .text_size(theme.sz(11.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(acc.email.clone()),
                                    ),
                            ),
                    )
                    .when_some(badge_text, |row, text| {
                        row.child(
                            div()
                                .id(SharedString::from(format!("drawer-acc-badge-{}", acc.id)))
                                .text_color(badge_color)
                                .text_size(theme.sz(11.5))
                                .when(problem_badge.is_some(), |badge| {
                                    // The word is a full-height tap target that opens
                                    // the account's problem in the banner.
                                    badge
                                        .h_full()
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.set_mobile_drawer(false, cx);
                                            this.show_account_problem(&badge_acc_id, cx);
                                        }))
                                })
                                .child(text),
                        )
                    }),
            );
        }

        let drawer_body = div()
            .id("mobile-drawer-scroll-content")
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(16.0))
                    .pt(px(14.0))
                    .pb(px(6.0))
                    .text_color(theme.mute)
                    .text_size(theme.text(filament_ui::TextStep::Value))
                    .font_weight(FontWeight::MEDIUM)
                    .child("MAILBOXES"),
            )
            .child(folder_list)
            .child(
                div()
                    .px(px(16.0))
                    .pt(px(16.0))
                    .pb(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.text(filament_ui::TextStep::Value))
                            .font_weight(FontWeight::MEDIUM)
                            .child(if self.demo_mode {
                                "ACCOUNTS (SAMPLE)"
                            } else {
                                "ACCOUNTS"
                            }),
                    )
                    .child(
                        fl_button_with_icon(
                            "drawer-btn-add-account",
                            Icon::Plus,
                            "Add",
                            None,
                            ButtonVariant::Ghost,
                            theme,
                        )
                        .h(px(44.0))
                        .my(px(-8.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_mobile_drawer(false, cx);
                            this.open_add_account(cx);
                        })),
                    ),
            )
            .child(account_list)
            .children(self.render_drawer_folders(theme, cx));

        let progress = self.mobile_drawer_anim.value().clamp(0.0, 1.0);
        let slide_x = -drawer_w * (1.0 - progress);
        let scrim_color = gpui::Hsla {
            a: theme.scrim.a * progress,
            ..theme.scrim
        };

        div()
            .id("mobile-drawer-overlay")
            .absolute()
            .inset_0()
            .overflow_hidden()
            .occlude()
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, cx| {
                // Swipe left on the open drawer to dismiss it smoothly.
                if this.mobile_drawer_open
                    && !matches!(event.touch_phase, gpui::TouchPhase::Ended)
                {
                    let delta = event.delta.pixel_delta(px(20.0));
                    let dx = f32::from(delta.x);
                    let dy = f32::from(delta.y);
                    if dx < -24.0 && dx.abs() > dy.abs() * 1.4 {
                        this.set_mobile_drawer(false, cx);
                    }
                }
            }))
            .child(
                div()
                    .id("mobile-drawer-scrim")
                    .absolute()
                    .inset_0()
                    .bg(scrim_color)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.set_mobile_drawer(false, cx);
                        }),
                    ),
            )
            .child(
                div()
                    .id("mobile-drawer-panel")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(slide_x))
                    .w(px(drawer_w))
                    .bg(theme.surf)
                    .border_r_1()
                    .border_color(theme.line2)
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .h(px(MOBILE_TOP_BAR_HEIGHT))
                            .px(px(16.0))
                            .border_b_1()
                            .border_color(theme.line)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(theme.ink)
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Filament Mail"),
                            )
                            .child(
                                fl_icon_button_untipped(
                                    "drawer-btn-close",
                                    Icon::Close,
                                    ButtonVariant::Ghost,
                                    None,
                                    theme,
                                )
                                .w(px(44.0))
                                .h(px(44.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_mobile_drawer(false, cx);
                                })),
                            ),
                    )
                    .child(
                        // A column, so the list scrolls within the room left for it.
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(
                                fl_yscroll(&self.rail_scroll, theme, "mobile-drawer-sb", drawer_body)
                                    .flex_1(),
                            ),
                    )
                    .child(
                        div()
                            .id("drawer-btn-settings")
                            .px(px(16.0))
                            .py(px(12.0))
                            .border_t_1()
                            .border_color(theme.line)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_mobile_drawer(false, cx);
                                this.open_settings(cx);
                            }))
                            .child(fl_icon(Icon::Settings, 16.0, theme.mute))
                            .child(
                                div()
                                    .text_color(theme.ink)
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Settings"),
                            ),
                    )
                    .when(self.demo_mode, |panel| {
                        panel.child(
                            div()
                                .px(px(16.0))
                                .py(px(12.0))
                                .border_t_1()
                                .border_color(theme.line)
                                .text_color(theme.mute)
                                .text_size(px(12.0))
                                .child("Sample inbox · tap + Add to connect a real account"),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn handle_mobile_pull_scroll(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        cx: &mut Context<Self>,
    ) {
        let base_handle = self.thread_list_scroll.0.borrow().base_handle.clone();
        let at_top = base_handle.offset().y >= px(-1.0);
        let dy = f32::from(event.delta.pixel_delta(px(20.0)).y);
        let ended = matches!(event.touch_phase, gpui::TouchPhase::Ended);

        let outcome = pull_refresh_step(
            &mut self.pull_refresh_px,
            &mut self.pull_refresh_armed,
            at_top,
            dy,
            ended,
            self.is_syncing,
        );

        match outcome {
            PullOutcome::Idle => {}
            PullOutcome::Pulling => {
                self.pull_refresh_anim.jump_to(self.pull_refresh_px);
                if self.pull_refresh_px > 0.0 {
                    base_handle.set_offset(point(px(0.0), px(0.0)));
                }
                cx.notify();
            }
            PullOutcome::ArmedJustNow => {
                self.pull_refresh_anim.jump_to(self.pull_refresh_px);
                base_handle.set_offset(point(px(0.0), px(0.0)));
                trigger_haptic();
                cx.notify();
            }
            PullOutcome::TriggerSync => {
                self.pull_refresh_anim.animate_to(0.0, PULL_SNAP_DURATION);
                self.ensure_ui_anim_loop(cx);
                self.trigger_sync(cx);
                cx.notify();
            }
            PullOutcome::Released => {
                self.pull_refresh_anim.animate_to(0.0, PULL_SNAP_DURATION);
                self.ensure_ui_anim_loop(cx);
                cx.notify();
            }
        }
    }

    pub(super) fn render_mobile_pull_indicator(
        &self,
        theme: &FilamentTheme,
        width: f32,
    ) -> Option<AnyElement> {
        let height = self.pull_refresh_anim.value();
        if height <= 0.5 {
            return None;
        }
        let progress = (height / PULL_REFRESH_THRESHOLD_PX).clamp(0.0, 1.0);
        let ready = self.pull_refresh_armed || progress >= 1.0;
        let label = if self.is_syncing {
            "Syncing…"
        } else if ready {
            "Release to refresh"
        } else {
            "Pull to refresh"
        };
        let accent = if ready || self.is_syncing {
            theme.sig
        } else {
            theme.mute
        };
        let bar_w = (width * progress).max(0.0);

        Some(
            div()
                .id("mobile-pull-refresh")
                .relative()
                .w_full()
                .h(px(height))
                .flex_shrink_0()
                .overflow_hidden()
                .bg(theme.surf)
                .border_b_1()
                .border_color(theme.line)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(if self.is_syncing {
                    fl_spinner(self.spinner_frame, 14.0, theme).into_any_element()
                } else {
                    fl_icon(Icon::Sync, 14.0, accent)
                })
                .child(
                    div()
                        .text_color(accent)
                        .text_size(px(12.0))
                        .font_weight(if ready {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(label),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .h(px(2.0))
                        .w(px(bar_w))
                        .bg(accent),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_refresh_arms_triggers_and_resets() {
        let mut pull = 0.0;
        let mut armed = false;

        // Pulling down while scrolled away from top does nothing.
        assert_eq!(
            pull_refresh_step(&mut pull, &mut armed, false, 40.0, false, false),
            PullOutcome::Idle
        );
        assert_eq!(pull, 0.0);

        // Pulling down at top accumulates with resistance, then arms at threshold.
        assert_eq!(
            pull_refresh_step(&mut pull, &mut armed, true, 40.0, false, false),
            PullOutcome::Pulling
        );
        assert!(pull > 0.0 && pull < PULL_REFRESH_THRESHOLD_PX);
        assert!(!armed);

        let mut hit_armed = false;
        for _ in 0..8 {
            if pull_refresh_step(&mut pull, &mut armed, true, 30.0, false, false)
                == PullOutcome::ArmedJustNow
            {
                hit_armed = true;
            }
        }
        assert!(hit_armed);
        assert!(armed);
        assert!(pull >= PULL_REFRESH_THRESHOLD_PX && pull <= PULL_REFRESH_MAX_PX);

        // Releasing triggers sync and resets pull state.
        assert_eq!(
            pull_refresh_step(&mut pull, &mut armed, true, 0.0, true, false),
            PullOutcome::TriggerSync
        );
        assert_eq!(pull, 0.0);
        assert!(!armed);
    }

    #[test]
    fn pull_refresh_cancels_when_pushed_back_or_released_early() {
        let mut pull = 0.0;
        let mut armed = false;

        pull_refresh_step(&mut pull, &mut armed, true, 30.0, false, false);
        assert!(pull > 0.0 && pull < PULL_REFRESH_THRESHOLD_PX);
        assert_eq!(
            pull_refresh_step(&mut pull, &mut armed, true, 0.0, true, false),
            PullOutcome::Released
        );
        assert_eq!(pull, 0.0);
    }

    #[test]
    fn toasts_clear_the_compose_button_and_the_system_bars() {
        assert_eq!(toast_bottom_offset(false, None, 0.0), 20.0);
        // Above the Compose button, with a gap, however tall zooming makes it.
        for height in [FAB_HEIGHT, FAB_HEIGHT * 1.25] {
            let bottom = toast_bottom_offset(true, Some(height), 0.0);
            assert!(bottom >= FAB_MARGIN + height + 8.0, "{bottom} for {height}");
        }
        // Android's navigation bar (or the keyboard) lifts the button, and the toasts too.
        let bottom = toast_bottom_offset(true, Some(FAB_HEIGHT), 48.0);
        assert!(bottom >= 48.0 + FAB_MARGIN + FAB_HEIGHT + 8.0);
        assert_eq!(toast_bottom_offset(true, None, 48.0), 48.0 + 76.0);
    }

    #[test]
    fn ui_transition_eases_and_settles() {
        let t0 = Instant::now();
        let mut anim = UiTransition::settled(0.0);
        assert!(!anim.is_active());

        anim.animate_to_at(1.0, Duration::from_millis(200), t0);
        assert!(anim.is_active());

        // Midpoint of ease-out cubic is 1 - (0.5)^3 = 0.875.
        assert!(anim.step(t0 + Duration::from_millis(100)));
        assert!((anim.value() - 0.875).abs() < 0.01, "got {}", anim.value());

        // Settles cleanly at target when duration completes.
        assert!(!anim.step(t0 + Duration::from_millis(200)));
        assert_eq!(anim.value(), 1.0);
        assert!(!anim.is_active());
    }
}
