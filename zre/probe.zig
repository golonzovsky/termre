//! Doors into single parts of the engine for the tools that check them against mupdf. Not part of the engine.
const std = @import("std");
const jpeg = @import("jpeg.zig");
const cabi = @import("cabi.zig");
const textm = @import("text.zig");

const gpa = std.heap.c_allocator;

export fn zre_jpeg(data: [*]const u8, len: usize, shrink: u32, transform: i32, dims: *[3]u32) ?[*]u8 {
    const pic = (jpeg.decode(gpa, data[0..len], .{ .shrink = @intCast(shrink & 3), .transform = @intCast(transform) }) catch return null) orelse return null;
    dims.* = .{ pic.w, pic.h, pic.n };
    return pic.data.ptr;
}

export fn zre_free(p: ?[*]u8, len: usize) void {
    if (p) |q| gpa.free(q[0..len]);
}

/// Every line of a page's text in the order it was drawn, a newline after each.
export fn zre_page_text(handle: u64, page: u32, out_ptr: [*]u8, out_len: usize) i64 {
    const o = cabi.of(handle) orelse return 0;
    const t = cabi.read(o, page) orelse return 0;
    var s: std.ArrayList(u8) = .empty;
    defer s.deinit(gpa);
    for (t.lines) |l| {
        for (l.chars) |c| textm.pushUtf8(&s, gpa, c.u) catch return 0;
        s.append(gpa, '\n') catch return 0;
    }
    if (s.items.len > out_len) return -@as(i64, @intCast(s.items.len));
    @memcpy(out_ptr[0..s.items.len], s.items);
    return @intCast(s.items.len);
}

/// Prints a page's text with the font of each run named, for finding which font reads wrongly.
export fn zre_page_fonts(handle: u64, page: u32) void {
    const o = cabi.of(handle) orelse return;
    const t = cabi.read(o, page) orelse return;
    var names: [4096][]const u8 = @splat("?");
    var mapped: [4096]bool = @splat(false);
    var each = o.cache.fonts.valueIterator();
    while (each.next()) |f| {
        if (f.*.id < names.len) {
            names[f.*.id] = f.*.name;
            mapped[f.*.id] = f.*.to_unicode != null;
        }
    }
    var s: std.ArrayList(u8) = .empty;
    defer s.deinit(gpa);
    for (t.lines) |l| {
        var last: u32 = 0xffffffff;
        for (l.chars) |c| {
            if (c.font != last) {
                last = c.font;
                const n = if (c.font < names.len) names[c.font] else "?";
                s.print(gpa, "[{s}{s}]", .{ n, if (c.font < names.len and mapped[c.font]) "*" else "" }) catch return;
            }
            textm.pushUtf8(&s, gpa, c.u) catch return;
        }
        s.append(gpa, '\n') catch return;
    }
    _ = std.c.write(1, s.items.ptr, s.items.len);
}

/// Prints what a page's text run saw besides text, and the blocks made of it all.
export fn zre_page_marks(handle: u64, page: u32) void {
    const o = cabi.of(handle) orelse return;
    const t = cabi.read(o, page) orelse return;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var s: std.ArrayList(u8) = .empty;
    s.print(a, "page {d}x{d}, {d} lines, {d} marks\n", .{ t.w, t.h, t.lines.len, t.marks.len }) catch return;
    for (t.marks) |m| s.print(a, "mark at {d}: {d:.1} {d:.1} {d:.1} {d:.1}\n", .{ m.at, m.rect.x0, m.rect.y0, m.rect.x1, m.rect.y1 }) catch return;
    const all = t.blocks(a) catch return;
    for (all) |b| s.print(a, "block {s} lines {d}+{d}: {d:.1} {d:.1} {d:.1} {d:.1}\n", .{ if (b.art) "art " else "text", b.first, b.count, b.rect.x0, b.rect.y0, b.rect.x1, b.rect.y1 }) catch return;
    _ = std.c.write(1, s.items.ptr, s.items.len);
}
