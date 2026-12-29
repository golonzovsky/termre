//! TrueType and OpenType containers: tables, character maps, and `glyf` outlines.
const std = @import("std");
const geom = @import("geom.zig");
const pathing = @import("path.zig");
const names = @import("names.zig");
const Allocator = std.mem.Allocator;
const Matrix = geom.Matrix;
const Path = pathing.Path;

pub const Table = struct {
    off: usize = 0,
    len: usize = 0,
};

pub fn be16(d: []const u8, at: usize) u32 {
    if (at + 2 > d.len) return 0;
    return @as(u32, d[at]) << 8 | d[at + 1];
}

pub fn be32(d: []const u8, at: usize) u32 {
    if (at + 4 > d.len) return 0;
    return @as(u32, d[at]) << 24 | @as(u32, d[at + 1]) << 16 | @as(u32, d[at + 2]) << 8 | d[at + 3];
}

fn s16(d: []const u8, at: usize) i32 {
    return @as(i16, @bitCast(@as(u16, @intCast(be16(d, at)))));
}

pub const Sfnt = struct {
    data: []const u8,
    glyf: Table = .{},
    loca: Table = .{},
    hmtx: Table = .{},
    post: Table = .{},
    cff: Table = .{},
    units: u32 = 1000,
    long_loca: bool = false,
    count: u32 = 0,
    hmetrics: u32 = 0,
    /// Offsets of character maps, 0 when the font has none of that kind.
    map_unicode: usize = 0,
    map_symbol: usize = 0,
    map_mac: usize = 0,

    pub fn isSfnt(d: []const u8) bool {
        if (d.len < 12) return false;
        const tag = be32(d, 0);
        return tag == 0x00010000 or tag == 0x74727565 or tag == 0x4F54544F or tag == 0x74746366 or tag == 0x74797031;
    }

    pub fn parse(data: []const u8) ?Sfnt {
        if (!isSfnt(data)) return null;
        var base: usize = 0;
        if (be32(data, 0) == 0x74746366) base = be32(data, 12);
        const n = be16(data, base + 4);
        var f = Sfnt{ .data = data };
        var head = Table{};
        var maxp = Table{};
        var hhea = Table{};
        var cmap = Table{};
        for (0..n) |i| {
            const rec = base + 12 + i * 16;
            if (rec + 16 > data.len) break;
            const t = Table{ .off = be32(data, rec + 8), .len = be32(data, rec + 12) };
            if (t.off > data.len) continue;
            switch (be32(data, rec)) {
                0x676C7966 => f.glyf = t,
                0x6C6F6361 => f.loca = t,
                0x686D7478 => f.hmtx = t,
                0x706F7374 => f.post = t,
                0x43464620 => f.cff = t,
                0x68656164 => head = t,
                0x6D617870 => maxp = t,
                0x68686561 => hhea = t,
                0x636D6170 => cmap = t,
                else => {},
            }
        }
        if (head.len >= 54) {
            f.units = be16(data, head.off + 18);
            f.long_loca = be16(data, head.off + 50) != 0;
        }
        if (f.units == 0) f.units = 1000;
        if (maxp.len >= 6) f.count = be16(data, maxp.off + 4);
        if (hhea.len >= 36) f.hmetrics = be16(data, hhea.off + 34);
        if (cmap.len >= 4) {
            const subs = be16(data, cmap.off + 2);
            var best: u32 = 0;
            for (0..subs) |i| {
                const rec = cmap.off + 4 + i * 8;
                const platform = be16(data, rec);
                const encoding = be16(data, rec + 2);
                const at = cmap.off + be32(data, rec + 4);
                if (at >= data.len) continue;
                if (platform == 3 and encoding == 0) f.map_symbol = at;
                if (platform == 1 and encoding == 0) f.map_mac = at;
                // Full Unicode beats the basic plane, which beats the old Unicode platform.
                const rank: u32 = if (platform == 3 and encoding == 10) 4 else if (platform == 3 and encoding == 1) 3 else if (platform == 0) 2 else 0;
                if (rank > best) {
                    best = rank;
                    f.map_unicode = at;
                }
            }
        }
        return f;
    }

    /// The glyph a character map gives for a code, 0 for none.
    pub fn glyphFor(f: *const Sfnt, map: usize, code: u32) u32 {
        const d = f.data;
        if (map == 0) return 0;
        switch (be16(d, map)) {
            0 => return if (code < 256 and map + 6 + code < d.len) d[map + 6 + code] else 0,
            4 => {
                if (code > 0xffff) return 0;
                const segs = be16(d, map + 6) / 2;
                const ends = map + 14;
                const starts = ends + segs * 2 + 2;
                const deltas = starts + segs * 2;
                const ranges = deltas + segs * 2;
                var lo: usize = 0;
                var hi: usize = segs;
                while (lo < hi) {
                    const mid = (lo + hi) / 2;
                    if (be16(d, ends + mid * 2) < code) lo = mid + 1 else hi = mid;
                }
                if (lo >= segs) return 0;
                const start = be16(d, starts + lo * 2);
                if (code < start) return 0;
                const delta = be16(d, deltas + lo * 2);
                const range = be16(d, ranges + lo * 2);
                if (range == 0) return (code + delta) & 0xffff;
                const g = be16(d, ranges + lo * 2 + range + (code - start) * 2);
                return if (g == 0) 0 else (g + delta) & 0xffff;
            },
            6 => {
                const first = be16(d, map + 6);
                const n = be16(d, map + 8);
                if (code < first or code - first >= n) return 0;
                return be16(d, map + 10 + (code - first) * 2);
            },
            12, 13 => {
                const kind = be16(d, map);
                const n = be32(d, map + 12);
                var lo: usize = 0;
                var hi: usize = @min(n, d.len / 12);
                while (lo < hi) {
                    const mid = (lo + hi) / 2;
                    if (be32(d, map + 16 + mid * 12 + 4) < code) lo = mid + 1 else hi = mid;
                }
                if (lo >= n) return 0;
                const g = map + 16 + lo * 12;
                const start = be32(d, g);
                if (code < start) return 0;
                return if (kind == 12) be32(d, g + 8) +% (code - start) else be32(d, g + 8);
            },
            else => return 0,
        }
    }

    /// The advance of a glyph in the font's units.
    pub fn advance(f: *const Sfnt, gid: u32) u32 {
        if (f.hmetrics == 0) return 0;
        const i = @min(gid, f.hmetrics - 1);
        return be16(f.data, f.hmtx.off + i * 4);
    }

    fn glyphData(f: *const Sfnt, gid: u32) []const u8 {
        if (gid >= f.count) return &.{};
        var a: usize = undefined;
        var b: usize = undefined;
        if (f.long_loca) {
            a = be32(f.data, f.loca.off + gid * 4);
            b = be32(f.data, f.loca.off + gid * 4 + 4);
        } else {
            a = be16(f.data, f.loca.off + gid * 2) * 2;
            b = be16(f.data, f.loca.off + gid * 2 + 2) * 2;
        }
        if (b <= a or f.glyf.off + b > f.data.len or b > f.glyf.len) return &.{};
        return f.data[f.glyf.off + a .. f.glyf.off + b];
    }

    /// Adds a glyph's outline in the font's units, moved by `m`. False when the font has no such glyph or it is
    /// empty.
    pub fn outline(f: *const Sfnt, gpa: Allocator, gid: u32, m: Matrix, path: *Path, depth: u32) Allocator.Error!bool {
        const g = f.glyphData(gid);
        if (g.len < 10) return false;
        const contours = s16(g, 0);
        if (contours < 0) {
            if (depth > 6) return false;
            var at: usize = 10;
            var any = false;
            while (at + 4 <= g.len) {
                const flags = be16(g, at);
                const part = be16(g, at + 2);
                at += 4;
                var dx: f64 = 0;
                var dy: f64 = 0;
                if (flags & 1 != 0) {
                    if (flags & 2 != 0) {
                        dx = @floatFromInt(s16(g, at));
                        dy = @floatFromInt(s16(g, at + 2));
                    }
                    at += 4;
                } else {
                    if (flags & 2 != 0 and at + 2 <= g.len) {
                        dx = @floatFromInt(@as(i8, @bitCast(g[at])));
                        dy = @floatFromInt(@as(i8, @bitCast(g[at + 1])));
                    }
                    at += 2;
                }
                var t = Matrix{ .e = dx, .f = dy };
                const fix = struct {
                    fn of(d: []const u8, i: usize) f64 {
                        return @as(f64, @floatFromInt(s16(d, i))) / 16384.0;
                    }
                }.of;
                if (flags & 8 != 0) {
                    t.a = fix(g, at);
                    t.d = t.a;
                    at += 2;
                } else if (flags & 0x40 != 0) {
                    t.a = fix(g, at);
                    t.d = fix(g, at + 2);
                    at += 4;
                } else if (flags & 0x80 != 0) {
                    t.a = fix(g, at);
                    t.b = fix(g, at + 2);
                    t.c = fix(g, at + 4);
                    t.d = fix(g, at + 6);
                    at += 8;
                }
                if (try f.outline(gpa, part, t.mul(m), path, depth + 1)) any = true;
                if (flags & 0x20 == 0) break;
            }
            return any;
        }
        const n: usize = @intCast(contours);
        if (n == 0 or 10 + n * 2 + 2 > g.len) return false;
        const points = be16(g, 10 + (n - 1) * 2) + 1;
        const code_len = be16(g, 10 + n * 2);
        var at = 10 + n * 2 + 2 + code_len;
        // Flags, then the x deltas, then the y deltas; find where each starts.
        var fl = at;
        var x_bytes: usize = 0;
        var seen: usize = 0;
        while (seen < points) {
            if (at >= g.len) return false;
            const flag = g[at];
            at += 1;
            var times: usize = 1;
            if (flag & 8 != 0) {
                if (at >= g.len) return false;
                times += g[at];
                at += 1;
            }
            const per: usize = if (flag & 2 != 0) 1 else if (flag & 16 != 0) 0 else 2;
            x_bytes += per * times;
            seen += times;
        }
        var xa = at;
        var ya = at + x_bytes;
        if (ya > g.len) return false;
        var x: i32 = 0;
        var y: i32 = 0;
        var flag: u8 = 0;
        var again: usize = 0;
        var contour: usize = 0;
        var end_of = be16(g, 10);
        var first_on: ?geom.Point = null;
        var first_off: ?geom.Point = null;
        var held: ?geom.Point = null;
        var started = false;
        for (0..points) |i| {
            if (again > 0) {
                again -= 1;
            } else {
                flag = g[fl];
                fl += 1;
                if (flag & 8 != 0) {
                    again = g[fl];
                    fl += 1;
                }
            }
            if (flag & 2 != 0) {
                if (xa >= g.len) return false;
                const v: i32 = g[xa];
                xa += 1;
                x += if (flag & 16 != 0) v else -v;
            } else if (flag & 16 == 0) {
                x += s16(g, xa);
                xa += 2;
            }
            if (flag & 4 != 0) {
                if (ya >= g.len) return false;
                const v: i32 = g[ya];
                ya += 1;
                y += if (flag & 32 != 0) v else -v;
            } else if (flag & 32 == 0) {
                y += s16(g, ya);
                ya += 2;
            }
            const p = m.apply(@floatFromInt(x), @floatFromInt(y));
            const on = flag & 1 != 0;
            if (!started) {
                if (on) {
                    try path.moveTo(gpa, p.x, p.y);
                    first_on = p;
                    started = true;
                } else if (first_off == null) {
                    first_off = p;
                    held = p;
                } else {
                    // Two off points open the contour: it starts halfway between them.
                    const mid = geom.Point{ .x = (first_off.?.x + p.x) / 2, .y = (first_off.?.y + p.y) / 2 };
                    try path.moveTo(gpa, mid.x, mid.y);
                    first_on = mid;
                    held = p;
                    started = true;
                }
            } else if (on) {
                if (held) |h| {
                    try path.quadTo(gpa, h.x, h.y, p.x, p.y);
                    held = null;
                } else try path.lineTo(gpa, p.x, p.y);
            } else {
                if (held) |h| try path.quadTo(gpa, h.x, h.y, (h.x + p.x) / 2, (h.y + p.y) / 2);
                held = p;
            }
            if (i == end_of) {
                if (started) {
                    const home = first_on.?;
                    if (first_off) |fo| {
                        if (held) |h| {
                            try path.quadTo(gpa, h.x, h.y, (h.x + fo.x) / 2, (h.y + fo.y) / 2);
                        }
                        try path.quadTo(gpa, fo.x, fo.y, home.x, home.y);
                    } else if (held) |h| {
                        try path.quadTo(gpa, h.x, h.y, home.x, home.y);
                    }
                    try path.close(gpa);
                }
                contour += 1;
                if (contour < n) end_of = be16(g, 10 + contour * 2);
                started = false;
                first_on = null;
                first_off = null;
                held = null;
            }
        }
        return true;
    }

    /// Where each of the font's own glyph names starts in `post`, for `nameOf`. Memory from `a`.
    pub fn nameStarts(f: *const Sfnt, a: Allocator) Allocator.Error![]u32 {
        const d = f.data;
        if (f.post.len < 34 or be32(d, f.post.off) != 0x00020000) return &.{};
        const n = be16(d, f.post.off + 32);
        var at = f.post.off + 34 + n * 2;
        const end = @min(f.post.off + f.post.len, d.len);
        var out: std.ArrayList(u32) = .empty;
        while (at < end) {
            try out.append(a, @intCast(at));
            at += 1 + @as(usize, d[at]);
        }
        return out.items;
    }

    /// How many glyphs `post` names.
    pub fn namedCount(f: *const Sfnt) u32 {
        const d = f.data;
        if (f.post.len < 34 or be32(d, f.post.off) != 0x00020000) return 0;
        return @min(be16(d, f.post.off + 32), @as(u32, @intCast((f.post.len - 34) / 2)));
    }

    /// The name `post` gives a glyph, empty for none. `starts` is from `nameStarts`.
    pub fn nameOf(f: *const Sfnt, starts: []const u32, gid: u32) []const u8 {
        const d = f.data;
        if (gid >= f.namedCount()) return "";
        const idx = be16(d, f.post.off + 34 + @as(usize, gid) * 2);
        if (idx < 258) return names.mac_glyphs[idx];
        if (idx - 258 >= starts.len) return "";
        const at = starts[idx - 258];
        const len: usize = d[at];
        return if (at + 1 + len <= d.len) d[at + 1 .. at + 1 + len] else "";
    }
};

fn put16(buf: *std.ArrayList(u8), gpa: Allocator, v: u32) !void {
    try buf.appendSlice(gpa, &.{ @truncate(v >> 8), @truncate(v) });
}

fn put32(buf: *std.ArrayList(u8), gpa: Allocator, v: u32) !void {
    try buf.appendSlice(gpa, &.{ @truncate(v >> 24), @truncate(v >> 16), @truncate(v >> 8), @truncate(v) });
}

/// A font of two glyphs for tests: glyph 1 is a box from (100,0) to (600,700) with a curved contour inside it.
pub fn testFont(gpa: Allocator) ![]u8 {
    var glyf: std.ArrayList(u8) = .empty;
    defer glyf.deinit(gpa);
    // Two contours: a box of four on points, and a diamond of four off points.
    try put16(&glyf, gpa, 2);
    for ([_]u32{ 100, 0, 600, 700 }) |v| try put16(&glyf, gpa, v);
    try put16(&glyf, gpa, 3);
    try put16(&glyf, gpa, 7);
    try put16(&glyf, gpa, 0);
    try glyf.appendSlice(gpa, &.{ 1, 1, 1, 1, 0, 0, 0, 0 });
    const xs = [_]i16{ 100, 500, 0, -500, 150, 100, 100, -100 };
    const ys = [_]i16{ 0, 0, 700, 0, -350, -100, 100, 100 };
    for (xs) |v| try put16(&glyf, gpa, @as(u16, @bitCast(v)));
    for (ys) |v| try put16(&glyf, gpa, @as(u16, @bitCast(v)));
    if (glyf.items.len % 2 == 1) try glyf.append(gpa, 0);

    var head: [54]u8 = @splat(0);
    head[18] = 0x03;
    head[19] = 0xE8;
    var maxp: [6]u8 = .{ 0, 1, 0, 0, 0, 2 };
    _ = &maxp;
    var hhea: [36]u8 = @splat(0);
    hhea[35] = 2;
    const hmtx = [_]u8{ 0x01, 0xF4, 0, 0, 0x02, 0xBC, 0, 0 };
    var loca: std.ArrayList(u8) = .empty;
    defer loca.deinit(gpa);
    try put16(&loca, gpa, 0);
    try put16(&loca, gpa, 0);
    try put16(&loca, gpa, @intCast(glyf.items.len / 2));
    // A character map of format 4: 'A' is glyph 1.
    var cmap: std.ArrayList(u8) = .empty;
    defer cmap.deinit(gpa);
    try put16(&cmap, gpa, 0);
    try put16(&cmap, gpa, 1);
    try put16(&cmap, gpa, 3);
    try put16(&cmap, gpa, 1);
    try put32(&cmap, gpa, 12);
    for ([_]u32{ 4, 32, 0, 4, 4, 1, 0, 65, 0xffff, 0, 65, 0xffff, 0x10000 - 64, 1, 0, 0 }) |v| try put16(&cmap, gpa, v);

    const tables = [_]struct { u32, []const u8 }{
        .{ 0x636D6170, cmap.items }, .{ 0x676C7966, glyf.items }, .{ 0x68656164, &head }, .{ 0x68686561, &hhea },
        .{ 0x686D7478, &hmtx },      .{ 0x6C6F6361, loca.items }, .{ 0x6D617870, &maxp },
    };
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    try put32(&out, gpa, 0x00010000);
    try put16(&out, gpa, tables.len);
    try out.appendSlice(gpa, &.{ 0, 0, 0, 0, 0, 0 });
    var at: u32 = 12 + 16 * tables.len;
    for (tables) |t| {
        try put32(&out, gpa, t[0]);
        try put32(&out, gpa, 0);
        try put32(&out, gpa, at);
        try put32(&out, gpa, @intCast(t[1].len));
        at += @intCast((t[1].len + 3) & ~@as(usize, 3));
    }
    for (tables) |t| {
        try out.appendSlice(gpa, t[1]);
        while (out.items.len % 4 != 0) try out.append(gpa, 0);
    }
    return out.toOwnedSlice(gpa);
}

test "tables, character map and outline" {
    const gpa = std.testing.allocator;
    const bytes = try testFont(gpa);
    defer gpa.free(bytes);
    const f = Sfnt.parse(bytes).?;
    try std.testing.expectEqual(@as(u32, 1000), f.units);
    try std.testing.expectEqual(@as(u32, 2), f.count);
    try std.testing.expectEqual(@as(u32, 1), f.glyphFor(f.map_unicode, 65));
    try std.testing.expectEqual(@as(u32, 0), f.glyphFor(f.map_unicode, 66));
    try std.testing.expectEqual(@as(u32, 700), f.advance(1));
    var p = Path{};
    defer p.deinit(gpa);
    try std.testing.expect(try f.outline(gpa, 1, Matrix.identity, &p, 0));
    try std.testing.expect(!try f.outline(gpa, 0, Matrix.identity, &p, 0));
    const b = p.bounds(Matrix.identity);
    try std.testing.expectEqual(@as(f64, 100), b.x0);
    try std.testing.expectEqual(@as(f64, 700), b.y1);
    // The box is four lines and a close; the diamond of off points is four curves and a close.
    var lines: usize = 0;
    var curves: usize = 0;
    var closes: usize = 0;
    for (p.verbs.items) |v| switch (v) {
        .line => lines += 1,
        .curve => curves += 1,
        .close => closes += 1,
        .move => {},
    };
    try std.testing.expectEqual(@as(usize, 3), lines);
    try std.testing.expectEqual(@as(usize, 4), curves);
    try std.testing.expectEqual(@as(usize, 2), closes);
}
