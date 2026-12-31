# tui-core

A small terminal UI framework in Rust: a screen stack, vim-style navigation (`hjkl`, `/` to filter), an animated reticle around the selected row, and pictures (kitty's graphics protocol) drawn 1:1 with the terminal's cells.

It powers [`theme`](https://github.com/roest1/theme-tui), [`github`](https://github.com/roest1/github-tui), [`services`](https://github.com/roest1/services-tui) and [`tasks`](https://github.com/roest1/tasks-tui). Each of those is its own binary sharing this crate, not a mode of one program.

## Use it

```toml
[dependencies]
tui-core = { git = "https://github.com/roest1/tui-core", branch = "main" }
```

`Cargo.lock` pins the commit. `cargo update -p tui-core` moves it to `main`'s head. Use this same spec everywhere: two crates that pass `tui_core` types to each other must resolve to one copy, and a different `rev` or `tag` counts as a different crate.

A screen implements `tui_core::Screen` and runs with `tui_core::app::run(Box::new(screen))`. `Flow::Push` opens another screen on top, and `-` pops back. `tui_core::app::run_with` takes what an app decides for all its screens, such as whether the framework's keys wrap onto lines of their own in the footer or are cut (`app::Settings`).

| Module | What it does |
| --- | --- |
| `app` | the loop, the screen stack, the row list and the pane |
| `screen` | what a screen provides: rows, a pane, a layout, keys |
| `host` | a screen made of several screens, one per tab |
| `nav` | the keymap, the same in every screen |
| `columns` | how the window is divided: the left column fits its rows, `<` and `>` put it away and bring it back, and a narrow window shows one column at a time |
| `filter` | what `/` narrows a list to |
| `reticle` | the animated brackets around the selection |
| `width` | how many cells a string occupies |
| `image` | pictures, by kitty's graphics protocol: in the pane and on rows |
| `probe` | asks the terminal for its cell size, colors and kitty graphics support |
| `term` | raw mode, the alternate screen, restore on panic |

## Work on it next to a dependent

Clone this repo, then build the dependent against your checkout, with its path in place of `/path/to/tui-core`, without editing its files:

```bash
cargo build --config "patch.'https://github.com/roest1/tui-core'.tui-core.path='/path/to/tui-core'"
```

That build rewrites the dependent's `Cargo.lock` to the unpinned path, so restore it (`git checkout Cargo.lock`) before committing. A `--locked` build fails on a lock left that way. Never commit a `[patch]` section or a path dependency.

## License

MIT. See [LICENSE](LICENSE).
