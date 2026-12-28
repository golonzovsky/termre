#include "fitz-z.h"
#include "mupdf/pdf.h"
#include <stdlib.h>
#include <string.h>

#ifdef RE_BLOOD
#include "re.h"
#include <pthread.h>
#include <stdlib.h>
#include <time.h>

// The Blood engine does the work unless RE_ENGINE=mupdf; mupdf still opens the file and is the fallback, also for a
// page on which Blood says it left something out, unless RE_ENGINE=blood.
static pthread_mutex_t re_mu = PTHREAD_MUTEX_INITIALIZER;
// `left` has a bit for each page Blood could not draw as written: those are mupdf's from then on.
static struct { fz_document *doc; uint64_t handle; uint8_t *left; int pages; } re_docs[8];
static int re_next;
static __thread int re_entered;

// 0 for mupdf alone, 1 for Blood with mupdf where Blood falls short, 2 for Blood whatever it leaves out.
static int re_mode(void) {
  static int mode = -1;
  if (mode < 0) {
    const char *e = getenv("RE_ENGINE");
    mode = e && !strcmp(e, "mupdf") ? 0 : e && !strcmp(e, "blood") ? 2 : 1;
  }
  return mode;
}

static int re_enabled(void) { return re_mode() != 0; }

// Closes what slot `i` holds. Call with the engine locked.
static void re_clear(int i) {
  if (re_docs[i].handle) re_close(re_docs[i].handle);
  free(re_docs[i].left);
  re_docs[i].doc = NULL;
  re_docs[i].handle = 0;
  re_docs[i].left = NULL;
  re_docs[i].pages = 0;
}

// Forgets `doc`. Call with the engine locked.
static void re_forget(fz_document *doc) {
  for (int i = 0; i < 8; i++)
    if (re_docs[i].doc == doc) re_clear(i);
}

static void re_track(fz_document *doc, const char *filename) {
  if (!doc || !re_enabled()) return;
  pthread_mutex_lock(&re_mu);
  if (!re_entered) { blood_thread_enter(); re_entered = 1; }
  // A document that was dropped without being forgotten may have had this address.
  re_forget(doc);
  int slot = -1;
  for (int i = 0; i < 8 && slot < 0; i++)
    if (!re_docs[i].doc) slot = i;
  if (slot < 0) {
    slot = re_next++ % 8;
    re_clear(slot);
  }
  re_docs[slot].doc = doc;
  re_docs[slot].handle = re_open((const uint8_t *)filename, strlen(filename));
  pthread_mutex_unlock(&re_mu);
}

static void re_untrack(fz_document *doc) {
  if (!doc || !re_enabled()) return;
  pthread_mutex_lock(&re_mu);
  if (!re_entered) { blood_thread_enter(); re_entered = 1; }
  re_forget(doc);
  pthread_mutex_unlock(&re_mu);
}

// Locks the engine and returns the handle for `doc`, 0 (unlocked) when Blood is not in use for it.
static uint64_t re_begin(fz_document *doc) {
  if (!re_enabled()) return 0;
  pthread_mutex_lock(&re_mu);
  if (!re_entered) { blood_thread_enter(); re_entered = 1; }
  for (int i = 0; i < 8; i++)
    if (re_docs[i].doc == doc && re_docs[i].handle) return re_docs[i].handle;
  pthread_mutex_unlock(&re_mu);
  return 0;
}

static void re_end(void) { pthread_mutex_unlock(&re_mu); }

// A text listing from the engine, NUL-terminated and malloc'd; NULL when there is none.
static char *re_listing(uint64_t handle, int page) {
  size_t cap = 1 << 16;
  for (int tries = 0; tries < 2; tries++) {
    char *buf = malloc(cap + 1);
    if (!buf) return NULL;
    int64_t n = page < 0 ? re_outline(handle, (uint8_t *)buf, cap) : re_links(handle, (uint32_t)page, (uint8_t *)buf, cap);
    if (n > 0) { buf[n] = 0; return buf; }
    free(buf);
    if (n == 0) return NULL;
    cap = (size_t)(-n);
  }
  return NULL;
}

static void re_quads(const float *r, int n, fz_quad *quads) {
  for (int i = 0; i < n; i++) quads[i] = fz_quad_from_rect(fz_make_rect(r[i * 4], r[i * 4 + 1], r[i * 4 + 2], r[i * 4 + 3]));
}

static int re_draw(fz_page *page, fz_matrix ctm, fz_pixmap *pix) {
  if (!re_enabled() || ctm.b != 0 || ctm.c != 0 || ctm.a <= 0 || ctm.a != ctm.d || pix->n != 3) return 0;
  int ok = 0;
  pthread_mutex_lock(&re_mu);
  if (!re_entered) { blood_thread_enter(); re_entered = 1; }
  uint64_t handle = 0;
  int slot = 0;
  for (int i = 0; i < 8; i++)
    if (re_docs[i].doc == page->doc) { handle = re_docs[i].handle; slot = i; }
  int n = page->number;
  if (handle && re_docs[slot].left && n >= 0 && n < re_docs[slot].pages && (re_docs[slot].left[n >> 3] >> (n & 7) & 1)) handle = 0;
  if (handle) {
    size_t need = (size_t)pix->w * (size_t)pix->h * 3;
    // Blood writes its rows only once the page has been drawn, so a pixmap without padding can take them directly.
    int packed = pix->stride == (ptrdiff_t)pix->w * 3;
    unsigned char *buf = packed ? pix->samples : malloc(need);
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    if (buf && re_render_region(handle, (uint32_t)page->number, ctm.a, pix->x - (int)lroundf(ctm.e), pix->y - (int)lroundf(ctm.f),
                                pix->w, pix->h, buf, need) == (int64_t)need) {
      if (!packed)
        for (int y = 0; y < pix->h; y++)
          memcpy(pix->samples + (size_t)y * (size_t)pix->stride, buf + (size_t)y * (size_t)pix->w * 3, (size_t)pix->w * 3);
      ok = 1;
    }
    clock_gettime(CLOCK_MONOTONIC, &t1);
    uint64_t counts[8];
    uint32_t gaps = ok ? re_gaps(handle, counts, 8) : 0;
    if (gaps && re_mode() == 1) {
      if (!re_docs[slot].left) {
        re_docs[slot].pages = re_page_count(handle);
        if (re_docs[slot].pages > 0) re_docs[slot].left = calloc(((size_t)re_docs[slot].pages + 7) / 8, 1);
      }
      if (re_docs[slot].left && n >= 0 && n < re_docs[slot].pages) re_docs[slot].left[n >> 3] |= (uint8_t)(1 << (n & 7));
      // The caller gave a white pixmap and mupdf draws on what is there.
      for (int y = 0; y < pix->h; y++) memset(pix->samples + (size_t)y * (size_t)pix->stride, 255, (size_t)pix->w * 3);
      ok = 0;
    }
    const char *log = getenv("RE_ENGINE_LOG");
    if (log) {
      FILE *f = fopen(log, "a");
      if (f) {
        fprintf(f, "page=%d zoom=%.3f size=%dx%d ok=%d ms=%.1f gaps=%u\n", page->number + 1, ctm.a, pix->w, pix->h, ok,
                (t1.tv_sec - t0.tv_sec) * 1e3 + (t1.tv_nsec - t0.tv_nsec) / 1e6, gaps);
        fclose(f);
      }
    }
    if (!packed) free(buf);
  }
  pthread_mutex_unlock(&re_mu);
  return ok;
}
#endif

fz_document *fz_open_document_z(fz_context *ctx, const char *filename) {
  fz_document *doc = NULL;
  fz_try(ctx) { doc = fz_open_document(ctx, filename); }
  fz_catch(ctx) {}
#ifdef RE_BLOOD
  re_track(doc, filename);
#endif
  return doc;
}

void fz_drop_document_z(fz_context *ctx, fz_document *doc) {
#ifdef RE_BLOOD
  re_untrack(doc);
#endif
  fz_drop_document(ctx, doc);
}

int fz_count_pages_z(fz_context *ctx, fz_document *doc) {
  int count = 0;
  fz_try(ctx) { count = fz_count_pages(ctx, doc); }
  fz_catch(ctx) {}
  return count;
}

fz_page *fz_load_page_z(fz_context *ctx, fz_document *doc, int page_number) {
  fz_page *page = NULL;
  fz_try(ctx) { page = fz_load_page(ctx, doc, page_number); }
  fz_catch(ctx) {}
  return page;
}

fz_link *fz_load_links_z(fz_context *ctx, fz_page *page) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(page->doc);
    if (handle) {
      char *text = re_listing(handle, page->number);
      re_end();
      fz_link *head = NULL, **tail = &head;
      for (char *line = text; line && *line;) {
        char *eol = strchr(line, '\n');
        if (eol) *eol = 0;
        char *p = line;
        float x0 = strtof(p, &p), y0 = strtof(p, &p), x1 = strtof(p, &p), y1 = strtof(p, &p);
        long target = strtol(p, &p, 10);
        float ty = strtof(p, &p);
        while (*p == ' ') p++;
        char uri[64];
        if (target >= 0) snprintf(uri, sizeof uri, "#re:%ld:%g", target, ty);
        const char *where = target >= 0 ? uri : p;
        if (*where) {
          fz_link *l = NULL;
          fz_try(ctx) { l = fz_new_link_of_size(ctx, sizeof(fz_link), fz_make_rect(x0, y0, x1, y1), where); }
          fz_catch(ctx) { l = NULL; }
          if (l) { *tail = l; tail = &l->next; }
        }
        if (!eol) break;
        line = eol + 1;
      }
      free(text);
      return head;
    }
  }
#endif
  fz_link *links = NULL;
  fz_try(ctx) { links = fz_load_links(ctx, page); }
  fz_catch(ctx) {}
  return links;
}

int fz_resolve_link_target_z(fz_context *ctx, fz_document *doc, const char *uri, float *yp) {
#ifdef RE_BLOOD
  if (uri && !strncmp(uri, "#re:", 4)) {
    char *end = NULL;
    long target = strtol(uri + 4, &end, 10);
    if (yp) *yp = (end && *end == ':') ? strtof(end + 1, NULL) : 0;
    return (int)target;
  }
#endif
  int page = -1;
  float x = 0, y = 0;
  fz_try(ctx) {
    fz_location loc = fz_resolve_link(ctx, doc, uri, &x, &y);
    page = fz_page_number_from_location(ctx, doc, loc);
  }
  fz_catch(ctx) {}
  if (yp) *yp = y;
  return page;
}

static void walk_outline(fz_outline *node, int depth, void *userdata, fz_outline_visit_fn cb) {
  fz_outline *o = node;
  while (o) {
    cb(userdata, o->title ? o->title : "", depth, o->uri ? o->uri : "");
    if (o->down && depth < 32) walk_outline(o->down, depth + 1, userdata, cb);
    o = o->next;
  }
}

void fz_walk_outline_z(fz_context *ctx, fz_document *doc, void *userdata, fz_outline_visit_fn cb) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(doc);
    if (handle) {
      char *text = re_listing(handle, -1);
      re_end();
      for (char *line = text; line && *line;) {
        char *eol = strchr(line, '\n');
        if (eol) *eol = 0;
        char *p = line;
        long depth = strtol(p, &p, 10);
        long target = strtol(p, &p, 10);
        float ty = strtof(p, &p);
        char *uri = *p == '\t' ? p + 1 : p;
        char *title = strchr(uri, '\t');
        if (title) *title++ = 0;
        char local[64];
        if (target >= 0) snprintf(local, sizeof local, "#re:%ld:%g", target, ty);
        cb(userdata, title ? title : "", (int)depth, target >= 0 ? local : uri);
        if (!eol) break;
        line = eol + 1;
      }
      free(text);
      return;
    }
  }
#endif
  fz_outline *root = NULL;
  fz_try(ctx) { root = fz_load_outline(ctx, doc); }
  fz_catch(ctx) { return; }
  if (!root) return;
  walk_outline(root, 0, userdata, cb);
  fz_drop_outline(ctx, root);
}

#define EXTRACT_MAX_TEXT_BBOXES 128
#define EXTRACT_MAX_LINE_CHARS  4096

typedef struct {
  fz_extract_event_fn on_event;
  void *event_userdata;
  fz_page *page;
  const char *image_dir;
  fz_rect mediabox;
  fz_rect pending_rect;
  fz_rect text_bboxes[EXTRACT_MAX_TEXT_BBOXES];
  fz_char_z line_buf[EXTRACT_MAX_LINE_CHARS];
  int text_bbox_count;
  int pending_active;
  int image_counter;
  float scale;
  int black;
  int white;
} extract_state;

static float md_rect_area(fz_rect r) {
  float w = r.x1 - r.x0;
  float h = r.y1 - r.y0;
  return (w > 0 && h > 0) ? w * h : 0;
}

static float md_intersect_area(fz_rect a, fz_rect b) {
  float x0 = a.x0 > b.x0 ? a.x0 : b.x0;
  float y0 = a.y0 > b.y0 ? a.y0 : b.y0;
  float x1 = a.x1 < b.x1 ? a.x1 : b.x1;
  float y1 = a.y1 < b.y1 ? a.y1 : b.y1;
  if (x1 <= x0 || y1 <= y0) return 0;
  return (x1 - x0) * (y1 - y0);
}

// Fraction of `region` covered by collected text bboxes. Used to decide whether
// a vector region is "text-heavy" (a decorative box around a paragraph — skip
// the raster, keep the text) or sparse (a real diagram with at most a few
// labels — render the raster).
static float md_text_coverage(extract_state *st, fz_rect region) {
  float region_area = md_rect_area(region);
  if (region_area <= 0) return 0;
  float covered = 0;
  for (int i = 0; i < st->text_bbox_count; i++) {
    covered += md_intersect_area(st->text_bboxes[i], region);
  }
  return covered / region_area;
}

static void md_collect_text_bboxes(fz_stext_block *blocks, fz_rect *out, int *count, int cap) {
  for (fz_stext_block *b = blocks; b; b = b->next) {
    if (b->type == FZ_STEXT_BLOCK_TEXT) {
      if (*count < cap) out[(*count)++] = b->bbox;
    } else if (b->type == FZ_STEXT_BLOCK_STRUCT && b->u.s.down) {
      md_collect_text_bboxes(b->u.s.down->first_block, out, count, cap);
    }
  }
}

static int md_is_bold(fz_context *ctx, fz_stext_char *c) {
  if (c->flags & FZ_STEXT_BOLD) return 1;
  return c->font && fz_font_is_bold(ctx, c->font);
}
static int md_is_italic(fz_context *ctx, fz_stext_char *c) {
  return c->font && fz_font_is_italic(ctx, c->font);
}
static int md_name_contains_ci(const char *name, const char *needle) {
  if (!name || !needle) return 0;
  size_t nl = strlen(needle);
  for (const char *p = name; *p; p++) {
    size_t i = 0;
    while (i < nl && p[i]) {
      char a = p[i], b = needle[i];
      if (a >= 'A' && a <= 'Z') a += 32;
      if (b >= 'A' && b <= 'Z') b += 32;
      if (a != b) break;
      i++;
    }
    if (i == nl) return 1;
  }
  return 0;
}

static int md_is_mono(fz_context *ctx, fz_stext_char *c) {
  if (!c->font) return 0;
  if (fz_font_is_monospaced(ctx, c->font)) return 1;
  // PDF embedding often strips the monospaced flag; fall back to font-name match.
  const char *name = fz_font_name(ctx, c->font);
  return md_name_contains_ci(name, "mono") ||
         md_name_contains_ci(name, "courier") ||
         md_name_contains_ci(name, "consolas") ||
         md_name_contains_ci(name, "menlo") ||
         md_name_contains_ci(name, "lettergothic") ||
         md_name_contains_ci(name, "typewriter") ||
         md_name_contains_ci(name, "cmtt");
}

static void md_collect_sizes(fz_stext_block *blocks, int counts[], int cap) {
  for (fz_stext_block *b = blocks; b; b = b->next) {
    if (b->type == FZ_STEXT_BLOCK_TEXT) {
      for (fz_stext_line *l = b->u.t.first_line; l; l = l->next) {
        for (fz_stext_char *c = l->first_char; c; c = c->next) {
          if (c->c <= 32) continue;
          int idx = (int)(c->size + 0.5f);
          if (idx >= 0 && idx < cap) counts[idx]++;
        }
      }
    } else if (b->type == FZ_STEXT_BLOCK_STRUCT && b->u.s.down) {
      md_collect_sizes(b->u.s.down->first_block, counts, cap);
    }
  }
}

static float md_body_size(fz_stext_page *page) {
  int counts[200] = {0};
  md_collect_sizes(page->first_block, counts, 200);
  int best_idx = 10, best = 0;
  for (int i = 4; i < 200; i++) {
    if (counts[i] > best) { best = counts[i]; best_idx = i; }
  }
  return (float)best_idx;
}

static int extract_append_line(fz_context *ctx, extract_state *st, fz_stext_line *l, int n) {
  for (fz_stext_char *c = l->first_char; c && n < EXTRACT_MAX_LINE_CHARS; c = c->next) {
    fz_char_z *out = &st->line_buf[n++];
    out->codepoint = (unsigned int)c->c;
    out->bold = (unsigned char)md_is_bold(ctx, c);
    out->italic = (unsigned char)md_is_italic(ctx, c);
    out->mono = (unsigned char)md_is_mono(ctx, c);
    out->_pad = 0;
    out->size = c->size;
    out->origin_y = c->origin.y;
  }
  return n;
}

static void extract_emit_block_end(extract_state *st) {
  st->on_event(st->event_userdata, FZ_EXTRACT_EVENT_BLOCK_END, NULL, 0, NULL);
}

static void extract_flush_pending(fz_context *ctx, extract_state *st) {
  if (!st->pending_active) return;
  fz_rect r = st->pending_rect;
  st->pending_active = 0;
  st->pending_rect = fz_empty_rect;

  float w = r.x1 - r.x0;
  float h = r.y1 - r.y0;
  if (w < 30 || h < 30) return; // single rule / glyph trace
  float page_w = st->mediabox.x1 - st->mediabox.x0;
  float page_h = st->mediabox.y1 - st->mediabox.y0;
  if (page_w > 0 && page_h > 0 && w > 0.95f * page_w && h > 0.95f * page_h) return;
  if (md_text_coverage(st, r) > 0.25f) return; // text-heavy region — caller keeps copyable text

  st->image_counter++;
  char img_basename[64];
  snprintf(img_basename, sizeof(img_basename), "img%d.png", st->image_counter);
  char img_path[1024];
  snprintf(img_path, sizeof(img_path), "%s/%s", st->image_dir, img_basename);

  fz_pixmap *pix = NULL;
  fz_device *dev = NULL;
  int saved_ok = 0;
  fz_var(pix);
  fz_var(dev);
  fz_try(ctx) {
    float scale = st->scale > 0 ? st->scale : 4.0f;
    fz_matrix ctm = fz_pre_translate(fz_scale(scale, scale), -r.x0, -r.y0);
    fz_irect ibox = fz_make_irect(0, 0, (int)(w * scale + 0.5f), (int)(h * scale + 0.5f));
    pix = fz_new_pixmap_with_bbox(ctx, fz_device_rgb(ctx), ibox, NULL, 0);
    fz_clear_pixmap_with_value(ctx, pix, 0xff);
    dev = fz_new_draw_device(ctx, ctm, pix);
    fz_run_page(ctx, st->page, dev, fz_identity, NULL);
    fz_close_device(ctx, dev);
    fz_tint_pixmap(ctx, pix, st->black, st->white);
    fz_save_pixmap_as_png(ctx, pix, img_path);
    saved_ok = 1;
  }
  fz_always(ctx) {
    if (dev) fz_drop_device(ctx, dev);
    if (pix) fz_drop_pixmap(ctx, pix);
  }
  fz_catch(ctx) { saved_ok = 0; }

  if (saved_ok) {
    st->on_event(st->event_userdata, FZ_EXTRACT_EVENT_IMAGE, NULL, 0, img_basename);
  } else {
    st->image_counter--;
  }
}

static void extract_walk(fz_context *ctx, extract_state *st, fz_stext_block *blocks) {
  float page_h = st->mediabox.y1 - st->mediabox.y0;
  float footer_y = (page_h > 0) ? st->mediabox.y1 - 0.05f * page_h : 0;
  for (fz_stext_block *b = blocks; b; b = b->next) {
    if (b->type == FZ_STEXT_BLOCK_TEXT) {
      if (page_h > 0 && b->bbox.y0 >= footer_y) continue;
      extract_flush_pending(ctx, st);
      int n = 0;
      for (fz_stext_line *l = b->u.t.first_line; l; l = l->next) {
        n = extract_append_line(ctx, st, l, n);
        // mupdf >= 1.27 only flags a dehyphenated line; dropping the hyphen and merging is ours to do
        if ((l->flags & FZ_STEXT_LINE_FLAGS_JOINED) && l->next && l->last_char &&
            n > 0 && n < EXTRACT_MAX_LINE_CHARS && fz_is_unicode_hyphen(l->last_char->c)) {
          n--;
          continue;
        }
        st->on_event(st->event_userdata, FZ_EXTRACT_EVENT_LINE, st->line_buf, n, NULL);
        n = 0;
      }
      extract_emit_block_end(st);
    } else if (b->type == FZ_STEXT_BLOCK_STRUCT && b->u.s.down) {
      extract_walk(ctx, st, b->u.s.down->first_block);
    } else if (b->type == FZ_STEXT_BLOCK_IMAGE || b->type == FZ_STEXT_BLOCK_VECTOR) {
      if (page_h > 0 && b->bbox.y0 >= footer_y) continue;
      if (!st->pending_active) {
        st->pending_rect = b->bbox;
        st->pending_active = 1;
      } else {
        st->pending_rect = fz_union_rect(st->pending_rect, b->bbox);
      }
    }
  }
  extract_flush_pending(ctx, st);
}

int fz_extract_pages_z(
    fz_context *ctx, fz_document *doc, int start_page, int end_page,
    float scale, int black, int white,
    const char *image_dir_abs,
    fz_extract_event_fn on_event, void *event_userdata,
    fz_progress_fn on_progress, void *progress_userdata) {
#ifdef RE_BLOOD
  if (re_enabled()) {
    static fz_char_z line[EXTRACT_MAX_LINE_CHARS];
    size_t cap = 1 << 20;
    uint8_t *buf = malloc(cap);
    uint32_t images = 0;
    int total = end_page - start_page;
    int used = 0;
    for (int p = start_page; buf && p < end_page; p++) {
      if (on_progress) on_progress(progress_userdata, p - start_page, total);
      uint64_t handle = re_begin(doc);
      if (!handle) break;
      used = 1;
      int64_t n = re_extract_page(handle, (uint32_t)p, scale, (uint32_t)black, (uint32_t)white, (const uint8_t *)image_dir_abs,
                                  strlen(image_dir_abs), &images, 1, buf, cap);
      if (n < 0) {
        cap = (size_t)(-n);
        uint8_t *bigger = realloc(buf, cap);
        if (bigger) {
          buf = bigger;
          n = re_extract_page(handle, (uint32_t)p, scale, (uint32_t)black, (uint32_t)white, (const uint8_t *)image_dir_abs,
                              strlen(image_dir_abs), &images, 1, buf, cap);
        }
      }
      re_end();
      for (int64_t at = 0; at < n;) {
        int kind = buf[at++];
        if (kind == FZ_EXTRACT_EVENT_PAGE_START) {
          fz_char_z body = {0};
          memcpy(&body.size, buf + at, 4);
          at += 4;
          on_event(event_userdata, kind, &body, 1, NULL);
        } else if (kind == FZ_EXTRACT_EVENT_LINE) {
          uint32_t count;
          memcpy(&count, buf + at, 4);
          at += 4;
          uint32_t take = count < EXTRACT_MAX_LINE_CHARS ? count : EXTRACT_MAX_LINE_CHARS;
          memcpy(line, buf + at, (size_t)take * sizeof(fz_char_z));
          at += (int64_t)count * (int64_t)sizeof(fz_char_z);
          on_event(event_userdata, kind, line, (int)take, NULL);
        } else if (kind == FZ_EXTRACT_EVENT_IMAGE) {
          uint32_t len;
          char name[64];
          memcpy(&len, buf + at, 4);
          at += 4;
          uint32_t take = len < sizeof name - 1 ? len : sizeof name - 1;
          memcpy(name, buf + at, take);
          name[take] = 0;
          at += len;
          on_event(event_userdata, kind, NULL, 0, name);
        } else {
          on_event(event_userdata, kind, NULL, 0, NULL);
        }
      }
    }
    free(buf);
    if (used) {
      if (on_progress) on_progress(progress_userdata, total, total);
      return 1;
    }
  }
#endif
  extract_state st = {
    .on_event = on_event,
    .event_userdata = event_userdata,
    .image_dir = image_dir_abs,
    .scale = scale,
    .black = black,
    .white = white,
  };

  fz_stext_options opts = { .flags = FZ_STEXT_PRESERVE_IMAGES | FZ_STEXT_COLLECT_VECTORS | FZ_STEXT_DEHYPHENATE };
  int ok = 0;
  fz_try(ctx) {
    int total = end_page - start_page;
    for (int p = start_page; p < end_page; p++) {
      if (on_progress) on_progress(progress_userdata, p - start_page, total);
      fz_page *page = NULL;
      fz_stext_page *stext = NULL;
      fz_var(page);
      fz_var(stext);
      fz_try(ctx) {
        page = fz_load_page(ctx, doc, p);
        stext = fz_new_stext_page_from_page(ctx, page, &opts);
        st.page = page;
        st.mediabox = stext->mediabox;
        st.pending_active = 0;
        st.text_bbox_count = 0;
        md_collect_text_bboxes(stext->first_block, st.text_bboxes, &st.text_bbox_count, EXTRACT_MAX_TEXT_BBOXES);

        // Surface the body-font size so the caller can size headings.
        fz_char_z body = { .codepoint = 0, .size = md_body_size(stext) };
        on_event(event_userdata, FZ_EXTRACT_EVENT_PAGE_START, &body, 1, NULL);

        extract_walk(ctx, &st, stext->first_block);

        on_event(event_userdata, FZ_EXTRACT_EVENT_PAGE_END, NULL, 0, NULL);
      }
      fz_always(ctx) {
        if (stext) fz_drop_stext_page(ctx, stext);
        if (page) fz_drop_page(ctx, page);
      }
      fz_catch(ctx) {
        // Skip this page on error.
      }
    }
    if (on_progress) on_progress(progress_userdata, total, total);
    ok = 1;
  }
  fz_catch(ctx) { ok = 0; }
  return ok;
}

int fz_page_content_bbox_z(fz_context *ctx, fz_page *page, fz_rect *out) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(page->doc);
    if (handle) {
      float r[4];
      int ok = re_content_bounds(handle, (uint32_t)page->number, r, 4);
      re_end();
      if (ok) *out = fz_make_rect(r[0], r[1], r[2], r[3]);
      return ok;
    }
  }
#endif
  int ok = 0;
  fz_device *dev = NULL;
  fz_rect bbox = fz_empty_rect;
  fz_var(dev);
  fz_try(ctx) {
    dev = fz_new_bbox_device(ctx, &bbox);
    fz_run_page(ctx, page, dev, fz_identity, NULL);
    fz_close_device(ctx, dev);
    *out = bbox;
    ok = 1;
  }
  fz_always(ctx) { if (dev) fz_drop_device(ctx, dev); }
  fz_catch(ctx) { ok = 0; }
  return ok;
}

int fz_page_text_bbox_z(fz_context *ctx, fz_document *doc, int page_number, fz_rect *out) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(doc);
    if (handle) {
      float r[4];
      int ok = re_text_bounds(handle, (uint32_t)page_number, r, 4);
      re_end();
      if (ok) *out = fz_make_rect(r[0], r[1], r[2], r[3]);
      return ok;
    }
  }
#endif
  int ok = 0;
  fz_page *page = NULL;
  fz_stext_page *st = NULL;
  fz_var(page);
  fz_var(st);
  fz_try(ctx) {
    page = fz_load_page(ctx, doc, page_number);
    fz_rect pb = fz_bound_page(ctx, page);
    fz_stext_options opts = {0};
    st = fz_new_stext_page_from_page(ctx, page, &opts);
    fz_rect acc = fz_empty_rect;
    int found = 0;
    for (fz_stext_block *b = st->first_block; b; b = b->next) {
      if (b->type != FZ_STEXT_BLOCK_TEXT) continue;
      // skip blocks entirely outside the visible page (clipped/bleed text)
      if (b->bbox.x1 < pb.x0 || b->bbox.x0 > pb.x1 || b->bbox.y1 < pb.y0 || b->bbox.y0 > pb.y1) continue;
      fz_rect r = fz_intersect_rect(b->bbox, pb);
      acc = found ? fz_union_rect(acc, r) : r;
      found = 1;
    }
    if (found) {
      *out = acc;
      ok = 1;
    }
  }
  fz_always(ctx) {
    if (st) fz_drop_stext_page(ctx, st);
    if (page) fz_drop_page(ctx, page);
  }
  fz_catch(ctx) { ok = 0; }
  return ok;
}

int fz_search_page_z(fz_context *ctx, fz_document *doc, int page_number, const char *needle, fz_quad *quads, int max_quads) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(doc);
    if (handle) {
      float *r = malloc(sizeof(float) * 4 * (size_t)(max_quads > 0 ? max_quads : 1));
      int n = r ? re_search(handle, (uint32_t)page_number, (const uint8_t *)needle, strlen(needle), r, (size_t)max_quads * 4) : 0;
      re_end();
      if (r) re_quads(r, n, quads);
      free(r);
      return n;
    }
  }
#endif
  int count = 0;
  fz_try(ctx) { count = fz_search_page_number(ctx, doc, page_number, needle, NULL, quads, max_quads); }
  fz_catch(ctx) { count = 0; }
  return count;
}

typedef struct {
  fz_stext_line *line;
  float d;
} line_find;

static void find_line_at(fz_stext_block *blocks, float x, float y, line_find *bf) {
  for (fz_stext_block *b = blocks; b; b = b->next) {
    if (b->type == FZ_STEXT_BLOCK_TEXT) {
      for (fz_stext_line *l = b->u.t.first_line; l; l = l->next) {
        fz_rect r = l->bbox;
        if (x >= r.x0 && x <= r.x1 && y >= r.y0 && y <= r.y1) {
          bf->line = l;
          bf->d = 0;
          return;
        }
        float cy = (r.y0 + r.y1) * 0.5f;
        float dy = cy > y ? cy - y : y - cy;
        if (dy < bf->d) {
          bf->d = dy;
          bf->line = l;
        }
      }
    } else if (b->type == FZ_STEXT_BLOCK_STRUCT && b->u.s.down) {
      find_line_at(b->u.s.down->first_block, x, y, bf);
      if (bf->d == 0) return;
    }
  }
}

int fz_line_text_at_z(fz_context *ctx, fz_document *doc, int page_number, float x, float y, char *out, int out_size) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(doc);
    if (handle) {
      int64_t n = out_size > 1 ? re_line_at(handle, (uint32_t)page_number, x, y, (uint8_t *)out, (size_t)out_size - 1) : 0;
      re_end();
      if (n < 0) n = 0;
      out[n] = 0;
      return (int)n;
    }
  }
#endif
  int written = 0;
  fz_page *page = NULL;
  fz_stext_page *st = NULL;
  fz_var(page);
  fz_var(st);
  fz_try(ctx) {
    page = fz_load_page(ctx, doc, page_number);
    fz_stext_options opts = {0};
    st = fz_new_stext_page_from_page(ctx, page, &opts);
    line_find bf = { NULL, 24.0f };
    find_line_at(st->first_block, x, y, &bf);
    if (bf.line) {
      int n = 0;
      for (fz_stext_char *c = bf.line->first_char; c; c = c->next) {
        char buf[8];
        int len = fz_runetochar(buf, c->c);
        if (n + len >= out_size) break;
        memcpy(out + n, buf, len);
        n += len;
      }
      out[n] = 0;
      written = n;
    }
  }
  fz_always(ctx) {
    if (st) fz_drop_stext_page(ctx, st);
    if (page) fz_drop_page(ctx, page);
  }
  fz_catch(ctx) { written = 0; }
  return written;
}

int fz_selection_z(fz_context *ctx, fz_document *doc, int page_number,
                   float ax, float ay, float bx, float by,
                   fz_quad *quads, int max_quads, int *quad_count,
                   char *text_out, int text_out_size) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(doc);
    if (handle) {
      float *r = malloc(sizeof(float) * 4 * (size_t)(max_quads > 0 ? max_quads : 1));
      int32_t count = 0;
      int64_t n = (r && text_out_size > 1)
                      ? re_select(handle, (uint32_t)page_number, ax, ay, bx, by, r, (size_t)max_quads * 4, (uint8_t *)text_out,
                                  (size_t)text_out_size - 1, &count, 1)
                      : 0;
      re_end();
      if (n < 0) n = 0;
      if (r) re_quads(r, count, quads);
      free(r);
      *quad_count = count;
      text_out[n] = 0;
      return (int)n;
    }
  }
#endif
  int written = 0;
  fz_page *page = NULL;
  fz_stext_page *st = NULL;
  char *sel = NULL;
  fz_var(page);
  fz_var(st);
  fz_var(sel);
  *quad_count = 0;
  fz_try(ctx) {
    page = fz_load_page(ctx, doc, page_number);
    fz_stext_options opts = {0};
    st = fz_new_stext_page_from_page(ctx, page, &opts);
    fz_point a = fz_make_point(ax, ay);
    fz_point b = fz_make_point(bx, by);
    fz_snap_selection(ctx, st, &a, &b, FZ_SELECT_CHARS);
    *quad_count = fz_highlight_selection(ctx, st, a, b, quads, max_quads);
    sel = fz_copy_selection(ctx, st, a, b, 0);
    if (sel) {
      int len = (int)strlen(sel);
      if (len >= text_out_size) len = text_out_size - 1;
      memcpy(text_out, sel, len);
      text_out[len] = 0;
      written = len;
    }
  }
  fz_always(ctx) {
    if (sel) fz_free(ctx, sel);
    if (st) fz_drop_stext_page(ctx, st);
    if (page) fz_drop_page(ctx, page);
  }
  fz_catch(ctx) {
    written = 0;
    *quad_count = 0;
  }
  return written;
}

int fz_save_pixmap_png_z(fz_context *ctx, fz_pixmap *pix, const char *path) {
  int ok = 0;
  fz_try(ctx) {
    fz_save_pixmap_as_png(ctx, pix, path);
    ok = 1;
  }
  fz_catch(ctx) { ok = 0; }
  return ok;
}

unsigned char *fz_pixmap_png_z(fz_context *ctx, fz_pixmap *pix, size_t *out_len) {
  fz_buffer *buf = NULL;
  unsigned char *out = NULL;
  fz_var(buf);
  fz_var(out);
  *out_len = 0;
  fz_try(ctx) {
    buf = fz_new_buffer_from_pixmap_as_png(ctx, pix, fz_default_color_params);
    unsigned char *data;
    size_t len = fz_buffer_storage(ctx, buf, &data);
    out = malloc(len);
    if (out) {
      memcpy(out, data, len);
      *out_len = len;
    }
  }
  fz_always(ctx) {
    if (buf) fz_drop_buffer(ctx, buf);
  }
  fz_catch(ctx) {
    if (out) {
      free(out);
      out = NULL;
    }
    *out_len = 0;
  }
  return out;
}

int fz_pdf_id_hex_z(fz_context *ctx, fz_document *doc, char *out, int out_size) {
#ifdef RE_BLOOD
  {
    uint64_t handle = re_begin(doc);
    if (handle) {
      int64_t n = out_size > 1 ? re_doc_id(handle, (uint8_t *)out, (size_t)out_size - 1) : 0;
      re_end();
      if (n < 0) n = 0;
      out[n] = 0;
      return (int)n;
    }
  }
#endif
  int written = 0;
  fz_try(ctx) {
    pdf_document *pdoc = pdf_specifics(ctx, doc);
    if (!pdoc) fz_throw(ctx, FZ_ERROR_GENERIC, "not a pdf");
    pdf_obj *trailer = pdf_trailer(ctx, pdoc);
    if (!trailer) fz_throw(ctx, FZ_ERROR_GENERIC, "no trailer");
    pdf_obj *id_array = pdf_dict_gets(ctx, trailer, "ID");
    if (!id_array) fz_throw(ctx, FZ_ERROR_GENERIC, "no /ID");
    pdf_obj *first = pdf_array_get(ctx, id_array, 0);
    if (!first) fz_throw(ctx, FZ_ERROR_GENERIC, "no /ID[0]");
    size_t len = 0;
    const char *bytes = pdf_to_string(ctx, first, &len);
    if (!bytes || len == 0) fz_throw(ctx, FZ_ERROR_GENERIC, "empty /ID");
    int need = (int)(len * 2);
    if (need + 1 > out_size) fz_throw(ctx, FZ_ERROR_GENERIC, "buf too small");
    static const char hex[] = "0123456789abcdef";
    for (size_t i = 0; i < len; i++) {
      out[2 * i] = hex[(unsigned char)bytes[i] >> 4];
      out[2 * i + 1] = hex[(unsigned char)bytes[i] & 0xF];
    }
    out[need] = 0;
    written = need;
  }
  fz_catch(ctx) { written = 0; }
  return written;
}

int fz_export_cropped_z(fz_context *ctx, const char *src_path, const char *dst_path,
                        float left, float right, float top, float bottom, int odd_shift_x,
                        int keep_id) {
  pdf_document *pdf = NULL;
  int ok = 0;
  fz_var(pdf);
  fz_var(ok);
  fz_try(ctx) {
    pdf = pdf_open_document(ctx, src_path);
    int n = pdf_count_pages(ctx, pdf);
    for (int i = 0; i < n; i++) {
      pdf_obj *pageobj = pdf_lookup_page_obj(ctx, pdf, i);
      fz_rect mediabox;
      fz_matrix ctm;
      pdf_page_obj_transform(ctx, pageobj, &mediabox, &ctm);
      fz_rect bound = fz_transform_rect(mediabox, ctm);
      float shift = (i % 2 == 1) ? (float)odd_shift_x : 0.0f;
      fz_rect want;
      want.x0 = bound.x0 + left - shift;
      want.x1 = bound.x1 - right - shift;
      want.y0 = bound.y0 + top;
      want.y1 = bound.y1 - bottom;
      if (want.x1 <= want.x0 || want.y1 <= want.y0) continue;
      // Back through the page transform so rotation and the y-flip are honored.
      fz_rect box = fz_transform_rect(want, fz_invert_matrix(ctm));
      pdf_dict_put_rect(ctx, pageobj, PDF_NAME(MediaBox), box);
      pdf_dict_put_rect(ctx, pageobj, PDF_NAME(CropBox), box);
    }
    // Unless the caller wants the same identity (in-place :override), the
    // copy must not share the source's /ID: the viewer keys saved state
    // (position, crop, oddx) on it, and inherited state would re-apply the
    // crop on top of the baked-in one. Without an ID the viewer falls back
    // to a content hash, which is unique to the exported file.
    if (!keep_id) pdf_dict_del(ctx, pdf_trailer(ctx, pdf), PDF_NAME(ID));
    pdf_write_options opts = pdf_default_write_options;
    pdf_save_document(ctx, pdf, dst_path, &opts);
    ok = 1;
  }
  fz_always(ctx) { pdf_drop_document(ctx, pdf); }
  fz_catch(ctx) { ok = 0; }
  return ok;
}

#include <fcntl.h>
#include <sys/mman.h>
#include <unistd.h>

int fz_pixmap_to_shm_z(fz_context *ctx, fz_pixmap *pix, const char *name) {
  int w = fz_pixmap_width(ctx, pix);
  int h = fz_pixmap_height(ctx, pix);
  int stride = fz_pixmap_stride(ctx, pix);
  unsigned char *samples = fz_pixmap_samples(ctx, pix);
  if (w <= 0 || h <= 0 || !samples || fz_pixmap_components(ctx, pix) != 3) return 0;
  size_t row = (size_t)w * 3;
  size_t size = row * (size_t)h;
  int fd = shm_open(name, O_RDWR | O_CREAT | O_EXCL, 0600);
  if (fd < 0) return 0;
  if (ftruncate(fd, (off_t)size) != 0) {
    close(fd);
    shm_unlink(name);
    return 0;
  }
  unsigned char *dst = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  close(fd);
  if (dst == MAP_FAILED) {
    shm_unlink(name);
    return 0;
  }
  for (int y = 0; y < h; y++)
    memcpy(dst + (size_t)y * row, samples + (size_t)y * (size_t)stride, row);
  munmap(dst, size);
  return 1;
}

fz_pixmap *fz_new_pixmap_rgb_z(fz_context *ctx, fz_irect bbox) {
  fz_pixmap *pix = NULL;
  fz_try(ctx) { pix = fz_new_pixmap_with_bbox(ctx, fz_device_rgb(ctx), bbox, NULL, 0); }
  fz_catch(ctx) {}
  return pix;
}

int fz_run_page_into_z(fz_context *ctx, fz_page *page, fz_matrix ctm, fz_pixmap *pix) {
#ifdef RE_BLOOD
  if (re_draw(page, ctm, pix)) return 1;
#endif
  fz_device *dev = NULL;
  int ok = 1;
  fz_var(dev);
  fz_var(ok);
  fz_try(ctx) {
    dev = fz_new_draw_device(ctx, ctm, pix);
    fz_run_page(ctx, page, dev, fz_identity, NULL);
    fz_close_device(ctx, dev);
  }
  fz_catch(ctx) { ok = 0; }
  fz_drop_device(ctx, dev);
  return ok;
}

fz_rect fz_bound_page_z(fz_context *ctx, fz_page *page) {
  fz_rect r = fz_empty_rect;
  fz_try(ctx) { r = fz_bound_page(ctx, page); }
  fz_catch(ctx) { r = fz_empty_rect; }
  return r;
}
