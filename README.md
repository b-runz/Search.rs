# search-rs

A file search GUI for Windows, built with [GPUI](https://github.com/zed-industries/zed) and [gpui-component](https://github.com/longbridge/gpui-component).

Launches as a frameless, transparent overlay centered on screen. Type to search, press Escape to dismiss.

## Usage

```
search-rs [directory]
```

## Search syntax

| Prefix | Example | Effect |
|--------|---------|--------|
| `ext:` | `ext:rs` | Filter by file extension |
| `name:` | `name:main` | Filter by filename (substring or glob) |
| _(plain text)_ | `async await` | Filter by file content (all terms must match) |

Filters can be combined:

```
ext:rs name:main async await
```

## Exclusions

Prefix a token with `-` to exclude paths from results.

| Pattern | Example | Effect |
|---------|---------|--------|
| `-dir/` | `-node_modules/` | Skip entire directory subtree |
| `-file` | `-*.lock` | Skip matching filenames (glob supported) |
| `-$bin` | `-$bin` | Skip binary files (detected by null byte) |

Exclusions can be combined with any other filters:

```
ext:ts -node_modules/ -dist/ -*.min.js async
```

### Autosuggest

While typing a `-` token, a chip bar appears with common gitignore-style suggestions. Navigate with:

| Key | Action |
|-----|--------|
| `Tab` / `↓` | Move focus into the suggestion list |
| `←` / `→` | Cycle through suggestions |
| `Enter` | Confirm selection and return focus to search box |
| `Space` | Confirm selection and start a new `-` token |
| `Shift+Tab` / `↑` | Dismiss suggestions and remove the partial `-` token |
| `Escape` | Dismiss suggestions |

Already-used exclusions are filtered out of the list automatically.

## Pause and resume

While a search is running you can pause and resume traversal without losing results.

| Method | Action |
|--------|--------|
| `Ctrl+Space` | Toggle pause / resume |
| Pause button | Click the ▐▐ / ▶ icon left of the result count in the status bar |

Pausing suspends the background directory walk; the result list keeps showing everything found so far. Pressing `Escape` stops the search entirely.

## Keyboard shortcuts

| Key | Action |
|-----|--------|
| `Enter` | Run search |
| `↑` / `↓` | Navigate results |
| `Ctrl+Space` | Pause / resume active search |
| `Escape` | Stop search → close path editor → dismiss copy-path bar → hide results → quit |

## UI interactions

- **Breadcrumb bar** — click any segment to navigate to that directory; click the text area to edit the path directly.
- **Result path label** — click the relative path under a filename to open the full-path copy bar at the bottom.
- **Copy button** — copies the full file path to the clipboard; shows a check mark for one second on success.
- **Drag handle** (dot grid, top-right of header) — drag to move the window.

## Building

Requires Rust nightly and the MSVC toolchain on Windows.

```
cargo build --release
```

The release profile applies full LTO and size optimisation (`opt-level = "z"`).

## Dependencies

- [gpui](https://github.com/zed-industries/zed) — GPU-accelerated UI framework from Zed
- [gpui-component](https://github.com/longbridge/gpui-component) — component library with Tree-sitter syntax highlighting
- [walkdir](https://crates.io/crates/walkdir) — recursive directory traversal
- [async-channel](https://crates.io/crates/async-channel) — streaming results from background search thread to UI
