# render-sweep

Compares the Blood renderer against mupdf, page by page.

```sh
export BLOOD_CC=/usr/bin/clang SWEEP_DIR=/tmp/re-sweep MU=../../mupdf-out   # MU: a mupdf install with include/ and lib/
mkdir -p $SWEEP_DIR
blood build re.main -o $SWEEP_DIR/re-blood
cc -O2 -w -I$MU/include tools/render-sweep/cmp.c $MU/lib/libmupdf.a $MU/lib/libmupdf-third.a -lm -lc++ -o $SWEEP_DIR/cmp
BOOKS=~/Documents/books python3 tools/render-sweep/sweep.py 0.1,0.5,0.9
```

`sweep.py` renders pages at the given fractions of every PDF under `$BOOKS` with both renderers at 2x and prints, in aggregate, how many matched, what was skipped (images, fonts) and the worst pages by pixel difference. `fx.c` extracts fonts and images from a page as test fixtures.
