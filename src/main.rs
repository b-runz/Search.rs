#![windows_subsystem = "windows"]
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::time::Duration;
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    Root, Theme, ThemeMode,
    h_flex, v_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use gpui_component_assets::Assets;

#[cfg(windows)]
mod win32 {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Graphics::Dwm::{
            DwmSetWindowAttribute,
            DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_NONE,
            DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED,
        },
        UI::{
            Input::KeyboardAndMouse::ReleaseCapture,
            WindowsAndMessaging::{
                GetWindowLongW, PostMessageW, SetWindowLongW, SetWindowPos,
                GWL_STYLE,
                SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
                WM_NCLBUTTONDOWN,
                WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
            },
        },
    };

    pub fn start_drag(window: &gpui::Window) {
        let Ok(handle) = <gpui::Window as HasWindowHandle>::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
        let hwnd = HWND(h.hwnd.get() as *mut core::ffi::c_void);
        unsafe {
            let _ = ReleaseCapture();
            let _ = PostMessageW(Some(hwnd), WM_NCLBUTTONDOWN, WPARAM(2), LPARAM(0));
        }
    }

    pub fn apply_transparency(window: &gpui::Window) {
        let Ok(handle) = <gpui::Window as HasWindowHandle>::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else { return };
        let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            SetWindowLongW(
                hwnd,
                GWL_STYLE,
                (style & !(WS_SYSMENU.0 | WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0 | WS_MINIMIZEBOX.0))
                    as i32,
            );

            let _ = SetWindowPos(
                hwnd,
                None,
                0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );

            let ncrp = DWMNCRP_DISABLED;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY,
                &ncrp as *const _ as _,
                std::mem::size_of_val(&ncrp) as u32,
            );

            let no_color = DWMWA_COLOR_NONE;
            let sz = std::mem::size_of_val(&no_color) as u32;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &no_color as *const u32 as _, sz);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &no_color as *const u32 as _, sz);
        }
    }
}

actions!(search_app, [EscapeSearch, NavUp, NavDown]);

// ── Data ─────────────────────────────────────────────────────────────────────

struct SearchResult {
    name: String,
    path: String,
    preview: String,
}

// ── Query parsing ────────────────────────────────────────────────────────────

struct QueryParts {
    ext: Option<String>,
    name_pattern: Option<String>,
    content_terms: Vec<String>,
}

impl QueryParts {
    fn is_empty(&self) -> bool {
        self.ext.is_none() && self.name_pattern.is_none() && self.content_terms.is_empty()
    }
    fn highlight_term(&self) -> String {
        self.content_terms.join(" ")
    }
}

fn parse_query(query: &str) -> QueryParts {
    let mut parts = QueryParts { ext: None, name_pattern: None, content_terms: vec![] };
    for token in query.split_whitespace() {
        if let Some(ext) = token.strip_prefix("ext:") {
            parts.ext = Some(ext.trim_start_matches('.').to_lowercase());
        } else if let Some(pat) = token.strip_prefix("name:") {
            parts.name_pattern = Some(pat.to_string());
        } else {
            parts.content_terms.push(token.to_lowercase());
        }
    }
    parts
}

fn glob_match(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None       => t.is_empty(),
            Some(&'*') => (0..=t.len()).any(|i| go(&p[1..], &t[i..])),
            Some(&'?') => !t.is_empty() && go(&p[1..], &t[1..]),
            Some(c)    => !t.is_empty() && *c == t[0] && go(&p[1..], &t[1..]),
        }
    }
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    go(&p, &t)
}

fn name_matches(pattern: &str, filename: &str) -> bool {
    if pattern.contains('*') || pattern.contains('?') {
        glob_match(pattern, filename)
    } else {
        filename.to_lowercase().contains(&pattern.to_lowercase())
    }
}

fn detect_language(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "rs" => "rust",
        "js" | "jsx" => "javascript",
        "ts" => "typescript",
        "tsx" => "tsx",
        "py" => "python",
        "go" => "go",
        "md" | "markdown" => "markdown",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" => "css",
        "sh" | "bash" => "bash",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" => "cpp",
        "java" => "java",
        "rb" => "ruby",
        "sql" => "sql",
        "cs" => "csharp",
        _ => "",
    }
}

fn make_relative_path(full: &str, base: &str) -> String {
    let base = base.trim_end_matches(['/', '\\']);
    if let Some(rel) = full.strip_prefix(base) {
        let rel = rel.trim_start_matches(['/', '\\']);
        if rel.is_empty() { ".".into() } else { rel.into() }
    } else {
        full.into()
    }
}

fn path_segments(path: &str) -> Vec<(String, String)> {
    use std::path::{Component, PathBuf};
    let mut segments: Vec<(String, String)> = Vec::new();
    let mut current = PathBuf::new();

    for component in std::path::Path::new(path).components() {
        current.push(component);
        match component {
            Component::Prefix(p) => {
                segments.push((
                    p.as_os_str().to_string_lossy().into_owned(),
                    current.to_string_lossy().into_owned(),
                ));
            }
            Component::RootDir => {
                if let Some(last) = segments.last_mut() {
                    last.1 = current.to_string_lossy().into_owned();
                } else {
                    segments.push(("/".into(), current.to_string_lossy().into_owned()));
                }
            }
            Component::Normal(n) => {
                segments.push((
                    n.to_string_lossy().into_owned(),
                    current.to_string_lossy().into_owned(),
                ));
            }
            _ => {}
        }
    }

    segments
}

// ── View ─────────────────────────────────────────────────────────────────────

struct SearchApp {
    dir: String,
    path_editing: bool,
    path_input_state: Entity<InputState>,
    copy_path_state: Entity<InputState>,
    copy_path_rendered: bool,
    copy_path_closing: bool,
    copy_path_epoch: u64,
    copy_confirmed: bool,
    copy_confirm_epoch: u64,
    input_state: Entity<InputState>,
    viewer_state: Option<Entity<InputState>>,
    file_list_focus: FocusHandle,
    results_rendered: bool,
    is_closing: bool,
    anim_epoch: u64,
    query: SharedString,
    highlight_term: SharedString,
    selected_index: usize,
    results: Vec<SearchResult>,
    searching: bool,
    search_generation: u64,
    search_cancel: Option<Arc<AtomicBool>>,
    progress_rendered: bool,
    progress_closing: bool,
    progress_epoch: u64,
    viewer_needs_update: bool,
    _subscriptions: Vec<Subscription>,
}

impl SearchApp {
    fn new(window: &mut Window, cx: &mut Context<Self>, dir: String) -> Self {
        let file_list_focus = cx.focus_handle();

        let input_state = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Type to search…")
        });

        let path_input_state = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Enter path…")
        });

        let copy_path_state = cx.new(|cx| InputState::new(window, cx));

        let mut subs = vec![
            cx.subscribe_in(&input_state, window, {
                let input_state = input_state.clone();
                move |this: &mut SearchApp, _, ev: &InputEvent, _window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        let query = input_state.read(cx).value().to_string();
                        if !query.is_empty() {
                            this.start_search(query, cx);
                        }
                    }
                }
            }),
        ];

        subs.push(cx.subscribe_in(&copy_path_state, window, {
            move |this: &mut SearchApp, _, ev: &InputEvent, _window, cx| {
                if let InputEvent::Blur = ev {
                    if this.copy_path_rendered && !this.copy_path_closing {
                        this.copy_path_closing = true;
                        this.copy_path_epoch += 1;
                        cx.notify();
                    }
                }
            }
        }));

        subs.push(cx.subscribe_in(&path_input_state, window, {
            let path_input_state = path_input_state.clone();
            move |this: &mut SearchApp, _, ev: &InputEvent, _window, cx| {
                match ev {
                    InputEvent::PressEnter { .. } => {
                        let new_dir = path_input_state.read(cx).value().to_string();
                        this.path_editing = false;
                        this.navigate_to(new_dir, cx);
                    }
                    InputEvent::Blur => {
                        if this.path_editing {
                            this.path_editing = false;
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }
        }));

        Self {
            dir: dir.clone(),
            path_editing: false,
            path_input_state,
            copy_path_state,
            copy_path_rendered: false,
            copy_path_closing: false,
            copy_path_epoch: 0,
            copy_confirmed: false,
            copy_confirm_epoch: 0,
            input_state,
            viewer_state: None,
            file_list_focus,
            results_rendered: false,
            is_closing: false,
            anim_epoch: 0,
            query: "".into(),
            highlight_term: "".into(),
            selected_index: 0,
            results: vec![],
            searching: false,
            search_generation: 0,
            search_cancel: None,
            progress_rendered: false,
            progress_closing: false,
            progress_epoch: 0,
            viewer_needs_update: false,
            _subscriptions: subs,
        }
    }

    fn update_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let update = self.results.get(self.selected_index).map(|r| {
            (detect_language(&r.name), r.preview.clone())
        });
        let highlight = self.highlight_term.to_string();
        if let Some((lang, content)) = update {
            if self.viewer_state.is_none() {
                self.viewer_state = Some(cx.new(|cx| {
                    InputState::new(window, cx)
                        .code_editor(lang)
                        .line_number(true)
                        .soft_wrap(true)
                        .searchable(true)
                }));
            }
            self.viewer_state.as_ref().unwrap().update(cx, |state, cx| {
                state.set_highlighter(lang, cx);
                state.set_value(content, window, cx);
                state.highlight_query(&highlight, window, cx);
            });
        }
    }

    fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        // Cancel any ongoing search
        if let Some(cancel) = self.search_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }

        self.search_generation += 1;
        let generation = self.search_generation;

        let parts = parse_query(&query);
        self.highlight_term = parts.highlight_term().into();
        self.query = query.clone().into();
        self.results.clear();
        self.selected_index = 0;

        if parts.is_empty() {
            if self.results_rendered && !self.is_closing {
                self.is_closing = true;
                self.anim_epoch += 1;
            }
            if self.progress_rendered && !self.progress_closing {
                self.progress_closing = true;
                self.progress_epoch += 1;
            }
            self.searching = false;
            cx.notify();
            return;
        }

        // Hide results panel while the new search is running
        if self.results_rendered && !self.is_closing {
            self.is_closing = true;
            self.anim_epoch += 1;
        }

        // Show progress bar
        self.searching = true;
        self.progress_rendered = true;
        self.progress_closing = false;
        self.progress_epoch += 1;

        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.search_cancel = Some(cancel_flag.clone());

        let dir = self.dir.clone();
        let (tx, rx) = async_channel::unbounded::<SearchResult>();

        // Blocking I/O in a background OS thread
        std::thread::spawn(move || {
            let parts = parse_query(&query);

            for entry in walkdir::WalkDir::new(&dir)
                .follow_links(false)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
            {
                if cancel_flag.load(Ordering::Relaxed) { break; }

                let name = entry.file_name().to_string_lossy().to_string();

                if let Some(ref ext) = parts.ext {
                    let matches = if ext.contains('*') || ext.contains('?') {
                        name_matches(ext, &name)
                    } else {
                        name.rsplit('.').next().unwrap_or("").to_lowercase() == *ext
                    };
                    if !matches { continue; }
                }

                if let Some(ref pat) = parts.name_pattern {
                    if !name_matches(pat, &name) { continue; }
                }

                let path = entry.path().parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();

                let preview: String = if !parts.content_terms.is_empty() {
                    let content = match std::fs::read_to_string(entry.path()) {
                        Ok(c) => c,
                        Err(_) => continue,
                    };
                    let lower = content.to_lowercase();
                    if !parts.content_terms.iter().all(|t| lower.contains(t.as_str())) {
                        continue;
                    }
                    content.chars().take(8_000).collect()
                } else {
                    std::fs::read_to_string(entry.path())
                        .unwrap_or_default()
                        .chars()
                        .take(8_000)
                        .collect()
                };

                if tx.send_blocking(SearchResult { name, path, preview }).is_err() {
                    break;
                }
            }
            // tx dropped → channel closes
        });

        // Async receiver: drains channel and updates UI in batches
        cx.spawn(async move |this: WeakEntity<SearchApp>, cx: &mut AsyncApp| {
            loop {
                let first = match rx.recv().await {
                    Ok(r) => r,
                    Err(_) => break,
                };

                // Collect any immediately available results (up to 50)
                let mut batch = vec![first];
                while let Ok(r) = rx.try_recv() {
                    batch.push(r);
                    if batch.len() >= 50 { break; }
                }

                let cont = this.update(cx, move |app: &mut SearchApp, cx| {
                    if app.search_generation == generation {
                        let was_empty = app.results.is_empty();
                        app.results.extend(batch);
                        if was_empty {
                            app.viewer_needs_update = true;
                            app.results_rendered = true;
                            app.is_closing = false;
                            app.anim_epoch += 1;
                        }
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if !matches!(cont, Ok(true)) { break; }
            }

            // Search finished (or cancelled)
            let _ = this.update(cx, |app: &mut SearchApp, cx| {
                if app.search_generation == generation {
                    app.searching = false;
                    app.progress_closing = true;
                    app.progress_epoch += 1;
                    if app.results.is_empty() && app.results_rendered && !app.is_closing {
                        app.is_closing = true;
                        app.anim_epoch += 1;
                    }
                    cx.notify();
                }
            });
        }).detach();

        cx.notify();
    }

    fn show_copy_path(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.copy_path_state.read(cx).value().to_string();
        if self.copy_path_rendered && !self.copy_path_closing && current == path {
            self.copy_path_closing = true;
            self.copy_path_epoch += 1;
        } else {
            self.copy_path_rendered = true;
            self.copy_path_closing = false;
            self.copy_path_epoch += 1;
            self.copy_path_state.update(cx, |state, cx| {
                state.set_value(path, window, cx);
                state.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn enter_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.path_editing {
            self.path_editing = true;
            let dir = self.dir.clone();
            self.path_input_state.update(cx, |state, cx| {
                state.set_value(dir, window, cx);
                state.focus(window, cx);
            });
            cx.notify();
        }
    }

    fn navigate_to(&mut self, new_dir: String, cx: &mut Context<Self>) {
        self.dir = new_dir;
        self.path_editing = false;
        if !self.query.is_empty() {
            let query = self.query.to_string();
            self.start_search(query, cx);
        }
        cx.notify();
    }

    fn on_escape(&mut self, _: &EscapeSearch, _: &mut Window, cx: &mut Context<Self>) {
        if self.path_editing {
            self.path_editing = false;
            cx.notify();
        } else if self.copy_path_rendered && !self.copy_path_closing {
            self.copy_path_closing = true;
            self.copy_path_epoch += 1;
            cx.notify();
        } else if self.results_rendered && !self.is_closing {
            self.is_closing = true;
            self.anim_epoch += 1;
            cx.notify();
        } else {
            cx.quit();
        }
    }

    fn on_nav_up(&mut self, _: &NavUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.results_rendered && !self.is_closing && self.selected_index > 0 {
            self.selected_index -= 1;
            window.focus(&self.file_list_focus, cx);
            self.update_viewer(window, cx);
            cx.notify();
        }
    }

    fn on_nav_down(&mut self, _: &NavDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.results_rendered && !self.is_closing
            && self.selected_index + 1 < self.results.len()
        {
            self.selected_index += 1;
            window.focus(&self.file_list_focus, cx);
            self.update_viewer(window, cx);
            cx.notify();
        }
    }
}

impl Render for SearchApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Apply deferred viewer update triggered by async search task
        if self.viewer_needs_update {
            self.viewer_needs_update = false;
            self.update_viewer(window, cx);
        }

        // ── Palette ───────────────────────────────────────────────────────────
        const CARD_BG:    u32 = 0x13102a;
        const HEADER_BG:  u32 = 0x1c1538;
        const BORDER:     u32 = 0x3b2d6e;
        const ACCENT:     u32 = 0x7c3aed;
        const SEG_FG:     u32 = 0x9d84c7;
        const SEG_LAST:   u32 = 0xe2d9f3;
        const SEG_HOVER:  u32 = 0x2d2060;
        const SEP_FG:     u32 = 0x4a3d7a;
        const ROW_BG:     u32 = 0x16102b;
        const ROW_SEL:    u32 = 0x2d2060;
        const ROW_ACCENT: u32 = 0x7c3aed;
        const ICON_BG:    u32 = 0x5b21b6;
        const TEXT_FG:    u32 = 0xe2d9f3;
        const TEXT_MUTED: u32 = 0x9d84c7;
        const TEXT_HINT:  u32 = 0xb39ddc;
        const BODY_H:     f32 = 500.;

        // ── Snapshot state for closures ───────────────────────────────────────
        let results_rendered   = self.results_rendered;
        let is_closing         = self.is_closing;
        let anim_epoch         = self.anim_epoch;
        let selected           = self.selected_index;
        let input_state        = self.input_state.clone();
        let viewer_state       = self.viewer_state.clone(); // None until first file selected
        let path_input_state   = self.path_input_state.clone();
        let copy_path_state    = self.copy_path_state.clone();
        let copy_path_rendered = self.copy_path_rendered;
        let copy_path_closing  = self.copy_path_closing;
        let copy_path_epoch    = self.copy_path_epoch;
        let file_list_focus    = self.file_list_focus.clone();
        let file_list_active   = file_list_focus.is_focused(window);
        let path_editing       = self.path_editing;
        let display_dir        = self.dir.clone();
        let progress_rendered  = self.progress_rendered;
        let progress_closing   = self.progress_closing;
        let progress_epoch     = self.progress_epoch;
        let result_count       = self.results.len();
        let searching          = self.searching;
        let copy_path_value: String = self.copy_path_state.read(cx).value().to_string();
        let copy_confirmed           = self.copy_confirmed;
        let copy_confirm_epoch       = self.copy_confirm_epoch;

        // ── Result rows ───────────────────────────────────────────────────────
        let result_rows: Vec<_> = self.results
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let is_sel    = i == selected;
                let bg        = if is_sel { rgb(ROW_SEL) } else { rgb(ROW_BG) };
                let indicator = if is_sel { rgb(ROW_ACCENT) } else { rgb(ROW_BG) };

                let rel_path  = make_relative_path(&r.path, &display_dir);
                let full_path = {
                    let mut p = std::path::PathBuf::from(&r.path);
                    p.push(&r.name);
                    p.to_string_lossy().into_owned()
                };

                let ext = r.name.rsplit('.').next().unwrap_or("").to_uppercase();
                let icon_label: SharedString = ext.chars().take(4).collect::<String>().into();

                div()
                    .w_full()
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _ev, window, cx| {
                        this.selected_index = i;
                        window.focus(&this.file_list_focus, cx);
                        this.update_viewer(window, cx);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .gap_3()
                            .items_center()
                            .bg(bg)
                            .border_l_4()
                            .border_color(indicator)
                            .child(
                                div()
                                    .size(px(36.))
                                    .rounded_md()
                                    .bg(rgb(ICON_BG))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .text_size(px(9.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0xFFFFFF))
                                            .child(icon_label),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .overflow_hidden()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(TEXT_FG))
                                            .truncate()
                                            .child(r.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(TEXT_MUTED))
                                            .truncate()
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(|s| s.text_color(rgb(TEXT_HINT)))
                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _ev, window, cx| {
                                                cx.stop_propagation();
                                                this.show_copy_path(full_path.clone(), window, cx);
                                            }))
                                            .child(rel_path),
                                    ),
                            ),
                    )
            })
            .collect();

        // ── Breadcrumb / path-input element ───────────────────────────────────
        let segments  = path_segments(&self.dir);
        let seg_count = segments.len();

        let path_bar: AnyElement = if path_editing {
            Input::new(&path_input_state)
                .w_full()
                .into_any_element()
        } else {
            let crumbs: Vec<AnyElement> = segments
                .into_iter()
                .enumerate()
                .map(|(i, (label, full_path))| {
                    let is_last = i + 1 == seg_count;
                    h_flex()
                        .gap(px(2.))
                        .items_center()
                        .flex_shrink_0()
                        .child(
                            div()
                                .px(px(5.))
                                .py(px(2.))
                                .rounded_md()
                                .text_sm()
                                .cursor(CursorStyle::PointingHand)
                                .text_color(if is_last { rgb(SEG_LAST) } else { rgb(SEG_FG) })
                                .font_weight(if is_last { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                .hover(|s| s.bg(rgb(SEG_HOVER)))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _ev, _window, cx| {
                                    cx.stop_propagation();
                                    this.navigate_to(full_path.clone(), cx);
                                }))
                                .child(label),
                        )
                        .when(!is_last, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(SEP_FG))
                                    .flex_shrink_0()
                                    .child("›"),
                            )
                        })
                        .into_any_element()
                })
                .collect();

            h_flex()
                .w_full()
                .gap(px(0.))
                .items_center()
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _ev, window, cx| {
                    this.enter_path_edit(window, cx);
                }))
                .children(crumbs)
                .into_any_element()
        };

        // ── Root layout ───────────────────────────────────────────────────────
        v_flex()
            .key_context("SearchApp")
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::on_nav_up))
            .on_action(cx.listener(Self::on_nav_down))
            .size_full()
            .bg(hsla(0., 0., 0., 0.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .w(px(900.))
                    .rounded_xl()
                    .overflow_hidden()
                    .shadow_lg()
                    .bg(rgb(CARD_BG))
                    // ── Header ────────────────────────────────────────────────
                    .child(
                        h_flex()
                            .px_5()
                            .py(px(10.))
                            .gap_3()
                            .items_end()
                            .bg(rgb(HEADER_BG))
                            .border_b_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(ACCENT))
                                    .flex_shrink_0()
                                    .pb(px(2.))
                                    .child(">"),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap(px(6.))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .overflow_hidden()
                                                    .child(path_bar),
                                            )
                                            .child({
                                                const DOT: u32 = 0x5b4d8a;
                                                let dot = || div().size(px(3.5)).rounded_full().bg(rgb(DOT));
                                                let row = || h_flex().gap(px(3.5)).child(dot()).child(dot()).child(dot());
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(4.))
                                                    .flex()
                                                    .items_center()
                                                    .cursor(CursorStyle::PointingHand)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|_, _, window, _| {
                                                            #[cfg(windows)]
                                                            win32::start_drag(window);
                                                        }),
                                                    )
                                                    .child(
                                                        v_flex()
                                                            .gap(px(3.5))
                                                            .child(row())
                                                            .child(row())
                                                            .child(row()),
                                                    )
                                            }),
                                    )
                                    .child(Input::new(&input_state)),
                            ),
                    )
                    // ── Animated results body ─────────────────────────────────
                    .when(results_rendered, |card| {
                        card.child(
                            h_flex()
                                .overflow_hidden()
                                // File list with themed auto-fading scrollbar
                                .child(
                                    v_flex()
                                        .track_focus(&file_list_focus)
                                        .id("file-list")
                                        .w(px(280.))
                                        .flex_shrink_0()
                                        .h(px(BODY_H))
                                        .border_r_1()
                                        .border_color(if file_list_active { rgb(ACCENT) } else { rgb(BORDER) })
                                        .children(result_rows)
                                        .overflow_y_scrollbar()
                                )
                                .child(
                                    Input::new(viewer_state.as_ref().unwrap())
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .flex_1()
                                        .h_full()
                                )
                                .with_animation(
                                    ElementId::NamedInteger("results-body".into(), anim_epoch),
                                    Animation::new(Duration::from_millis(300))
                                        .with_easing(move |t| {
                                            if is_closing { t * t * t } else { 1.0 - (1.0 - t).powi(3) }
                                        }),
                                    move |el, delta| {
                                        let t = if is_closing { 1.0 - delta } else { delta };
                                        el.h(px(BODY_H * t)).opacity(t)
                                    },
                                ),
                        )
                    })
                    // ── Progress bar: folds in while searching ────────────────
                    .when(progress_rendered, |card| {
                        const PROG_H: f32 = 26.;
                        let label: SharedString = if searching {
                            format!("Searching…  {} result{}", result_count,
                                if result_count == 1 { "" } else { "s" }).into()
                        } else {
                            format!("{} result{} found", result_count,
                                if result_count == 1 { "" } else { "s" }).into()
                        };
                        card.child(
                            h_flex()
                                .overflow_hidden()
                                .px_4()
                                .gap_2()
                                .items_center()
                                .bg(rgb(0x0d0b1e))
                                .border_t_1()
                                .border_color(rgb(BORDER))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(TEXT_MUTED))
                                        .child(label),
                                )
                                .with_animation(
                                    ElementId::NamedInteger("progress-bar".into(), progress_epoch),
                                    Animation::new(Duration::from_millis(200))
                                        .with_easing(move |t| {
                                            if progress_closing { t * t * t } else { 1.0 - (1.0 - t).powi(3) }
                                        }),
                                    move |el, delta| {
                                        let t = if progress_closing { 1.0 - delta } else { delta };
                                        el.h(px(PROG_H * t)).opacity(t)
                                    },
                                ),
                        )
                    })
                    // ── Full-path bar: folds down on path-label click ─────────
                    .when(copy_path_rendered, |card| {
                        const BAR_H: f32 = 36.;
                        card.child(
                            h_flex()
                                .overflow_hidden()
                                .px_4()
                                .gap_3()
                                .items_center()
                                .border_t_1()
                                .border_color(rgb(BORDER))
                                .bg(rgb(0x110d24))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(SEG_FG))
                                        .flex_shrink_0()
                                        .child("Full path"),
                                )
                                .child(
                                    Input::new(&copy_path_state)
                                        .disabled(true)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .flex_1(),
                                )
                                .child({
                                    let icon_color = rgb(SEG_FG);
                                    let icon_bg    = rgb(0x110d24u32);
                                    let icon: AnyElement = if copy_confirmed {
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(18.))
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0x4ade80u32))
                                            .child("✓")
                                            .into_any_element()
                                    } else {
                                        div()
                                            .relative()
                                            .size(px(18.))
                                            .child(
                                                div()
                                                    .absolute()
                                                    .left_0()
                                                    .bottom_0()
                                                    .w(px(12.))
                                                    .h(px(14.))
                                                    .border_1()
                                                    .border_color(icon_color)
                                                    .rounded(px(1.5))
                                            )
                                            .child(
                                                div()
                                                    .absolute()
                                                    .right_0()
                                                    .top_0()
                                                    .w(px(12.))
                                                    .h(px(14.))
                                                    .border_1()
                                                    .border_color(icon_color)
                                                    .rounded(px(1.5))
                                                    .bg(icon_bg)
                                            )
                                            .into_any_element()
                                    };
                                    div()
                                        .flex_shrink_0()
                                        .size(px(28.))
                                        .rounded_md()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor(CursorStyle::PointingHand)
                                        .when(copy_confirmed,  |el| el.bg(rgb(0x0d2b1au32)))
                                        .when(copy_confirmed,  |el| el.hover(|s| s.bg(rgb(0x14532du32))))
                                        .when(!copy_confirmed, |el| el.hover(|s| s.bg(rgb(SEG_HOVER))))
                                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _window, cx| {
                                            cx.stop_propagation();
                                            cx.write_to_clipboard(ClipboardItem::new_string(copy_path_value.clone()));
                                            this.copy_confirmed = true;
                                            this.copy_confirm_epoch += 1;
                                            let epoch = this.copy_confirm_epoch;
                                            cx.notify();
                                            cx.spawn(async move |this, cx| {
                                                cx.background_executor().timer(Duration::from_secs(1)).await;
                                                this.update(cx, |app, cx| {
                                                    if app.copy_confirm_epoch == epoch {
                                                        app.copy_confirmed = false;
                                                        app.copy_confirm_epoch += 1;
                                                        cx.notify();
                                                    }
                                                }).ok();
                                            }).detach();
                                        }))
                                        .child(
                                            div()
                                                .child(icon)
                                                .with_animation(
                                                    ElementId::NamedInteger("copy-icon-fade".into(), copy_confirm_epoch),
                                                    Animation::new(Duration::from_millis(200)),
                                                    |el, t| el.opacity(t),
                                                )
                                        )
                                })
                                .with_animation(
                                    ElementId::NamedInteger("copy-path-bar".into(), copy_path_epoch),
                                    Animation::new(Duration::from_millis(200))
                                        .with_easing(move |t| {
                                            if copy_path_closing { t * t * t } else { 1.0 - (1.0 - t).powi(3) }
                                        }),
                                    move |el, delta| {
                                        let t = if copy_path_closing { 1.0 - delta } else { delta };
                                        el.h(px(BAR_H * t)).opacity(t)
                                    },
                                ),
                        )
                    }),
            )
    }
}

// ── Main ─────────────────────────────────────────────────────────────────────

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| ".".to_string());

    let app = gpui_platform::application().with_assets(Assets);

    app.run(move |cx| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        cx.bind_keys([
            KeyBinding::new("escape", EscapeSearch, None),
            KeyBinding::new("up", NavUp, Some("SearchApp")),
            KeyBinding::new("down", NavDown, Some("SearchApp")),
        ]);

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(960.), px(640.)), cx)),
                titlebar: None,
                window_background: WindowBackgroundAppearance::Transparent,
                focus: true,
                ..Default::default()
            },
            move |window, cx| {
                #[cfg(windows)]
                win32::apply_transparency(window);
                let view = cx.new(|cx| SearchApp::new(window, cx, dir.clone()));
                cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
            },
        )
        .expect("Failed to open window");
    });
}
