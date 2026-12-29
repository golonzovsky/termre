//! The engine's C interface: the functions of the Blood library's `re.h`, so the reader's shim and the test tools
//! work with either.
const std = @import("std");
const pdf = @import("pdf.zig");
const geom = @import("geom.zig");
const interp = @import("interp.zig");
const textm = @import("text.zig");
const nav = @import("nav.zig");
const png = @import("png.zig");
const bulk = @import("bulk.zig");

const gpa = std.heap.c_allocator;

pub const Open = struct {
    data: []u8,
    /// The block the file was read into, which may be longer.
    held: []u8,
    doc: *pdf.Doc,
    cache: interp.Cache,
    gaps: interp.Gaps = .{},
    text: textm.Page = .{},
    text_of: i64 = -1,
    text_arena: std.heap.ArenaAllocator,
};

extern "c" fn fseek(f: *std.c.FILE, off: c_long, whence: c_int) c_int;
extern "c" fn ftell(f: *std.c.FILE) c_long;

fn readFile(path: []const u8) ?File {
    const z = gpa.dupeSentinel(u8, path, 0) catch return null;
    defer gpa.free(z);
    const f = std.c.fopen(z, "rb") orelse return null;
    defer _ = std.c.fclose(f);
    var want: usize = 1 << 16;
    if (fseek(f, 0, 2) == 0) {
        const size = ftell(f);
        if (size > 0) want = @intCast(size);
        _ = fseek(f, 0, 0);
    }
    // One byte more than the file, so that its end is seen without the buffer growing.
    var buf = bulk.alloc(gpa, u8, want + 1) catch return null;
    var len: usize = 0;
    while (true) {
        if (len == buf.len) {
            const more = bulk.alloc(gpa, u8, buf.len * 2) catch {
                bulk.free(gpa, buf);
                return null;
            };
            @memcpy(more[0..len], buf[0..len]);
            bulk.free(gpa, buf);
            buf = more;
        }
        const got = std.c.fread(buf.ptr + len, 1, buf.len - len, f);
        if (got == 0) break;
        len += got;
    }
    return .{ .held = buf, .len = len };
}

const File = struct {
    held: []u8,
    len: usize,
};

pub fn of(handle: u64) ?*Open {
    if (handle == 0) return null;
    return @ptrFromInt(@as(usize, @intCast(handle)));
}

export fn re_open(path_ptr: [*]const u8, path_len: usize) u64 {
    const file = readFile(path_ptr[0..path_len]) orelse return 0;
    const data = file.held[0..file.len];
    const doc = pdf.Doc.open(gpa, data) catch {
        bulk.free(gpa, file.held);
        return 0;
    };
    const o = gpa.create(Open) catch {
        doc.close();
        bulk.free(gpa, file.held);
        return 0;
    };
    o.* = .{ .data = data, .held = file.held, .doc = doc, .cache = interp.Cache.init(gpa), .text_arena = .init(gpa) };
    return @intFromPtr(o);
}

export fn re_close(handle: u64) void {
    const o = of(handle) orelse return;
    o.text_arena.deinit();
    o.cache.deinit();
    o.doc.close();
    bulk.free(gpa, o.held);
    gpa.destroy(o);
    bulk.giveBack();
}

export fn re_page_count(handle: u64) i32 {
    const o = of(handle) orelse return -1;
    return @intCast(o.doc.pages.items.len);
}

export fn re_page_size(handle: u64, page: u32, out_ptr: [*]f32, out_len: usize) bool {
    const o = of(handle) orelse return false;
    if (out_len < 2) return false;
    const pg = o.doc.page(page) orelse return false;
    const s = pg.size();
    out_ptr[0] = @floatCast(s[0]);
    out_ptr[1] = @floatCast(s[1]);
    return true;
}

fn draw(o: *Open, page: u32, zoom: f32, want: geom.IRect, out: []u8) bool {
    var shot = (interp.render(o.doc, &o.cache, gpa, page, zoom, want) catch return false) orelse return false;
    defer shot.surf.deinit(gpa);
    o.gaps = shot.gaps;
    shot.surf.packRgb(want, out);
    return true;
}

export fn re_render(handle: u64, page: u32, zoom: f32, out_ptr: [*]u8, out_len: usize, dims_ptr: [*]i32, dims_len: usize) i64 {
    const o = of(handle) orelse return 0;
    if (dims_len < 2 or !(zoom > 0)) return 0;
    const pg = o.doc.page(page) orelse return 0;
    const size = interp.pageSize(pg, zoom);
    if (size[0] <= 0 or size[1] <= 0 or size[0] > 32768 or size[1] > 32768) return 0;
    dims_ptr[0] = size[0];
    dims_ptr[1] = size[1];
    const need = @as(usize, @intCast(size[0])) * @as(usize, @intCast(size[1])) * 3;
    if (out_len < need) return -@as(i64, @intCast(need));
    if (!draw(o, page, zoom, .{ .x0 = 0, .y0 = 0, .x1 = size[0], .y1 = size[1] }, out_ptr[0..need])) return 0;
    return @intCast(need);
}

export fn re_render_region(handle: u64, page: u32, zoom: f32, x: i32, y: i32, w: i32, h: i32, out_ptr: [*]u8, out_len: usize) i64 {
    if (w <= 0 or h <= 0 or w > 32768 or h > 32768 or !(zoom > 0)) return 0;
    const need = @as(usize, @intCast(w)) * @as(usize, @intCast(h)) * 3;
    if (out_len < need) return -@as(i64, @intCast(need));
    const o = of(handle) orelse return 0;
    if (!draw(o, page, zoom, .{ .x0 = x, .y0 = y, .x1 = x +| w, .y1 = y +| h }, out_ptr[0..need])) return 0;
    return @intCast(need);
}

export fn re_gaps(handle: u64, counts_ptr: [*]u64, counts_len: usize) u32 {
    const o = of(handle) orelse return 0;
    for (0..@min(counts_len, 8)) |i| counts_ptr[i] = o.gaps.counts[i];
    return o.gaps.bits();
}

export fn re_content_bounds(handle: u64, page: u32, out_ptr: [*]f32, out_len: usize) bool {
    const o = of(handle) orelse return false;
    if (out_len < 4) return false;
    const pg = o.doc.page(page) orelse return false;
    const size = interp.pageSize(pg, 1);
    if (size[0] <= 0 or size[1] <= 0) return false;
    const want = geom.IRect{ .x0 = 0, .y0 = 0, .x1 = size[0], .y1 = size[1] };
    var shot = (interp.render(o.doc, &o.cache, gpa, page, 1, want) catch return false) orelse return false;
    defer shot.surf.deinit(gpa);
    var box = geom.IRect{ .x0 = size[0], .y0 = size[1], .x1 = 0, .y1 = 0 };
    var y: i32 = 0;
    while (y < size[1]) : (y += 1) {
        for (shot.surf.span(y, 0, size[0]), 0..) |v, xi| {
            if ((v & 255) < 250 or ((v >> 8) & 255) < 250 or ((v >> 16) & 255) < 250) {
                const x: i32 = @intCast(xi);
                box.x0 = @min(box.x0, x);
                box.x1 = @max(box.x1, x + 1);
                box.y0 = @min(box.y0, y);
                box.y1 = y + 1;
            }
        }
    }
    if (box.isEmpty()) return false;
    out_ptr[0] = @floatFromInt(box.x0);
    out_ptr[1] = @floatFromInt(box.y0);
    out_ptr[2] = @floatFromInt(box.x1);
    out_ptr[3] = @floatFromInt(box.y1);
    return true;
}

pub fn read(o: *Open, page: u32) ?*const textm.Page {
    if (page >= o.doc.pages.items.len) return null;
    if (o.text_of == page) return &o.text;
    o.text_of = -1;
    _ = o.text_arena.reset(.retain_capacity);
    o.text = (interp.pageText(o.doc, &o.cache, gpa, o.text_arena.allocator(), page) catch return null) orelse return null;
    o.text_of = page;
    return &o.text;
}

fn putText(s: []const u8, out: []u8) i64 {
    if (s.len > out.len) return -@as(i64, @intCast(s.len));
    @memcpy(out[0..s.len], s);
    return @intCast(s.len);
}

fn putRects(rects: []const textm.Rect, out: []f32) i32 {
    var n: usize = 0;
    for (rects) |r| {
        if (r.x1 <= r.x0) continue;
        if (n * 4 + 3 >= out.len) break;
        out[n * 4 ..][0..4].* = .{ r.x0, r.y0, r.x1, r.y1 };
        n += 1;
    }
    return @intCast(n);
}

export fn re_text_bounds(handle: u64, page: u32, out_ptr: [*]f32, out_len: usize) bool {
    const o = of(handle) orelse return false;
    if (out_len < 4) return false;
    const t = read(o, page) orelse return false;
    const b = t.bounds();
    const r = textm.Rect{ .x0 = @max(b.x0, 0), .y0 = @max(b.y0, 0), .x1 = @min(b.x1, t.w), .y1 = @min(b.y1, t.h) };
    if (r.x1 <= r.x0 or r.y1 <= r.y0) return false;
    out_ptr[0..4].* = .{ r.x0, r.y0, r.x1, r.y1 };
    return true;
}

export fn re_search(handle: u64, page: u32, needle_ptr: [*]const u8, needle_len: usize, quads_ptr: [*]f32, quads_len: usize) i32 {
    const o = of(handle) orelse return 0;
    const t = read(o, page) orelse return 0;
    var hits: std.ArrayList(textm.Rect) = .empty;
    defer hits.deinit(gpa);
    t.search(gpa, needle_ptr[0..needle_len], &hits) catch return 0;
    return putRects(hits.items, quads_ptr[0..quads_len]);
}

export fn re_line_at(handle: u64, page: u32, x: f32, y: f32, out_ptr: [*]u8, out_len: usize) i64 {
    const o = of(handle) orelse return 0;
    const t = read(o, page) orelse return 0;
    var line: std.ArrayList(u8) = .empty;
    defer line.deinit(gpa);
    t.lineAt(gpa, x, y, 24, &line) catch return 0;
    return putText(line.items, out_ptr[0..out_len]);
}

export fn re_select(handle: u64, page: u32, ax: f32, ay: f32, bx: f32, by: f32, quads_ptr: [*]f32, quads_len: usize, text_ptr: [*]u8, text_len: usize, count_ptr: [*]i32, count_len: usize) i64 {
    if (count_len > 0) count_ptr[0] = 0;
    const o = of(handle) orelse return 0;
    const t = read(o, page) orelse return 0;
    var picked: std.ArrayList(u8) = .empty;
    defer picked.deinit(gpa);
    var rects: std.ArrayList(textm.Rect) = .empty;
    defer rects.deinit(gpa);
    t.select(gpa, ax, ay, bx, by, &picked, &rects) catch return 0;
    const n = putRects(rects.items, quads_ptr[0..quads_len]);
    if (count_len > 0) count_ptr[0] = n;
    return putText(picked.items, text_ptr[0..text_len]);
}

export fn re_doc_id(handle: u64, out_ptr: [*]u8, out_len: usize) i64 {
    const o = of(handle) orelse return 0;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const id = nav.docId(o.doc, gpa, arena.allocator()) catch return 0;
    return putText(id, out_ptr[0..out_len]);
}

/// How far `y` of page `n`, in the page's own space, lies below the page's top; 0 when there is no position.
fn fromTop(o: *Open, n: i64, y: f64) f64 {
    if (n < 0 or y == 0) return 0;
    const pg = o.doc.page(@intCast(n)) orelse return 0;
    return pg.y1 - y;
}

fn oneLine(a: std.mem.Allocator, s: []const u8) []const u8 {
    if (std.mem.findAny(u8, s, "\t\n\r") == null) return s;
    const out = a.dupe(u8, s) catch return "";
    for (out) |*c| {
        if (c.* == '\t' or c.* == '\n' or c.* == '\r') c.* = ' ';
    }
    return out;
}

export fn re_outline(handle: u64, out_ptr: [*]u8, out_len: usize) i64 {
    const o = of(handle) orelse return 0;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const items = nav.outline(o.doc, a) catch return 0;
    var s: std.ArrayList(u8) = .empty;
    for (items) |it| {
        s.print(a, "{d}\t{d}\t{d}\t{s}\t{s}\n", .{ it.depth, it.at.page, fromTop(o, it.at.page, it.at.y), oneLine(a, it.at.uri), oneLine(a, it.title) }) catch return 0;
    }
    return putText(s.items, out_ptr[0..out_len]);
}

export fn re_links(handle: u64, page: u32, out_ptr: [*]u8, out_len: usize) i64 {
    const o = of(handle) orelse return 0;
    const pg = o.doc.page(page) orelse return 0;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const found = nav.links(o.doc, a, page) catch return 0;
    var s: std.ArrayList(u8) = .empty;
    for (found) |l| {
        s.print(a, "{d} {d} {d} {d} {d} {d} {s}\n", .{ l.x0 - pg.x0, pg.y1 - l.y1, l.x1 - pg.x0, pg.y1 - l.y0, l.at.page, fromTop(o, l.at.page, l.at.y), oneLine(a, l.at.uri) }) catch return 0;
    }
    return putText(s.items, out_ptr[0..out_len]);
}

const Maker = struct {
    o: *Open,
    page: u32,
    scale: f32,
    black: u32,
    white: u32,
    dir: []const u8,

    fn tint(c: u8, black: u32, white: u32, comptime by: u5) u8 {
        const lo = (black >> by) & 255;
        const hi = (white >> by) & 255;
        return @intCast((lo * (255 - @as(u32, c)) + hi * c) / 255);
    }

    /// Draws the part `r` of the page into `img<number>.png`; the length of that name, or nothing on failure.
    fn make(ctx: *anyopaque, r: textm.Rect, number: u32, name: *[32]u8) ?usize {
        const m: *Maker = @ptrCast(@alignCast(ctx));
        const z: f32 = if (m.scale > 0) m.scale else 4;
        const x = geom.toInt(r.x0 * z);
        const y = geom.toInt(r.y0 * z);
        const w = geom.toInt((r.x1 - r.x0) * z + 0.5);
        const h = geom.toInt((r.y1 - r.y0) * z + 0.5);
        if (w <= 0 or h <= 0 or w > 32768 or h > 32768) return null;
        const want = geom.IRect{ .x0 = x, .y0 = y, .x1 = x + w, .y1 = y + h };
        var shot = (interp.render(m.o.doc, &m.o.cache, gpa, m.page, z, want) catch return null) orelse return null;
        defer shot.surf.deinit(gpa);
        const rgb = gpa.alloc(u8, want.width() * want.height() * 3) catch return null;
        defer gpa.free(rgb);
        shot.surf.packRgb(want, rgb);
        var i: usize = 0;
        while (i + 2 < rgb.len) : (i += 3) {
            rgb[i] = tint(rgb[i], m.black, m.white, 16);
            rgb[i + 1] = tint(rgb[i + 1], m.black, m.white, 8);
            rgb[i + 2] = tint(rgb[i + 2], m.black, m.white, 0);
        }
        const file = png.encode(gpa, rgb, @intCast(w), @intCast(h)) catch return null;
        defer gpa.free(file);
        const leaf = std.fmt.bufPrint(name, "img{d}.png", .{number}) catch return null;
        const path = std.fmt.allocPrintSentinel(gpa, "{s}/{s}", .{ m.dir, leaf }, 0) catch return null;
        defer gpa.free(path);
        const f = std.c.fopen(path, "wb") orelse return null;
        const wrote = std.c.fwrite(file.ptr, 1, file.len, f);
        if (std.c.fclose(f) != 0 or wrote != file.len) return null;
        return leaf.len;
    }
};

export fn re_extract_page(handle: u64, page: u32, scale: f32, black: u32, white: u32, dir_ptr: [*]const u8, dir_len: usize, images_ptr: [*]u32, images_len: usize, out_ptr: [*]u8, out_len: usize) i64 {
    const o = of(handle) orelse return 0;
    if (images_len < 1) return 0;
    const t = read(o, page) orelse return 0;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const dir = dir_ptr[0..dir_len];
    var maker = Maker{ .o = o, .page = page, .scale = scale, .black = black, .white = white, .dir = if (std.unicode.utf8ValidateSlice(dir)) dir else "." };
    var events: std.ArrayList(u8) = .empty;
    const made = textm.events(t, arena.allocator(), images_ptr[0], .{ .ctx = @ptrCast(&maker), .make = Maker.make }, &events) catch return 0;
    if (events.items.len > out_len) return -@as(i64, @intCast(events.items.len));
    @memcpy(out_ptr[0..events.items.len], events.items);
    images_ptr[0] += made;
    return @intCast(events.items.len);
}

export fn blood_thread_enter() i32 {
    return 0;
}
export fn blood_thread_leave() void {}
export fn blood_last_trap_code() i32 {
    return 0;
}
export fn blood_last_trap_msg() [*:0]const u8 {
    return "";
}
export fn blood_cdylib_last_trap() i32 {
    return 0;
}

test {
    _ = @import("interp.zig");
    _ = @import("path.zig");
    _ = @import("func.zig");
}
