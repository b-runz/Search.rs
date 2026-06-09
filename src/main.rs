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

actions!(search_app, [EscapeSearch, NavUp, NavDown, TogglePause, SuggestNav, SuggestUp, SuggestDown, SuggestConfirm, SuggestSpace, SuggestCancel]);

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
    exclude_dirs: Vec<String>,   // -pattern/ → matched against directory names
    exclude_files: Vec<String>,  // -pattern  → matched against filenames
    exclude_binary: bool,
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
    let mut parts = QueryParts {
        ext: None, name_pattern: None, content_terms: vec![],
        exclude_dirs: vec![], exclude_files: vec![], exclude_binary: false,
    };
    for token in query.split_whitespace() {
        if let Some(ext) = token.strip_prefix("ext:") {
            parts.ext = Some(ext.trim_start_matches('.').to_lowercase());
        } else if let Some(pat) = token.strip_prefix("name:") {
            parts.name_pattern = Some(pat.to_string());
        } else if token == "-$bin" {
            parts.exclude_binary = true;
        } else if let Some(excl) = token.strip_prefix('-') {
            let excl = excl.trim_matches('"').trim_matches('\'');
            if excl.ends_with('/') {
                let dir = excl.trim_end_matches('/');
                if !dir.is_empty() { parts.exclude_dirs.push(dir.to_lowercase()); }
            } else if !excl.is_empty() {
                parts.exclude_files.push(excl.to_lowercase());
            }
        } else {
            parts.content_terms.push(token.to_lowercase());
        }
    }
    parts
}

const SUGGEST_EXCLUDES: &[&str] = &[
    "-node_modules/", "-.git/",    "-dist/",       "-build/",
    "-target/",       "-out/",     "-.next/",      "-.nuxt/",
    "-__pycache__/",  "-vendor/",  "-coverage/",   "-.cache/",
    "-tmp/",          "-obj/",     "-.idea/",      "-.vs/",
    "-*.min.js",      "-*.map",    "-*.lock",       "-*.log",
    "-$bin",
];

fn complete_suggest(current: &str, suggestion: &str) -> String {
    let mut tokens: Vec<&str> = current.split_whitespace().collect();
    if tokens.last().map(|t| t.starts_with('-')).unwrap_or(false) {
        tokens.pop();
    }
    let mut result = tokens.join(" ");
    if !result.is_empty() { result.push(' '); }
    result.push_str(suggestion);
    result.push(' ');
    result
}

fn exclude_matches(pattern: &str, component: &str) -> bool {
    if pattern.contains('*') || pattern.contains('?') {
        glob_match(pattern, component)
    } else {
        component.to_lowercase() == pattern
    }
}

fn is_binary_file(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 512];
    match std::fs::File::open(path).and_then(|mut f| f.read(&mut buf)) {
        Ok(n) => buf[..n].contains(&0u8),
        Err(_) => false,
    }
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
    found_count: usize,
    pending_results: Vec<SearchResult>,
    searching: bool,
    search_generation: u64,
    search_cancel: Option<Arc<AtomicBool>>,
    search_paused: bool,
    search_pause_flag: Option<Arc<AtomicBool>>,
    progress_rendered: bool,
    progress_closing: bool,
    progress_epoch: u64,
    viewer_needs_update: bool,
    suggestions: Vec<&'static str>,
    show_suggestions: bool,
    suggest_rendered: bool,
    suggest_closing: bool,
    suggest_epoch: u64,
    suggestion_idx: Option<usize>,
    suggestion_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl SearchApp {
    fn new(window: &mut Window, cx: &mut Context<Self>, dir: String) -> Self {
        let file_list_focus = cx.focus_handle();
        let suggestion_focus = cx.focus_handle();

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
                    match ev {
                        InputEvent::PressEnter { .. } => {
                            this.hide_suggestions();
                            let query = input_state.read(cx).value().to_string();
                            if !query.is_empty() {
                                this.start_search(query, cx);
                            }
                        }
                        InputEvent::Change => {
                            let value = input_state.read(cx).value().to_string();
                            this.update_suggestions(&value, cx);
                        }
                        InputEvent::Focus => {
                            if this.suggestion_idx.is_some() {
                                this.suggestion_idx = None;
                                cx.notify();
                            }
                        }
                        _ => {}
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
            found_count: 0,
            pending_results: Vec::new(),
            searching: false,
            search_generation: 0,
            search_cancel: None,
            search_paused: false,
            search_pause_flag: None,
            progress_rendered: false,
            progress_closing: false,
            progress_epoch: 0,
            viewer_needs_update: false,
            suggestions: vec![],
            show_suggestions: false,
            suggest_rendered: false,
            suggest_closing: false,
            suggest_epoch: 0,
            suggestion_idx: None,
            suggestion_focus,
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
        self.found_count = 0;
        self.pending_results.clear();
        self.search_paused = false;
        self.show_suggestions = false;
        self.suggest_rendered = false;
        self.suggest_closing = false;
        self.suggestion_idx = None;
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
        let pause_flag = Arc::new(AtomicBool::new(false));
        self.search_pause_flag = Some(pause_flag.clone());

        let dir = self.dir.clone();
        let (tx, rx) = async_channel::unbounded::<SearchResult>();

        // Blocking I/O in a background OS thread
        std::thread::spawn(move || {
            let parts = parse_query(&query);

            for entry in walkdir::WalkDir::new(&dir)
                .follow_links(false)
                .into_iter()
                .filter_entry(|e| {
                    if e.file_type().is_dir() && e.depth() > 0 {
                        let dir_name = e.file_name().to_string_lossy();
                        !parts.exclude_dirs.iter().any(|excl| exclude_matches(excl, &dir_name))
                    } else {
                        true
                    }
                })
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
            {
                if cancel_flag.load(Ordering::Relaxed) { break; }
                while pause_flag.load(Ordering::Relaxed) {
                    if cancel_flag.load(Ordering::Relaxed) { return; }
                    std::thread::sleep(Duration::from_millis(50));
                }

                let name = entry.file_name().to_string_lossy().to_string();

                if !parts.exclude_files.is_empty() {
                    if parts.exclude_files.iter().any(|excl| exclude_matches(excl, &name)) {
                        continue;
                    }
                }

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

                if parts.exclude_binary && is_binary_file(entry.path()) { continue; }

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

        // Receiver: drains channel and updates ticker count immediately
        cx.spawn(async move |this: WeakEntity<SearchApp>, cx: &mut AsyncApp| {
            loop {
                let first = match rx.recv().await {
                    Ok(r) => r,
                    Err(_) => break,
                };
                let mut batch = vec![first];
                while let Ok(r) = rx.try_recv() {
                    batch.push(r);
                }
                let cont = this.update(cx, move |app: &mut SearchApp, cx| {
                    if app.search_generation == generation {
                        app.found_count += batch.len();
                        app.pending_results.extend(batch);
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if !matches!(cont, Ok(true)) { break; }
            }

            // Search finished: flush any remaining pending results
            let _ = this.update(cx, |app: &mut SearchApp, cx| {
                if app.search_generation == generation {
                    let pending = std::mem::take(&mut app.pending_results);
                    let was_empty = app.results.is_empty();
                    app.results.extend(pending);
                    if was_empty && !app.results.is_empty() {
                        app.viewer_needs_update = true;
                        app.results_rendered = true;
                        app.is_closing = false;
                        app.anim_epoch += 1;
                    }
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

        // Flusher: moves pending results into the visible list every 100 ms
        cx.spawn(async move |this: WeakEntity<SearchApp>, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let keep_going = this.update(cx, |app: &mut SearchApp, cx| {
                    if app.search_generation == generation && app.searching {
                        if !app.pending_results.is_empty() {
                            let pending = std::mem::take(&mut app.pending_results);
                            let was_empty = app.results.is_empty();
                            app.results.extend(pending);
                            if was_empty {
                                app.viewer_needs_update = true;
                                app.results_rendered = true;
                                app.is_closing = false;
                                app.anim_epoch += 1;
                            }
                            cx.notify();
                        }
                        true
                    } else {
                        false
                    }
                });
                if !matches!(keep_going, Ok(true)) { break; }
            }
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

    fn on_escape(&mut self, _: &EscapeSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_suggestions {
            self.hide_suggestions();
            self.input_state.update(cx, |state, cx| { state.focus(window, cx); });
            cx.notify();
        } else if self.path_editing {
            self.path_editing = false;
            cx.notify();
        } else if self.copy_path_rendered && !self.copy_path_closing {
            self.copy_path_closing = true;
            self.copy_path_epoch += 1;
            cx.notify();
        } else if self.searching {
            if let Some(pause) = &self.search_pause_flag {
                pause.store(false, Ordering::Relaxed);
            }
            if let Some(cancel) = &self.search_cancel {
                cancel.store(true, Ordering::Relaxed);
            }
            self.search_paused = false;
            cx.notify();
        } else if self.results_rendered && !self.is_closing {
            self.is_closing = true;
            self.anim_epoch += 1;
            cx.notify();
        } else {
            cx.quit();
        }
    }

    fn on_suggest_cancel(&mut self, _: &SuggestCancel, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.input_state.read(cx).value().to_string();
        let mut tokens: Vec<&str> = current.split_whitespace().collect();
        if tokens.last().map(|t| t.starts_with('-')).unwrap_or(false) {
            tokens.pop();
        }
        let new_val = if tokens.is_empty() {
            String::new()
        } else {
            let mut s = tokens.join(" ");
            s.push(' ');
            s
        };
        self.input_state.update(cx, |state, cx| {
            state.set_value(new_val, window, cx);
            state.focus(window, cx);
        });
        self.hide_suggestions();
        cx.notify();
    }

    fn on_nav_up(&mut self, _: &NavUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_suggestions { return; }
        if self.results_rendered && !self.is_closing && self.selected_index > 0 {
            self.selected_index -= 1;
            window.focus(&self.file_list_focus, cx);
            self.update_viewer(window, cx);
            cx.notify();
        }
    }

    fn hide_suggestions(&mut self) {
        if self.show_suggestions {
            self.show_suggestions = false;
            self.suggest_closing = true;
            self.suggest_epoch += 1;
            self.suggestion_idx = None;
            self.suggestions.clear();
        }
    }

    fn update_suggestions(&mut self, value: &str, cx: &mut Context<Self>) {
        let was_showing = self.show_suggestions;
        let tokens: Vec<&str> = value.split_whitespace().collect();
        let last = tokens.last().copied().unwrap_or("");
        if last.starts_with('-') {
            let used: std::collections::HashSet<String> = tokens[..tokens.len().saturating_sub(1)]
                .iter()
                .filter(|t| t.starts_with('-'))
                .map(|t| t.to_lowercase())
                .collect();
            let typed = last[1..].to_lowercase();
            self.suggestions = SUGGEST_EXCLUDES.iter()
                .filter(|&&s| {
                    s[1..].to_lowercase().starts_with(typed.as_str())
                    && !used.contains(&s.to_lowercase())
                })
                .copied()
                .collect();
            self.show_suggestions = !self.suggestions.is_empty();
        } else {
            self.suggestions.clear();
            self.show_suggestions = false;
        }
        match (was_showing, self.show_suggestions) {
            (false, true) => {
                self.suggest_rendered = true;
                self.suggest_closing = false;
                self.suggest_epoch += 1;
            }
            (true, false) => {
                self.suggest_closing = true;
                self.suggest_epoch += 1;
                self.suggestion_idx = None;
            }
            _ => {}
        }
        if self.show_suggestions {
            if let Some(idx) = self.suggestion_idx {
                if idx >= self.suggestions.len() {
                    self.suggestion_idx = Some(self.suggestions.len().saturating_sub(1));
                }
            }
        }
        cx.notify();
    }

    fn on_suggest_nav(&mut self, _: &SuggestNav, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_suggestions { return; }
        match self.suggestion_idx {
            None => {
                self.suggestion_idx = Some(0);
                window.focus(&self.suggestion_focus, cx);
            }
            Some(idx) => {
                self.suggestion_idx = Some((idx + 1) % self.suggestions.len());
            }
        }
        cx.notify();
    }

    fn on_suggest_up(&mut self, _: &SuggestUp, _: &mut Window, cx: &mut Context<Self>) {
        if !self.show_suggestions { return; }
        let len = self.suggestions.len();
        if len == 0 { return; }
        self.suggestion_idx = Some(match self.suggestion_idx {
            None | Some(0) => len - 1,
            Some(idx) => idx - 1,
        });
        cx.notify();
    }

    fn on_suggest_down(&mut self, _: &SuggestDown, _: &mut Window, cx: &mut Context<Self>) {
        if !self.show_suggestions { return; }
        let len = self.suggestions.len();
        if len == 0 { return; }
        self.suggestion_idx = Some(match self.suggestion_idx {
            None => 0,
            Some(idx) => (idx + 1) % len,
        });
        cx.notify();
    }

    fn on_suggest_confirm(&mut self, _: &SuggestConfirm, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.suggestion_idx else { return };
        let Some(&s) = self.suggestions.get(idx) else { return };
        let current = self.input_state.read(cx).value().to_string();
        let new_val = complete_suggest(&current, s);
        self.input_state.update(cx, |state, cx| {
            state.set_value(new_val, window, cx);
            state.focus(window, cx);
        });
        self.hide_suggestions();
        cx.notify();
    }

    fn on_suggest_space(&mut self, _: &SuggestSpace, window: &mut Window, cx: &mut Context<Self>) {
        let Some(old_idx) = self.suggestion_idx else { return };
        let Some(&s) = self.suggestions.get(old_idx) else { return };
        let current = self.input_state.read(cx).value().to_string();
        let mut new_val = complete_suggest(&current, s);
        new_val.push('-');
        let value_for_suggest = new_val.clone();
        self.input_state.update(cx, |state, cx| {
            state.set_value(new_val, window, cx);
        });
        self.update_suggestions(&value_for_suggest, cx);
        if self.show_suggestions {
            let new_len = self.suggestions.len();
            self.suggestion_idx = Some(old_idx % new_len);
            window.focus(&self.suggestion_focus, cx);
        }
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, _: &mut Window, cx: &mut Context<Self>) {
        if self.searching {
            self.search_paused = !self.search_paused;
            if let Some(flag) = &self.search_pause_flag {
                flag.store(self.search_paused, Ordering::Relaxed);
            }
            cx.notify();
        }
    }

    fn on_nav_down(&mut self, _: &NavDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_suggestions { return; }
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
        let found_count        = self.found_count;
        let searching          = self.searching;
        let search_paused      = self.search_paused;
        let suggestions        = self.suggestions.clone();
        let suggest_rendered   = self.suggest_rendered;
        let suggest_closing    = self.suggest_closing;
        let suggest_epoch      = self.suggest_epoch;
        let suggestion_idx     = self.suggestion_idx;
        let suggestion_focus   = self.suggestion_focus.clone();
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
                let explore_path = full_path.clone();

                let ext = r.name.rsplit('.').next().unwrap_or("").to_uppercase();
                let icon_label: SharedString = ext.chars().take(4).collect::<String>().into();

                // Unique group name per row for group_hover tracking.
                let group_name: SharedString = format!("row-{i}").into();
                let group_name2 = group_name.clone();

                div()
                    .w_full()
                    .group(group_name)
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
                                        h_flex()
                                            .overflow_hidden()
                                            .gap_1()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(TEXT_MUTED))
                                                    .truncate()
                                                    .flex_1()
                                                    .cursor(CursorStyle::PointingHand)
                                                    .hover(|s| s.text_color(rgb(TEXT_HINT)))
                                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _ev, window, cx| {
                                                        cx.stop_propagation();
                                                        this.show_copy_path(full_path.clone(), window, cx);
                                                    }))
                                                    .child(rel_path),
                                            )
                                            .child(
                                                // Icon is always in the layout tree (opacity 0).
                                                // group_hover makes it visible when the outer row is
                                                // hovered, with no layout shift that would cause flicker.
                                                div()
                                                    .flex_shrink_0()
                                                    .size(px(16.))
                                                    .opacity(0.)
                                                    .group_hover(group_name2, |s| s.opacity(1.))
                                                    .cursor(CursorStyle::PointingHand)
                                                    .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
                                                        cx.stop_propagation();
                                                        let _ = std::process::Command::new("explorer.exe")
                                                            .arg(format!("/select,{}", explore_path))
                                                            .spawn();
                                                    }))
                                                    .child(
                                                        canvas(
                                                            |_, _, _| {},
                                                            |bounds, _, window, _| {
                                                                let ox = bounds.origin.x;
                                                                let oy = bounds.origin.y;
                                                                let w  = bounds.size.width.as_f32();
                                                                let s  = |v: f32| px(v * w / 16.0);
                                                                let x  = |v: f32| ox + s(v);
                                                                let y  = |v: f32| oy + s(v);
                                                                // Folder body (filled)
                                                                let mut fill = PathBuilder::fill();
                                                                fill.add_polygon(&[
                                                                    point(x(1.5), y(14.0)),
                                                                    point(x(14.5), y(14.0)),
                                                                    point(x(14.5), y(5.5)),
                                                                    point(x(8.5),  y(5.5)),
                                                                    point(x(7.0),  y(3.0)),
                                                                    point(x(1.5),  y(3.0)),
                                                                ], true);
                                                                if let Ok(built) = fill.build() {
                                                                    window.paint_path(built, rgb(TEXT_HINT));
                                                                }
                                                                // Tab crease line
                                                                let mut crease = PathBuilder::stroke(s(0.9));
                                                                crease.move_to(point(x(1.5), y(5.5)));
                                                                crease.line_to(point(x(8.5), y(5.5)));
                                                                if let Ok(built) = crease.build() {
                                                                    window.paint_path(built, rgb(CARD_BG));
                                                                }
                                                            },
                                                        )
                                                        .size_full()
                                                    )
                                            ),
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
            .on_action(cx.listener(Self::on_toggle_pause))
            .on_action(cx.listener(Self::on_suggest_nav))
            .on_action(cx.listener(Self::on_suggest_up))
            .on_action(cx.listener(Self::on_suggest_down))
            .on_action(cx.listener(Self::on_suggest_confirm))
            .on_action(cx.listener(Self::on_suggest_space))
            .on_action(cx.listener(Self::on_suggest_cancel))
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
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .gap(px(1.))
                                                    .child({
                                                        const DOT: u32 = 0x5b4d8a;
                                                        let dot = || div().size(px(3.5)).rounded_full().bg(rgb(DOT));
                                                        let row = || h_flex().gap(px(3.5)).child(dot()).child(dot()).child(dot());
                                                        div()
                                                            .flex_shrink_0()
                                                            .size(px(26.))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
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
                                                    })
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .size(px(26.))
                                                            .cursor(CursorStyle::PointingHand)
                                                            .hover(|s| s.bg(rgb(SEG_HOVER)))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(|_, _, _, cx| {
                                                                    cx.quit();
                                                                }),
                                                            )
                                                            .child(
                                                                canvas(
                                                                    |_, _, _| {},
                                                                    |bounds, _, window, _| {
                                                                        let inset = px(7.);
                                                                        let x0 = bounds.origin.x + inset;
                                                                        let y0 = bounds.origin.y + inset;
                                                                        let x1 = bounds.origin.x + bounds.size.width - inset;
                                                                        let y1 = bounds.origin.y + bounds.size.height - inset;
                                                                        let mut path = PathBuilder::stroke(px(2.));
                                                                        path.move_to(point(x0, y0));
                                                                        path.line_to(point(x1, y1));
                                                                        path.move_to(point(x1, y0));
                                                                        path.line_to(point(x0, y1));
                                                                        if let Ok(built) = path.build() {
                                                                            window.paint_path(built, rgb(0x5b4d8a));
                                                                        }
                                                                    },
                                                                )
                                                                .size_full(),
                                                            ),
                                                    ),
                                            ),
                                    )
                                    .child(Input::new(&input_state)),
                            ),
                    )
                    // ── Autosuggest chips ─────────────────────────────────────
                    .when(suggest_rendered, |card| {
                        let list_focused = suggestion_idx.is_some();
                        card.child(
                            h_flex()
                                .track_focus(&suggestion_focus)
                                .key_context("SuggestList")
                                .overflow_hidden()
                                .px_3()
                                .py(px(5.))
                                .gap_1()
                                .flex_wrap()
                                .bg(rgb(HEADER_BG))
                                .border_b_1()
                                .when(list_focused, |el| el.border_2().border_color(rgb(ACCENT)))
                                .when(!list_focused, |el| el.border_1().border_color(rgb(BORDER)))
                                .children(suggestions.into_iter().enumerate().map(|(i, s)| {
                                    let highlighted = suggestion_idx == Some(i);
                                    div()
                                        .id(ElementId::Name(s.into()))
                                        .px_2()
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .text_xs()
                                        .border_1()
                                        .when(highlighted, |el| {
                                            el.text_color(rgb(SEG_LAST))
                                              .bg(rgb(SEG_HOVER))
                                              .border_color(rgb(ACCENT))
                                        })
                                        .when(!highlighted, |el| {
                                            el.text_color(rgb(SEG_FG))
                                              .border_color(rgb(BORDER))
                                              .hover(|e| e.bg(rgb(SEG_HOVER)).text_color(rgb(SEG_LAST)).border_color(rgb(ACCENT)))
                                        })
                                        .cursor(CursorStyle::PointingHand)
                                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _ev, window, cx| {
                                            let current = this.input_state.read(cx).value().to_string();
                                            let new_val = complete_suggest(&current, s);
                                            this.input_state.update(cx, |state, cx| {
                                                state.set_value(new_val, window, cx);
                                                state.focus(window, cx);
                                            });
                                            this.hide_suggestions();
                                            cx.notify();
                                        }))
                                        .child(s)
                                }))
                                .with_animation(
                                    ElementId::NamedInteger("suggest-bar".into(), suggest_epoch),
                                    Animation::new(Duration::from_millis(150))
                                        .with_easing(move |t| {
                                            if suggest_closing { t * t } else { 1.0 - (1.0 - t).powi(2) }
                                        }),
                                    move |el, delta| {
                                        let t = if suggest_closing { 1.0 - delta } else { delta };
                                        el.h(px(36. * t)).opacity(t)
                                    },
                                )
                        )
                    })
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
                        let label: SharedString = if !searching {
                            format!("{} result{} found", found_count,
                                if found_count == 1 { "" } else { "s" }).into()
                        } else if search_paused {
                            format!("Paused  {} result{}", found_count,
                                if found_count == 1 { "" } else { "s" }).into()
                        } else {
                            format!("Searching…  {} result{}", found_count,
                                if found_count == 1 { "" } else { "s" }).into()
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
                                .when(searching, |bar| {
                                    bar.child(
                                        div()
                                            .id("pause-btn")
                                            .size(px(18.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(3.))
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(|s| s.bg(rgb(SEG_HOVER)))
                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _ev, _window, cx| {
                                                if this.searching {
                                                    this.search_paused = !this.search_paused;
                                                    if let Some(flag) = &this.search_pause_flag {
                                                        flag.store(this.search_paused, Ordering::Relaxed);
                                                    }
                                                    cx.notify();
                                                }
                                            }))
                                            .when(search_paused, |el| {
                                                el.text_size(px(9.))
                                                  .text_color(rgb(ACCENT))
                                                  .child("▶")
                                            })
                                            .when(!search_paused, |el| {
                                                el.child(
                                                    h_flex()
                                                        .gap(px(2.))
                                                        .items_center()
                                                        .child(div().w(px(2.)).h(px(9.)).rounded_sm().bg(rgb(ACCENT)))
                                                        .child(div().w(px(2.)).h(px(9.)).rounded_sm().bg(rgb(ACCENT)))
                                                )
                                            }),
                                    )
                                })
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
            KeyBinding::new("ctrl-space", TogglePause, None),
            KeyBinding::new("tab", SuggestNav, Some("SearchApp")),
            KeyBinding::new("down", SuggestNav, Some("SearchApp")),
            KeyBinding::new("left", SuggestUp, Some("SuggestList")),
            KeyBinding::new("right", SuggestDown, Some("SuggestList")),
            KeyBinding::new("enter", SuggestConfirm, Some("SuggestList")),
            KeyBinding::new("space", SuggestSpace, Some("SuggestList")),
            KeyBinding::new("shift-tab", SuggestCancel, Some("SearchApp")),
            KeyBinding::new("up", SuggestCancel, Some("SuggestList")),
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
