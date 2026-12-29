//! JBIG2: black and white pictures coded as regions drawn straight, by symbols placed like type, or by patterns.
const std = @import("std");
const ccitt = @import("ccitt.zig");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");

const Error = error{ Bad, OutOfMemory };

/// One byte a pixel, 1 for black.
const Bitmap = struct {
    w: u32 = 0,
    h: u32 = 0,
    px: []u8 = &.{},

    inline fn get(b: *const Bitmap, x: i64, y: i64) u32 {
        if (x < 0 or y < 0 or x >= b.w or y >= b.h) return 0;
        return b.px[@as(usize, @intCast(y)) * b.w + @as(usize, @intCast(x))];
    }

    inline fn row(b: *const Bitmap, y: usize) []u8 {
        return b.px[y * b.w ..][0..b.w];
    }
};

const Qe = struct { qe: u16, nmps: u8, nlps: u8, flip: u1 };

const qe_table = [47]Qe{
    .{ .qe = 0x5601, .nmps = 1, .nlps = 1, .flip = 1 },   .{ .qe = 0x3401, .nmps = 2, .nlps = 6, .flip = 0 },
    .{ .qe = 0x1801, .nmps = 3, .nlps = 9, .flip = 0 },   .{ .qe = 0x0AC1, .nmps = 4, .nlps = 12, .flip = 0 },
    .{ .qe = 0x0521, .nmps = 5, .nlps = 29, .flip = 0 },  .{ .qe = 0x0221, .nmps = 38, .nlps = 33, .flip = 0 },
    .{ .qe = 0x5601, .nmps = 7, .nlps = 6, .flip = 1 },   .{ .qe = 0x5401, .nmps = 8, .nlps = 14, .flip = 0 },
    .{ .qe = 0x4801, .nmps = 9, .nlps = 14, .flip = 0 },  .{ .qe = 0x3801, .nmps = 10, .nlps = 14, .flip = 0 },
    .{ .qe = 0x3001, .nmps = 11, .nlps = 17, .flip = 0 }, .{ .qe = 0x2401, .nmps = 12, .nlps = 18, .flip = 0 },
    .{ .qe = 0x1C01, .nmps = 13, .nlps = 20, .flip = 0 }, .{ .qe = 0x1601, .nmps = 29, .nlps = 21, .flip = 0 },
    .{ .qe = 0x5601, .nmps = 15, .nlps = 14, .flip = 1 }, .{ .qe = 0x5401, .nmps = 16, .nlps = 14, .flip = 0 },
    .{ .qe = 0x5101, .nmps = 17, .nlps = 15, .flip = 0 }, .{ .qe = 0x4801, .nmps = 18, .nlps = 16, .flip = 0 },
    .{ .qe = 0x3801, .nmps = 19, .nlps = 17, .flip = 0 }, .{ .qe = 0x3401, .nmps = 20, .nlps = 18, .flip = 0 },
    .{ .qe = 0x3001, .nmps = 21, .nlps = 19, .flip = 0 }, .{ .qe = 0x2801, .nmps = 22, .nlps = 19, .flip = 0 },
    .{ .qe = 0x2401, .nmps = 23, .nlps = 20, .flip = 0 }, .{ .qe = 0x2201, .nmps = 24, .nlps = 21, .flip = 0 },
    .{ .qe = 0x1C01, .nmps = 25, .nlps = 22, .flip = 0 }, .{ .qe = 0x1801, .nmps = 26, .nlps = 23, .flip = 0 },
    .{ .qe = 0x1601, .nmps = 27, .nlps = 24, .flip = 0 }, .{ .qe = 0x1401, .nmps = 28, .nlps = 25, .flip = 0 },
    .{ .qe = 0x1201, .nmps = 29, .nlps = 26, .flip = 0 }, .{ .qe = 0x1101, .nmps = 30, .nlps = 27, .flip = 0 },
    .{ .qe = 0x0AC1, .nmps = 31, .nlps = 28, .flip = 0 }, .{ .qe = 0x09C1, .nmps = 32, .nlps = 29, .flip = 0 },
    .{ .qe = 0x08A1, .nmps = 33, .nlps = 30, .flip = 0 }, .{ .qe = 0x0521, .nmps = 34, .nlps = 31, .flip = 0 },
    .{ .qe = 0x0441, .nmps = 35, .nlps = 32, .flip = 0 }, .{ .qe = 0x02A1, .nmps = 36, .nlps = 33, .flip = 0 },
    .{ .qe = 0x0221, .nmps = 37, .nlps = 34, .flip = 0 }, .{ .qe = 0x0141, .nmps = 38, .nlps = 35, .flip = 0 },
    .{ .qe = 0x0111, .nmps = 39, .nlps = 36, .flip = 0 }, .{ .qe = 0x0085, .nmps = 40, .nlps = 37, .flip = 0 },
    .{ .qe = 0x0049, .nmps = 41, .nlps = 38, .flip = 0 }, .{ .qe = 0x0025, .nmps = 42, .nlps = 39, .flip = 0 },
    .{ .qe = 0x0015, .nmps = 43, .nlps = 40, .flip = 0 }, .{ .qe = 0x0009, .nmps = 44, .nlps = 41, .flip = 0 },
    .{ .qe = 0x0005, .nmps = 45, .nlps = 42, .flip = 0 }, .{ .qe = 0x0001, .nmps = 45, .nlps = 43, .flip = 0 },
    .{ .qe = 0x5601, .nmps = 46, .nlps = 46, .flip = 0 },
};

/// The arithmetic decoder. A context is a byte: the state above the likelier bit.
/// The estimates alone, for every value a state byte can take.
const qe_only: [128]u16 = only: {
    var t: [128]u16 = @splat(0x5601);
    for (qe_table, 0..) |e, i| t[i] = e.qe;
    break :only t;
};

const Mq = struct {
    d: []const u8,
    bp: usize,
    c: u32 = 0,
    a: u32 = 0x8000,
    ct: u32 = 0,

    inline fn at(m: *const Mq, i: usize) u32 {
        return if (i < m.d.len) m.d[i] else 0xff;
    }

    fn init(d: []const u8, start: usize) Mq {
        var m = Mq{ .d = d, .bp = start };
        m.c = m.at(start) << 16;
        m.byteIn();
        m.c <<= 7;
        m.ct -= 7;
        return m;
    }

    fn byteIn(m: *Mq) void {
        if (m.at(m.bp) == 0xff) {
            if (m.at(m.bp + 1) > 0x8f) {
                m.c +%= 0xff00;
                m.ct = 8;
            } else {
                m.bp += 1;
                m.c +%= m.at(m.bp) << 9;
                m.ct = 7;
            }
        } else {
            m.bp += 1;
            m.c +%= m.at(m.bp) << 8;
            m.ct = 8;
        }
    }

    fn bit(m: *Mq, cx: *u8) u32 {
        const e = &qe_table[cx.* >> 1];
        const mps: u32 = cx.* & 1;
        const qe: u32 = e.qe;
        var d: u32 = undefined;
        var a = m.a - qe;
        if ((m.c >> 16) < qe) {
            if (a < qe) {
                d = mps;
                cx.* = e.nmps << 1 | @as(u8, @intCast(mps));
            } else {
                d = 1 ^ mps;
                cx.* = e.nlps << 1 | @as(u8, @intCast(if (e.flip == 1) d else mps));
            }
            a = qe;
        } else {
            m.c -= qe << 16;
            if (a & 0x8000 != 0) {
                m.a = a;
                return mps;
            }
            if (a < qe) {
                d = 1 ^ mps;
                cx.* = e.nlps << 1 | @as(u8, @intCast(if (e.flip == 1) d else mps));
            } else {
                d = mps;
                cx.* = e.nmps << 1 | @as(u8, @intCast(mps));
            }
        }
        while (true) {
            if (m.ct == 0) m.byteIn();
            a <<= 1;
            m.c <<= 1;
            m.ct -= 1;
            if (a & 0x8000 != 0) break;
        }
        m.a = a;
        return d;
    }

    /// A whole number, or nothing for the mark that ends a run of them.
    fn int(m: *Mq, cx: *[512]u8) ?i32 {
        var prev: u32 = 1;
        const step = struct {
            inline fn f(mq: *Mq, c: *[512]u8, p: *u32) u32 {
                const b = mq.bit(&c[p.*]);
                p.* = if (p.* < 256) p.* << 1 | b else ((p.* << 1 | b) & 511) | 256;
                return b;
            }
        }.f;
        const sign = step(m, cx, &prev);
        var bits: u32 = 32;
        var base: i64 = 4436;
        if (step(m, cx, &prev) == 0) {
            bits = 2;
            base = 0;
        } else if (step(m, cx, &prev) == 0) {
            bits = 4;
            base = 4;
        } else if (step(m, cx, &prev) == 0) {
            bits = 6;
            base = 20;
        } else if (step(m, cx, &prev) == 0) {
            bits = 8;
            base = 84;
        } else if (step(m, cx, &prev) == 0) {
            bits = 12;
            base = 340;
        }
        var v: i64 = 0;
        for (0..bits) |_| v = v << 1 | step(m, cx, &prev);
        v += base;
        if (sign == 0) return @intCast(@min(v, std.math.maxInt(i32)));
        if (v > 0) return @intCast(-@min(v, std.math.maxInt(i32)));
        return null;
    }

    fn id(m: *Mq, cx: []u8, len: u5) u32 {
        var prev: u32 = 1;
        for (0..len) |_| prev = prev << 1 | m.bit(&cx[prev]);
        return prev - (@as(u32, 1) << len);
    }
};

const Reader = struct {
    d: []const u8,
    pos: usize = 0,

    fn bits(r: *Reader, n: u32) Error!u32 {
        var v: u32 = 0;
        for (0..n) |_| {
            if (r.pos >= r.d.len * 8) return error.Bad;
            v = v << 1 | ((r.d[r.pos >> 3] >> @intCast(7 - (r.pos & 7))) & 1);
            r.pos += 1;
        }
        return v;
    }

    fn alignByte(r: *Reader) void {
        r.pos = (r.pos + 7) & ~@as(usize, 7);
    }

    fn at(r: *const Reader) usize {
        return r.pos >> 3;
    }
};

const Line = struct { i32, i32, i32, enum { up, down, oob } };

const Huff = struct {
    lines: []const Line = &.{},
    codes: []const u32 = &.{},

    fn build(a: Allocator, lines: []const Line) Error!Huff {
        const codes = try a.alloc(u32, lines.len);
        var counts: [34]u32 = @splat(0);
        for (lines) |l| {
            if (l[0] < 0 or l[0] > 32) return error.Bad;
            counts[@intCast(l[0])] += 1;
        }
        counts[0] = 0;
        var first: u64 = 0;
        for (1..33) |len| {
            first = (first + counts[len - 1]) << 1;
            var cur = first;
            for (lines, 0..) |l, i| {
                if (l[0] == len) {
                    codes[i] = @truncate(cur);
                    cur += 1;
                }
            }
        }
        return .{ .lines = lines, .codes = codes };
    }

    /// A value, or nothing for the mark that ends a run of them.
    fn get(t: *const Huff, r: *Reader) Error!?i32 {
        var code: u32 = 0;
        var len: i32 = 0;
        while (len < 32) {
            code = code << 1 | try r.bits(1);
            len += 1;
            for (t.lines, t.codes) |l, c| {
                if (l[0] != len or c != code) continue;
                if (l[3] == .oob) return null;
                const extra: i64 = try r.bits(@intCast(l[1]));
                const v: i64 = if (l[3] == .down) @as(i64, l[2]) - extra else @as(i64, l[2]) + extra;
                return @intCast(std.math.clamp(v, std.math.minInt(i32), std.math.maxInt(i32)));
            }
        }
        return error.Bad;
    }
};

const standard = [15][]const Line{
    // B.1
    &.{ .{ 1, 4, 0, .up }, .{ 2, 8, 16, .up }, .{ 3, 16, 272, .up }, .{ 3, 32, 65808, .up } },
    // B.2
    &.{ .{ 1, 0, 0, .up }, .{ 2, 0, 1, .up }, .{ 3, 0, 2, .up }, .{ 4, 3, 3, .up }, .{ 5, 6, 11, .up }, .{ 6, 32, 75, .up }, .{ 6, 0, 0, .oob } },
    // B.3
    &.{ .{ 8, 8, -256, .up }, .{ 1, 0, 0, .up }, .{ 2, 0, 1, .up }, .{ 3, 0, 2, .up }, .{ 4, 3, 3, .up }, .{ 5, 6, 11, .up }, .{ 8, 32, -257, .down }, .{ 7, 32, 75, .up }, .{ 6, 0, 0, .oob } },
    // B.4
    &.{ .{ 1, 0, 1, .up }, .{ 2, 0, 2, .up }, .{ 3, 0, 3, .up }, .{ 4, 3, 4, .up }, .{ 5, 6, 12, .up }, .{ 5, 32, 76, .up } },
    // B.5
    &.{ .{ 7, 8, -255, .up }, .{ 1, 0, 1, .up }, .{ 2, 0, 2, .up }, .{ 3, 0, 3, .up }, .{ 4, 3, 4, .up }, .{ 5, 6, 12, .up }, .{ 7, 32, -256, .down }, .{ 6, 32, 76, .up } },
    // B.6
    &.{ .{ 5, 10, -2048, .up }, .{ 4, 9, -1024, .up }, .{ 4, 8, -512, .up }, .{ 4, 7, -256, .up }, .{ 5, 6, -128, .up }, .{ 5, 5, -64, .up }, .{ 4, 5, -32, .up }, .{ 2, 7, 0, .up }, .{ 3, 7, 128, .up }, .{ 3, 8, 256, .up }, .{ 4, 9, 512, .up }, .{ 4, 10, 1024, .up }, .{ 6, 32, -2049, .down }, .{ 6, 32, 2048, .up } },
    // B.7
    &.{ .{ 4, 9, -1024, .up }, .{ 3, 8, -512, .up }, .{ 4, 7, -256, .up }, .{ 5, 6, -128, .up }, .{ 5, 5, -64, .up }, .{ 4, 5, -32, .up }, .{ 4, 5, 0, .up }, .{ 5, 5, 32, .up }, .{ 5, 6, 64, .up }, .{ 4, 7, 128, .up }, .{ 3, 8, 256, .up }, .{ 3, 9, 512, .up }, .{ 3, 10, 1024, .up }, .{ 5, 32, -1025, .down }, .{ 5, 32, 2048, .up } },
    // B.8
    &.{ .{ 8, 3, -15, .up }, .{ 9, 1, -7, .up }, .{ 8, 1, -5, .up }, .{ 9, 0, -3, .up }, .{ 7, 0, -2, .up }, .{ 4, 0, -1, .up }, .{ 2, 1, 0, .up }, .{ 5, 0, 2, .up }, .{ 6, 0, 3, .up }, .{ 3, 4, 4, .up }, .{ 6, 1, 20, .up }, .{ 4, 4, 22, .up }, .{ 4, 5, 38, .up }, .{ 5, 6, 70, .up }, .{ 5, 7, 134, .up }, .{ 6, 7, 262, .up }, .{ 7, 8, 390, .up }, .{ 6, 10, 646, .up }, .{ 9, 32, -16, .down }, .{ 9, 32, 1670, .up }, .{ 2, 0, 0, .oob } },
    // B.9
    &.{ .{ 8, 4, -31, .up }, .{ 9, 2, -15, .up }, .{ 8, 2, -11, .up }, .{ 9, 1, -7, .up }, .{ 7, 1, -5, .up }, .{ 4, 1, -3, .up }, .{ 3, 1, -1, .up }, .{ 3, 1, 1, .up }, .{ 5, 1, 3, .up }, .{ 6, 1, 5, .up }, .{ 3, 5, 7, .up }, .{ 6, 2, 39, .up }, .{ 4, 5, 43, .up }, .{ 4, 6, 75, .up }, .{ 5, 7, 139, .up }, .{ 5, 8, 267, .up }, .{ 6, 8, 523, .up }, .{ 7, 9, 779, .up }, .{ 6, 11, 1291, .up }, .{ 9, 32, -32, .down }, .{ 9, 32, 3339, .up }, .{ 2, 0, 0, .oob } },
    // B.10
    &.{ .{ 7, 4, -21, .up }, .{ 8, 0, -5, .up }, .{ 7, 0, -4, .up }, .{ 5, 0, -3, .up }, .{ 2, 2, -2, .up }, .{ 5, 0, 2, .up }, .{ 6, 0, 3, .up }, .{ 7, 0, 4, .up }, .{ 8, 0, 5, .up }, .{ 2, 6, 6, .up }, .{ 5, 5, 70, .up }, .{ 6, 5, 102, .up }, .{ 6, 6, 134, .up }, .{ 6, 7, 198, .up }, .{ 6, 8, 326, .up }, .{ 6, 9, 582, .up }, .{ 6, 10, 1094, .up }, .{ 7, 11, 2118, .up }, .{ 8, 32, -22, .down }, .{ 8, 32, 4166, .up }, .{ 2, 0, 0, .oob } },
    // B.11
    &.{ .{ 1, 0, 1, .up }, .{ 2, 1, 2, .up }, .{ 4, 0, 4, .up }, .{ 4, 1, 5, .up }, .{ 5, 1, 7, .up }, .{ 5, 2, 9, .up }, .{ 6, 2, 13, .up }, .{ 7, 2, 17, .up }, .{ 7, 3, 21, .up }, .{ 7, 4, 29, .up }, .{ 7, 5, 45, .up }, .{ 7, 6, 77, .up }, .{ 7, 32, 141, .up } },
    // B.12
    &.{ .{ 1, 0, 1, .up }, .{ 2, 0, 2, .up }, .{ 3, 1, 3, .up }, .{ 5, 0, 5, .up }, .{ 5, 1, 6, .up }, .{ 6, 1, 8, .up }, .{ 7, 0, 10, .up }, .{ 7, 1, 11, .up }, .{ 7, 2, 13, .up }, .{ 7, 3, 17, .up }, .{ 7, 4, 25, .up }, .{ 8, 5, 41, .up }, .{ 8, 32, 73, .up } },
    // B.13
    &.{ .{ 1, 0, 1, .up }, .{ 3, 0, 2, .up }, .{ 4, 0, 3, .up }, .{ 5, 0, 4, .up }, .{ 4, 1, 5, .up }, .{ 3, 3, 7, .up }, .{ 6, 1, 15, .up }, .{ 6, 2, 17, .up }, .{ 6, 3, 21, .up }, .{ 6, 4, 29, .up }, .{ 6, 5, 45, .up }, .{ 7, 6, 77, .up }, .{ 7, 32, 141, .up } },
    // B.14
    &.{ .{ 3, 0, -2, .up }, .{ 3, 0, -1, .up }, .{ 1, 0, 0, .up }, .{ 3, 0, 1, .up }, .{ 3, 0, 2, .up } },
    // B.15
    &.{ .{ 7, 4, -24, .up }, .{ 6, 2, -8, .up }, .{ 5, 1, -4, .up }, .{ 4, 0, -2, .up }, .{ 3, 0, -1, .up }, .{ 1, 0, 0, .up }, .{ 3, 0, 1, .up }, .{ 4, 0, 2, .up }, .{ 5, 1, 3, .up }, .{ 6, 2, 5, .up }, .{ 7, 4, 9, .up }, .{ 7, 32, -25, .down }, .{ 7, 32, 25, .up } },
};

fn std_table(a: Allocator, n: usize) Error!Huff {
    return Huff.build(a, standard[n - 1]);
}

const Generic = struct {
    template: u2 = 0,
    at: [8]i8 = .{ 3, -1, -3, -1, 2, -2, -2, -2 },
    typical: bool = false,
    skip: ?*const Bitmap = null,
};

const Offset = struct { x: i8, y: i8 };

fn offsets(g: *const Generic, out: *[16]Offset) usize {
    const A = struct {
        fn f(gg: *const Generic, i: usize) Offset {
            return .{ .x = gg.at[i * 2], .y = gg.at[i * 2 + 1] };
        }
    }.f;
    const list: []const Offset = switch (g.template) {
        0 => &.{ .{ .x = -1, .y = 0 }, .{ .x = -2, .y = 0 }, .{ .x = -3, .y = 0 }, .{ .x = -4, .y = 0 }, A(g, 0), .{ .x = 2, .y = -1 }, .{ .x = 1, .y = -1 }, .{ .x = 0, .y = -1 }, .{ .x = -1, .y = -1 }, .{ .x = -2, .y = -1 }, A(g, 1), A(g, 2), .{ .x = 1, .y = -2 }, .{ .x = 0, .y = -2 }, .{ .x = -1, .y = -2 }, A(g, 3) },
        1 => &.{ .{ .x = -1, .y = 0 }, .{ .x = -2, .y = 0 }, .{ .x = -3, .y = 0 }, A(g, 0), .{ .x = 2, .y = -1 }, .{ .x = 1, .y = -1 }, .{ .x = 0, .y = -1 }, .{ .x = -1, .y = -1 }, .{ .x = -2, .y = -1 }, .{ .x = 2, .y = -2 }, .{ .x = 1, .y = -2 }, .{ .x = 0, .y = -2 }, .{ .x = -1, .y = -2 } },
        2 => &.{ .{ .x = -1, .y = 0 }, .{ .x = -2, .y = 0 }, A(g, 0), .{ .x = 1, .y = -1 }, .{ .x = 0, .y = -1 }, .{ .x = -1, .y = -1 }, .{ .x = -2, .y = -1 }, .{ .x = 1, .y = -2 }, .{ .x = 0, .y = -2 }, .{ .x = -1, .y = -2 } },
        3 => &.{ .{ .x = -1, .y = 0 }, .{ .x = -2, .y = 0 }, .{ .x = -3, .y = 0 }, .{ .x = -4, .y = 0 }, A(g, 0), .{ .x = 1, .y = -1 }, .{ .x = 0, .y = -1 }, .{ .x = -1, .y = -1 }, .{ .x = -2, .y = -1 }, .{ .x = -3, .y = -1 } },
    };
    @memcpy(out[0..list.len], list);
    return list.len;
}

fn contextBits(template: u2) u5 {
    return switch (template) {
        0 => 16,
        1 => 13,
        else => 10,
    };
}

fn generic(m: *Mq, cx: []u8, b: *Bitmap, g: Generic) void {
    var offs: [16]Offset = undefined;
    const n = offsets(&g, &offs);
    const typical_cx: usize = switch (g.template) {
        0 => 0x9B25,
        1 => 0x0795,
        2 => 0x00E5,
        3 => 0x0195,
    };
    const fast = g.template == 0 and g.skip == null and std.mem.eql(i8, &g.at, &.{ 3, -1, -3, -1, 2, -2, -2, -2 });
    var same = false;
    const w: usize = b.w;
    for (0..b.h) |y| {
        const row = b.row(y);
        if (g.typical) {
            if (m.bit(&cx[typical_cx]) == 1) same = !same;
            if (same) {
                if (y > 0) @memcpy(row, b.row(y - 1)) else @memset(row, 0);
                continue;
            }
        }
        if (fast and w >= 4 and y >= 2 and cx.len >= 1 << 16) {
            // The common case with nothing to test for: the two rows above exist, the decoder's two words stay
            // in registers, and a bit that is the likely one costs a subtraction and a compare.
            const table: *[1 << 16]u8 = cx[0 .. 1 << 16];
            const up1 = b.row(y - 1);
            const up2 = b.row(y - 2);
            var w0: u16 = 0;
            var w1: u16 = @as(u16, up1[0]) << 3 | @as(u16, up1[1]) << 2 | @as(u16, up1[2]) << 1 | up1[3];
            var w2: u16 = @as(u16, up2[0]) << 2 | @as(u16, up2[1]) << 1 | up2[2];
            var a = m.a;
            var c = m.c;
            const main = w - 4;
            for (row[0..main], up1[4..][0..main], up2[3..][0..main]) |*o, a1, a2| {
                const slot = &table[w2 << 11 | w1 << 4 | w0];
                const state = slot.*;
                const qe: u32 = qe_only[state >> 1];
                const na = a -% qe;
                var v: u16 = undefined;
                if ((c >> 16) >= qe and na & 0x8000 != 0) {
                    c -%= qe << 16;
                    a = na;
                    v = state & 1;
                } else {
                    m.a = a;
                    m.c = c;
                    v = @intCast(m.bit(slot));
                    a = m.a;
                    c = m.c;
                }
                o.* = @intCast(v);
                w0 = (w0 << 1 | v) & 0xf;
                w1 = (w1 << 1 | a1) & 0x7f;
                w2 = (w2 << 1 | a2) & 0x1f;
            }
            m.a = a;
            m.c = c;
            for (main..w) |x| {
                const v: u16 = @intCast(m.bit(&table[w2 << 11 | w1 << 4 | w0]));
                row[x] = @intCast(v);
                w0 = (w0 << 1 | v) & 0xf;
                w1 = (w1 << 1) & 0x7f;
                w2 = (w2 << 1 | (if (x + 3 < w) up2[x + 3] else 0)) & 0x1f;
            }
            continue;
        }
        if (fast and w >= 4) {
            const none: []const u8 = &.{};
            const up1: []const u8 = if (y >= 1) b.row(y - 1) else none;
            const up2: []const u8 = if (y >= 2) b.row(y - 2) else none;
            var w0: u32 = 0;
            var w1: u32 = 0;
            var w2: u32 = 0;
            if (up1.len != 0) w1 = @as(u32, up1[0]) << 3 | @as(u32, up1[1]) << 2 | @as(u32, up1[2]) << 1 | up1[3];
            if (up2.len != 0) w2 = @as(u32, up2[0]) << 2 | @as(u32, up2[1]) << 1 | up2[2];
            for (0..w) |x| {
                const v = m.bit(&cx[w2 << 11 | w1 << 4 | w0]);
                row[x] = @intCast(v);
                w0 = (w0 << 1 | v) & 0xf;
                w1 = (w1 << 1 | (if (up1.len != 0 and x + 4 < w) up1[x + 4] else 0)) & 0x7f;
                w2 = (w2 << 1 | (if (up2.len != 0 and x + 3 < w) up2[x + 3] else 0)) & 0x1f;
            }
            continue;
        }
        for (0..w) |x| {
            if (g.skip) |sk| {
                if (sk.get(@intCast(x), @intCast(y)) != 0) {
                    row[x] = 0;
                    continue;
                }
            }
            var c: u32 = 0;
            for (offs[0..n], 0..) |o, i| c |= b.get(@as(i64, @intCast(x)) + o.x, @as(i64, @intCast(y)) + o.y) << @intCast(i);
            row[x] = @intCast(m.bit(&cx[c]));
        }
    }
}

const Refine = struct {
    template: u1 = 0,
    at: [4]i8 = .{ -1, -1, -1, -1 },
    typical: bool = false,
    dx: i32 = 0,
    dy: i32 = 0,
};

fn refine(m: *Mq, cx: []u8, b: *Bitmap, ref: *const Bitmap, r: Refine) void {
    var same = false;
    for (0..b.h) |yu| {
        const y: i64 = @intCast(yu);
        if (r.typical) {
            if (m.bit(&cx[if (r.template == 0) 0x100 else 0x40]) == 1) same = !same;
        }
        for (0..b.w) |xu| {
            const x: i64 = @intCast(xu);
            const rx = x - r.dx;
            const ry = y - r.dy;
            if (same) {
                const mid = ref.get(rx, ry);
                var all = true;
                var j: i64 = -1;
                while (j <= 1) : (j += 1) {
                    var i: i64 = -1;
                    while (i <= 1) : (i += 1) {
                        if (ref.get(rx + i, ry + j) != mid) all = false;
                    }
                }
                if (all) {
                    b.px[yu * b.w + xu] = @intCast(mid);
                    continue;
                }
            }
            var c: u32 = 0;
            if (r.template == 0) {
                c = b.get(x - 1, y) | b.get(x + 1, y - 1) << 1 | b.get(x, y - 1) << 2 | b.get(x + r.at[0], y + r.at[1]) << 3;
                c |= ref.get(rx + 1, ry + 1) << 4 | ref.get(rx, ry + 1) << 5 | ref.get(rx - 1, ry + 1) << 6;
                c |= ref.get(rx + 1, ry) << 7 | ref.get(rx, ry) << 8 | ref.get(rx - 1, ry) << 9;
                c |= ref.get(rx + 1, ry - 1) << 10 | ref.get(rx, ry - 1) << 11 | ref.get(rx + r.at[2], ry + r.at[3]) << 12;
            } else {
                c = b.get(x - 1, y) | b.get(x + 1, y - 1) << 1 | b.get(x, y - 1) << 2 | b.get(x - 1, y - 1) << 3;
                c |= ref.get(rx + 1, ry + 1) << 4 | ref.get(rx, ry + 1) << 5;
                c |= ref.get(rx + 1, ry) << 6 | ref.get(rx, ry) << 7 | ref.get(rx - 1, ry) << 8;
                c |= ref.get(rx, ry - 1) << 9;
            }
            b.px[yu * b.w + xu] = @intCast(m.bit(&cx[c]));
        }
    }
}

fn compose(dst: *Bitmap, src: *const Bitmap, x: i64, y: i64, op: u32) void {
    for (0..src.h) |sy| {
        const dy = y + @as(i64, @intCast(sy));
        if (dy < 0 or dy >= dst.h) continue;
        const from: i64 = @max(0, -x);
        const to: i64 = @min(@as(i64, src.w), @as(i64, dst.w) - x);
        if (from >= to) continue;
        const s = src.row(sy)[@intCast(from)..@intCast(to)];
        const d = dst.row(@intCast(dy))[@intCast(x + from)..@intCast(x + to)];
        switch (op) {
            0 => for (d, s) |*o, v| {
                o.* |= v;
            },
            1 => for (d, s) |*o, v| {
                o.* &= v;
            },
            2 => for (d, s) |*o, v| {
                o.* ^= v;
            },
            3 => for (d, s) |*o, v| {
                o.* = 1 ^ (o.* ^ v);
            },
            else => @memcpy(d, s),
        }
    }
}

const IntCx = [512]u8;

/// The contexts a run of placed symbols is decoded with.
const TextCx = struct {
    dt: IntCx = @splat(0),
    fs: IntCx = @splat(0),
    ds: IntCx = @splat(0),
    it: IntCx = @splat(0),
    ri: IntCx = @splat(0),
    rdw: IntCx = @splat(0),
    rdh: IntCx = @splat(0),
    rdx: IntCx = @splat(0),
    rdy: IntCx = @splat(0),
    id: []u8 = &.{},
};

const Text = struct {
    huff: bool = false,
    refine: bool = false,
    instances: u32 = 0,
    log_strips: u5 = 0,
    corner: u2 = 1,
    transposed: bool = false,
    op: u32 = 0,
    ds_offset: i32 = 0,
    r_template: u1 = 0,
    r_at: [4]i8 = .{ -1, -1, -1, -1 },
    code_len: u5 = 0,
    fs: Huff = .{},
    ds: Huff = .{},
    dt: Huff = .{},
    rdw: Huff = .{},
    rdh: Huff = .{},
    rdx: Huff = .{},
    rdy: Huff = .{},
    rsize: Huff = .{},
    /// The codes of the symbols; none when each is spelled with `code_len` bits.
    ids: ?Huff = null,
};

const Seg = struct {
    number: u32,
    syms: []const Bitmap = &.{},
    is_dict: bool = false,
    table: ?Huff = null,
    picture: ?Bitmap = null,
    gb: []u8 = &.{},
    gr: []u8 = &.{},
};

const Decoder = struct {
    a: Allocator,
    page: Bitmap = .{},
    started: bool = false,
    page_h_known: bool = true,
    page_default: u8 = 0,
    segs: std.ArrayList(Seg) = .empty,
    budget: u64 = 1 << 28,
    want_w: u32,
    want_h: u32,

    fn bitmap(dc: *Decoder, w: u64, h: u64) Error!Bitmap {
        if (w > 1 << 20 or h > 1 << 20) return error.Bad;
        const n = w * h;
        if (n > dc.budget) return error.Bad;
        dc.budget -= n;
        const px = try bulk.alloc(dc.a, u8, @intCast(n));
        @memset(px, 0);
        return .{ .w = @intCast(w), .h = @intCast(h), .px = px };
    }

    fn find(dc: *Decoder, number: u32) ?*Seg {
        for (dc.segs.items) |*s| {
            if (s.number == number) return s;
        }
        return null;
    }

    fn startPage(dc: *Decoder, w: u32, h: u32) Error!void {
        dc.page = try dc.bitmap(w, h);
        @memset(dc.page.px, dc.page_default);
        dc.started = true;
    }

    fn grow(dc: *Decoder, h: u64) Error!void {
        if (h <= dc.page.h) return;
        const old = dc.page;
        dc.page = try dc.bitmap(old.w, h);
        @memset(dc.page.px, dc.page_default);
        @memcpy(dc.page.px[0..old.px.len], old.px);
    }

    /// Puts a decoded region on the page.
    fn place(dc: *Decoder, b: *const Bitmap, x: u32, y: u32, op: u32) Error!void {
        if (!dc.started) try dc.startPage(dc.want_w, dc.want_h);
        if (!dc.page_h_known) try dc.grow(@as(u64, y) + b.h);
        compose(&dc.page, b, x, y, op);
    }

    fn mmr(dc: *Decoder, d: []const u8, b: *Bitmap, used: *usize) Error!void {
        const rows = try ccitt.decodeCounting(dc.a, d, .{ .k = -1, .columns = b.w, .black_is_1 = true }, b.h, used);
        const stride = (b.w + 7) / 8;
        for (0..b.h) |y| {
            const line = rows[y * stride ..][0..stride];
            for (b.row(y), 0..) |*o, x| o.* = (line[x >> 3] >> @intCast(7 - (x & 7))) & 1;
        }
    }

    /// Symbols set down in rows, as type is.
    fn text(dc: *Decoder, t: *const Text, syms: []const Bitmap, out: *Bitmap, m: ?*Mq, cx: *TextCx, gr: []u8, r: *Reader) Error!void {
        const strips: i32 = @as(i32, 1) << t.log_strips;
        const num = struct {
            fn f(tt: *const Text, mq: ?*Mq, c: *IntCx, h: *const Huff, rd: *Reader) Error!?i32 {
                if (tt.huff) return h.get(rd);
                return mq.?.int(c);
            }
        }.f;
        var strip_t: i64 = -@as(i64, (try num(t, m, &cx.dt, &t.dt, r)) orelse return error.Bad) * strips;
        var first_s: i64 = 0;
        var done: u32 = 0;
        while (done < t.instances) {
            strip_t += @as(i64, (try num(t, m, &cx.dt, &t.dt, r)) orelse return error.Bad) * strips;
            first_s += (try num(t, m, &cx.fs, &t.fs, r)) orelse return error.Bad;
            var cur_s = first_s;
            var first = true;
            while (true) {
                if (!first) {
                    const ds = (try num(t, m, &cx.ds, &t.ds, r)) orelse break;
                    cur_s += @as(i64, ds) + t.ds_offset;
                }
                first = false;
                if (done >= t.instances) break;
                var cur_t: i64 = 0;
                if (strips > 1) cur_t = if (t.huff) try r.bits(t.log_strips) else (m.?.int(&cx.it) orelse return error.Bad);
                const ti = strip_t + cur_t;
                var sid: u32 = 0;
                if (t.huff) {
                    if (t.ids) |*codes| {
                        const v = (try codes.get(r)) orelse return error.Bad;
                        sid = @intCast(@max(v, 0));
                    } else sid = try r.bits(t.code_len);
                } else sid = m.?.id(cx.id, t.code_len);
                if (sid >= syms.len) return error.Bad;
                var glyph = syms[sid];
                var refined = false;
                if (t.refine) refined = (if (t.huff) try r.bits(1) else @as(u32, @intCast((m.?.int(&cx.ri) orelse return error.Bad) & 1))) != 0;
                if (refined) {
                    const rdw: i64 = (try num(t, m, &cx.rdw, &t.rdw, r)) orelse return error.Bad;
                    const rdh: i64 = (try num(t, m, &cx.rdh, &t.rdh, r)) orelse return error.Bad;
                    const rdx: i64 = (try num(t, m, &cx.rdx, &t.rdx, r)) orelse return error.Bad;
                    const rdy: i64 = (try num(t, m, &cx.rdy, &t.rdy, r)) orelse return error.Bad;
                    const gw = @as(i64, glyph.w) + rdw;
                    const gh = @as(i64, glyph.h) + rdh;
                    if (gw < 0 or gh < 0) return error.Bad;
                    var fresh = try dc.bitmap(@intCast(gw), @intCast(gh));
                    const opts = Refine{ .template = t.r_template, .at = t.r_at, .dx = @intCast(std.math.clamp(@divFloor(rdw, 2) + rdx, -1 << 20, 1 << 20)), .dy = @intCast(std.math.clamp(@divFloor(rdh, 2) + rdy, -1 << 20, 1 << 20)) };
                    if (t.huff) {
                        const size = (try t.rsize.get(r)) orelse return error.Bad;
                        r.alignByte();
                        var own = Mq.init(r.d, r.at());
                        refine(&own, gr, &fresh, &glyph, opts);
                        r.pos += @as(usize, @intCast(@max(size, 0))) * 8;
                    } else refine(m.?, gr, &fresh, &glyph, opts);
                    glyph = fresh;
                }
                const gw: i64 = glyph.w;
                const gh: i64 = glyph.h;
                if (!t.transposed and t.corner >= 2) cur_s += gw - 1;
                if (t.transposed and t.corner & 1 == 0) cur_s += gh - 1;
                const right = t.corner >= 2;
                const bottom = t.corner & 1 == 0;
                var x: i64 = if (t.transposed) ti else cur_s;
                var y: i64 = if (t.transposed) cur_s else ti;
                if (right) x -= gw - 1;
                if (bottom) y -= gh - 1;
                compose(out, &glyph, x, y, t.op);
                if (!t.transposed and t.corner < 2) cur_s += gw - 1;
                if (t.transposed and t.corner & 1 == 1) cur_s += gh - 1;
                done += 1;
            }
        }
    }

    fn be32(d: []const u8, at: usize) Error!u32 {
        if (at + 4 > d.len) return error.Bad;
        return std.mem.readInt(u32, d[at..][0..4], .big);
    }

    fn be16(d: []const u8, at: usize) Error!u32 {
        if (at + 2 > d.len) return error.Bad;
        return std.mem.readInt(u16, d[at..][0..2], .big);
    }

    fn codeLen(n: usize) u5 {
        var len: u5 = 0;
        while ((@as(usize, 1) << len) < n) len += 1;
        return len;
    }

    const Tables = struct {
        own: []const Huff,
        next: usize = 0,

        fn take(t: *Tables) Error!Huff {
            if (t.next >= t.own.len) return error.Bad;
            t.next += 1;
            return t.own[t.next - 1];
        }
    };

    fn symbols(dc: *Decoder, d: []const u8, in: []const Bitmap, tables: *Tables, kept: ?*const Seg, seg: *Seg) Error!void {
        const a = dc.a;
        const flags = try be16(d, 0);
        const huff = flags & 1 != 0;
        const agg = flags & 2 != 0;
        const template: u2 = @intCast((flags >> 10) & 3);
        const r_template: u1 = @intCast((flags >> 12) & 1);
        var pos: usize = 2;
        var g = Generic{ .template = template };
        if (!huff) {
            const n: usize = if (template == 0) 8 else 2;
            if (pos + n > d.len) return error.Bad;
            if (template != 0) g.at = .{ if (template == 1) 3 else 2, -1, 0, 0, 0, 0, 0, 0 };
            for (0..n) |i| g.at[i] = @bitCast(d[pos + i]);
            pos += n;
        }
        var r_at: [4]i8 = .{ -1, -1, -1, -1 };
        if (agg and r_template == 0) {
            if (pos + 4 > d.len) return error.Bad;
            for (0..4) |i| r_at[i] = @bitCast(d[pos + i]);
            pos += 4;
        }
        const n_export = try be32(d, pos);
        const n_new = try be32(d, pos + 4);
        pos += 8;
        if (n_new > 1 << 20 or n_export > (1 << 20) + in.len) return error.Bad;
        var dh_t = Huff{};
        var dw_t = Huff{};
        var size_t = Huff{};
        var agg_t = Huff{};
        if (huff) {
            dh_t = switch ((flags >> 2) & 3) {
                0 => try std_table(a, 4),
                1 => try std_table(a, 5),
                3 => try tables.take(),
                else => return error.Bad,
            };
            dw_t = switch ((flags >> 4) & 3) {
                0 => try std_table(a, 2),
                1 => try std_table(a, 3),
                3 => try tables.take(),
                else => return error.Bad,
            };
            size_t = if ((flags >> 6) & 1 == 0) try std_table(a, 1) else try tables.take();
            agg_t = if ((flags >> 7) & 1 == 0) try std_table(a, 1) else try tables.take();
        }
        var gb: []u8 = &.{};
        var gr: []u8 = &.{};
        if (!huff) {
            gb = try a.alloc(u8, @as(usize, 1) << contextBits(template));
            @memset(gb, 0);
        }
        if (agg) {
            gr = try a.alloc(u8, @as(usize, 1) << (if (r_template == 0) @as(u5, 13) else 10));
            @memset(gr, 0);
        }
        if (flags & 0x100 != 0) {
            const k = kept orelse return error.Bad;
            if (gb.len != 0 and k.gb.len == gb.len) @memcpy(gb, k.gb);
            if (gr.len != 0 and k.gr.len == gr.len) @memcpy(gr, k.gr);
        }
        var m = Mq.init(d, pos);
        var r = Reader{ .d = d, .pos = pos * 8 };
        var dh_cx: IntCx = @splat(0);
        var dw_cx: IntCx = @splat(0);
        var ex_cx: IntCx = @splat(0);
        var ai_cx: IntCx = @splat(0);
        const total = in.len + n_new;
        const code_len: u5 = if (huff) @max(codeLen(total), 1) else codeLen(total);
        var tcx = TextCx{};
        tcx.id = try a.alloc(u8, @as(usize, 1) << code_len);
        @memset(tcx.id, 0);
        var t = Text{ .huff = huff, .refine = true, .r_template = r_template, .r_at = r_at, .code_len = code_len };
        if (huff and agg) {
            t.fs = try std_table(a, 6);
            t.ds = try std_table(a, 8);
            t.dt = try std_table(a, 11);
            t.rdw = try std_table(a, 15);
            t.rdh = t.rdw;
            t.rdx = t.rdw;
            t.rdy = t.rdw;
            t.rsize = try std_table(a, 1);
        }
        const all = try a.alloc(Bitmap, total);
        @memcpy(all[0..in.len], in);
        const widths = try a.alloc(u32, n_new);
        var made: usize = 0;
        var height: i64 = 0;
        while (made < n_new) {
            const dh = (if (huff) try dh_t.get(&r) else m.int(&dh_cx)) orelse return error.Bad;
            height += dh;
            if (height < 0 or height > 1 << 16) return error.Bad;
            var width: i64 = 0;
            var total_w: u64 = 0;
            const first = made;
            while (true) {
                const dw = (if (huff) try dw_t.get(&r) else m.int(&dw_cx)) orelse break;
                if (made >= n_new) return error.Bad;
                width += dw;
                if (width < 0 or width > 1 << 16) return error.Bad;
                total_w += @intCast(width);
                widths[made] = @intCast(width);
                if (!huff or agg) {
                    var sym = try dc.bitmap(@intCast(width), @intCast(height));
                    if (!agg) {
                        generic(&m, gb, &sym, g);
                    } else {
                        const count = (if (huff) try agg_t.get(&r) else m.int(&ai_cx)) orelse return error.Bad;
                        if (count > 1) {
                            t.instances = @intCast(count);
                            try dc.text(&t, all[0 .. in.len + made], &sym, if (huff) null else &m, &tcx, gr, &r);
                        } else {
                            const sid: u32 = if (huff) try r.bits(code_len) else m.id(tcx.id, code_len);
                            const rdx = (if (huff) try t.rdx.get(&r) else m.int(&tcx.rdx)) orelse return error.Bad;
                            const rdy = (if (huff) try t.rdy.get(&r) else m.int(&tcx.rdy)) orelse return error.Bad;
                            if (sid >= in.len + made) return error.Bad;
                            const opts = Refine{ .template = r_template, .at = r_at, .dx = std.math.clamp(rdx, -1 << 20, 1 << 20), .dy = std.math.clamp(rdy, -1 << 20, 1 << 20) };
                            if (huff) {
                                const size = (try t.rsize.get(&r)) orelse return error.Bad;
                                r.alignByte();
                                var own = Mq.init(d, r.at());
                                refine(&own, gr, &sym, &all[sid], opts);
                                r.pos += @as(usize, @intCast(@max(size, 0))) * 8;
                            } else refine(&m, gr, &sym, &all[sid], opts);
                        }
                    }
                    all[in.len + made] = sym;
                }
                made += 1;
            }
            if (huff and !agg) {
                // The symbols of one height come as one picture, side by side.
                const size = (try size_t.get(&r)) orelse return error.Bad;
                r.alignByte();
                var strip = try dc.bitmap(total_w, @intCast(height));
                const start = r.at();
                if (size == 0) {
                    const stride: usize = @intCast((total_w + 7) / 8);
                    if (start + stride * strip.h > d.len) return error.Bad;
                    for (0..strip.h) |y| {
                        const line = d[start + y * stride ..][0..stride];
                        for (strip.row(y), 0..) |*o, x| o.* = (line[x >> 3] >> @intCast(7 - (x & 7))) & 1;
                    }
                    r.pos += stride * strip.h * 8;
                } else {
                    const len: usize = @intCast(@max(size, 0));
                    if (start + len > d.len) return error.Bad;
                    var used: usize = 0;
                    try dc.mmr(d[start .. start + len], &strip, &used);
                    r.pos += len * 8;
                }
                var x: usize = 0;
                for (first..made) |i| {
                    var sym = try dc.bitmap(widths[i], @intCast(height));
                    for (0..sym.h) |y| @memcpy(sym.row(y), strip.row(y)[x .. x + sym.w]);
                    all[in.len + i] = sym;
                    x += widths[i];
                }
            }
        }
        // Which of the symbols go on to those who ask for this dictionary.
        const flagged = try a.alloc(bool, total);
        var at: usize = 0;
        var on = false;
        const run_t = try std_table(a, 1);
        while (at < total) {
            const run = (if (huff) try run_t.get(&r) else m.int(&ex_cx)) orelse return error.Bad;
            if (run < 0 or at + @as(usize, @intCast(run)) > total) return error.Bad;
            @memset(flagged[at .. at + @as(usize, @intCast(run))], on);
            at += @intCast(run);
            on = !on;
            if (run == 0 and at >= total) break;
        }
        var out: std.ArrayList(Bitmap) = .empty;
        for (all, flagged) |s, keep| {
            if (keep) try out.append(a, s);
        }
        seg.syms = out.items;
        seg.is_dict = true;
        if (flags & 0x200 != 0) {
            seg.gb = gb;
            seg.gr = gr;
        }
    }

    const Region = struct { w: u32, h: u32, x: u32, y: u32, op: u32 };

    fn region(d: []const u8) Error!Region {
        if (d.len < 17) return error.Bad;
        return .{ .w = try be32(d, 0), .h = try be32(d, 4), .x = try be32(d, 8), .y = try be32(d, 12), .op = d[16] & 7 };
    }

    fn textRegion(dc: *Decoder, d: []const u8, syms: []const Bitmap, tables: *Tables, out: *Bitmap) Error!void {
        const a = dc.a;
        const flags = try be16(d, 17);
        var pos: usize = 19;
        var t = Text{
            .huff = flags & 1 != 0,
            .refine = flags & 2 != 0,
            .log_strips = @intCast((flags >> 2) & 3),
            .corner = @intCast((flags >> 4) & 3),
            .transposed = flags & 0x40 != 0,
            .op = (flags >> 7) & 3,
            .r_template = @intCast((flags >> 15) & 1),
        };
        if (flags & 0x200 != 0) @memset(out.px, 1);
        const off: i32 = @intCast((flags >> 10) & 31);
        t.ds_offset = if (off > 15) off - 32 else off;
        var hf: u32 = 0;
        if (t.huff) {
            hf = try be16(d, pos);
            pos += 2;
        }
        if (t.refine and t.r_template == 0) {
            if (pos + 4 > d.len) return error.Bad;
            for (0..4) |i| t.r_at[i] = @bitCast(d[pos + i]);
            pos += 4;
        }
        t.instances = try be32(d, pos);
        pos += 4;
        var r = Reader{ .d = d, .pos = pos * 8 };
        t.code_len = codeLen(syms.len);
        if (t.huff) {
            t.fs = switch (hf & 3) {
                0 => try std_table(a, 6),
                1 => try std_table(a, 7),
                3 => try tables.take(),
                else => return error.Bad,
            };
            t.ds = switch ((hf >> 2) & 3) {
                0 => try std_table(a, 8),
                1 => try std_table(a, 9),
                2 => try std_table(a, 10),
                else => try tables.take(),
            };
            t.dt = switch ((hf >> 4) & 3) {
                0 => try std_table(a, 11),
                1 => try std_table(a, 12),
                2 => try std_table(a, 13),
                else => try tables.take(),
            };
            const four = [4]*Huff{ &t.rdw, &t.rdh, &t.rdx, &t.rdy };
            for (four, 0..) |slot, i| {
                slot.* = switch ((hf >> @intCast(6 + i * 2)) & 3) {
                    0 => try std_table(a, 14),
                    1 => try std_table(a, 15),
                    3 => try tables.take(),
                    else => return error.Bad,
                };
            }
            t.rsize = if ((hf >> 14) & 1 == 0) try std_table(a, 1) else try tables.take();
            // The codes of the symbols: their lengths, themselves coded by lengths.
            const run_lines = try a.alloc(Line, 35);
            for (run_lines, 0..) |*l, i| l.* = .{ @intCast(try r.bits(4)), 0, @intCast(i), .up };
            const runs = try Huff.build(a, run_lines);
            const lines = try a.alloc(Line, syms.len);
            var i: usize = 0;
            while (i < syms.len) {
                const code = (try runs.get(&r)) orelse return error.Bad;
                var len: i32 = 0;
                var times: usize = 1;
                if (code < 32) {
                    len = code;
                } else if (code == 32) {
                    if (i == 0) return error.Bad;
                    len = lines[i - 1][0];
                    times = 3 + try r.bits(2);
                } else if (code == 33) {
                    times = 3 + try r.bits(3);
                } else times = 11 + try r.bits(7);
                if (i + times > syms.len) return error.Bad;
                for (0..times) |_| {
                    lines[i] = .{ len, 0, @intCast(i), .up };
                    i += 1;
                }
            }
            r.alignByte();
            t.ids = try Huff.build(a, lines);
        }
        var cx = TextCx{};
        cx.id = try a.alloc(u8, @as(usize, 1) << t.code_len);
        @memset(cx.id, 0);
        var gr: []u8 = &.{};
        if (t.refine) {
            gr = try a.alloc(u8, @as(usize, 1) << (if (t.r_template == 0) @as(u5, 13) else 10));
            @memset(gr, 0);
        }
        var m = Mq.init(d, r.at());
        try dc.text(&t, syms, out, if (t.huff) null else &m, &cx, gr, &r);
    }

    fn patterns(dc: *Decoder, d: []const u8, seg: *Seg) Error!void {
        if (d.len < 7) return error.Bad;
        const flags = d[0];
        const pw: u32 = d[1];
        const ph: u32 = d[2];
        const top = try be32(d, 3);
        if (top > 1 << 16 or pw == 0 or ph == 0) return error.Bad;
        var strip = try dc.bitmap(@as(u64, top + 1) * pw, ph);
        if (flags & 1 != 0) {
            var used: usize = 0;
            try dc.mmr(d[7..], &strip, &used);
        } else {
            const template: u2 = @intCast((flags >> 1) & 3);
            const cx = try dc.a.alloc(u8, @as(usize, 1) << contextBits(template));
            @memset(cx, 0);
            var m = Mq.init(d, 7);
            const reach: i8 = @intCast(-@as(i32, @intCast(@min(pw, 127))));
            generic(&m, cx, &strip, .{ .template = template, .at = .{ reach, 0, -3, -1, 2, -2, -2, -2 } });
        }
        const out = try dc.a.alloc(Bitmap, top + 1);
        for (out, 0..) |*p, i| {
            p.* = try dc.bitmap(pw, ph);
            for (0..ph) |y| @memcpy(p.row(y), strip.row(y)[i * pw ..][0..pw]);
        }
        seg.syms = out;
    }

    fn halftone(dc: *Decoder, d: []const u8, pats: []const Bitmap, out: *Bitmap) Error!void {
        if (d.len < 38 or pats.len == 0) return error.Bad;
        const flags = d[17];
        const gw = try be32(d, 18);
        const gh = try be32(d, 22);
        const gx: i64 = @as(i32, @bitCast(try be32(d, 26)));
        const gy: i64 = @as(i32, @bitCast(try be32(d, 30)));
        const rx: i64 = try be16(d, 34);
        const ry: i64 = try be16(d, 36);
        const use_mmr = flags & 1 != 0;
        const template: u2 = @intCast((flags >> 1) & 3);
        const op: u32 = (flags >> 4) & 7;
        if (flags & 0x80 != 0) @memset(out.px, 1);
        if (gw > 1 << 16 or gh > 1 << 16) return error.Bad;
        const pw: i64 = pats[0].w;
        const ph: i64 = pats[0].h;
        var skip: ?Bitmap = null;
        if (flags & 8 != 0) {
            var sk = try dc.bitmap(gw, gh);
            for (0..gh) |mg| {
                for (0..gw) |ng| {
                    const x = (gx + @as(i64, @intCast(mg)) * ry + @as(i64, @intCast(ng)) * rx) >> 8;
                    const y = (gy + @as(i64, @intCast(mg)) * rx - @as(i64, @intCast(ng)) * ry) >> 8;
                    if (x + pw <= 0 or x >= out.w or y + ph <= 0 or y >= out.h) sk.px[mg * gw + ng] = 1;
                }
            }
            skip = sk;
        }
        const planes = codeLen(pats.len);
        const grey = try dc.a.alloc(u32, @as(usize, gw) * gh);
        @memset(grey, 0);
        var plane = try dc.bitmap(gw, gh);
        const before = try dc.a.alloc(u8, plane.px.len);
        @memset(before, 0);
        var cx: []u8 = &.{};
        var m = Mq.init(d, 38);
        if (!use_mmr) {
            cx = try dc.a.alloc(u8, @as(usize, 1) << contextBits(template));
            @memset(cx, 0);
        }
        var at: usize = 38;
        var left: u32 = planes;
        while (left > 0) {
            left -= 1;
            if (use_mmr) {
                var used: usize = 0;
                if (at > d.len) return error.Bad;
                try dc.mmr(d[at..], &plane, &used);
                at += used;
            } else {
                generic(&m, cx, &plane, .{ .template = template, .at = .{ if (template <= 1) 3 else 2, -1, -3, -1, 2, -2, -2, -2 }, .skip = if (skip) |*s| s else null });
            }
            for (plane.px, before, grey) |*p, *b, *v| {
                p.* ^= b.*;
                b.* = p.*;
                v.* |= @as(u32, p.*) << @intCast(left);
            }
        }
        for (0..gh) |mg| {
            for (0..gw) |ng| {
                const x = (gx + @as(i64, @intCast(mg)) * ry + @as(i64, @intCast(ng)) * rx) >> 8;
                const y = (gy + @as(i64, @intCast(mg)) * rx - @as(i64, @intCast(ng)) * ry) >> 8;
                const v = grey[mg * gw + ng];
                compose(out, &pats[@min(v, pats.len - 1)], x, y, op);
            }
        }
    }

    fn segment(dc: *Decoder, number: u32, kind: u32, refs: []const u32, d: []const u8, rows: ?u32) Error!void {
        const a = dc.a;
        var seg = Seg{ .number = number };
        var syms: std.ArrayList(Bitmap) = .empty;
        var own: std.ArrayList(Huff) = .empty;
        var kept: ?*const Seg = null;
        var source: ?*const Seg = null;
        for (refs) |n| {
            const s = dc.find(n) orelse continue;
            if (s.table) |t| try own.append(a, t);
            if (s.is_dict) kept = s;
            if (s.picture != null) source = s;
            try syms.appendSlice(a, s.syms);
        }
        var tables = Tables{ .own = own.items };
        switch (kind) {
            0 => try dc.symbols(d, syms.items, &tables, kept, &seg),
            4, 6, 7 => {
                const g = try region(d);
                var b = try dc.bitmap(g.w, g.h);
                try dc.textRegion(d, syms.items, &tables, &b);
                if (kind == 4) seg.picture = b else try dc.place(&b, g.x, g.y, g.op);
            },
            16 => try dc.patterns(d, &seg),
            20, 22, 23 => {
                const g = try region(d);
                var b = try dc.bitmap(g.w, g.h);
                try dc.halftone(d, syms.items, &b);
                if (kind == 20) seg.picture = b else try dc.place(&b, g.x, g.y, g.op);
            },
            36, 38, 39 => {
                var g = try region(d);
                if (rows) |n| g.h = @min(g.h, n);
                if (d.len < 18) return error.Bad;
                const flags = d[17];
                var b = try dc.bitmap(g.w, g.h);
                if (flags & 1 != 0) {
                    var used: usize = 0;
                    try dc.mmr(d[18..], &b, &used);
                } else {
                    var opts = Generic{ .template = @intCast((flags >> 1) & 3), .typical = flags & 8 != 0 };
                    const n: usize = if (opts.template == 0) 8 else 2;
                    if (18 + n > d.len) return error.Bad;
                    for (0..n) |i| opts.at[i] = @bitCast(d[18 + i]);
                    const cx = try a.alloc(u8, @as(usize, 1) << contextBits(opts.template));
                    @memset(cx, 0);
                    var m = Mq.init(d, 18 + n);
                    generic(&m, cx, &b, opts);
                }
                if (kind == 36) seg.picture = b else try dc.place(&b, g.x, g.y, g.op);
            },
            40, 42, 43 => {
                const g = try region(d);
                if (d.len < 18) return error.Bad;
                const flags = d[17];
                var opts = Refine{ .template = @intCast(flags & 1), .typical = flags & 2 != 0 };
                var pos: usize = 18;
                if (opts.template == 0) {
                    if (pos + 4 > d.len) return error.Bad;
                    for (0..4) |i| opts.at[i] = @bitCast(d[pos + i]);
                    pos += 4;
                }
                var b = try dc.bitmap(g.w, g.h);
                // Without a picture to start from, what is on the page under the region is refined.
                var from: Bitmap = undefined;
                if (source) |s| {
                    from = s.picture.?;
                } else {
                    if (!dc.started) try dc.startPage(dc.want_w, dc.want_h);
                    from = try dc.bitmap(g.w, g.h);
                    for (0..g.h) |y| {
                        for (0..g.w) |x| from.px[y * g.w + x] = @intCast(dc.page.get(@as(i64, g.x) + @as(i64, @intCast(x)), @as(i64, g.y) + @as(i64, @intCast(y))));
                    }
                }
                const cx = try a.alloc(u8, @as(usize, 1) << (if (opts.template == 0) @as(u5, 13) else 10));
                @memset(cx, 0);
                var m = Mq.init(d, pos);
                refine(&m, cx, &b, &from, opts);
                if (kind == 40) seg.picture = b else try dc.place(&b, g.x, g.y, if (source == null) 4 else g.op);
            },
            48 => {
                if (d.len < 19 or dc.started) return error.Bad;
                const w = try be32(d, 0);
                const h = try be32(d, 4);
                dc.page_default = (d[16] >> 2) & 1;
                dc.page_h_known = h != 0xffff_ffff;
                try dc.startPage(w, if (dc.page_h_known) h else 0);
            },
            50 => {
                if (!dc.page_h_known and dc.started) try dc.grow(@as(u64, try be32(d, 0)) + 1);
            },
            53 => {
                if (d.len < 9) return error.Bad;
                const flags = d[0];
                const prefix_bits: u32 = ((flags >> 1) & 7) + 1;
                const range_bits: u32 = ((flags >> 4) & 7) + 1;
                const low: i64 = @as(i32, @bitCast(try be32(d, 1)));
                const high: i64 = @as(i32, @bitCast(try be32(d, 5)));
                var r = Reader{ .d = d, .pos = 72 };
                var lines: std.ArrayList(Line) = .empty;
                var cur = low;
                while (cur < high) {
                    if (lines.items.len > 1 << 12) return error.Bad;
                    const pre = try r.bits(prefix_bits);
                    const range = try r.bits(range_bits);
                    try lines.append(a, .{ @intCast(pre), @intCast(range), @intCast(cur), .up });
                    cur += @as(i64, 1) << @intCast(@min(range, 32));
                }
                try lines.append(a, .{ @intCast(try r.bits(prefix_bits)), 32, @intCast(std.math.clamp(low - 1, std.math.minInt(i32), std.math.maxInt(i32))), .down });
                try lines.append(a, .{ @intCast(try r.bits(prefix_bits)), 32, @intCast(std.math.clamp(high, std.math.minInt(i32), std.math.maxInt(i32))), .up });
                if (flags & 1 != 0) try lines.append(a, .{ @intCast(try r.bits(prefix_bits)), 0, 0, .oob });
                for (lines.items) |l| {
                    if (l[1] > 32) return error.Bad;
                }
                seg.table = try Huff.build(a, lines.items);
            },
            else => {},
        }
        try dc.segs.append(a, seg);
    }

    /// Goes through the segments of a stream. False when it had to stop at something wrong.
    fn stream(dc: *Decoder, d: []const u8) Allocator.Error!bool {
        var p: usize = 0;
        var refs: std.ArrayList(u32) = .empty;
        while (p + 11 <= d.len) {
            const number = std.mem.readInt(u32, d[p..][0..4], .big);
            const flags = d[p + 4];
            const kind: u32 = flags & 63;
            p += 5;
            var count: usize = d[p] >> 5;
            if (count == 7) {
                if (p + 4 > d.len) return false;
                count = std.mem.readInt(u32, d[p..][0..4], .big) & 0x1fff_ffff;
                p += 4 + (count + 8) / 8;
            } else p += 1;
            const size: usize = if (number <= 256) 1 else if (number <= 65536) 2 else 4;
            if (count > 1 << 16 or p + count * size + 5 > d.len) return false;
            refs.clearRetainingCapacity();
            for (0..count) |i| {
                const at = p + i * size;
                try refs.append(dc.a, switch (size) {
                    1 => d[at],
                    2 => std.mem.readInt(u16, d[at..][0..2], .big),
                    else => std.mem.readInt(u32, d[at..][0..4], .big),
                });
            }
            p += count * size;
            p += if (flags & 0x40 != 0) 4 else 1;
            if (p + 4 > d.len) return false;
            var len: usize = std.mem.readInt(u32, d[p..][0..4], .big);
            p += 4;
            var rows: ?u32 = null;
            if (len == 0xffff_ffff) {
                // Only a region drawn straight may leave its length out: it ends with a mark and its row count.
                if (kind != 38 or p + 18 > d.len) return false;
                const mark: [2]u8 = if (d[p + 17] & 1 != 0) .{ 0, 0 } else .{ 0xff, 0xac };
                const end = std.mem.findPos(u8, d, p + 18, &mark) orelse return false;
                if (end + 6 > d.len) return false;
                rows = std.mem.readInt(u32, d[end + 2 ..][0..4], .big);
                len = end + 6 - p;
            }
            if (p + len > d.len) len = d.len - p;
            if (kind == 51) return true;
            dc.segment(number, kind, refs.items, d[p .. p + len], rows) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Bad => return false,
            };
            p += len;
        }
        return true;
    }
};

/// Decodes a picture as a PDF holds it, with the stream the file's pictures share when there is one. Rows of
/// bits for `w` by `h` pixels, a set bit white; nothing when the stream gives no picture.
pub fn decode(gpa: Allocator, data: []const u8, globals: []const u8, w: u32, h: u32) Allocator.Error!?[]u8 {
    if (w == 0 or h == 0 or w > 1 << 20 or h > 1 << 20) return null;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    var dc = Decoder{ .a = arena.allocator(), .want_w = w, .want_h = h };
    if (globals.len != 0) _ = try dc.stream(globals);
    _ = try dc.stream(data);
    if (!dc.started) return null;
    const stride: usize = (w + 7) / 8;
    const out = try bulk.alloc(gpa, u8, stride * h);
    @memset(out, 0xff);
    const page = &dc.page;
    const have = @min(w, page.w);
    for (0..@min(h, page.h)) |y| {
        const line = out[y * stride ..][0..stride];
        const from = page.row(y)[0..have];
        const whole = have / 8;
        // Eight samples of 0 or 1 gathered into one byte by a multiplication.
        for (line[0..whole], 0..) |*o, i| {
            const eight = std.mem.readInt(u64, from[i * 8 ..][0..8], .little);
            o.* = ~@as(u8, @truncate((eight *% 0x8040201008040201) >> 56));
        }
        for (whole * 8..have) |x| {
            if (from[x] != 0) line[x >> 3] &= ~(@as(u8, 0x80) >> @intCast(x & 7));
        }
    }
    return out;
}

fn unhex(a: Allocator, s: []const u8) ![]u8 {
    const out = try a.alloc(u8, s.len / 2);
    for (out, 0..) |*o, i| o.* = try std.fmt.parseInt(u8, s[i * 2 ..][0..2], 16);
    return out;
}

test "the arithmetic decoder on the standard's own sequence" {
    const gpa = std.testing.allocator;
    const d = try unhex(gpa, "84c73bfce1a1430402200000410dbb86f4317fff88ff37471adb6adfffac");
    defer gpa.free(d);
    const want = try unhex(gpa, "00020051000000c00352872aaaaaaaaa82c02000fcd79ef6bf7fed904f46a3bf");
    defer gpa.free(want);
    var m = Mq.init(d, 0);
    var cx: u8 = 0;
    for (want) |byte| {
        var v: u32 = 0;
        for (0..8) |_| v = v << 1 | m.bit(&cx);
        try std.testing.expectEqual(@as(u32, byte), v);
    }
}

test "regions, dictionaries and halftones" {
    const gpa = std.testing.allocator;
    const cases = @import("jbig2_cases.zig").cases;
    var failed: usize = 0;
    for (cases) |c| {
        const d = try unhex(gpa, c.data);
        defer gpa.free(d);
        const g = try unhex(gpa, c.globals);
        defer gpa.free(g);
        const out = (try decode(gpa, d, g, c.w, c.h)) orelse {
            std.debug.print("{s}: nothing\n", .{c.name});
            failed += 1;
            continue;
        };
        defer gpa.free(out);
        var h: u64 = 0xcbf29ce484222325;
        for (out) |b| h = (h ^ b) *% 0x100000001b3;
        if (h != c.want) {
            std.debug.print("{s}: differs\n", .{c.name});
            failed += 1;
        }
    }
    try std.testing.expectEqual(@as(usize, 0), failed);
}

test "damaged streams end without harm" {
    const gpa = std.testing.allocator;
    const cases = @import("jbig2_cases.zig").cases;
    var noise: u32 = 7;
    for (cases) |c| {
        const d = try unhex(gpa, c.data);
        defer gpa.free(d);
        const g = try unhex(gpa, c.globals);
        defer gpa.free(g);
        var i: usize = 0;
        while (i < d.len) : (i += 1) {
            if (i % 5 != 0 and i > 40) continue;
            if (try decode(gpa, d[0..i], g, c.w, c.h)) |cut| gpa.free(cut);
            const bad = try gpa.dupe(u8, d);
            defer gpa.free(bad);
            noise = (noise * 1103 + 12345) % 65521;
            bad[i] = @truncate(noise);
            if (try decode(gpa, bad, g, c.w, c.h)) |hit| gpa.free(hit);
        }
    }
}

/// The coder the decoder undoes, for tests.
const Coder = struct {
    out: std.ArrayList(u8) = .empty,
    a: u32 = 0x8000,
    c: u32 = 0,
    ct: u32 = 12,
    b: u32 = 0,
    any: bool = false,

    fn byteOut(e: *Coder, gpa: Allocator) !void {
        const stuffed = e.b == 0xff or (e.c >= 0x8000000 and e.b + 1 == 0xff);
        if (e.b != 0xff and e.c >= 0x8000000) {
            e.b += 1;
            e.c &= 0x7ffffff;
        }
        if (e.any) try e.out.append(gpa, @intCast(e.b));
        e.any = true;
        if (stuffed) {
            e.b = e.c >> 20;
            e.c &= 0xfffff;
            e.ct = 7;
        } else {
            e.b = e.c >> 19;
            e.c &= 0x7ffff;
            e.ct = 8;
        }
    }

    fn put(e: *Coder, gpa: Allocator, cx: *u8, d: u32) !void {
        const q = &qe_table[cx.* >> 1];
        const mps: u32 = cx.* & 1;
        const qe: u32 = q.qe;
        e.a -= qe;
        if (d == mps) {
            if (e.a & 0x8000 != 0) {
                e.c += qe;
                return;
            }
            if (e.a < qe) e.a = qe else e.c += qe;
            cx.* = q.nmps << 1 | @as(u8, @intCast(mps));
        } else {
            if (e.a < qe) e.c += qe else e.a = qe;
            cx.* = q.nlps << 1 | @as(u8, @intCast(if (q.flip == 1) 1 ^ mps else mps));
        }
        while (true) {
            e.a <<= 1;
            e.c <<= 1;
            e.ct -= 1;
            if (e.ct == 0) try e.byteOut(gpa);
            if (e.a & 0x8000 != 0) break;
        }
    }

    fn finish(e: *Coder, gpa: Allocator) !void {
        const top = e.c + e.a;
        e.c |= 0xffff;
        if (e.c >= top) e.c -= 0x8000;
        e.c <<= @intCast(e.ct);
        try e.byteOut(gpa);
        e.c <<= @intCast(e.ct);
        try e.byteOut(gpa);
        try e.out.append(gpa, @intCast(e.b));
        if (e.b != 0xff) try e.out.append(gpa, 0xff);
        try e.out.append(gpa, 0xac);
    }
};

test "long runs come back through every state of the coder" {
    const gpa = std.testing.allocator;
    var e = Coder{};
    defer e.out.deinit(gpa);
    const n = 200000;
    const bits = try gpa.alloc(u8, n);
    defer gpa.free(bits);
    var seed: u32 = 12345;
    for (bits, 0..) |*b, i| {
        seed = seed *% 1664525 +% 1013904223;
        // Long stretches of nothing, some noise, a stretch that is mostly ones.
        const rare = (seed >> 8) % 5000 == 0;
        const noisy = i > 120000 and i < 125000 and (seed >> 20) & 1 == 1;
        const ones = i > 150000 and (seed >> 12) % 40 != 0;
        b.* = @intFromBool(rare or noisy or ones);
    }
    var cxs: [4]u8 = @splat(0);
    for (bits, 0..) |b, i| try e.put(gpa, &cxs[i & 3], b);
    try e.finish(gpa);
    var m = Mq.init(e.out.items, 0);
    cxs = @splat(0);
    for (bits, 0..) |b, i| try std.testing.expectEqual(@as(u32, b), m.bit(&cxs[i & 3]));
}

test "the table of states is the standard's" {
    var h: u64 = 0xcbf29ce484222325;
    for (qe_table) |q| {
        for ([_]u64{ q.qe, q.nmps, q.nlps, q.flip }) |v| h = (h ^ v) *% 0x100000001b3;
    }
    try std.testing.expectEqual(@as(u64, 0xa8c2dcbbeff271be), h);
}
