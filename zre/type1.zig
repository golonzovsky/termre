//! Type 1 font programs: the encrypted private part, its charstrings and their outlines.
const std = @import("std");
const geom = @import("geom.zig");
const pathing = @import("path.zig");
const names = @import("names.zig");
const Allocator = std.mem.Allocator;
const Matrix = geom.Matrix;
const Path = pathing.Path;

fn decrypt(d: []u8, key: u16) void {
    var r: u16 = key;
    for (d) |*b| {
        const c = b.*;
        b.* = c ^ @as(u8, @truncate(r >> 8));
        r = (@as(u16, c) +% r) *% 52845 +% 22719;
    }
}

fn isSpace(c: u8) bool {
    return c == ' ' or c == '\n' or c == '\r' or c == '\t' or c == 0 or c == 12;
}

const Scan = struct {
    d: []const u8,
    at: usize = 0,

    fn skip(s: *Scan) void {
        while (s.at < s.d.len and isSpace(s.d[s.at])) s.at += 1;
    }

    fn word(s: *Scan) []const u8 {
        s.skip();
        const start = s.at;
        if (s.at < s.d.len and (s.d[s.at] == '/' or s.d[s.at] == '[' or s.d[s.at] == ']' or s.d[s.at] == '{' or s.d[s.at] == '}')) {
            s.at += 1;
            if (s.d[start] != '/') return s.d[start..s.at];
        }
        while (s.at < s.d.len and !isSpace(s.d[s.at]) and s.d[s.at] != '/' and s.d[s.at] != '[' and s.d[s.at] != ']' and s.d[s.at] != '{' and s.d[s.at] != '}') s.at += 1;
        return s.d[start..s.at];
    }

    fn int(s: *Scan) ?usize {
        const w = s.word();
        return std.fmt.parseInt(usize, w, 10) catch null;
    }
};

pub const Type1 = struct {
    glyph_names: []const []const u8 = &.{},
    chars: []const []const u8 = &.{},
    subrs: []const []const u8 = &.{},
    matrix: Matrix = .{ .a = 0.001, .d = 0.001 },
    /// The font's own encoding: a glyph name for each code, empty for none.
    encoding: [256][]const u8 = @splat(""),

    /// Reads a font program; `a` holds what is made for it.
    pub fn parse(a: Allocator, raw: []const u8) Allocator.Error!?Type1 {
        var data = raw;
        if (raw.len > 6 and raw[0] == 0x80) {
            // Segments with a six-byte header each.
            var joined: std.ArrayList(u8) = .empty;
            var at: usize = 0;
            while (at + 6 <= raw.len and raw[at] == 0x80 and raw[at + 1] != 3) {
                const len = @as(usize, raw[at + 2]) | @as(usize, raw[at + 3]) << 8 | @as(usize, raw[at + 4]) << 16 | @as(usize, raw[at + 5]) << 24;
                const end = @min(raw.len, at + 6 + len);
                try joined.appendSlice(a, raw[at + 6 .. end]);
                at = end;
            }
            data = joined.items;
        }
        const mark = std.mem.find(u8, data, "eexec") orelse return null;
        var f = Type1{};
        const clear = data[0..mark];
        if (std.mem.find(u8, clear, "/FontMatrix")) |at| {
            var s = Scan{ .d = clear, .at = at + 11 };
            var m: [6]f64 = undefined;
            var n: usize = 0;
            while (n < 6 and s.at < clear.len) {
                const w = s.word();
                if (w.len == 0) break;
                if (w[0] == '[' or w[0] == '{') continue;
                m[n] = std.fmt.parseFloat(f64, w) catch break;
                n += 1;
            }
            if (n == 6 and m[0] != 0) f.matrix = Matrix.from(m);
        }
        if (std.mem.find(u8, clear, "/Encoding")) |at| {
            var s = Scan{ .d = clear, .at = at + 9 };
            const first = s.word();
            if (std.mem.eql(u8, first, "StandardEncoding")) {
                for (&f.encoding, names.standard) |*e, n| e.* = if (std.mem.eql(u8, n, ".notdef")) "" else n;
            } else {
                while (s.at < clear.len) {
                    const w = s.word();
                    if (w.len == 0 or std.mem.eql(u8, w, "def") or std.mem.eql(u8, w, "readonly")) break;
                    if (!std.mem.eql(u8, w, "dup")) continue;
                    const code = s.int() orelse continue;
                    const name = s.word();
                    if (code < 256 and name.len > 1 and name[0] == '/') f.encoding[code] = name[1..];
                }
            }
        }
        var start = mark + 5;
        while (start < data.len and isSpace(data[start])) start += 1;
        if (start + 4 > data.len) return null;
        var hexed = true;
        for (data[start .. start + 4]) |c| {
            if (!std.ascii.isHex(c)) hexed = false;
        }
        var body: []u8 = undefined;
        if (hexed) {
            body = try a.alloc(u8, (data.len - start) / 2 + 1);
            var n: usize = 0;
            var hi: ?u8 = null;
            for (data[start..]) |c| {
                const v: u8 = switch (c) {
                    '0'...'9' => c - '0',
                    'a'...'f' => c - 'a' + 10,
                    'A'...'F' => c - 'A' + 10,
                    else => continue,
                };
                if (hi) |h| {
                    body[n] = h << 4 | v;
                    n += 1;
                    hi = null;
                } else hi = v;
            }
            body = body[0..n];
        } else body = try a.dupe(u8, data[start..]);
        decrypt(body, 55665);
        if (body.len < 4) return null;
        const priv = body[4..];
        var skip_iv: usize = 4;
        if (std.mem.find(u8, priv, "/lenIV")) |at| {
            var s = Scan{ .d = priv, .at = at + 6 };
            skip_iv = s.int() orelse 4;
        }
        const chars_at = std.mem.find(u8, priv, "/CharStrings") orelse return null;
        if (std.mem.find(u8, priv[0..chars_at], "/Subrs")) |at| {
            var s = Scan{ .d = priv, .at = at + 6 };
            const n = @min(s.int() orelse 0, 65536);
            const subrs = try a.alloc([]const u8, n);
            @memset(subrs, "");
            while (s.at < chars_at) {
                const w = s.word();
                if (w.len == 0) break;
                if (!std.mem.eql(u8, w, "dup")) continue;
                const index = s.int() orelse continue;
                const len = s.int() orelse continue;
                _ = s.word();
                s.at += 1;
                if (s.at + len > priv.len) break;
                if (index < n) subrs[index] = try unlock(a, priv[s.at .. s.at + len], skip_iv);
                s.at += len;
            }
            f.subrs = subrs;
        }
        var s = Scan{ .d = priv, .at = chars_at + 12 };
        const n = @min(s.int() orelse 0, 65536);
        var glyph_names: std.ArrayList([]const u8) = .empty;
        var chars: std.ArrayList([]const u8) = .empty;
        while (s.at < priv.len and chars.items.len < n) {
            const w = s.word();
            if (w.len == 0 or std.mem.eql(u8, w, "end")) break;
            if (w[0] != '/' or w.len < 2) continue;
            const len = s.int() orelse continue;
            _ = s.word();
            s.at += 1;
            if (s.at + len > priv.len) break;
            try glyph_names.append(a, w[1..]);
            try chars.append(a, try unlock(a, priv[s.at .. s.at + len], skip_iv));
            s.at += len;
        }
        if (chars.items.len == 0) return null;
        f.glyph_names = glyph_names.items;
        f.chars = chars.items;
        return f;
    }

    fn unlock(a: Allocator, locked: []const u8, skip_iv: usize) Allocator.Error![]const u8 {
        const out = try a.dupe(u8, locked);
        decrypt(out, 4330);
        return if (out.len >= skip_iv) out[skip_iv..] else out[0..0];
    }

    pub fn glyphNamed(f: *const Type1, name: []const u8) ?u32 {
        for (f.glyph_names, 0..) |n, i| {
            if (std.mem.eql(u8, n, name)) return @intCast(i);
        }
        return null;
    }

    pub fn outline(f: *const Type1, gpa: Allocator, gid: u32, m: Matrix, path: *Path) Allocator.Error!bool {
        if (gid >= f.chars.len) return false;
        var run = Run{ .f = f, .gpa = gpa, .m = m, .path = path };
        try run.exec(f.chars[gid], 0);
        if (run.open) try path.close(gpa);
        return run.drew;
    }

    pub fn advance(f: *const Type1, gpa: Allocator, gid: u32) f64 {
        if (gid >= f.chars.len) return 0;
        var scratch = Path{};
        defer scratch.deinit(gpa);
        var run = Run{ .f = f, .gpa = gpa, .m = .identity, .path = &scratch };
        run.exec(f.chars[gid], 0) catch return 0;
        return run.width;
    }
};

const Run = struct {
    f: *const Type1,
    gpa: Allocator,
    m: Matrix,
    path: *Path,
    st: [48]f64 = undefined,
    sp: usize = 0,
    /// What `callothersubr` hands over for `pop` to bring back.
    ps: [16]f64 = undefined,
    ps_n: usize = 0,
    x: f64 = 0,
    y: f64 = 0,
    /// Where the glyph's origin lies: an accent's is moved.
    ox: f64 = 0,
    oy: f64 = 0,
    side: f64 = 0,
    width: f64 = 0,
    open: bool = false,
    drew: bool = false,
    done: bool = false,
    flexing: bool = false,
    flex: [7]geom.Point = undefined,
    flex_n: usize = 0,

    fn move(r: *Run, dx: f64, dy: f64) Allocator.Error!void {
        r.x += dx;
        r.y += dy;
        if (r.flexing) {
            if (r.flex_n < 7) {
                r.flex[r.flex_n] = .{ .x = r.x, .y = r.y };
                r.flex_n += 1;
            }
            return;
        }
        if (r.open) try r.path.close(r.gpa);
        const p = r.m.apply(r.x, r.y);
        try r.path.moveTo(r.gpa, p.x, p.y);
        r.open = true;
    }

    fn line(r: *Run, dx: f64, dy: f64) Allocator.Error!void {
        r.x += dx;
        r.y += dy;
        const p = r.m.apply(r.x, r.y);
        try r.path.lineTo(r.gpa, p.x, p.y);
        r.drew = true;
    }

    fn curveAbs(r: *Run, a0: geom.Point, b0: geom.Point, c0: geom.Point) Allocator.Error!void {
        const a = r.m.apply(a0.x, a0.y);
        const b = r.m.apply(b0.x, b0.y);
        const c = r.m.apply(c0.x, c0.y);
        try r.path.curveTo(r.gpa, a.x, a.y, b.x, b.y, c.x, c.y);
        r.x = c0.x;
        r.y = c0.y;
        r.drew = true;
    }

    fn curve(r: *Run, d: [6]f64) Allocator.Error!void {
        const a = geom.Point{ .x = r.x + d[0], .y = r.y + d[1] };
        const b = geom.Point{ .x = a.x + d[2], .y = a.y + d[3] };
        try r.curveAbs(a, b, .{ .x = b.x + d[4], .y = b.y + d[5] });
    }

    fn exec(r: *Run, cs: []const u8, depth: u32) Allocator.Error!void {
        if (depth > 10) return;
        var at: usize = 0;
        while (at < cs.len and !r.done) {
            const b = cs[at];
            at += 1;
            if (b >= 32) {
                var v: f64 = 0;
                if (b <= 246) {
                    v = @as(f64, @floatFromInt(b)) - 139;
                } else if (b <= 250) {
                    if (at >= cs.len) return;
                    v = @floatFromInt((@as(i32, b) - 247) * 256 + cs[at] + 108);
                    at += 1;
                } else if (b <= 254) {
                    if (at >= cs.len) return;
                    v = @floatFromInt(-(@as(i32, b) - 251) * 256 - @as(i32, cs[at]) - 108);
                    at += 1;
                } else {
                    if (at + 4 > cs.len) return;
                    const raw = @as(u32, cs[at]) << 24 | @as(u32, cs[at + 1]) << 16 | @as(u32, cs[at + 2]) << 8 | cs[at + 3];
                    v = @floatFromInt(@as(i32, @bitCast(raw)));
                    at += 4;
                }
                if (r.sp < r.st.len) {
                    r.st[r.sp] = v;
                    r.sp += 1;
                }
                continue;
            }
            const s = r.st[0..];
            const n = r.sp;
            switch (b) {
                1, 3 => r.sp = 0,
                13 => {
                    if (n >= 2) {
                        r.side = s[0];
                        r.width = s[1];
                        r.x = r.ox + s[0];
                        r.y = r.oy;
                    }
                    r.sp = 0;
                },
                4 => {
                    if (n >= 1) try r.move(0, s[n - 1]);
                    r.sp = 0;
                },
                21 => {
                    if (n >= 2) try r.move(s[n - 2], s[n - 1]);
                    r.sp = 0;
                },
                22 => {
                    if (n >= 1) try r.move(s[n - 1], 0);
                    r.sp = 0;
                },
                5 => {
                    if (n >= 2) try r.line(s[0], s[1]);
                    r.sp = 0;
                },
                6 => {
                    if (n >= 1) try r.line(s[0], 0);
                    r.sp = 0;
                },
                7 => {
                    if (n >= 1) try r.line(0, s[0]);
                    r.sp = 0;
                },
                8 => {
                    if (n >= 6) try r.curve(s[0..6].*);
                    r.sp = 0;
                },
                30 => {
                    if (n >= 4) try r.curve(.{ 0, s[0], s[1], s[2], s[3], 0 });
                    r.sp = 0;
                },
                31 => {
                    if (n >= 4) try r.curve(.{ s[0], 0, s[1], s[2], 0, s[3] });
                    r.sp = 0;
                },
                9 => {
                    if (r.open) try r.path.close(r.gpa);
                    r.open = false;
                    r.sp = 0;
                },
                10 => {
                    if (n == 0) return;
                    r.sp -= 1;
                    const i = s[r.sp];
                    if (i >= 0 and i < @as(f64, @floatFromInt(r.f.subrs.len))) try r.exec(r.f.subrs[@intFromFloat(i)], depth + 1);
                },
                11 => return,
                14 => {
                    r.done = true;
                    return;
                },
                12 => {
                    if (at >= cs.len) return;
                    const e = cs[at];
                    at += 1;
                    switch (e) {
                        6 => {
                            if (n >= 5) try r.accent(s[0], s[1], s[2], s[3], s[4], depth);
                            r.done = true;
                            return;
                        },
                        7 => {
                            if (n >= 4) {
                                r.side = s[0];
                                r.width = s[2];
                                r.x = r.ox + s[0];
                                r.y = r.oy + s[1];
                            }
                            r.sp = 0;
                        },
                        12 => if (n >= 2) {
                            r.sp -= 1;
                            s[r.sp - 1] = if (s[r.sp] != 0) s[r.sp - 1] / s[r.sp] else 0;
                        },
                        16 => {
                            if (n < 2) {
                                r.sp = 0;
                                continue;
                            }
                            const which = s[n - 1];
                            const count: usize = @intFromFloat(std.math.clamp(s[n - 2], 0, @as(f64, @floatFromInt(n - 2))));
                            r.sp -= 2;
                            r.ps_n = 0;
                            // What comes back comes in the order it went.
                            for (0..count) |i| {
                                if (r.ps_n < r.ps.len) {
                                    r.ps[r.ps_n] = s[r.sp - 1 - i];
                                    r.ps_n += 1;
                                }
                            }
                            r.sp -= count;
                            if (which == 1) {
                                r.flexing = true;
                                r.flex_n = 0;
                            } else if (which == 0) {
                                r.flexing = false;
                                if (r.flex_n == 7) {
                                    try r.curveAbs(r.flex[1], r.flex[2], r.flex[3]);
                                    try r.curveAbs(r.flex[4], r.flex[5], r.flex[6]);
                                }
                                // The point the two curves end at is popped next, for setcurrentpoint.
                                r.ps[0] = r.y;
                                r.ps[1] = r.x;
                                r.ps_n = 2;
                            } else if (which == 12 or which == 13) {
                                r.ps_n = 0;
                            }
                        },
                        17 => {
                            if (r.ps_n > 0 and r.sp < s.len) {
                                r.ps_n -= 1;
                                s[r.sp] = r.ps[r.ps_n];
                                r.sp += 1;
                            }
                        },
                        33 => {
                            if (n >= 2) {
                                r.x = s[n - 2];
                                r.y = s[n - 1];
                            }
                            r.sp = 0;
                        },
                        else => r.sp = 0,
                    }
                },
                else => r.sp = 0,
            }
        }
    }

    fn accent(r: *Run, asb: f64, adx: f64, ady: f64, base: f64, mark: f64, depth: u32) Allocator.Error!void {
        if (depth > 0 or !(base >= 0 and base < 256 and mark >= 0 and mark < 256)) return;
        const side = r.side;
        const width = r.width;
        const codes = [2]u8{ @intFromFloat(base), @intFromFloat(mark) };
        for (codes, 0..) |code, i| {
            const gid = r.f.glyphNamed(names.standard[code]) orelse continue;
            if (r.open) try r.path.close(r.gpa);
            r.open = false;
            var sub = Run{ .f = r.f, .gpa = r.gpa, .m = r.m, .path = r.path };
            if (i == 1) {
                sub.ox = r.ox + side + adx - asb;
                sub.oy = r.oy + ady;
            } else {
                sub.ox = r.ox;
                sub.oy = r.oy;
            }
            try sub.exec(r.f.chars[gid], depth + 1);
            if (sub.open) try r.path.close(r.gpa);
            if (sub.drew) r.drew = true;
        }
        r.width = width;
    }
};

fn lock(a: Allocator, clear: []const u8, key: u16, lead: usize) ![]u8 {
    const out = try a.alloc(u8, clear.len + lead);
    @memset(out[0..lead], 'x');
    @memcpy(out[lead..], clear);
    var r: u16 = key;
    for (out) |*b| {
        const c = b.* ^ @as(u8, @truncate(r >> 8));
        r = (@as(u16, c) +% r) *% 52845 +% 22719;
        b.* = c;
    }
    return out;
}

/// A font program for tests with glyphs "A" (a box 50..550 by 0..700, width 600) and "space" (width 250).
pub fn testFont(a: Allocator) ![]u8 {
    const cffm = @import("cff.zig");
    var box: std.ArrayList(u8) = .empty;
    for ([_]i32{ 50, 600 }) |v| try cffm.putInt(&box, a, v);
    try box.append(a, 13);
    for ([_]i32{ 0, 0 }) |v| try cffm.putInt(&box, a, v);
    try box.append(a, 21);
    try cffm.putInt(&box, a, 500);
    try box.append(a, 6);
    try cffm.putInt(&box, a, 700);
    try box.append(a, 7);
    try cffm.putInt(&box, a, -500);
    try box.append(a, 6);
    try box.append(a, 9);
    try box.append(a, 14);
    var space: std.ArrayList(u8) = .empty;
    for ([_]i32{ 0, 250 }) |v| try cffm.putInt(&space, a, v);
    try space.appendSlice(a, &.{ 13, 14 });
    var priv: std.ArrayList(u8) = .empty;
    try priv.appendSlice(a, "dup /Private 8 dict dup begin /lenIV 4 def /Subrs 0 array\n2 index /CharStrings 2 dict dup begin\n");
    for ([_]struct { []const u8, []const u8 }{ .{ "A", box.items }, .{ "space", space.items } }) |g| {
        const locked = try lock(a, g[1], 4330, 4);
        try priv.print(a, "/{s} {d} RD ", .{ g[0], locked.len });
        try priv.appendSlice(a, locked);
        try priv.appendSlice(a, " ND\n");
    }
    try priv.appendSlice(a, "end\nend\n");
    var out: std.ArrayList(u8) = .empty;
    try out.appendSlice(a, "%!PS-AdobeFont-1.0: Test\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\ndup 65 /A put\ndup 32 /space put\nreadonly def\ncurrentfile eexec\n");
    try out.appendSlice(a, try lock(a, priv.items, 55665, 4));
    return out.items;
}

test "a font program" {
    const gpa = std.testing.allocator;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const bytes = try testFont(arena.allocator());
    const f = (try Type1.parse(arena.allocator(), bytes)).?;
    try std.testing.expectEqual(@as(usize, 2), f.chars.len);
    try std.testing.expectEqualStrings("A", f.encoding[65]);
    try std.testing.expectEqualStrings("", f.encoding[66]);
    const gid = f.glyphNamed("A").?;
    var p = Path{};
    defer p.deinit(gpa);
    try std.testing.expect(try f.outline(gpa, gid, Matrix.identity, &p));
    const b = p.bounds(Matrix.identity);
    try std.testing.expectEqual([4]f64{ 50, 0, 550, 700 }, [4]f64{ b.x0, b.y0, b.x1, b.y1 });
    try std.testing.expectEqual(@as(f64, 600), f.advance(gpa, gid));
    try std.testing.expectEqual(@as(f64, 250), f.advance(gpa, f.glyphNamed("space").?));
}
