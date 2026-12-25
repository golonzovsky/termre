# render-sweep

Compares the Blood renderer against mupdf, page by page.

```sh
export BLOOD_CC=/usr/bin/clang SWEEP_DIR=/tmp/re-sweep MU=../../mupdf-out   # MU: a mupdf install with include/ and lib/
mkdir -p $SWEEP_DIR
blood build re.main -o $SWEEP_DIR/re-blood
cc -O2 -w -I$MU/include tools/render-sweep/cmp.c $MU/lib/libmupdf.a $MU/lib/libmupdf-third.a -lm -lc++ -o $SWEEP_DIR/cmp
BOOKS=~/Documents/books python3 tools/render-sweep/sweep.py 0.1,0.5,0.9
```

On Linux, link with `-lstdc++` where these commands say `-lc++`.

`sweep.py` renders pages at the given fractions of every PDF under `$BOOKS` with both renderers at 2x and prints, in aggregate, how many matched, what was skipped (images, fonts) and the worst pages by pixel difference. `fx.c` extracts fonts and images from a page as test fixtures.

## Text

```sh
cc -O2 -w -I$MU/include tools/render-sweep/txt.c $MU/lib/libmupdf.a $MU/lib/libmupdf-third.a -lm -lc++ -o $SWEEP_DIR/txt
BOOKS=~/Documents/books python3 tools/render-sweep/text_sweep.py 0.1,0.5,0.9
```

`text_sweep.py` extracts each sampled page's text with both engines and reports word and character similarity, pages with unmapped characters, and whether searching for words taken from the page finds as many hits as the reference text contains.

## Speed

```sh
MU=/path/to/mupdf-prefix BLOOD_LIB=blood-out BOOKS=~/Documents/books python3 tools/render-sweep/bench.py
```

`bench.py` links both engines into one process and draws 20 consecutive pages of every book at 2x, twice, with each document held open. Use this for speed; the sweeps start a process per page and only say whether the output is right. `re bench FILE FIRST COUNT ZOOM PASSES` does the same for one book and is what `blood profile re.main -- bench ...` runs.
