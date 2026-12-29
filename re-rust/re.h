/* The C interface of the Rust engine: the same functions as the Blood engine exports. */
#ifndef RE_H
#define RE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

extern void re_close(uint64_t handle);
extern bool re_content_bounds(uint64_t handle, uint32_t page, float *out_ptr, size_t out_len);
extern int64_t re_doc_id(uint64_t handle, uint8_t *out_ptr, size_t out_len);
extern int64_t re_extract_page(uint64_t handle, uint32_t page, float scale, uint32_t black, uint32_t white, const uint8_t *dir_ptr, size_t dir_len, uint32_t *images_ptr, size_t images_len, uint8_t *out_ptr, size_t out_len);
extern uint32_t re_gaps(uint64_t handle, uint64_t *counts_ptr, size_t counts_len);
extern int64_t re_line_at(uint64_t handle, uint32_t page, float x, float y, uint8_t *out_ptr, size_t out_len);
extern int64_t re_links(uint64_t handle, uint32_t page, uint8_t *out_ptr, size_t out_len);
extern uint64_t re_open(const uint8_t *path_ptr, size_t path_len);
extern int64_t re_outline(uint64_t handle, uint8_t *out_ptr, size_t out_len);
extern int32_t re_page_count(uint64_t handle);
extern bool re_page_size(uint64_t handle, uint32_t page, float *out_ptr, size_t out_len);
extern int64_t re_render(uint64_t handle, uint32_t page, float zoom, uint8_t *out_ptr, size_t out_len, int32_t *dims_ptr, size_t dims_len);
extern int64_t re_render_region(uint64_t handle, uint32_t page, float zoom, int32_t x, int32_t y, int32_t w, int32_t h, uint8_t *out_ptr, size_t out_len);
extern int32_t re_search(uint64_t handle, uint32_t page, const uint8_t *needle_ptr, size_t needle_len, float *quads_ptr, size_t quads_len);
extern int64_t re_select(uint64_t handle, uint32_t page, float ax, float ay, float bx, float by, float *quads_ptr, size_t quads_len, uint8_t *text_ptr, size_t text_len, int32_t *count_ptr, size_t count_len);
extern bool re_text_bounds(uint64_t handle, uint32_t page, float *out_ptr, size_t out_len);

/* The names the Blood engine exports for its runtime, kept so the same callers link: the first two do nothing,
   the others say whether the last call on this thread ended in a caught panic. */
extern int32_t blood_thread_enter(void);
extern void blood_thread_leave(void);
extern int32_t blood_last_trap_code(void);
extern const char *blood_last_trap_msg(void);
extern int32_t blood_cdylib_last_trap(void);

#ifdef __cplusplus
}
#endif

#endif /* RE_H */
