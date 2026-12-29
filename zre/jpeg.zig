//! JPEG: baseline and progressive pictures with Huffman coding, decoded at full size or at a half, a quarter or an
//! eighth. Chroma kept at half size comes out through a larger inverse transform, as the IJG library does it.
const std = @import("std");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");

pub const Picture = struct {
    w: u32,
    h: u32,
    /// 1 grey, 3 red green blue, 4 cyan magenta yellow black.
    n: u8,
    /// Bytes for each pixel in `data`: `n`, or four for a colour picture asked for as pixels.
    step: u8,
    data: []u8,
};

pub const Options = struct {
    /// The size is divided by two this many times, up to three.
    shrink: u2 = 0,
    /// The ColorTransform of the PDF filter: -1 when not given.
    transform: i8 = -1,
    /// A picture of three components comes as four bytes a pixel, the fourth 255.
    pixels: bool = false,
    max_pixels: u64 = 1 << 28,
};

const zigzag = [64]u8{
    0,  1,  8,  16, 9,  2,  3,  10, 17, 24, 32, 25, 18, 11, 4,  5,
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6,  7,  14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
};

const Huff = struct {
    /// For nine bits of input: code length in the high byte and symbol in the low, 0 when the code is longer.
    fast: [512]u16 = @splat(0),
    maxcode: [18]i32 = @splat(-1),
    delta: [17]i32 = @splat(0),
    vals: [256]u8 = @splat(0),
    ok: bool = false,

    fn build(h: *Huff, counts: *const [16]u8, vals: []const u8) void {
        h.* = .{};
        @memcpy(h.vals[0..vals.len], vals);
        var code: u32 = 0;
        var k: u32 = 0;
        for (1..17) |len| {
            const n = counts[len - 1];
            h.delta[len] = @as(i32, @intCast(k)) - @as(i32, @intCast(code));
            if (n > 0) {
                for (0..n) |_| {
                    if (len <= 9 and k < vals.len) {
                        const first = code << @intCast(9 - len);
                        const span = @as(u32, 1) << @intCast(9 - len);
                        if (first + span <= 512) @memset(h.fast[first .. first + span], @intCast(len << 8 | vals[k]));
                    }
                    code += 1;
                    k += 1;
                }
                h.maxcode[len] = @as(i32, @intCast(code)) - 1;
            }
            code <<= 1;
        }
        h.maxcode[17] = std.math.maxInt(i32);
        h.ok = true;
    }
};

const Bits = struct {
    d: []const u8,
    at: usize,
    acc: u64 = 0,
    n: u32 = 0,
    /// A marker met in the data: nothing but zeros follows until it is dealt with.
    marker: u8 = 0,

    fn fill(b: *Bits) void {
        while (b.n <= 56) {
            var byte: u64 = 0;
            if (b.marker == 0 and b.at < b.d.len) {
                const c = b.d[b.at];
                if (c == 0xff) {
                    const nx: u8 = if (b.at + 1 < b.d.len) b.d[b.at + 1] else 0xd9;
                    if (nx == 0) {
                        byte = 0xff;
                        b.at += 2;
                    } else if (nx == 0xff) {
                        b.at += 1;
                        continue;
                    } else b.marker = nx;
                } else {
                    byte = c;
                    b.at += 1;
                }
            }
            b.acc |= byte << @intCast(56 - b.n);
            b.n += 8;
        }
    }

    inline fn get(b: *Bits, k: u32) u32 {
        if (k == 0) return 0;
        if (b.n < k) b.fill();
        const v: u32 = @intCast(b.acc >> @intCast(64 - k));
        b.acc <<= @intCast(k);
        b.n -= k;
        return v;
    }

    inline fn bit(b: *Bits) bool {
        return b.get(1) != 0;
    }

    /// A value of `s` bits read as the difference it codes.
    inline fn extend(b: *Bits, s: u32) i32 {
        if (s == 0) return 0;
        const v: i32 = @intCast(b.get(s));
        return if (v < (@as(i32, 1) << @intCast(s - 1))) v - (@as(i32, 1) << @intCast(s)) + 1 else v;
    }

    inline fn symbol(b: *Bits, h: *const Huff) u8 {
        if (b.n < 16) b.fill();
        const e = h.fast[@intCast(b.acc >> 55)];
        if (e != 0) {
            const len = e >> 8;
            b.acc <<= @intCast(len);
            b.n -= len;
            return @truncate(e);
        }
        const top: i32 = @intCast(b.acc >> 48);
        var len: u32 = 10;
        while (len <= 16) : (len += 1) {
            const code = top >> @intCast(16 - len);
            if (code <= h.maxcode[len]) {
                b.acc <<= @intCast(len);
                b.n -= len;
                const at = code + h.delta[len];
                return if (at >= 0 and at < 256) h.vals[@intCast(at)] else 0;
            }
        }
        b.acc <<= 16;
        b.n -= 16;
        return 0;
    }

    /// Moves past a restart marker, wherever in the coming bytes it is.
    fn restart(b: *Bits) void {
        b.acc = 0;
        b.n = 0;
        if (b.marker >= 0xd0 and b.marker <= 0xd7) {
            b.at += 2;
            b.marker = 0;
            return;
        }
        if (b.marker != 0) return;
        var i = b.at;
        while (i + 1 < b.d.len) : (i += 1) {
            if (b.d[i] == 0xff and b.d[i + 1] >= 0xd0 and b.d[i + 1] <= 0xd7) {
                b.at = i + 2;
                return;
            }
            if (b.d[i] == 0xff and b.d[i + 1] != 0 and b.d[i + 1] != 0xff) return;
        }
    }
};

const Comp = struct {
    id: u8 = 0,
    h: u32 = 1,
    v: u32 = 1,
    tq: u8 = 0,
    td: u8 = 0,
    ta: u8 = 0,
    pred: i32 = 0,
    /// Blocks across and down, with the padding whole units need.
    bw: u32 = 0,
    bh: u32 = 0,
    /// Blocks across and down that hold picture.
    own_w: u32 = 0,
    own_h: u32 = 0,
    coefs: []i16 = &.{},
    /// Samples a block comes out as.
    nh: u32 = 8,
    nv: u32 = 8,
    plane: []u8 = &.{},
    stride: usize = 0,
    /// How often each sample is repeated to reach the picture's size.
    grow_h: u32 = 1,
    grow_v: u32 = 1,
};

fn kernels(comptime n: usize) [8][16]f32 {
    @setEvalBranchQuota(20000);
    var k: [8][16]f32 = @splat(@splat(0));
    for (0..8) |u| {
        for (0..n) |x| {
            k[u][x] = if (u == 0) 1 else @floatCast(@sqrt(2.0) * @cos(@as(f64, @floatFromInt((2 * x + 1) * u)) * std.math.pi / @as(f64, @floatFromInt(2 * n))));
        }
    }
    return k;
}

const kernel_1 = kernels(1);
const kernel_2 = kernels(2);
const kernel_4 = kernels(4);
const kernel_8 = kernels(8);
const kernel_16 = kernels(16);

fn kernelFor(n: u32) *const [8][16]f32 {
    return switch (n) {
        1 => &kernel_1,
        2 => &kernel_2,
        4 => &kernel_4,
        16 => &kernel_16,
        else => &kernel_8,
    };
}

const Wide = @Vector(16, f32);

/// The inverse transform of one block into `nh` by `nv` samples. `top_u` and `top_v` are the highest frequencies
/// that are not zero.
fn inverse(f: *const [64]i32, nh: u32, nv: u32, top_u: u32, top_v: u32, out: [*]u8, stride: usize) void {
    const kh = kernelFor(nh);
    const kv = kernelFor(nv);
    const us = @min(@min(nh, 8), top_u + 1);
    const vs = @min(@min(nv, 8), top_v + 1);
    if (us == 1 and vs == 1) {
        // Cut to 0..255 first: the whole number below is then what turning it into a byte gives.
        const v: u8 = @intFromFloat(std.math.clamp(@as(f32, @floatFromInt(f[0])) * 0.125 + 128.5, 0, 255));
        for (0..nv) |y| @memset(out[y * stride ..][0..nh], v);
        return;
    }
    var rows: [8]Wide = undefined;
    for (0..vs) |v| {
        var acc: Wide = @splat(0);
        for (0..us) |u| {
            const c = f[v * 8 + u];
            if (c != 0) acc += @as(Wide, @splat(@floatFromInt(c))) * @as(Wide, kh[u]);
        }
        rows[v] = acc;
    }
    for (0..nv) |y| {
        var acc: Wide = rows[0];
        for (1..vs) |v| acc += rows[v] * @as(Wide, @splat(kv[v][y]));
        const lit = acc * @as(Wide, @splat(0.125)) + @as(Wide, @splat(128.5));
        const cut = @min(@max(lit, @as(Wide, @splat(0))), @as(Wide, @splat(255)));
        const bytes: [16]u8 = @as(@Vector(16, u8), @intFromFloat(cut));
        @memcpy(out[y * stride ..][0..nh], bytes[0..nh]);
    }
}

const Decoder = struct {
    gpa: Allocator,
    d: []const u8,
    quant: [4][64]u16 = @splat(@splat(1)),
    dc: [4]Huff = @splat(.{}),
    ac: [4]Huff = @splat(.{}),
    comps: [4]Comp = @splat(.{}),
    ncomp: u32 = 0,
    w: u32 = 0,
    h: u32 = 0,
    hmax: u32 = 1,
    vmax: u32 = 1,
    mcux: u32 = 0,
    mcuy: u32 = 0,
    progressive: bool = false,
    restart_every: u32 = 0,
    jfif: bool = false,
    adobe: bool = false,
    adobe_transform: u8 = 0,
    framed: bool = false,
    /// Samples a block of the largest component comes out as.
    size: u32 = 8,
    eobrun: u32 = 0,

    fn deinit(dec: *Decoder) void {
        for (&dec.comps) |*c| {
            dec.gpa.free(c.coefs);
            bulk.free(dec.gpa, c.plane);
        }
    }

    fn be16(dec: *const Decoder, at: usize) u32 {
        return if (at + 2 <= dec.d.len) @as(u32, dec.d[at]) << 8 | dec.d[at + 1] else 0;
    }

    fn tables(dec: *Decoder, marker: u8, seg: []const u8) void {
        var at: usize = 0;
        if (marker == 0xdb) {
            while (at < seg.len) {
                const pq = seg[at] >> 4;
                const tq = seg[at] & 15;
                at += 1;
                const each: usize = if (pq != 0) 2 else 1;
                if (tq > 3 or at + 64 * each > seg.len) return;
                for (0..64) |i| {
                    dec.quant[tq][zigzag[i]] = if (pq != 0) @as(u16, seg[at + i * 2]) << 8 | seg[at + i * 2 + 1] else seg[at + i];
                }
                at += 64 * each;
            }
        } else if (marker == 0xc4) {
            while (at + 17 <= seg.len) {
                const class = seg[at] >> 4;
                const id = seg[at] & 15;
                const counts = seg[at + 1 ..][0..16];
                var total: usize = 0;
                for (counts) |c| total += c;
                at += 17;
                if (id > 3 or total > 256 or at + total > seg.len) return;
                if (class == 0) dec.dc[id].build(counts, seg[at .. at + total]) else dec.ac[id].build(counts, seg[at .. at + total]);
                at += total;
            }
        } else if (marker == 0xdd) {
            if (seg.len >= 2) dec.restart_every = @as(u32, seg[0]) << 8 | seg[1];
        } else if (marker == 0xe0) {
            if (seg.len >= 5 and std.mem.eql(u8, seg[0..5], "JFIF\x00")) dec.jfif = true;
        } else if (marker == 0xee) {
            if (seg.len >= 12 and std.mem.eql(u8, seg[0..5], "Adobe")) {
                dec.adobe = true;
                dec.adobe_transform = seg[11];
            }
        }
    }

    fn frame(dec: *Decoder, seg: []const u8, shrink: u2, max_pixels: u64) Allocator.Error!bool {
        if (seg.len < 6 or seg[0] != 8) return false;
        dec.h = @as(u32, seg[1]) << 8 | seg[2];
        dec.w = @as(u32, seg[3]) << 8 | seg[4];
        dec.ncomp = seg[5];
        if (dec.w == 0 or dec.h == 0 or dec.ncomp == 0 or dec.ncomp > 4 or dec.ncomp == 2) return false;
        if (@as(u64, dec.w) * dec.h > max_pixels or seg.len < 6 + dec.ncomp * 3) return false;
        for (0..dec.ncomp) |i| {
            const c = &dec.comps[i];
            c.* = .{ .id = seg[6 + i * 3], .h = seg[7 + i * 3] >> 4, .v = seg[7 + i * 3] & 15, .tq = seg[8 + i * 3] & 3 };
            if (c.h == 0 or c.v == 0 or c.h > 4 or c.v > 4) return false;
            dec.hmax = @max(dec.hmax, c.h);
            dec.vmax = @max(dec.vmax, c.v);
        }
        dec.mcux = (dec.w + 8 * dec.hmax - 1) / (8 * dec.hmax);
        dec.mcuy = (dec.h + 8 * dec.vmax - 1) / (8 * dec.vmax);
        dec.size = @as(u32, 8) >> shrink;
        for (0..dec.ncomp) |i| {
            const c = &dec.comps[i];
            c.bw = dec.mcux * c.h;
            c.bh = dec.mcuy * c.v;
            c.own_w = ((dec.w * c.h + dec.hmax - 1) / dec.hmax + 7) / 8;
            c.own_h = ((dec.h * c.v + dec.vmax - 1) / dec.vmax + 7) / 8;
            // A component kept smaller than the picture is brought up by a larger transform where a doubling does it.
            var s: u32 = 1;
            while (dec.size * s <= 8 and dec.hmax % (c.h * s * 2) == 0) s *= 2;
            c.nh = dec.size * s;
            s = 1;
            while (dec.size * s <= 8 and dec.vmax % (c.v * s * 2) == 0) s *= 2;
            c.nv = dec.size * s;
            c.grow_h = @max((dec.hmax * dec.size) / (c.h * c.nh), 1);
            c.grow_v = @max((dec.vmax * dec.size) / (c.v * c.nv), 1);
            c.stride = @as(usize, c.bw) * c.nh;
            c.plane = try bulk.alloc(dec.gpa, u8, c.stride * c.bh * c.nv);
            @memset(c.plane, 128);
            if (dec.progressive) {
                c.coefs = try dec.gpa.alloc(i16, @as(usize, c.bw) * c.bh * 64);
                @memset(c.coefs, 0);
            }
        }
        dec.framed = true;
        return true;
    }

    /// One block of a sequential scan, decoded and transformed into its plane.
    fn block(dec: *Decoder, b: *Bits, c: *Comp, bx: u32, by: u32) void {
        var f: [64]i32 = @splat(0);
        const q = &dec.quant[c.tq];
        const t = b.symbol(&dec.dc[c.td]);
        c.pred +%= b.extend(t & 15);
        f[0] = c.pred *% q[0];
        var top_u: u32 = 0;
        var top_v: u32 = 0;
        const ac = &dec.ac[c.ta];
        var k: u32 = 1;
        while (k < 64) {
            const rs = b.symbol(ac);
            const s = rs & 15;
            const r = rs >> 4;
            if (s == 0) {
                if (r != 15) break;
                k += 16;
                continue;
            }
            k += r;
            if (k > 63) break;
            const z = zigzag[k];
            f[z] = b.extend(s) * @as(i32, q[z]);
            top_u = @max(top_u, z & 7);
            top_v = @max(top_v, z >> 3);
            k += 1;
        }
        inverse(&f, c.nh, c.nv, top_u, top_v, c.plane.ptr + (@as(usize, by) * c.nv * c.stride + @as(usize, bx) * c.nh), c.stride);
    }

    fn blockProgressive(dec: *Decoder, b: *Bits, c: *Comp, co: [*]i16, ss: u32, se: u32, ah: u32, al: u5) void {
        if (ss == 0) {
            if (ah == 0) {
                const t = b.symbol(&dec.dc[c.td]);
                c.pred +%= b.extend(t & 15);
                co[0] = @truncate(c.pred << al);
            } else if (b.bit()) co[0] |= @as(i16, 1) << @intCast(al);
            return;
        }
        const ac = &dec.ac[c.ta];
        if (ah == 0) {
            if (dec.eobrun > 0) {
                dec.eobrun -= 1;
                return;
            }
            var k = ss;
            while (k <= se) {
                const rs = b.symbol(ac);
                const s = rs & 15;
                const r: u32 = rs >> 4;
                if (s == 0) {
                    if (r < 15) {
                        dec.eobrun = (@as(u32, 1) << @intCast(r)) - 1;
                        if (r != 0) dec.eobrun += b.get(r);
                        break;
                    }
                    k += 16;
                    continue;
                }
                k += r;
                if (k > 63) break;
                co[zigzag[k]] = @truncate(b.extend(s) << al);
                k += 1;
            }
            return;
        }
        const p1: i16 = @as(i16, 1) << @intCast(al);
        const m1: i16 = -p1;
        var k = ss;
        if (dec.eobrun == 0) {
            while (k <= se) : (k += 1) {
                const rs = b.symbol(ac);
                var s: i16 = rs & 15;
                var r: i32 = rs >> 4;
                if (s != 0) {
                    s = if (b.bit()) p1 else m1;
                } else if (r != 15) {
                    dec.eobrun = @as(u32, 1) << @intCast(r);
                    if (r != 0) dec.eobrun += b.get(@intCast(r));
                    break;
                }
                while (k <= se) : (k += 1) {
                    const at = &co[zigzag[k]];
                    if (at.* != 0) {
                        if (b.bit() and (at.* & p1) == 0) at.* +%= if (at.* >= 0) p1 else m1;
                    } else {
                        r -= 1;
                        if (r < 0) break;
                    }
                }
                if (s != 0 and k <= 63) co[zigzag[k]] = s;
            }
        }
        if (dec.eobrun > 0) {
            while (k <= se) : (k += 1) {
                const at = &co[zigzag[k]];
                if (at.* != 0) {
                    if (b.bit() and (at.* & p1) == 0) at.* +%= if (at.* >= 0) p1 else m1;
                }
            }
            dec.eobrun -= 1;
        }
    }

    /// Decodes a scan whose header is `seg`; returns where its data ends.
    fn scan(dec: *Decoder, seg: []const u8, data_at: usize) usize {
        if (seg.len < 1) return data_at;
        const n: usize = seg[0];
        if (n == 0 or n > 4 or seg.len < 1 + n * 2 + 3) return data_at;
        var order: [4]usize = undefined;
        for (0..n) |i| {
            const id = seg[1 + i * 2];
            var found: ?usize = null;
            for (0..dec.ncomp) |k| {
                if (dec.comps[k].id == id) found = k;
            }
            const k = found orelse return data_at;
            order[i] = k;
            dec.comps[k].td = seg[2 + i * 2] >> 4 & 3;
            dec.comps[k].ta = seg[2 + i * 2] & 3;
        }
        const ss: u32 = seg[1 + n * 2];
        const se: u32 = @min(seg[2 + n * 2], 63);
        const ah: u32 = seg[3 + n * 2] >> 4;
        const al: u5 = @intCast(@min(seg[3 + n * 2] & 15, 13));
        var b = Bits{ .d = dec.d, .at = data_at };
        for (0..dec.ncomp) |i| dec.comps[i].pred = 0;
        dec.eobrun = 0;
        var left = dec.restart_every;
        const single = n == 1;
        const first = &dec.comps[order[0]];
        const across = if (single) first.own_w else dec.mcux;
        const down = if (single) first.own_h else dec.mcuy;
        var my: u32 = 0;
        while (my < down) : (my += 1) {
            var mx: u32 = 0;
            while (mx < across) : (mx += 1) {
                if (dec.restart_every != 0) {
                    if (left == 0) {
                        b.restart();
                        for (0..dec.ncomp) |i| dec.comps[i].pred = 0;
                        dec.eobrun = 0;
                        left = dec.restart_every;
                    }
                    left -= 1;
                }
                if (single) {
                    dec.one(&b, first, mx, my, ss, se, ah, al);
                    continue;
                }
                for (order[0..n]) |k| {
                    const c = &dec.comps[k];
                    var y: u32 = 0;
                    while (y < c.v) : (y += 1) {
                        var x: u32 = 0;
                        while (x < c.h) : (x += 1) dec.one(&b, c, mx * c.h + x, my * c.v + y, ss, se, ah, al);
                    }
                }
            }
            // Out of data: what is left stays as it is.
            if (b.marker != 0 and b.marker != 0 and !(b.marker >= 0xd0 and b.marker <= 0xd7) and b.n == 0) break;
        }
        return b.at;
    }

    inline fn one(dec: *Decoder, b: *Bits, c: *Comp, bx: u32, by: u32, ss: u32, se: u32, ah: u32, al: u5) void {
        if (bx >= c.bw or by >= c.bh) return;
        if (dec.progressive) {
            dec.blockProgressive(b, c, c.coefs.ptr + (@as(usize, by) * c.bw + bx) * 64, ss, se, ah, al);
        } else dec.block(b, c, bx, by);
    }

    /// Turns the coefficients a progressive picture gathered into samples.
    fn finish(dec: *Decoder) void {
        for (0..dec.ncomp) |i| {
            const c = &dec.comps[i];
            const q = &dec.quant[c.tq];
            var by: u32 = 0;
            while (by < c.bh) : (by += 1) {
                var bx: u32 = 0;
                while (bx < c.bw) : (bx += 1) {
                    const co = c.coefs[(@as(usize, by) * c.bw + bx) * 64 ..][0..64];
                    var f: [64]i32 = undefined;
                    var top_u: u32 = 0;
                    var top_v: u32 = 0;
                    for (0..64) |z| {
                        f[z] = @as(i32, co[z]) * q[z];
                        if (co[z] != 0) {
                            top_u = @max(top_u, @as(u32, @intCast(z & 7)));
                            top_v = @max(top_v, @as(u32, @intCast(z >> 3)));
                        }
                    }
                    inverse(&f, c.nh, c.nv, top_u, top_v, c.plane.ptr + (@as(usize, by) * c.nv * c.stride + @as(usize, bx) * c.nh), c.stride);
                }
            }
        }
    }
};

const Ycc = struct {
    cr_r: [256]i32,
    cb_b: [256]i32,
    cr_g: [256]i32,
    cb_g: [256]i32,
};

const ycc: Ycc = blk: {
    @setEvalBranchQuota(10000);
    var t: Ycc = undefined;
    for (0..256) |i| {
        const x: i64 = @as(i64, i) - 128;
        t.cr_r[i] = @intCast((91881 * x + 32768) >> 16);
        t.cb_b[i] = @intCast((116130 * x + 32768) >> 16);
        t.cr_g[i] = @intCast(-46802 * x);
        t.cb_g[i] = @intCast(-22554 * x + 32768);
    }
    break :blk t;
};

const Wide8 = @Vector(8, i16);

/// `(x * c + 32768) >> 16` in every lane: the high half of the product, and one more when the low half is at least
/// a half.
inline fn scaled(x: Wide8, comptime c: i16) Wide8 {
    const product = @as(@Vector(8, i32), x) * @as(@Vector(8, i32), @splat(c));
    const high: Wide8 = @truncate(product >> @splat(16));
    const low: @Vector(8, u16) = @bitCast(x *% @as(Wide8, @splat(c)));
    return high + @as(Wide8, @bitCast(low >> @splat(15)));
}

inline fn bytes8(v: Wide8) @Vector(8, u8) {
    return @min(@max(v, @as(Wide8, @splat(0))), @as(Wide8, @splat(255)));
}

/// Eight pixels from luma and the two colour differences, to the last bit what the tables give. The factors are
/// the tables' own with whole multiples of the difference taken out, so that each fits sixteen bits.
inline fn colours8(y8: @Vector(8, u8), cb8: @Vector(8, u8), cr8: @Vector(8, u8)) [3]@Vector(8, u8) {
    const y: Wide8 = y8;
    const cb = @as(Wide8, cb8) - @as(Wide8, @splat(128));
    const cr = @as(Wide8, cr8) - @as(Wide8, @splat(128));
    const r = y + cr + scaled(cr, 26345);
    const b = y + cb + cb + scaled(cb, -14942);
    // Green has two products under one rounding: their high halves, and what their low halves carry together.
    const p1 = @as(@Vector(8, i32), cb) * @as(@Vector(8, i32), @splat(-22554));
    const p2 = @as(@Vector(8, i32), cr) * @as(@Vector(8, i32), @splat(18734));
    const h1: Wide8 = @truncate(p1 >> @splat(16));
    const h2: Wide8 = @truncate(p2 >> @splat(16));
    const l1: @Vector(8, u16) = @bitCast(cb *% @as(Wide8, @splat(-22554)));
    const l2: @Vector(8, u16) = @bitCast(cr *% @as(Wide8, @splat(18734)));
    const mean = (l1 & l2) + ((l1 ^ l2) >> @splat(1));
    const carry = ((mean >> @splat(1)) + @as(@Vector(8, u16), @splat(8192))) >> @splat(14);
    const g = y - cr + h1 + h2 + @as(Wide8, @bitCast(carry));
    return .{ bytes8(r), bytes8(g), bytes8(b) };
}

inline fn zip8(a: @Vector(8, u8), b: @Vector(8, u8)) @Vector(16, u8) {
    return @shuffle(u8, a, b, [16]i32{ 0, ~@as(i32, 0), 1, ~@as(i32, 1), 2, ~@as(i32, 2), 3, ~@as(i32, 3), 4, ~@as(i32, 4), 5, ~@as(i32, 5), 6, ~@as(i32, 6), 7, ~@as(i32, 7) });
}

/// Rows of luma and colour differences to pixels of four bytes, eight at a time; `half` when each colour sample
/// serves two pixels. Returns how many pixels were done: the rest is left to the caller.
fn coloursRow(row: []u8, la: []const u8, lb: []const u8, lc: []const u8, ow: usize, comptime half: bool) usize {
    var x: usize = 0;
    while (x + 8 <= ow) : (x += 8) {
        const y8: @Vector(8, u8) = la[x..][0..8].*;
        var cb8: @Vector(8, u8) = undefined;
        var cr8: @Vector(8, u8) = undefined;
        if (half) {
            const twice = [8]i32{ 0, 0, 1, 1, 2, 2, 3, 3 };
            cb8 = @shuffle(u8, @as(@Vector(4, u8), lb[x / 2 ..][0..4].*), undefined, twice);
            cr8 = @shuffle(u8, @as(@Vector(4, u8), lc[x / 2 ..][0..4].*), undefined, twice);
        } else {
            cb8 = lb[x..][0..8].*;
            cr8 = lc[x..][0..8].*;
        }
        const rgb = colours8(y8, cb8, cr8);
        const rg: @Vector(8, u16) = @bitCast(zip8(rgb[0], rgb[1]));
        const ba: @Vector(8, u16) = @bitCast(zip8(rgb[2], @splat(255)));
        const lo: @Vector(4, u32) = @bitCast(@shuffle(u16, rg, ba, [8]i32{ 0, ~@as(i32, 0), 1, ~@as(i32, 1), 2, ~@as(i32, 2), 3, ~@as(i32, 3) }));
        const hi: @Vector(4, u32) = @bitCast(@shuffle(u16, rg, ba, [8]i32{ 4, ~@as(i32, 4), 5, ~@as(i32, 5), 6, ~@as(i32, 6), 7, ~@as(i32, 7) }));
        row[x * 4 ..][0..16].* = @bitCast(lo);
        row[x * 4 + 16 ..][0..16].* = @bitCast(hi);
    }
    return x;
}

test "eight pixels at once are what the tables give one by one" {
    const lumas = [8]u8{ 0, 1, 16, 127, 128, 200, 254, 255 };
    for (0..256) |cb| {
        for (0..256) |cr| {
            const got = colours8(lumas, @splat(@intCast(cb)), @splat(@intCast(cr)));
            const red: [8]u8 = got[0];
            const green: [8]u8 = got[1];
            const blue: [8]u8 = got[2];
            for (lumas, 0..) |y, i| {
                const a: i32 = y;
                try std.testing.expectEqual(clamp8(a + ycc.cr_r[cr]), red[i]);
                try std.testing.expectEqual(clamp8(a + ((ycc.cb_g[cb] + ycc.cr_g[cr]) >> 16)), green[i]);
                try std.testing.expectEqual(clamp8(a + ycc.cb_b[cb]), blue[i]);
            }
        }
    }
    var la: [19]u8 = undefined;
    var lb: [19]u8 = undefined;
    var lc: [19]u8 = undefined;
    for (0..19) |i| {
        la[i] = @intCast(i * 13);
        lb[i] = @intCast(255 - i * 9);
        lc[i] = @intCast(40 + i * 11);
    }
    inline for (.{ false, true }) |half| {
        var row: [19 * 4]u8 = @splat(7);
        const done = coloursRow(&row, &la, &lb, &lc, 19, half);
        try std.testing.expectEqual(@as(usize, 16), done);
        for (0..16) |x| {
            const a: i32 = la[x];
            const b8 = lb[if (half) x / 2 else x];
            const c8 = lc[if (half) x / 2 else x];
            try std.testing.expectEqual(clamp8(a + ycc.cr_r[c8]), row[x * 4]);
            try std.testing.expectEqual(clamp8(a + ((ycc.cb_g[b8] + ycc.cr_g[c8]) >> 16)), row[x * 4 + 1]);
            try std.testing.expectEqual(clamp8(a + ycc.cb_b[b8]), row[x * 4 + 2]);
            try std.testing.expectEqual(@as(u8, 255), row[x * 4 + 3]);
        }
        try std.testing.expectEqual(@as(u8, 7), row[64]);
    }
}

inline fn clamp8(v: i32) u8 {
    return @intCast(@max(0, @min(255, v)));
}

/// How far to shift a column right to reach a component's sample, when its width divides by a power of two.
fn shiftOf(grow: u32) ?u5 {
    return if (grow != 0 and grow & (grow - 1) == 0) @intCast(@ctz(grow)) else null;
}

/// The size a picture has, without decoding it.
pub fn size(d: []const u8) ?[3]u32 {
    var at: usize = 2;
    if (d.len < 4 or d[0] != 0xff or d[1] != 0xd8) return null;
    while (at + 4 <= d.len) {
        if (d[at] != 0xff) {
            at += 1;
            continue;
        }
        const m = d[at + 1];
        if (m == 0xff) {
            at += 1;
            continue;
        }
        const len = @as(usize, d[at + 2]) << 8 | d[at + 3];
        if ((m >= 0xc0 and m <= 0xc2) and at + 10 <= d.len) {
            return .{ @as(u32, d[at + 7]) << 8 | d[at + 8], @as(u32, d[at + 5]) << 8 | d[at + 6], d[at + 9] };
        }
        if (m == 0xda or m == 0xd9) return null;
        at += 2 + len;
    }
    return null;
}

/// Decodes a picture. The result's data is from `gpa`.
pub fn decode(gpa: Allocator, d: []const u8, opt: Options) Allocator.Error!?Picture {
    if (d.len < 4 or d[0] != 0xff or d[1] != 0xd8) return null;
    var dec = Decoder{ .gpa = gpa, .d = d };
    defer dec.deinit();
    var at: usize = 2;
    var scans: usize = 0;
    while (at + 2 <= d.len) {
        if (d[at] != 0xff) {
            at += 1;
            continue;
        }
        const m = d[at + 1];
        if (m == 0xff or m == 0) {
            at += 1;
            continue;
        }
        if (m == 0xd9) break;
        if (m == 0xd8 or (m >= 0xd0 and m <= 0xd7) or m == 0x01) {
            at += 2;
            continue;
        }
        if (at + 4 > d.len) break;
        const len = @as(usize, d[at + 2]) << 8 | d[at + 3];
        if (len < 2) break;
        const seg = d[@min(at + 4, d.len)..@min(at + 2 + len, d.len)];
        at += 2 + len;
        switch (m) {
            0xc0, 0xc1, 0xc2 => {
                if (dec.framed) return null;
                dec.progressive = m == 0xc2;
                if (!try dec.frame(seg, opt.shrink, opt.max_pixels)) return null;
            },
            0xc3, 0xc5...0xc7, 0xc9...0xcb, 0xcd...0xcf => return null,
            0xda => {
                if (!dec.framed) return null;
                at = dec.scan(seg, at);
                scans += 1;
            },
            else => dec.tables(m, seg),
        }
    }
    if (!dec.framed or scans == 0) return null;
    if (dec.progressive) dec.finish();

    const ow = (dec.w * dec.size + 7) / 8;
    const oh = (dec.h * dec.size + 7) / 8;
    const n: u8 = @intCast(dec.ncomp);
    var transform = opt.transform;
    if (transform < 0) transform = if (n == 3) 1 else 0;
    if (dec.adobe) transform = @intCast(@min(dec.adobe_transform, 2));
    var converts = false;
    if (transform != 0) {
        if (n == 3) {
            const named = dec.comps[0].id == 'R' and dec.comps[1].id == 'G' and dec.comps[2].id == 'B';
            converts = dec.jfif or dec.adobe or !named;
        } else if (n == 4) converts = dec.adobe;
    }
    const step: u8 = if (n == 3 and opt.pixels) 4 else n;
    const out = try bulk.alloc(gpa, u8, @as(usize, ow) * oh * step);
    errdefer bulk.free(gpa, out);
    var y: u32 = 0;
    while (y < oh) : (y += 1) {
        const row = out[@as(usize, y) * ow * step ..][0 .. @as(usize, ow) * step];
        var lines: [4][*]const u8 = undefined;
        for (0..n) |i| {
            const c = &dec.comps[i];
            const cy = @min(y / c.grow_v, c.bh * c.nv - 1);
            lines[i] = c.plane.ptr + @as(usize, cy) * c.stride;
        }
        const g = [4]u32{ dec.comps[0].grow_h, dec.comps[1].grow_h, dec.comps[2].grow_h, dec.comps[3].grow_h };
        if (n == 1) {
            if (g[0] == 1) {
                @memcpy(row, lines[0][0..ow]);
            } else for (0..ow) |x| {
                row[x] = lines[0][x / g[0]];
            }
        } else if (n == 3) {
            const s0 = shiftOf(g[0]);
            const s1 = shiftOf(g[1]);
            const s2 = shiftOf(g[2]);
            if (s0 != null and s1 != null and s2 != null) {
                // Widths that divide by powers of two, which is nearly every picture: no division for a pixel.
                const la = lines[0][0 .. ((ow - 1) >> s0.?) + 1];
                const lb = lines[1][0 .. ((ow - 1) >> s1.?) + 1];
                const lc = lines[2][0 .. ((ow - 1) >> s2.?) + 1];
                var done: usize = 0;
                if (converts and step == 4 and s0.? == 0 and s1.? == s2.? and s1.? <= 1) {
                    done = if (s1.? == 1) coloursRow(row, la, lb, lc, ow, true) else coloursRow(row, la, lb, lc, ow, false);
                }
                switch (step) {
                    inline 3, 4 => |bytes| for (done..ow) |x| {
                        const a: i32 = la[x >> s0.?];
                        const b8 = lb[x >> s1.?];
                        const c8 = lc[x >> s2.?];
                        var px: [bytes]u8 = @splat(255);
                        if (converts) {
                            px[0] = clamp8(a + ycc.cr_r[c8]);
                            px[1] = clamp8(a + ((ycc.cb_g[b8] + ycc.cr_g[c8]) >> 16));
                            px[2] = clamp8(a + ycc.cb_b[b8]);
                        } else {
                            px[0] = @intCast(a);
                            px[1] = b8;
                            px[2] = c8;
                        }
                        row[x * bytes ..][0..bytes].* = px;
                    },
                    else => unreachable,
                }
            } else for (0..ow) |x| {
                const a: i32 = lines[0][x / g[0]];
                const b8 = lines[1][x / g[1]];
                const c8 = lines[2][x / g[2]];
                if (converts) {
                    row[x * step] = clamp8(a + ycc.cr_r[c8]);
                    row[x * step + 1] = clamp8(a + ((ycc.cb_g[b8] + ycc.cr_g[c8]) >> 16));
                    row[x * step + 2] = clamp8(a + ycc.cb_b[b8]);
                } else {
                    row[x * step] = @intCast(a);
                    row[x * step + 1] = b8;
                    row[x * step + 2] = c8;
                }
                if (step == 4) row[x * 4 + 3] = 255;
            }
        } else {
            for (0..ow) |x| {
                const a: i32 = lines[0][x / g[0]];
                const b8 = lines[1][x / g[1]];
                const c8 = lines[2][x / g[2]];
                const k = lines[3][x / g[3]];
                if (converts) {
                    row[x * 4] = 255 - clamp8(a + ycc.cr_r[c8]);
                    row[x * 4 + 1] = 255 - clamp8(a + ((ycc.cb_g[b8] + ycc.cr_g[c8]) >> 16));
                    row[x * 4 + 2] = 255 - clamp8(a + ycc.cb_b[b8]);
                } else {
                    row[x * 4] = @intCast(a);
                    row[x * 4 + 1] = b8;
                    row[x * 4 + 2] = c8;
                }
                row[x * 4 + 3] = k;
            }
        }
    }
    return .{ .w = ow, .h = oh, .n = n, .step = step, .data = out };
}

test "the inverse transform of a flat block and of one wave" {
    var f: [64]i32 = @splat(0);
    f[0] = 80;
    var out: [256]u8 = undefined;
    inverse(&f, 8, 8, 0, 0, &out, 16);
    try std.testing.expectEqual(@as(u8, 138), out[0]);
    try std.testing.expectEqual(@as(u8, 138), out[7 * 16 + 7]);
    // The lowest horizontal wave: bright on the left, dark on the right, the same in every row and at every size.
    f[1] = 160;
    inverse(&f, 8, 8, 1, 0, &out, 16);
    try std.testing.expectEqual(@as(u8, 138 + 28), out[0]);
    try std.testing.expectEqual(@as(u8, 138 - 28), out[7]);
    try std.testing.expectEqual(out[0], out[5 * 16]);
    inverse(&f, 16, 16, 1, 0, &out, 16);
    try std.testing.expectEqual(@as(u8, 138 + 28), out[0]);
    try std.testing.expectEqual(@as(u8, 138 - 28), out[15 * 16 + 15]);
    inverse(&f, 2, 2, 1, 0, &out, 16);
    try std.testing.expectEqual(@as(u8, 138 + 20), out[0]);
    try std.testing.expectEqual(@as(u8, 138 - 20), out[1]);
    inverse(&f, 1, 1, 1, 0, &out, 16);
    try std.testing.expectEqual(@as(u8, 138), out[0]);
}
