//! Colour spaces and their conversion to the screen's red, green and blue.
const std = @import("std");
const pdf = @import("pdf.zig");
const func = @import("func.zig");
const Allocator = std.mem.Allocator;
const Obj = pdf.Obj;

/// What mupdf makes of the four inks, on a grid of nine steps of each: sampled from its drawing of them (`press.py`
/// beside the measurements), black outermost, then yellow, magenta, cyan, three bytes each. Its conversion goes
/// through a press profile and is nowhere near a blend of the sixteen full mixtures.
const ink_bytes = @embedFile("inks.bin");
const ink_steps = 9;
const ink_cube = ink_steps * ink_steps * ink_steps;

/// The grid as three lanes of 21 bits holding eighths of a level, by black, then cyan, magenta, yellow.
const lattice: [ink_steps][ink_cube]u64 = blk: {
    @setEvalBranchQuota(1_000_000);
    var out: [ink_steps][ink_cube]u64 = undefined;
    for (0..ink_steps) |k| {
        for (0..ink_steps) |c| {
            for (0..ink_steps) |m| {
                for (0..ink_steps) |y| {
                    const o = (((k * ink_steps + y) * ink_steps + m) * ink_steps + c) * 3;
                    out[k][(c * ink_steps + m) * ink_steps + y] =
                        @as(u64, ink_bytes[o]) * 8 | @as(u64, ink_bytes[o + 1]) * 8 << 21 | @as(u64, ink_bytes[o + 2]) * 8 << 42;
                }
            }
        }
    }
    break :blk out;
};

/// Where an amount of ink lies on the grid: the step below it, and how far on towards the next in 256ths.
const InkPlace = struct { cell: u16, t: u16 };
const ink_places: [256]InkPlace = blk: {
    var out: [256]InkPlace = undefined;
    for (&out, 0..) |*p, v| {
        const at: usize = v * (ink_steps - 1);
        const cell: usize = @min(at / 255, ink_steps - 2);
        const far: usize = at - cell * 255;
        p.* = .{ .cell = @intCast(cell), .t = @intCast(far + (far >> 7)) };
    }
    break :blk out;
};

const ink_lanes: u64 = 0x003F_FC01_FFE0_0FFF;
const ink_half: u64 = 0x0002_0000_1000_0080;

inline fn inkMix(a: u64, b: u64, t: u64) u64 {
    return ((a *% (256 - t) +% b *% t +% ink_half) >> 8) & ink_lanes;
}

inline fn inkOut(v: u64) u32 {
    const r: u32 = @intCast(((v & 0xFFF) + 4) >> 3);
    const g: u32 = @intCast((((v >> 21) & 0xFFF) + 4) >> 3);
    const b: u32 = @intCast((((v >> 42) & 0xFFF) + 4) >> 3);
    const top: u32 = 255;
    return @as(u32, @min(r, top)) | @as(u32, @min(g, top)) << 8 | @as(u32, @min(b, top)) << 16;
}

inline fn inkCell(s: *const [ink_cube]u64, c: u32, m: u32, y: u32) u32 {
    const pc = ink_places[c & 255];
    const pm = ink_places[m & 255];
    const py = ink_places[y & 255];
    const at = (@as(usize, pc.cell) * ink_steps + pm.cell) * ink_steps + py.cell;
    const far = at + ink_steps * ink_steps;
    const a = inkMix(inkMix(s[at], s[at + 1], py.t), inkMix(s[at + ink_steps], s[at + ink_steps + 1], py.t), pm.t);
    const b = inkMix(inkMix(s[far], s[far + 1], py.t), inkMix(s[far + ink_steps], s[far + ink_steps + 1], py.t), pm.t);
    return inkOut(inkMix(a, b, pc.t));
}

/// Inks of 0 to 255 as red, green, blue with red in the low byte.
pub fn inkWord(c: u32, m: u32, y: u32, k: u32) u32 {
    const pk = ink_places[k & 255];
    const pc = ink_places[c & 255];
    const pm = ink_places[m & 255];
    const py = ink_places[y & 255];
    const lo = &lattice[pk.cell];
    const hi = &lattice[pk.cell + 1];
    const at = (@as(usize, pc.cell) * ink_steps + pm.cell) * ink_steps + py.cell;
    var s: [8]u64 = undefined;
    inline for (0..8) |j| {
        const i = at + (j >> 2) * ink_steps * ink_steps + ((j >> 1) & 1) * ink_steps + (j & 1);
        s[j] = inkMix(lo[i], hi[i], pk.t);
    }
    const a = inkMix(inkMix(s[0], s[1], py.t), inkMix(s[2], s[3], py.t), pm.t);
    const b = inkMix(inkMix(s[4], s[5], py.t), inkMix(s[6], s[7], py.t), pm.t);
    return inkOut(inkMix(a, b, pc.t));
}

/// The grid at each of the 256 amounts of black: `inkWord`'s first step, made once for all pictures.
pub const InkTable = struct {
    at: [256][ink_cube]u64,

    pub fn fill(t: *InkTable) void {
        for (&t.at, 0..) |*row, k| {
            const pk = ink_places[k];
            for (row, 0..) |*v, i| v.* = inkMix(lattice[pk.cell][i], lattice[pk.cell + 1][i], pk.t);
        }
    }

    pub inline fn word(t: *const InkTable, c: u32, m: u32, y: u32, k: u32) u32 {
        return inkCell(&t.at[k & 255], c, m, y);
    }
};

fn part(v: f64) u32 {
    return @intFromFloat(std.math.clamp(if (v == v) v else 0, 0, 1) * 255 + 0.5);
}

/// A colour part of 0 to 1 as a byte, cut off the way mupdf cuts it.
pub fn byteOf(v: f64) u8 {
    const f: f32 = @floatCast(std.math.clamp(if (v == v) v else 0, 0, 1));
    return @intFromFloat(f * 255);
}

pub const Kind = enum(u8) { gray, rgb, cmyk, lab, indexed, tint, pattern };

fn be16(d: []const u8, i: usize) u32 {
    return if (i + 2 <= d.len) @as(u32, d[i]) << 8 | d[i + 1] else 0;
}

fn be32(d: []const u8, i: usize) u32 {
    return be16(d, i) << 16 | be16(d, i + 2);
}

fn fixed(d: []const u8, i: usize) f64 {
    const v: i32 = @bitCast(be32(d, i));
    return @as(f64, @floatFromInt(v)) / 65536.0;
}

/// Where a tag lies in a colour profile, 0 when it has none.
fn tagAt(d: []const u8, name: *const [4]u8) usize {
    const count = @min(be32(d, 128), 200);
    for (0..count) |t| {
        const e = 132 + t * 12;
        if (e + 12 > d.len) break;
        if (std.mem.eql(u8, d[e..][0..4], name)) {
            const at: usize = be32(d, e + 4);
            if (at >= 128 and at + 12 <= d.len) return at;
        }
    }
    return 0;
}

/// A profile's curve for `x` of 0 to 1: how much light that value stands for.
fn curveAt(d: []const u8, at: usize, x: f64) f64 {
    const kind = be32(d, at);
    if (kind == 0x63757276) {
        const count: usize = be32(d, at + 8);
        if (count == 0) return x;
        if (count == 1) return std.math.pow(f64, x, @as(f64, @floatFromInt(be16(d, at + 12))) / 256.0);
        const pos = x * @as(f64, @floatFromInt(count - 1));
        const i: usize = @min(@as(usize, @intFromFloat(pos)), count - 2);
        const t = pos - @as(f64, @floatFromInt(i));
        const lo: f64 = @floatFromInt(be16(d, at + 12 + i * 2));
        const hi: f64 = @floatFromInt(be16(d, at + 14 + i * 2));
        return (lo * (1 - t) + hi * t) / 65535.0;
    }
    if (kind == 0x70617261) {
        const form = be16(d, at + 8);
        const g = fixed(d, at + 12);
        if (form == 0) return std.math.pow(f64, x, g);
        const a = fixed(d, at + 16);
        const b = fixed(d, at + 20);
        const c = if (form >= 2) fixed(d, at + 24) else 0;
        const rise = std.math.pow(f64, @max(a * x + b, 0), g);
        switch (form) {
            1 => return if (a * x + b >= 0) rise else 0,
            2 => return if (a * x + b >= 0) rise + c else c,
            3 => return if (x >= fixed(d, at + 28)) rise else c * x,
            4 => return if (x >= fixed(d, at + 28)) rise + fixed(d, at + 32) else c * x + fixed(d, at + 36),
            else => {},
        }
    }
    return x;
}

fn shownOf(light: f64) u8 {
    const v = if (light <= 0.0031308) 12.92 * @max(light, 0) else 1.055 * std.math.pow(f64, @min(light, 1), 1.0 / 2.4) - 0.055;
    return @intFromFloat(v * 255 + 0.5);
}

/// The sRGB level that shows each amount of light of 4096.
var shown: [4097]u8 = undefined;
var shown_made = false;

/// What a colour profile made of primaries and curves, or of one curve for grey, does to its colours.
pub const Tone = struct {
    /// Light of 4096 for each level of red, green and blue.
    lit: [3][256]i32 = undefined,
    /// That light to linear sRGB, times 4096, row by row.
    mat: [9]i32 = undefined,
    /// For grey: the grey each level shows as.
    grey: [256]u8 = undefined,

    /// Red, green and blue in the three low bytes, in and out.
    pub fn word(t: *const Tone, v: u32) u32 {
        const r = t.lit[0][v & 255];
        const g = t.lit[1][(v >> 8) & 255];
        const b = t.lit[2][(v >> 16) & 255];
        var out: u32 = 0;
        inline for (0..3) |row| {
            const sum = (t.mat[row * 3] * r + t.mat[row * 3 + 1] * g + t.mat[row * 3 + 2] * b + 2048) >> 12;
            out |= @as(u32, shown[@intCast(std.math.clamp(sum, 0, 4096))]) << (row * 8);
        }
        return out;
    }

    /// Pixels of four bytes in the profile's colours become sRGB; clear ones stay clear.
    pub fn pixels(t: *const Tone, data: []u8) void {
        var last: u32 = 0xffff_ffff;
        var made: u32 = 0;
        var i: usize = 0;
        while (i + 4 <= data.len) : (i += 4) {
            const p = data[i..][0..4];
            if (p[3] == 0) continue;
            const v = @as(u32, p[0]) | @as(u32, p[1]) << 8 | @as(u32, p[2]) << 16;
            if (v != last) {
                last = v;
                made = t.word(v);
            }
            p[0] = @truncate(made);
            p[1] = @truncate(made >> 8);
            p[2] = @truncate(made >> 16);
        }
    }

    /// Reads profile `d` for colours of `n` parts. Null for a kind of profile not read here (tables), and for one
    /// whose colours are within a level of sRGB as they stand, which is most of them.
    pub fn of(a: Allocator, d: []const u8, n: usize) Allocator.Error!?*const Tone {
        if (d.len < 132 or be32(d, 20) != 0x58595A20 or tagAt(d, "A2B0") != 0) return null;
        if (!shown_made) {
            for (&shown, 0..) |*s, i| s.* = shownOf(@as(f64, @floatFromInt(i)) / 4096.0);
            shown_made = true;
        }
        var t: Tone = .{};
        if (n == 1) {
            const k = tagAt(d, "kTRC");
            if (be32(d, 16) != 0x47524159 or k == 0) return null;
            var off: i32 = 0;
            for (&t.grey, 0..) |*g, i| {
                g.* = shownOf(curveAt(d, k, @as(f64, @floatFromInt(i)) / 255.0));
                off = @max(off, @as(i32, @intCast(@abs(@as(i32, g.*) - @as(i32, @intCast(i))))));
            }
            if (off <= 1) return null;
        } else {
            if (n != 3 or be32(d, 16) != 0x52474220) return null;
            const primaries = [3]usize{ tagAt(d, "rXYZ"), tagAt(d, "gXYZ"), tagAt(d, "bXYZ") };
            const curves = [3]usize{ tagAt(d, "rTRC"), tagAt(d, "gTRC"), tagAt(d, "bTRC") };
            for (primaries ++ curves) |at| {
                if (at == 0) return null;
            }
            for (0..3) |c| {
                for (&t.lit[c], 0..) |*l, i| {
                    const light = curveAt(d, curves[c], @as(f64, @floatFromInt(i)) / 255.0);
                    l.* = @intFromFloat(std.math.clamp(if (light == light) light else 0, 0, 1) * 4096 + 0.5);
                }
            }
            // From the profile's connection space, lit by D50, to linear sRGB.
            const back = [9]f64{ 3.1338561, -1.6168667, -0.4906146, -0.9787684, 1.9161415, 0.0334540, 0.0719453, -0.2289914, 1.4052427 };
            for (0..3) |row| {
                for (0..3) |c| {
                    var sum: f64 = 0;
                    for (0..3) |k| sum += back[row * 3 + k] * fixed(d, primaries[c] + 8 + k * 4);
                    t.mat[row * 3 + c] = @intFromFloat(@round(std.math.clamp(sum, -8, 8) * 4096));
                }
            }
            var differs = false;
            for ([_]u32{ 0, 64, 128, 192, 255 }) |r| {
                for ([_]u32{ 0, 64, 128, 192, 255 }) |g| {
                    for ([_]u32{ 0, 64, 128, 192, 255 }) |b| {
                        const was = r | g << 8 | b << 16;
                        const now = t.word(was);
                        inline for (.{ 0, 8, 16 }) |sh| {
                            const x: i32 = @intCast((was >> sh) & 255);
                            const y: i32 = @intCast((now >> sh) & 255);
                            if (@abs(x - y) > 1) differs = true;
                        }
                    }
                }
            }
            if (!differs) return null;
        }
        const kept = try a.create(Tone);
        kept.* = t;
        return kept;
    }
};

/// The profiles read so far, by the object that holds each.
pub const Tones = struct {
    gpa: Allocator,
    known: std.AutoHashMapUnmanaged(u32, ?*const Tone) = .empty,

    pub fn clear(t: *Tones) void {
        t.known.clearRetainingCapacity();
    }

    pub fn deinit(t: *Tones) void {
        t.known.deinit(t.gpa);
    }
};

pub const Space = struct {
    kind: Kind,
    n: u8,
    base: ?*const Space = null,
    /// Indexed: red, green, blue for each entry.
    table: []const u8 = &.{},
    fun: ?*const func.Function = null,
    range: [4]f64 = .{ -100, 100, -100, 100 },
    /// False for the ink named None, which leaves no mark.
    marks: bool = true,
    /// A one-ink space's colours for 256 amounts of ink, when its function could be sampled.
    ramp: []const u8 = &.{},
    /// Grey or red, green and blue of a profile that is not sRGB.
    tone: ?*const Tone = null,

    pub const gray: Space = .{ .kind = .gray, .n = 1 };
    pub const rgb: Space = .{ .kind = .rgb, .n = 3 };
    pub const cmyk: Space = .{ .kind = .cmyk, .n = 4 };
    pub const pattern: Space = .{ .kind = .pattern, .n = 0 };

    /// What a colour of this space comes down to: grey, red with green and blue, or four inks.
    pub fn ground(s: *const Space) Kind {
        return switch (s.kind) {
            .gray => .gray,
            .cmyk => .cmyk,
            .rgb, .lab => .rgb,
            .indexed, .tint, .pattern => if (s.base) |b| b.ground() else .rgb,
        };
    }

    /// The colour a space starts with.
    pub fn initial(s: *const Space, out: *[func.max_out]f64) void {
        @memset(out, 0);
        switch (s.kind) {
            .cmyk => out[3] = 1,
            .tint => @memset(out[0..s.n], 1),
            .lab => out[0] = 0,
            else => {},
        }
    }

    /// Red, green, blue of a colour given by its components.
    pub fn toRgb(s: *const Space, c: []const f64) [3]u8 {
        const at = struct {
            fn f(v: []const f64, i: usize) f64 {
                return if (i < v.len) v[i] else 0;
            }
        }.f;
        switch (s.kind) {
            .gray => {
                const g = if (s.tone) |t| t.grey[part(at(c, 0))] else byteOf(at(c, 0));
                return .{ g, g, g };
            },
            .rgb => {
                const t = s.tone orelse return .{ byteOf(at(c, 0)), byteOf(at(c, 1)), byteOf(at(c, 2)) };
                const w = t.word(part(at(c, 0)) | part(at(c, 1)) << 8 | part(at(c, 2)) << 16);
                return .{ @truncate(w), @truncate(w >> 8), @truncate(w >> 16) };
            },
            .cmyk => {
                const w = inkWord(part(at(c, 0)), part(at(c, 1)), part(at(c, 2)), part(at(c, 3)));
                return .{ @truncate(w), @truncate(w >> 8), @truncate(w >> 16) };
            },
            .lab => {
                const g = struct {
                    fn f(x: f64) f64 {
                        return if (x >= 6.0 / 29.0) x * x * x else (108.0 / 841.0) * (x - 4.0 / 29.0);
                    }
                }.f;
                const ls = std.math.clamp(at(c, 0), 0, 100);
                const as = std.math.clamp(at(c, 1), s.range[0], s.range[1]);
                const bs = std.math.clamp(at(c, 2), s.range[2], s.range[3]);
                const m = (ls + 16) / 116;
                const x = g(m + as / 500);
                const y = g(m);
                const z = g(m - bs / 200);
                const r = (3.240449 * x - 1.537136 * y - 0.498531 * z) * 0.830026;
                const gg = (-0.969265 * x + 1.876011 * y + 0.041556 * z) * 1.05452;
                const b = (0.055643 * x - 0.204026 * y + 1.057229 * z) * 1.1003;
                return .{ byteOf(@sqrt(std.math.clamp(r, 0, 1))), byteOf(@sqrt(std.math.clamp(gg, 0, 1))), byteOf(@sqrt(std.math.clamp(b, 0, 1))) };
            },
            .indexed => {
                const v = at(c, 0);
                const top = s.table.len / 3;
                if (top == 0) return .{ 0, 0, 0 };
                const i: usize = @intFromFloat(std.math.clamp(if (v == v) v + 0.5 else 0, 0, @as(f64, @floatFromInt(top - 1))));
                return s.table[i * 3 ..][0..3].*;
            },
            .tint => {
                if (s.ramp.len == 768 and s.n == 1) {
                    const i: usize = part(at(c, 0));
                    return s.ramp[i * 3 ..][0..3].*;
                }
                return s.throughBase(c);
            },
            .pattern => return .{ 0, 0, 0 },
        }
    }

    fn throughBase(s: *const Space, c: []const f64) [3]u8 {
        const base = s.base orelse return .{ 0, 0, 0 };
        var out: [func.max_out]f64 = @splat(0);
        if (s.fun) |f| {
            f.eval(c[0..@min(c.len, s.n)], out[0..base.n]);
        } else {
            // No usable function: the ink as a strength of black.
            const v = 1 - (if (c.len > 0) c[0] else 0);
            return .{ byteOf(v), byteOf(v), byteOf(v) };
        }
        return base.toRgb(out[0..base.n]);
    }
};

const Loader = struct {
    doc: *pdf.Doc,
    a: Allocator,
    tones: ?*Tones = null,

    fn toneOf(l: *Loader, s: *const pdf.Stream, n: usize) Allocator.Error!?*const Tone {
        const tones = l.tones orelse return null;
        if (tones.known.get(s.num)) |t| return t;
        var scratch = std.heap.ArenaAllocator.init(tones.gpa);
        defer scratch.deinit();
        const t = try Tone.of(l.a, try l.doc.decode(scratch.allocator(), s), n);
        if (s.num != 0) try tones.known.put(tones.gpa, s.num, t);
        return t;
    }

    fn make(l: *Loader, s: Space) Allocator.Error!*const Space {
        const p = try l.a.create(Space);
        p.* = s;
        return p;
    }

    fn named(name: []const u8) ?*const Space {
        if (pdf.eq(name, "DeviceGray") or pdf.eq(name, "G") or pdf.eq(name, "CalGray")) return &Space.gray;
        if (pdf.eq(name, "DeviceRGB") or pdf.eq(name, "RGB") or pdf.eq(name, "CalRGB")) return &Space.rgb;
        if (pdf.eq(name, "DeviceCMYK") or pdf.eq(name, "CMYK")) return &Space.cmyk;
        if (pdf.eq(name, "Pattern")) return &Space.pattern;
        return null;
    }

    fn load(l: *Loader, obj: Obj, depth: u32) Allocator.Error!?*const Space {
        if (depth > 8) return null;
        const doc = l.doc;
        const o = doc.resolve(obj);
        if (o == .name) return named(o.name);
        const arr = o.items();
        if (arr.len == 0) return null;
        const head = doc.item(arr, 0).text();
        if (arr.len == 1) return named(head);
        if (pdf.eq(head, "CalGray")) return &Space.gray;
        if (pdf.eq(head, "CalRGB")) return &Space.rgb;
        if (pdf.eq(head, "Lab")) {
            var s = Space{ .kind = .lab, .n = 3 };
            if (doc.item(arr, 1).asDict()) |d| _ = doc.nums(d.get("Range"), &s.range);
            return try l.make(s);
        }
        if (pdf.eq(head, "ICCBased")) {
            const st = doc.item(arr, 1);
            const d = st.asDict() orelse return null;
            const n = doc.get(d, "N").toInt();
            if (st == .stream and (n == 1 or n == 3)) {
                if (try l.toneOf(st.stream, @intCast(n))) |t| return try l.make(.{ .kind = if (n == 1) .gray else .rgb, .n = @intCast(n), .tone = t });
            }
            if (try l.load(d.get("Alternate"), depth + 1)) |alt| {
                if (alt.n == n and alt.kind != .pattern and alt.kind != .indexed) return alt;
            }
            return switch (n) {
                1 => &Space.gray,
                3 => &Space.rgb,
                4 => &Space.cmyk,
                else => null,
            };
        }
        if (pdf.eq(head, "Indexed") or pdf.eq(head, "I")) {
            if (arr.len < 4) return null;
            const base = (try l.load(arr[1], depth + 1)) orelse return null;
            if (base.kind == .pattern or base.kind == .indexed) return null;
            const hival: usize = @intCast(std.math.clamp(doc.item(arr, 2).toInt(), 0, 255));
            const look = doc.item(arr, 3);
            const bytes: []const u8 = if (look == .stream) try doc.decode(l.a, look.stream) else look.text();
            const table = try l.a.alloc(u8, (hival + 1) * 3);
            var c: [func.max_out]f64 = @splat(0);
            for (0..hival + 1) |i| {
                for (0..base.n) |k| {
                    const at = i * base.n + k;
                    const v: f64 = if (at < bytes.len) @as(f64, @floatFromInt(bytes[at])) / 255.0 else 0;
                    c[k] = if (base.kind == .lab) (if (k == 0) v * 100 else base.range[(k - 1) * 2] + v * (base.range[(k - 1) * 2 + 1] - base.range[(k - 1) * 2])) else v;
                }
                // Bytes of a table are whole levels, not cut-off fractions.
                const px = if ((base.kind == .gray or base.kind == .rgb) and base.tone == null) [3]u8{
                    if (i * base.n < bytes.len) bytes[i * base.n] else 0,
                    if (i * base.n + (base.n - 1) / 2 < bytes.len) bytes[i * base.n + (base.n - 1) / 2] else 0,
                    if (i * base.n + base.n - 1 < bytes.len) bytes[i * base.n + base.n - 1] else 0,
                } else base.toRgb(c[0..base.n]);
                table[i * 3 ..][0..3].* = px;
            }
            return try l.make(.{ .kind = .indexed, .n = 1, .base = base, .table = table });
        }
        if (pdf.eq(head, "Separation") or pdf.eq(head, "DeviceN")) {
            if (arr.len < 4) return null;
            const names = doc.item(arr, 1);
            const n: usize = if (names == .array) names.array.len else 1;
            if (n == 0 or n > func.max_out) return null;
            const base = (try l.load(arr[2], depth + 1)) orelse return null;
            if (base.kind == .pattern or base.kind == .indexed) return null;
            var s = Space{ .kind = .tint, .n = @intCast(n), .base = base };
            if (names == .name and pdf.eq(names.name, "None")) s.marks = false;
            if (names == .array) {
                var all_none = true;
                for (names.array) |nm| {
                    if (!doc.resolve(nm).isName("None")) all_none = false;
                }
                if (all_none) s.marks = false;
            }
            s.fun = try func.load(doc, l.a, arr[3], 0);
            if (s.fun) |f| {
                if (f.m != n or f.n < base.n) s.fun = null;
            }
            if (n == 1 and s.fun != null) {
                const ramp = try l.a.alloc(u8, 768);
                for (0..256) |i| {
                    const px = s.throughBase(&.{@as(f64, @floatFromInt(i)) / 255.0});
                    ramp[i * 3 ..][0..3].* = px;
                }
                s.ramp = ramp;
            }
            return try l.make(s);
        }
        if (pdf.eq(head, "Pattern")) {
            const base = try l.load(arr[1], depth + 1);
            return try l.make(.{ .kind = .pattern, .n = if (base) |b| b.n else 0, .base = base });
        }
        return named(head);
    }
};

/// Reads a colour space given by name or by array; memory from `a`.
pub fn load(doc: *pdf.Doc, a: Allocator, tones: ?*Tones, obj: Obj) Allocator.Error!?*const Space {
    var l = Loader{ .doc = doc, .a = a, .tones = tones };
    return l.load(obj, 0);
}

fn testProfile(a: Allocator, space_name: *const [4]u8, tags: []const struct { *const [4]u8, []const u8 }) ![]u8 {
    var d: std.ArrayList(u8) = .empty;
    try d.appendNTimes(a, 0, 132 + tags.len * 12);
    @memcpy(d.items[16..20], space_name);
    @memcpy(d.items[20..24], "XYZ ");
    std.mem.writeInt(u32, d.items[128..132], @intCast(tags.len), .big);
    for (tags, 0..) |t, i| {
        const e = 132 + i * 12;
        @memcpy(d.items[e..][0..4], t[0]);
        std.mem.writeInt(u32, d.items[e + 4 ..][0..4], @intCast(d.items.len), .big);
        std.mem.writeInt(u32, d.items[e + 8 ..][0..4], @intCast(t[1].len), .big);
        try d.appendSlice(a, t[1]);
    }
    return d.items;
}

fn testXyz(a: Allocator, v: [3]f64) ![]u8 {
    const out = try a.alloc(u8, 20);
    @memset(out, 0);
    @memcpy(out[0..4], "XYZ ");
    for (v, 0..) |x, i| std.mem.writeInt(i32, out[8 + i * 4 ..][0..4], @intFromFloat(@round(x * 65536)), .big);
    return out;
}

fn testPara(a: Allocator, form: u16, v: []const f64) ![]u8 {
    const out = try a.alloc(u8, 12 + v.len * 4);
    @memset(out, 0);
    @memcpy(out[0..4], "para");
    std.mem.writeInt(u16, out[8..10], form, .big);
    for (v, 0..) |x, i| std.mem.writeInt(i32, out[12 + i * 4 ..][0..4], @intFromFloat(@round(x * 65536)), .big);
    return out;
}

test "a profile of primaries and curves turns its colours into sRGB, and one that is sRGB turns nothing" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const srgb_curve = try testPara(a, 3, &.{ 2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045 });
    const plain = try testProfile(a, "RGB ", &.{
        .{ "rXYZ", try testXyz(a, .{ 0.4361, 0.2225, 0.0139 }) }, .{ "gXYZ", try testXyz(a, .{ 0.3851, 0.7169, 0.0971 }) },
        .{ "bXYZ", try testXyz(a, .{ 0.1431, 0.0606, 0.7141 }) }, .{ "rTRC", srgb_curve },
        .{ "gTRC", srgb_curve },                                  .{ "bTRC", srgb_curve },
    });
    try std.testing.expect((try Tone.of(a, plain, 3)) == null);
    // The primaries of a wide display: what mupdf draws for three colours of such a picture.
    const wide = try testProfile(a, "RGB ", &.{
        .{ "rXYZ", try testXyz(a, .{ 0.5151, 0.2412, -0.0011 }) }, .{ "gXYZ", try testXyz(a, .{ 0.292, 0.6922, 0.0419 }) },
        .{ "bXYZ", try testXyz(a, .{ 0.1571, 0.0666, 0.7841 }) },  .{ "rTRC", srgb_curve },
        .{ "gTRC", srgb_curve },                                   .{ "bTRC", srgb_curve },
    });
    const t = (try Tone.of(a, wide, 3)).?;
    try std.testing.expectEqual(@as(u32, 249 | 203 << 8 | 156 << 16), t.word(242 | 205 << 8 | 162 << 16));
    try std.testing.expectEqual(@as(u32, 87 | 112 << 8 | 219 << 16), t.word(92 | 111 << 8 | 212 << 16));
    try std.testing.expectEqual(@as(u32, 108 | 207 << 8 | 253 << 16), t.word(133 | 205 << 8 | 248 << 16));
    try std.testing.expectEqual(@as(u32, 0xffffff), t.word(0xffffff));
    try std.testing.expectEqual(@as(u32, 0xeeeeee), t.word(0xeeeeee));
    const sp = Space{ .kind = .rgb, .n = 3, .tone = t };
    try std.testing.expectEqual([3]u8{ 249, 203, 156 }, sp.toRgb(&.{ 242.0 / 255.0, 205.0 / 255.0, 162.0 / 255.0 }));
    // Clear pixels stay clear, the rest keep their alpha.
    var px = [_]u8{ 242, 205, 162, 255, 0, 0, 0, 0, 242, 205, 162, 255 };
    t.pixels(&px);
    try std.testing.expectEqualSlices(u8, &.{ 249, 203, 156, 255, 0, 0, 0, 0, 249, 203, 156, 255 }, &px);
    // A grey profile with a plain power for a curve; one with the sRGB curve changes nothing.
    var power: [14]u8 = @splat(0);
    @memcpy(power[0..4], "curv");
    power[11] = 1;
    power[12] = 1;
    power[13] = 0xcd;
    const grey = (try Tone.of(a, try testProfile(a, "GRAY", &.{.{ "kTRC", &power }}), 1)).?;
    try std.testing.expectEqual(@as(u8, 0), grey.grey[0]);
    try std.testing.expectEqual(@as(u8, 255), grey.grey[255]);
    try std.testing.expect(grey.grey[128] > 128 + 4);
    try std.testing.expect((try Tone.of(a, try testProfile(a, "GRAY", &.{.{ "kTRC", srgb_curve }}), 1)) == null);
    // Not a profile, a profile of tables, the wrong number of parts: left alone.
    try std.testing.expect((try Tone.of(a, "short", 3)) == null);
    try std.testing.expect((try Tone.of(a, wide, 1)) == null);
    try std.testing.expect((try Tone.of(a, wide, 4)) == null);
}

test "inks" {
    try std.testing.expectEqual(@as(u32, 0xffffff), inkWord(0, 0, 0, 0));
    // Black ink alone is not black, and all four at once are.
    try std.testing.expectEqual(@as(u32, 35 | 31 << 8 | 32 << 16), inkWord(0, 0, 0, 255));
    try std.testing.expectEqual(@as(u32, 0), inkWord(255, 255, 255, 255));
    try std.testing.expectEqual(@as(u32, 0 | 174 << 8 | 239 << 16), inkWord(255, 0, 0, 0));
    try std.testing.expectEqual(@as(u32, 236 | 0 << 8 | 140 << 16), inkWord(0, 255, 0, 0));
    try std.testing.expectEqual(@as(u32, 255 | 242 << 8 | 0 << 16), inkWord(0, 0, 255, 0));
    // Every full mixture is the grid's own corner, and a mixture between two steps lies between them.
    for (0..16) |corner| {
        const c = corner & 1;
        const m = (corner >> 1) & 1;
        const y = (corner >> 2) & 1;
        const k = corner >> 3;
        const o = (((k * 8 * 9 + y * 8) * 9 + m * 8) * 9 + c * 8) * 3;
        const want = @as(u32, ink_bytes[o]) | @as(u32, ink_bytes[o + 1]) << 8 | @as(u32, ink_bytes[o + 2]) << 16;
        try std.testing.expectEqual(want, inkWord(@intCast(c * 255), @intCast(m * 255), @intCast(y * 255), @intCast(k * 255)));
    }
    const mid = inkWord(0, 0, 0, 48);
    const lo = (1 * 9 * 9 * 9) * 3;
    const hi = (2 * 9 * 9 * 9) * 3;
    for (0..3) |part_at| {
        const v = (mid >> @intCast(part_at * 8)) & 255;
        try std.testing.expect(v <= ink_bytes[lo + part_at] and v >= ink_bytes[hi + part_at]);
    }
    const t = try std.testing.allocator.create(InkTable);
    defer std.testing.allocator.destroy(t);
    t.fill();
    var c: u32 = 0;
    while (c < 256) : (c += 5) {
        var m: u32 = 0;
        while (m < 256) : (m += 7) {
            for ([_]u32{ 0, 17, 255 }) |y| {
                for ([_]u32{ 0, 31, 200, 255 }) |k| try std.testing.expectEqual(inkWord(c, m, y, k), t.word(c, m, y, k));
            }
        }
    }
}

test "plain spaces" {
    try std.testing.expectEqual([3]u8{ 127, 127, 127 }, Space.gray.toRgb(&.{0.5}));
    try std.testing.expectEqual([3]u8{ 255, 0, 51 }, Space.rgb.toRgb(&.{ 1, -3, 0.2 }));
    const lab = Space{ .kind = .lab, .n = 3 };
    try std.testing.expectEqual([3]u8{ 255, 255, 255 }, lab.toRgb(&.{ 100, 0, 0 }));
    try std.testing.expectEqual([3]u8{ 0, 0, 0 }, lab.toRgb(&.{ 0, 0, 0 }));
}
