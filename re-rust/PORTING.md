# Porting the Blood engine to Rust

This crate reimplements the PDF engine of `../re/*.blood` in Rust, module by module, so that the two can be compared:
same algorithms, same numerics, same tests, the same C interface. The Blood sources are the specification. Their doc
comments say why each thing is done; keep that reasoning in the port.

## Rules

- Work only inside `re-rust/`. Never run a git command that changes state (no commit, add, stash, checkout, branch).
- Port faithfully: keep the algorithmic structure, the constants, the limits, the rounding and the order of operations,
  so that output is the same as the Blood engine's bit for bit wherever the libraries underneath allow. Do not "improve"
  behaviour. Idiomatic Rust (iterators, slices, `match`) is welcome where it does not change results or cost speed.
- Blood traps on integer overflow, on out-of-bounds indexing and on lossy casts, and the Blood code is written to avoid
  all three. Keep its guards. Where a Blood function is marked `@overflow(wrap)` use wrapping arithmetic. A damaged
  file must never panic or loop for long: prefer `get()`/saturating arithmetic to indexing wherever the Blood code relied
  on a guard you cannot see.
- No `unsafe`. No new dependencies beyond `Cargo.toml` without saying so in your report.
- Comments: none by default. Keep the Blood doc comments that explain why (as `///`), one short line for anything
  non-obvious. No scaffolding comments, no "ported from" notes.
- Tests: every `test "..." { }` block of the module's `*_tests.blood` becomes one `#[test] fn` in a
  `#[cfg(test)] mod tests` at the end of the Rust file, named in snake_case from the Blood test's words. Do not weaken
  a check. Add a test where you had to write something the Blood code got from a library.
- Format your own files with `rustfmt --edition 2021 --config max_width=160 <files>`; never run `cargo fmt`.
- Other modules are being written at the same time by other people. `lib.rs` already declares every module. If
  `cargo build` fails only in files that are not yours, wait a minute and retry; fix only your own files. Never edit
  `lib.rs`, `doc.rs`, `lex.rs`, `raster.rs`, `Cargo.toml` or another person's module; if you need a change there, say
  so in your report (or, if blocked, work around it locally and report it).
- Scratch files go under `re-rust/target/tmp-<your letter>/`.

## Reading Blood

- `pub fn Type.method(t: Type, ...)` is a method; `mut t: Type` is `&mut self`; `move x` passes ownership.
- `[u8]` is a slice, `Vec<T>` a Vec, `Map<K, V>` a HashMap, `Set<T>` a HashSet, `str` an owned string,
  `std.bytes.Bytes` a growable byte buffer (`Vec<u8>`).
- `.Some(x)` / `.None` are Option; `x ?? y` is `unwrap_or`; `let .Some(x) = e else { return }` is let-else;
  `e is .Variant(x)` is `matches!` / `if let`.
- `fails { E }` after a signature means the function can fail: `?` propagates, `try f()` gives the Result,
  `f() catch { _ => v }` handles it. `needs { std.sys.Fs }` (file access) has no Rust counterpart: drop it.
- `.to_u32()`, `.to_f64()` and so on are casts. `@derive(Copy)` is `#[derive(Clone, Copy)]`. `priv fn` is private.
- `for i in a..b`, `for x in v`, `loop`, `while` read as in Rust. `"text $name ${expr}"` interpolates.

## The document API (`src/doc.rs`), which replaces Blood's `pdf` package and `re/doc.blood`

The whole file is parsed when it is opened, so objects are plain references that live as long as the `Pdf`:

- Blood `pdf.ObjId` becomes `&'a Object` (`crate::doc::Object`); `Option<pdf.ObjId>` becomes `Option<&'a Object>`.
  Treat `Object` as opaque: do not match on its variants or name `lopdf` anywhere; ask the `Pdf`.
- `p.kind(o) -> Kind` with `Kind::{Null, Bool(bool), Int, Real, Name, Str, Array, Dict, Stream, Ref(u32)}`.
  Blood `p.kind(x) is .Stream { .. }` is `p.kind(x) == Kind::Stream`; `.Bool(true)` is `Kind::Bool(true)`;
  `.Ref { num, .. }` is `Kind::Ref(num)`.
- `p.resolve(o) -> Option<&Object>` (follows references; `None` for null or a missing object),
  `p.raw(dict, key)` (as written), `p.get(dict, key)` (resolved), `p.entries(dict) -> usize`,
  `p.names(dict) -> HashMap<String, &Object>`, `p.vals(dict) -> Vec<&Object>`, `p.ref_num(dict, key) -> u32`,
  `p.text(o) -> String` (of a name or string), `p.num(o) -> f64`, `p.items(array) -> &[Object]` (not resolved),
  `p.nums(array) -> Vec<f64>`, `p.num_of(dict, key, or) -> f64`, `p.name_of(dict, key) -> String`,
  `p.truth(dict, key) -> bool`, `p.bytes(string) -> &[u8]`, `p.raw_stream(stream) -> &[u8]` (as in the file),
  `p.filter_names(stream) -> Vec<String>`, `p.trailer_get(key)`, `p.obj((num, gen))`, `p.catalog()`.
  A dictionary argument may be a stream: its dictionary is used.
- None of those can fail. The Blood versions are marked `fails { pdf.Error }` because Blood parses lazily; in Rust drop
  the `?`. Only these return `crate::doc::R<T>` (`Result<T, crate::doc::Error>`): `p.stream(o) -> R<Vec<u8>>` (decoded
  through Flate, LZW, ASCIIHex, ASCII85 and RunLength with predictors; the data of a picture filter such as DCT, CCITT,
  JBIG2 or JPX is returned as it is; an object that is not a stream gives an empty Vec), `p.page(n) -> R<Page>`,
  `p.contents(page) -> R<Vec<u8>>`. A function is fallible in Rust only if it calls one of these (or a function that
  does); keep `R<..>` on the functions whose signatures are listed as such in the stubs.
- `p.pages: Vec<PageInfo>` with `PageInfo.id: (u32, u16)`; `p.pages.len()` is the page count.
- `crate::doc::bare(&str) -> String` strips the slash of a name (Blood `bare`), `crate::doc::key(o) -> usize` is an
  identity for an object owned by the document (for the `p.tones` / `p.tints` caches, which are
  `RefCell<HashMap<usize, Vec<..>>>` fields of `Pdf`).
- `crate::doc::unpredict(data, pred, colors, bpc, cols)` and `crate::doc::inflate_prefix(data, zlib) -> (Vec<u8>, bool)`
  (what could be inflated, and whether the data ended well) are there for inline data.
- For tests, `crate::doc::tests::{page_pdf, page_pdf_with, page_pdf_of, stream_of}` build a one-page PDF in memory
  the way `re/render_tests.blood` does; `Pdf::open(bytes) -> Option<Pdf>` opens it.

## Shared types

- `crate::raster::{Color, BLACK, WHITE, Path, PathBuilder, Transform}`: `Color { r, g, b, a }` in f32 is Blood's
  `gfx.Color`; `PathBuilder` (tiny-skia's) is where outlines are written (`move_to`, `line_to`, `quad_to`, `cubic_to`,
  `close`), standing in for Blood's `gfx.Path` when a path is being built.
- Pixels are `u32` words with red in the low byte and alpha in the top one, premultiplied, as in Blood.
- The stub files in `src/` list the exact public signatures the other modules call. Keep them; add what you need.
