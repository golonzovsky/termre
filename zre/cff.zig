//! Compact Font Format: the tables of a font program and its Type 2 charstrings.
const std = @import("std");
const geom = @import("geom.zig");
const pathing = @import("path.zig");
const names = @import("names.zig");
const Allocator = std.mem.Allocator;
const Matrix = geom.Matrix;
const Path = pathing.Path;

const Index = struct {
    count: u32 = 0,
    off_size: u8 = 1,
    /// Where the offsets start, and where the data they point into starts (one before its first byte).
    offsets: usize = 0,
    base: usize = 0,
    end: usize = 0,

    fn read(d: []const u8, at: usize) Index {
        if (at + 2 > d.len) return .{ .end = at };
        const count = @as(u32, d[at]) << 8 | d[at + 1];
        if (count == 0) return .{ .end = at + 2 };
        if (at + 3 > d.len) return .{ .end = d.len };
        const size = d[at + 2];
        if (size < 1 or size > 4) return .{ .end = d.len };
        var ix = Index{ .count = count, .off_size = size, .offsets = at + 3, .base = at + 3 + (count + 1) * @as(usize, size) - 1 };
        ix.end = ix.base + ix.offset(d, count);
        if (ix.end > d.len) ix.count = 0;
        return ix;
    }

    fn offset(ix: *const Index, d: []const u8, i: u32) usize {
        var v: usize = 0;
        const at = ix.offsets + @as(usize, i) * ix.off_size;
        if (at + ix.off_size > d.len) return 0;
        for (0..ix.off_size) |k| v = v << 8 | d[at + k];
        return v;
    }

    fn get(ix: *const Index, d: []const u8, i: u32) []const u8 {
        if (i >= ix.count) return &.{};
        const a = ix.base + ix.offset(d, i);
        const b = ix.base + ix.offset(d, i + 1);
        if (a > b or b > d.len) return &.{};
        return d[a..b];
    }
};

const Private = struct {
    subrs: Index = .{},
    default_width: f64 = 0,
    nominal_width: f64 = 0,
};

/// The operands before each operator of a DICT.
const DictReader = struct {
    d: []const u8,
    at: usize = 0,
    args: [48]f64 = undefined,
    n: usize = 0,

    /// The next operator (two-byte ones as 0x0c00 | second byte), with its operands in `args[0..n]`.
    fn next(r: *DictReader) ?u32 {
        r.n = 0;
        while (r.at < r.d.len) {
            const b = r.d[r.at];
            r.at += 1;
            switch (b) {
                0...11, 13...21 => return b,
                12 => {
                    if (r.at >= r.d.len) return null;
                    r.at += 1;
                    return 0x0c00 | @as(u32, r.d[r.at - 1]);
                },
                28 => {
                    if (r.at + 2 > r.d.len) return null;
                    r.push(@floatFromInt(@as(i16, @bitCast(@as(u16, r.d[r.at]) << 8 | r.d[r.at + 1]))));
                    r.at += 2;
                },
                29 => {
                    if (r.at + 4 > r.d.len) return null;
                    const v = @as(u32, r.d[r.at]) << 24 | @as(u32, r.d[r.at + 1]) << 16 | @as(u32, r.d[r.at + 2]) << 8 | r.d[r.at + 3];
                    r.push(@floatFromInt(@as(i32, @bitCast(v))));
                    r.at += 4;
                },
                30 => {
                    var buf: [64]u8 = undefined;
                    var len: usize = 0;
                    var done = false;
                    while (!done and r.at < r.d.len) {
                        const byte = r.d[r.at];
                        r.at += 1;
                        for ([2]u8{ byte >> 4, byte & 15 }) |nib| {
                            const add: []const u8 = switch (nib) {
                                0...9 => &.{'0' + nib},
                                10 => ".",
                                11 => "E",
                                12 => "E-",
                                14 => "-",
                                15 => {
                                    done = true;
                                    break;
                                },
                                else => "",
                            };
                            if (len + add.len <= buf.len) {
                                @memcpy(buf[len .. len + add.len], add);
                                len += add.len;
                            }
                        }
                    }
                    r.push(std.fmt.parseFloat(f64, buf[0..len]) catch 0);
                },
                32...246 => r.push(@as(f64, @floatFromInt(b)) - 139),
                247...250 => {
                    if (r.at >= r.d.len) return null;
                    r.push(@floatFromInt((@as(i32, b) - 247) * 256 + r.d[r.at] + 108));
                    r.at += 1;
                },
                251...254 => {
                    if (r.at >= r.d.len) return null;
                    r.push(@floatFromInt(-(@as(i32, b) - 251) * 256 - @as(i32, r.d[r.at]) - 108));
                    r.at += 1;
                },
                else => {},
            }
        }
        return null;
    }

    fn push(r: *DictReader, v: f64) void {
        if (r.n < r.args.len) {
            r.args[r.n] = v;
            r.n += 1;
        }
    }
};

pub const Cff = struct {
    data: []const u8,
    strings: Index = .{},
    global: Index = .{},
    chars: Index = .{},
    fd_array: Index = .{},
    charset: usize = 0,
    encoding: usize = 0,
    fd_select: usize = 0,
    is_cid: bool = false,
    matrix: Matrix = .{ .a = 0.001, .d = 0.001 },
    /// One private dictionary for a plain font, one per font dictionary for a CID-keyed one.
    privates: []Private = &.{},

    fn readPrivate(d: []const u8, size: usize, off: usize) Private {
        var p = Private{};
        if (off + size > d.len) return p;
        var r = DictReader{ .d = d[off .. off + size] };
        while (r.next()) |op| {
            if (r.n == 0) continue;
            switch (op) {
                19 => p.subrs = Index.read(d, off + @as(usize, @intFromFloat(@max(r.args[0], 0)))),
                20 => p.default_width = r.args[0],
                21 => p.nominal_width = r.args[0],
                else => {},
            }
        }
        return p;
    }

    /// Reads a font program; `a` holds what is made for it.
    pub fn parse(a: Allocator, d: []const u8) Allocator.Error!?Cff {
        if (d.len < 4 or d[0] != 1) return null;
        const name_ix = Index.read(d, d[2]);
        const top_ix = Index.read(d, name_ix.end);
        var f = Cff{ .data = d };
        f.strings = Index.read(d, top_ix.end);
        f.global = Index.read(d, f.strings.end);
        var r = DictReader{ .d = top_ix.get(d, 0) };
        var private_size: usize = 0;
        var private_off: usize = 0;
        const at = whole;
        while (r.next()) |op| {
            if (r.n == 0) continue;
            switch (op) {
                15 => f.charset = at(r.args[0]),
                16 => f.encoding = at(r.args[0]),
                17 => f.chars = Index.read(d, at(r.args[0])),
                18 => if (r.n >= 2) {
                    private_size = at(r.args[0]);
                    private_off = at(r.args[1]);
                },
                0x0c07 => if (r.n >= 6) {
                    f.matrix = Matrix.from(r.args[0..6].*);
                },
                0x0c1e => f.is_cid = true,
                0x0c24 => f.fd_array = Index.read(d, at(r.args[0])),
                0x0c25 => f.fd_select = at(r.args[0]),
                else => {},
            }
        }
        if (f.chars.count == 0) return null;
        if (f.fd_array.count > 0) {
            f.privates = try a.alloc(Private, f.fd_array.count);
            for (f.privates, 0..) |*p, i| {
                p.* = .{};
                var fr = DictReader{ .d = f.fd_array.get(d, @intCast(i)) };
                while (fr.next()) |op| {
                    if (op == 18 and fr.n >= 2) p.* = readPrivate(d, at(fr.args[0]), at(fr.args[1]));
                }
            }
        } else {
            f.privates = try a.alloc(Private, 1);
            f.privates[0] = readPrivate(d, private_size, private_off);
        }
        return f;
    }

    pub fn count(f: *const Cff) u32 {
        return f.chars.count;
    }

    fn fdOf(f: *const Cff, gid: u32) usize {
        const d = f.data;
        if (f.fd_array.count == 0 or f.fd_select == 0 or f.fd_select >= d.len) return 0;
        const s = f.fd_select;
        switch (d[s]) {
            0 => return if (s + 1 + gid < d.len) d[s + 1 + gid] else 0,
            3 => {
                if (s + 5 > d.len) return 0;
                const ranges = @as(usize, d[s + 1]) << 8 | d[s + 2];
                var lo: usize = 0;
                var hi: usize = ranges;
                // The last range whose first glyph is not past `gid`.
                while (lo + 1 < hi) {
                    const mid = (lo + hi) / 2;
                    const first = s + 3 + mid * 3;
                    if (first + 2 > d.len) return 0;
                    if ((@as(u32, d[first]) << 8 | d[first + 1]) <= gid) lo = mid else hi = mid;
                }
                const rec = s + 3 + lo * 3;
                return if (rec + 3 <= d.len) d[rec + 2] else 0;
            },
            else => return 0,
        }
    }

    /// The name id (or, in a CID-keyed font, the CID) the charset gives a glyph.
    pub fn sidOf(f: *const Cff, gid: u32) u32 {
        if (gid == 0) return 0;
        const d = f.data;
        if (f.charset <= 2) return if (f.charset == 0 and gid <= 228) gid else 0;
        var at = f.charset;
        if (at >= d.len) return 0;
        const format = d[at];
        at += 1;
        if (format == 0) {
            const p = at + (gid - 1) * 2;
            return if (p + 2 <= d.len) @as(u32, d[p]) << 8 | d[p + 1] else 0;
        }
        var g: u32 = 1;
        const step: usize = if (format == 1) 3 else 4;
        while (at + step <= d.len and g < f.chars.count) : (at += step) {
            const first = @as(u32, d[at]) << 8 | d[at + 1];
            const left: u32 = if (format == 1) d[at + 2] else @as(u32, d[at + 2]) << 8 | d[at + 3];
            if (gid <= g + left) return first + (gid - g);
            g += left + 1;
        }
        return 0;
    }

    /// For each glyph its name id or CID, made once so that lookups by name need not walk the charset.
    pub fn sids(f: *const Cff, a: Allocator) Allocator.Error![]u32 {
        const out = try a.alloc(u32, f.chars.count);
        @memset(out, 0);
        const d = f.data;
        if (f.charset <= 2) {
            if (f.charset == 0) {
                for (out, 0..) |*o, g| o.* = if (g <= 228) @intCast(g) else 0;
            }
            return out;
        }
        var at = f.charset;
        if (at >= d.len) return out;
        const format = d[at];
        at += 1;
        if (format == 0) {
            for (1..out.len) |g| {
                const p = at + (g - 1) * 2;
                if (p + 2 > d.len) break;
                out[g] = @as(u32, d[p]) << 8 | d[p + 1];
            }
            return out;
        }
        var g: usize = 1;
        const step: usize = if (format == 1) 3 else 4;
        while (at + step <= d.len and g < out.len) : (at += step) {
            const first = @as(u32, d[at]) << 8 | d[at + 1];
            const left: usize = if (format == 1) d[at + 2] else @as(usize, d[at + 2]) << 8 | d[at + 3];
            var k: usize = 0;
            while (k <= left and g < out.len) : (k += 1) {
                out[g] = first + @as(u32, @intCast(k));
                g += 1;
            }
        }
        return out;
    }

    pub fn string(f: *const Cff, sid: u32) []const u8 {
        if (sid < names.cff_strings.len) return names.cff_strings[sid];
        return f.strings.get(f.data, sid - @as(u32, @intCast(names.cff_strings.len)));
    }

    /// The glyph the font's own encoding gives a code; 0 for none. `sid_of` is from `sids`.
    pub fn encoded(f: *const Cff, sid_of: []const u32, code: u8) u32 {
        const d = f.data;
        if (f.encoding <= 1) {
            if (f.encoding == 1) return 0;
            const name = names.standard[code];
            if (std.mem.eql(u8, name, ".notdef")) return 0;
            for (sid_of, 0..) |sid, g| {
                if (g != 0 and std.mem.eql(u8, f.string(sid), name)) return @intCast(g);
            }
            return 0;
        }
        var at = f.encoding;
        if (at + 2 > d.len) return 0;
        const format = d[at];
        const n: usize = d[at + 1];
        at += 2;
        var found: u32 = 0;
        if (format & 0x7f == 0) {
            for (0..n) |i| {
                if (at + i < d.len and d[at + i] == code) found = @intCast(i + 1);
            }
            at += n;
        } else {
            var g: u32 = 1;
            for (0..n) |i| {
                const p = at + i * 2;
                if (p + 2 > d.len) break;
                const first = d[p];
                const left = d[p + 1];
                if (code >= first and @as(u32, code) <= @as(u32, first) + left) found = g + (code - first);
                g += @as(u32, left) + 1;
            }
            at += n * 2;
        }
        if (format & 0x80 != 0 and at < d.len) {
            const sup: usize = d[at];
            for (0..sup) |i| {
                const p = at + 1 + i * 3;
                if (p + 3 > d.len) break;
                if (d[p] != code) continue;
                const sid = @as(u32, d[p + 1]) << 8 | d[p + 2];
                for (sid_of, 0..) |s, g| {
                    if (s == sid and g != 0) found = @intCast(g);
                }
            }
        }
        return found;
    }

    /// Adds a glyph's outline in the font's own units (before its matrix), moved by `m`.
    pub fn outline(f: *const Cff, gpa: Allocator, gid: u32, m: Matrix, path: *Path) Allocator.Error!bool {
        var run = Run{ .f = f, .gpa = gpa, .m = m, .path = path, .private = &f.privates[@min(f.fdOf(gid), f.privates.len - 1)] };
        const cs = f.chars.get(f.data, gid);
        if (cs.len == 0) return false;
        try run.exec(cs, 0);
        if (run.open) try path.close(gpa);
        return run.drew;
    }

    /// The advance a glyph's charstring states, in the font's own units.
    pub fn advance(f: *const Cff, gpa: Allocator, gid: u32) f64 {
        var scratch = Path{};
        defer scratch.deinit(gpa);
        var run = Run{ .f = f, .gpa = gpa, .m = .identity, .path = &scratch, .private = &f.privates[@min(f.fdOf(gid), f.privates.len - 1)] };
        const cs = f.chars.get(f.data, gid);
        if (cs.len == 0) return 0;
        run.exec(cs, 0) catch return 0;
        return run.width orelse run.private.default_width;
    }
};

fn whole(v: f64) usize {
    return if (v > 0 and v < 1e9) @intFromFloat(v) else 0;
}

fn bias(n: u32) i32 {
    return if (n < 1240) 107 else if (n < 33900) 1131 else 32768;
}

const Run = struct {
    f: *const Cff,
    gpa: Allocator,
    m: Matrix,
    path: *Path,
    private: *const Private,
    st: [96]f64 = undefined,
    sp: usize = 0,
    x: f64 = 0,
    y: f64 = 0,
    stems: usize = 0,
    width: ?f64 = null,
    seen_width: bool = false,
    open: bool = false,
    drew: bool = false,
    done: bool = false,
    store: [32]f64 = @splat(0),

    fn move(r: *Run, dx: f64, dy: f64) Allocator.Error!void {
        if (r.open) try r.path.close(r.gpa);
        r.x += dx;
        r.y += dy;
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

    fn curve(r: *Run, d: [6]f64) Allocator.Error!void {
        const x1 = r.x + d[0];
        const y1 = r.y + d[1];
        const x2 = x1 + d[2];
        const y2 = y1 + d[3];
        r.x = x2 + d[4];
        r.y = y2 + d[5];
        const a = r.m.apply(x1, y1);
        const b = r.m.apply(x2, y2);
        const c = r.m.apply(r.x, r.y);
        try r.path.curveTo(r.gpa, a.x, a.y, b.x, b.y, c.x, c.y);
        r.drew = true;
    }

    /// Takes the width off the bottom of the stack when an operator has one more operand than it needs.
    fn takeWidth(r: *Run, extra: bool) void {
        if (r.seen_width) return;
        r.seen_width = true;
        if (extra and r.sp > 0) {
            r.width = r.private.nominal_width + r.st[0];
            std.mem.copyForwards(f64, r.st[0 .. r.sp - 1], r.st[1..r.sp]);
            r.sp -= 1;
        }
    }

    fn exec(r: *Run, cs: []const u8, depth: u32) Allocator.Error!void {
        if (depth > 10) return;
        var at: usize = 0;
        while (at < cs.len and !r.done) {
            const b = cs[at];
            at += 1;
            if (b >= 32 or b == 28) {
                var v: f64 = 0;
                if (b == 28) {
                    if (at + 2 > cs.len) return;
                    v = @floatFromInt(@as(i16, @bitCast(@as(u16, cs[at]) << 8 | cs[at + 1])));
                    at += 2;
                } else if (b <= 246) {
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
                    v = @as(f64, @floatFromInt(@as(i32, @bitCast(raw)))) / 65536.0;
                    at += 4;
                }
                if (r.sp < r.st.len) {
                    r.st[r.sp] = v;
                    r.sp += 1;
                }
                continue;
            }
            const s = r.st[0..];
            switch (b) {
                1, 3, 18, 23 => {
                    r.takeWidth(r.sp % 2 == 1);
                    r.stems += r.sp / 2;
                    r.sp = 0;
                },
                19, 20 => {
                    r.takeWidth(r.sp % 2 == 1);
                    r.stems += r.sp / 2;
                    r.sp = 0;
                    at += (r.stems + 7) / 8;
                },
                21 => {
                    r.takeWidth(r.sp > 2);
                    if (r.sp >= 2) try r.move(s[r.sp - 2], s[r.sp - 1]);
                    r.sp = 0;
                },
                22 => {
                    r.takeWidth(r.sp > 1);
                    if (r.sp >= 1) try r.move(s[r.sp - 1], 0);
                    r.sp = 0;
                },
                4 => {
                    r.takeWidth(r.sp > 1);
                    if (r.sp >= 1) try r.move(0, s[r.sp - 1]);
                    r.sp = 0;
                },
                5 => {
                    var i: usize = 0;
                    while (i + 2 <= r.sp) : (i += 2) try r.line(s[i], s[i + 1]);
                    r.sp = 0;
                },
                6, 7 => {
                    var horizontal = b == 6;
                    for (0..r.sp) |i| {
                        if (horizontal) try r.line(s[i], 0) else try r.line(0, s[i]);
                        horizontal = !horizontal;
                    }
                    r.sp = 0;
                },
                8 => {
                    var i: usize = 0;
                    while (i + 6 <= r.sp) : (i += 6) try r.curve(s[i..][0..6].*);
                    r.sp = 0;
                },
                24 => {
                    var i: usize = 0;
                    while (i + 8 <= r.sp) : (i += 6) try r.curve(s[i..][0..6].*);
                    if (i + 2 <= r.sp) try r.line(s[i], s[i + 1]);
                    r.sp = 0;
                },
                25 => {
                    var i: usize = 0;
                    while (i + 8 <= r.sp) : (i += 2) try r.line(s[i], s[i + 1]);
                    if (i + 6 <= r.sp) try r.curve(s[i..][0..6].*);
                    r.sp = 0;
                },
                26 => {
                    var i: usize = 0;
                    var dx: f64 = 0;
                    if (r.sp % 4 == 1) {
                        dx = s[0];
                        i = 1;
                    }
                    while (i + 4 <= r.sp) : (i += 4) {
                        try r.curve(.{ dx, s[i], s[i + 1], s[i + 2], 0, s[i + 3] });
                        dx = 0;
                    }
                    r.sp = 0;
                },
                27 => {
                    var i: usize = 0;
                    var dy: f64 = 0;
                    if (r.sp % 4 == 1) {
                        dy = s[0];
                        i = 1;
                    }
                    while (i + 4 <= r.sp) : (i += 4) {
                        try r.curve(.{ s[i], dy, s[i + 1], s[i + 2], s[i + 3], 0 });
                        dy = 0;
                    }
                    r.sp = 0;
                },
                30, 31 => {
                    var horizontal = b == 31;
                    var i: usize = 0;
                    while (i + 4 <= r.sp) : (i += 4) {
                        const last = r.sp - i == 5;
                        const extra: f64 = if (last) s[i + 4] else 0;
                        if (horizontal) {
                            try r.curve(.{ s[i], 0, s[i + 1], s[i + 2], extra, s[i + 3] });
                        } else {
                            try r.curve(.{ 0, s[i], s[i + 1], s[i + 2], s[i + 3], extra });
                        }
                        horizontal = !horizontal;
                    }
                    r.sp = 0;
                },
                10, 29 => {
                    if (r.sp == 0) return;
                    r.sp -= 1;
                    const ix = if (b == 10) &r.private.subrs else &r.f.global;
                    const n = @as(i64, @intFromFloat(std.math.clamp(s[r.sp], -1e6, 1e6))) + bias(ix.count);
                    if (n >= 0 and n < ix.count) try r.exec(ix.get(r.f.data, @intCast(n)), depth + 1);
                },
                11 => return,
                14 => {
                    r.takeWidth(r.sp == 1 or r.sp == 5);
                    if (r.sp >= 4) try r.accent(s[r.sp - 4], s[r.sp - 3], s[r.sp - 2], s[r.sp - 1], depth);
                    r.sp = 0;
                    r.done = true;
                    return;
                },
                12 => {
                    if (at >= cs.len) return;
                    const e = cs[at];
                    at += 1;
                    switch (e) {
                        34 => {
                            if (r.sp >= 7) {
                                const y0 = r.y;
                                try r.curve(.{ s[0], 0, s[1], s[2], s[3], 0 });
                                try r.curve(.{ s[4], 0, s[5], y0 - r.y, s[6], 0 });
                            }
                            r.sp = 0;
                        },
                        35 => {
                            if (r.sp >= 12) {
                                try r.curve(s[0..6].*);
                                try r.curve(s[6..12].*);
                            }
                            r.sp = 0;
                        },
                        36 => {
                            if (r.sp >= 9) {
                                const y0 = r.y;
                                try r.curve(.{ s[0], s[1], s[2], s[3], s[4], 0 });
                                try r.curve(.{ s[5], 0, s[6], s[7], s[8], y0 - (r.y + s[7]) });
                            }
                            r.sp = 0;
                        },
                        37 => {
                            if (r.sp >= 11) {
                                const x0 = r.x;
                                const y0 = r.y;
                                const dx = s[0] + s[2] + s[4] + s[6] + s[8];
                                const dy = s[1] + s[3] + s[5] + s[7] + s[9];
                                try r.curve(s[0..6].*);
                                if (@abs(dx) > @abs(dy)) {
                                    try r.curve(.{ s[6], s[7], s[8], s[9], s[10], y0 - (r.y + s[7] + s[9]) });
                                } else {
                                    try r.curve(.{ s[6], s[7], s[8], s[9], x0 - (r.x + s[6] + s[8]), s[10] });
                                }
                            }
                            r.sp = 0;
                        },
                        9 => if (r.sp >= 1) {
                            s[r.sp - 1] = @abs(s[r.sp - 1]);
                        },
                        14 => if (r.sp >= 1) {
                            s[r.sp - 1] = -s[r.sp - 1];
                        },
                        26 => if (r.sp >= 1) {
                            s[r.sp - 1] = @sqrt(@max(s[r.sp - 1], 0));
                        },
                        5 => if (r.sp >= 1) {
                            s[r.sp - 1] = if (s[r.sp - 1] == 0) 1 else 0;
                        },
                        18 => r.sp -|= 1,
                        27 => if (r.sp >= 1 and r.sp < s.len) {
                            s[r.sp] = s[r.sp - 1];
                            r.sp += 1;
                        },
                        28 => if (r.sp >= 2) std.mem.swap(f64, &s[r.sp - 1], &s[r.sp - 2]),
                        3, 4, 10, 11, 12, 15, 24 => if (r.sp >= 2) {
                            const y = s[r.sp - 1];
                            const x = s[r.sp - 2];
                            r.sp -= 1;
                            s[r.sp - 1] = switch (e) {
                                3 => if (x != 0 and y != 0) 1 else 0,
                                4 => if (x != 0 or y != 0) 1 else 0,
                                10 => x + y,
                                11 => x - y,
                                12 => if (y != 0) x / y else 0,
                                15 => if (x == y) 1 else 0,
                                else => x * y,
                            };
                        },
                        20 => if (r.sp >= 2) {
                            const i = s[r.sp - 1];
                            if (i >= 0 and i < 32) r.store[@intFromFloat(i)] = s[r.sp - 2];
                            r.sp -= 2;
                        },
                        21 => if (r.sp >= 1) {
                            const i = s[r.sp - 1];
                            s[r.sp - 1] = if (i >= 0 and i < 32) r.store[@intFromFloat(i)] else 0;
                        },
                        22 => if (r.sp >= 4) {
                            const v = if (s[r.sp - 2] <= s[r.sp - 1]) s[r.sp - 4] else s[r.sp - 3];
                            r.sp -= 3;
                            s[r.sp - 1] = v;
                        },
                        23 => if (r.sp < s.len) {
                            s[r.sp] = 0.5;
                            r.sp += 1;
                        },
                        29 => if (r.sp >= 1) {
                            const i = s[r.sp - 1];
                            const k: usize = if (i >= 0 and i + 2 <= @as(f64, @floatFromInt(r.sp))) @intFromFloat(i) else 0;
                            s[r.sp - 1] = if (r.sp >= 2 + k) s[r.sp - 2 - k] else 0;
                        },
                        30 => if (r.sp >= 2) {
                            const j = s[r.sp - 1];
                            const n = s[r.sp - 2];
                            r.sp -= 2;
                            if (n >= 1 and n <= @as(f64, @floatFromInt(r.sp)) and j == j) {
                                const c: usize = @intFromFloat(n);
                                const by: usize = @intCast(@mod(@as(i64, @intFromFloat(std.math.clamp(j, -1e6, 1e6))), @as(i64, @intCast(c))));
                                std.mem.rotate(f64, s[r.sp - c .. r.sp], c - by);
                            }
                        },
                        else => r.sp = 0,
                    }
                },
                else => r.sp = 0,
            }
        }
    }

    /// An accented letter made of two glyphs of the standard encoding.
    fn accent(r: *Run, adx: f64, ady: f64, base: f64, mark: f64, depth: u32) Allocator.Error!void {
        if (depth > 0 or !(base >= 0 and base < 256 and mark >= 0 and mark < 256)) return;
        const f = r.f;
        const codes = [2]u8{ @intFromFloat(base), @intFromFloat(mark) };
        for (codes, 0..) |code, i| {
            const name = names.standard[code];
            var gid: u32 = 0;
            var g: u32 = 1;
            while (g < f.chars.count) : (g += 1) {
                if (std.mem.eql(u8, f.string(f.sidOf(g)), name)) {
                    gid = g;
                    break;
                }
            }
            if (gid == 0) continue;
            if (r.open) try r.path.close(r.gpa);
            r.open = false;
            const shift = if (i == 1) Matrix.translate(adx, ady).mul(r.m) else r.m;
            var sub = Run{ .f = f, .gpa = r.gpa, .m = shift, .path = r.path, .private = r.private };
            try sub.exec(f.chars.get(f.data, gid), depth + 1);
            if (sub.open) try r.path.close(r.gpa);
            if (sub.drew) r.drew = true;
        }
    }
};

/// Writes a number as a charstring or dictionary operand.
pub fn putInt(out: *std.ArrayList(u8), gpa: Allocator, v: i32) Allocator.Error!void {
    if (v >= -107 and v <= 107) {
        try out.append(gpa, @intCast(v + 139));
    } else if (v >= 108 and v <= 1131) {
        const u: u32 = @intCast(v - 108);
        try out.appendSlice(gpa, &.{ @intCast(247 + (u >> 8)), @truncate(u) });
    } else if (v >= -1131 and v <= -108) {
        const u: u32 = @intCast(-v - 108);
        try out.appendSlice(gpa, &.{ @intCast(251 + (u >> 8)), @truncate(u) });
    } else {
        const u: u16 = @bitCast(@as(i16, @intCast(std.math.clamp(v, -32768, 32767))));
        try out.appendSlice(gpa, &.{ 28, @truncate(u >> 8), @truncate(u) });
    }
}

fn putIndex(out: *std.ArrayList(u8), gpa: Allocator, items: []const []const u8) Allocator.Error!void {
    try out.appendSlice(gpa, &.{ @truncate(items.len >> 8), @truncate(items.len) });
    if (items.len == 0) return;
    try out.append(gpa, 2);
    var off: usize = 1;
    for (0..items.len + 1) |i| {
        try out.appendSlice(gpa, &.{ @truncate(off >> 8), @truncate(off) });
        if (i < items.len) off += items[i].len;
    }
    for (items) |it| try out.appendSlice(gpa, it);
}

/// A font of three glyphs for tests: `.notdef`, "A" (a box 0..500 by 0..700 with width 600) and "space".
pub fn testFont(gpa: Allocator) ![]u8 {
    var box: std.ArrayList(u8) = .empty;
    defer box.deinit(gpa);
    // width-nominal 100 0 rmoveto; 500 hlineto 700 vlineto -500 hlineto; a subroutine call that does nothing; endchar
    for ([_]i32{ 100, 0, 0 }) |v| try putInt(&box, gpa, v);
    try box.append(gpa, 21);
    for ([_]i32{ 500, 700, -500 }) |v| try putInt(&box, gpa, v);
    try box.append(gpa, 6);
    try putInt(&box, gpa, -107);
    try box.append(gpa, 10);
    try box.append(gpa, 14);
    const space = [_]u8{14};
    const notdef = [_]u8{14};
    const sub = [_]u8{11};

    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    try out.appendSlice(gpa, &.{ 1, 0, 4, 1 });
    try putIndex(&out, gpa, &.{"Test"});
    // The top dictionary has fixed-size operands so that offsets can be patched in.
    const top_at = out.items.len;
    var top: [5 * 4 + 4 + 5]u8 = undefined;
    @memset(&top, 0);
    try putIndex(&out, gpa, &.{&top});
    try putIndex(&out, gpa, &.{});
    try putIndex(&out, gpa, &.{});
    const charset_at = out.items.len;
    try out.appendSlice(gpa, &.{ 0, 0, 34, 0, 1 });
    const chars_at = out.items.len;
    try putIndex(&out, gpa, &.{ &notdef, box.items, &space });
    const private_at = out.items.len;
    var private: std.ArrayList(u8) = .empty;
    defer private.deinit(gpa);
    try putInt(&private, gpa, 500);
    try private.append(gpa, 21);
    try putInt(&private, gpa, 250);
    try private.append(gpa, 20);
    const subrs_rel = private.items.len + 2;
    try putInt(&private, gpa, @intCast(subrs_rel));
    try private.append(gpa, 19);
    try out.appendSlice(gpa, private.items);
    try putIndex(&out, gpa, &.{&sub});

    const body = out.items[top_at + 2 + 1 + 4 ..];
    const put5 = struct {
        fn f(dst: []u8, v: usize) void {
            dst[0..5].* = .{ 29, @truncate(v >> 24), @truncate(v >> 16), @truncate(v >> 8), @truncate(v) };
        }
    }.f;
    put5(body[0..], charset_at);
    body[5] = 15;
    put5(body[6..], chars_at);
    body[11] = 17;
    put5(body[12..], private.items.len);
    put5(body[17..], private_at);
    body[22] = 18;
    // What is left is padding: operands without an operator.
    @memset(body[23..top.len], 139);
    return out.toOwnedSlice(gpa);
}

test "tables and a charstring" {
    const gpa = std.testing.allocator;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const bytes = try testFont(gpa);
    defer gpa.free(bytes);
    const f = (try Cff.parse(arena.allocator(), bytes)).?;
    try std.testing.expectEqual(@as(u32, 3), f.count());
    const sid_of = try f.sids(arena.allocator());
    try std.testing.expectEqualStrings("A", f.string(sid_of[1]));
    try std.testing.expectEqualStrings("space", f.string(sid_of[2]));
    try std.testing.expectEqual(@as(u32, 34), f.sidOf(1));
    try std.testing.expectEqual(@as(u32, 1), f.encoded(sid_of, 'A'));
    try std.testing.expectEqual(@as(u32, 2), f.encoded(sid_of, ' '));
    try std.testing.expectEqual(@as(u32, 0), f.encoded(sid_of, 'B'));
    var p = Path{};
    defer p.deinit(gpa);
    try std.testing.expect(try f.outline(gpa, 1, Matrix.identity, &p));
    const b = p.bounds(Matrix.identity);
    try std.testing.expectEqual([4]f64{ 0, 0, 500, 700 }, [4]f64{ b.x0, b.y0, b.x1, b.y1 });
    try std.testing.expectEqual(@as(f64, 600), f.advance(gpa, 1));
    try std.testing.expectEqual(@as(f64, 250), f.advance(gpa, 2));
    p.clear();
    try std.testing.expect(!try f.outline(gpa, 2, Matrix.identity, &p));
}

test "curve operators" {
    const gpa = std.testing.allocator;
    var p = Path{};
    defer p.deinit(gpa);
    const private = Private{};
    const f = Cff{ .data = &.{} };
    var cs: std.ArrayList(u8) = .empty;
    defer cs.deinit(gpa);
    // 0 0 rmoveto; hvcurveto with one curve and the extra operand; hhcurveto with a leading dy.
    for ([_]i32{ 0, 0 }) |v| try putInt(&cs, gpa, v);
    try cs.append(gpa, 21);
    for ([_]i32{ 10, 20, 30, 40, 5 }) |v| try putInt(&cs, gpa, v);
    try cs.append(gpa, 31);
    for ([_]i32{ 7, 1, 2, 3, 4 }) |v| try putInt(&cs, gpa, v);
    try cs.append(gpa, 27);
    try cs.append(gpa, 14);
    var run = Run{ .f = &f, .gpa = gpa, .m = .identity, .path = &p, .private = &private };
    try run.exec(cs.items, 0);
    try std.testing.expectEqual(@as(usize, 7), p.pts.items.len);
    try std.testing.expectEqual(geom.Point{ .x = 10, .y = 0 }, p.pts.items[1]);
    try std.testing.expectEqual(geom.Point{ .x = 30, .y = 30 }, p.pts.items[2]);
    try std.testing.expectEqual(geom.Point{ .x = 35, .y = 70 }, p.pts.items[3]);
    try std.testing.expectEqual(geom.Point{ .x = 36, .y = 77 }, p.pts.items[4]);
    try std.testing.expectEqual(geom.Point{ .x = 38, .y = 80 }, p.pts.items[5]);
    try std.testing.expectEqual(geom.Point{ .x = 42, .y = 80 }, p.pts.items[6]);
}
