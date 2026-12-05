# Commands

Press `:` to enter command mode. `Tab` completes command names (longest common
prefix; a unique match that takes arguments gets a trailing space). (The in-app
help — `?` or `:help` — always shows the current list; it is generated from the
same table that dispatches these commands.) A command that does not run says
why in the status bar: an unknown word (`:foo`, also `:exportfoo`) names itself
and points at `:help`, a bad argument shows the command's usage, and a page
past the end shows the page count.

- `:<number>` — go to page number
- `:<number>%` — set zoom level
- `:y+<number>` / `:y-<number>` — scroll up (`+`) or down (`-`) by the given amount (e.g. `:y-3.1`)
- `:x+<number>` / `:x-<number>` — scroll right (`+`) or left (`-`) by the given amount (e.g. `:x+10.5`)
- `:toc` — table of contents popup
- `:marks` — marks list popup
- `:mark <a-z> <comment>` — set a mark with a comment
- `:delmark <a-z>` — delete a mark
- `:edit` — extract current page as markdown and open in `$EDITOR` (or `$VISUAL`, fallback `vim`)
- `:edit chapter` (or `:edit c`) — same, but the current chapter (range from TOC)
- `:oddx <number>` — shift odd pages horizontally by N PDF points (for asymmetric inner margins)
- `:hlock` — toggle horizontal scroll lock (trackpad reading mode)
- `:spread [N]` — toggle the continuous spread, or set it to N columns (2–8); in view mode `d` toggles and `d3` sets three
- `:fit` — toggle fit-width lock (zoom tracks the cropped page width, or two
  pages in spread); also bound to `W`. A manual zoom releases it
- `:crop [T [R [B [L]]]]` — trim margins in PDF points, CSS-shorthand value rules;
  bare `:crop` resets the trim
- `:export [path]` — write a copy of the PDF with the current crop and `oddx`
  baked into the page boxes (lossless; for printing without margins). Default
  path: `<book>-cropped.pdf` next to the original
- `:override` — same, but rewrites the current file in place (keeping its
  saved-state identity) and resets the saved crop/`oddx`: the next open lands
  on the same page and relies on the document's own boxes
- `:help` — help popup
- `:q` — quit
- `:sync` — push this device's reading state and pull other devices' now (see `Sync` in [config.md](./config.md#sync)).
- `:library` — the library popup: every book with a reading record as a grid of covers with title, progress bar and when it was last read; also bound to `b`
- `:upload` — put this book's PDF (and cover) in every `s3`/`dir` sync backend (never git), so the library opens it on other devices; the library's `u` does the same for the selected book
- `:markdown [path]` — export the whole book to markdown: chapter headings from the outline, an invisible `<!-- page N -->` marker before each page (maps back to `:N`), diagrams as PNGs beside the file. Default `<book>-md/<book>.md` next to the PDF; a path ending in `.md` is the file, anything else a directory (relative paths are relative to the book).

## Key-driven features (not commands)

See the in-app help (`?`) for the full, rebind-aware key list. Highlights of the
non-obvious ones:

- `/` search, then `N`/`P` for next/prev match; `S` opens the search finder with
  the full match list; Esc clears highlights
- mouse drag selects text and copies it on release (OSC 52); `H` persists the
  selection as a highlight; `V` opens the highlights navigator; in every list
  popup (contents, marks, highlights, search results) a click on a row does
  what `Enter` does, the wheel scrolls; in the contents a right click, or a
  left click on the `▸`/`▾` marker, folds or unfolds the entry
- `j`/`k` glide a step (`general.smoothScroll: false` makes them jump) and
  wheel/trackpad scrolls; `Ctrl+D`/`Ctrl+U` scroll half a page with a short
  smooth animation (in the TOC and the marks / search / highlights popups they
  jump the list half a screen)
- list popups (TOC, marks, search, highlights) share one key set: `j`/`k` or
  arrows move, `g`/`G` first/last, `Enter` jumps, `d` deletes a mark/highlight,
  `r` renames a mark, Esc closes (`keyMap.list*` to rebind)
- `i`/`o` zoom in/out (default step 10% per press; set `general.zoomStep` to
  change, e.g. `1.25` for the old coarser feel)
- `c` interactive crop: drag the four crop lines with the mouse (cropped parts
  dimmed, each visible page shows its own lines), wheel scrolls, `Enter` (or
  `c`) applies, `Esc` cancels, `r` resets margins + offset; `i`/`o` and
  Ctrl/Alt+wheel zoom while cropping; on odd pages the cyan `┆` line is the
  `oddx` offset — pages render unshifted while cropping, and dragging `┆` moves
  the crop border over the still page to show where the aligned window will cut
- `g` page grid (thumbnail overview): `h`/`j`/`k`/`l` move the selection with
  smooth scrolling, wheel pans the grid (selection and page stay put), `i`/`o`
  resize thumbnails, `z` invert, `t` auto-crop, `Enter` or click jumps,
  `b` switches to the library, `g`/`Esc` closes
- `b` library: all books with their covers, a progress bar and the last read
  time, newest first; `h`/`j`/`k`/`l` move, `Enter` or click opens the book in
  this window, `g` opens it straight into the page grid, `/` filters titles as you type (every word must match; `Enter`
  keeps the filter, `Esc` clears it), `i`/`o` make the cards bigger or
  smaller (remembered), `?` lists the keys. Each card says where
  the PDF is: `local`, `uploaded` (also in the sync store), `in store` (only
  there) or `not here`. `u` uploads the selected book's PDF and cover to every
  `s3`/`dir` backend, `D` removes them from the store again (reading records
  stay), `x` marks the book done (full bar, sorted after the unfinished
  ones), `r` resets its progress to page 1, `d` forgets it on this device
  (records, cover and a copy termre downloaded; other devices' records bring
  it back as a remote book). `d` and `D` ask for `y`. A book last read on
  another device (dimmed, "on <device>") is downloaded first from an
  `s3`/`dir` sync backend into `downloadDir`; `b`/`Esc` closes. While a
  PDF uploads the card says `uploading…` and the status line keeps the
  message until it finishes or fails
- `t` auto-crop, `d` spread, `T` table of contents, `M` marks, `;` link hints,
  `m<a-z>`/`'<a-z>` set/jump mark, `Ctrl+O`/`Tab` jump back/forward,
  `e`/`E` page/chapter in `$EDITOR`


See [mcp.md](./mcp.md) for the `re mcp` agent server.
