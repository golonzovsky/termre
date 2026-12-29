//! Making pictures smaller the way mupdf does: whole halvings by averaging, then a tent-shaped filter to the exact
//! size, with the same weights and rounding.
const std = @import("std");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");

/// For each sample of the result, the `k` samples of the source it is made from, starting at `first`, and their
/// weights: every sample has the same number, with noughts where fewer count, so the loops have no inner count.
const Taps = struct {
    k: u32,
    first: []u32,
    w: []u16,
    /// For pixels of four bytes taken two at a time: each weight of a pair of samples four times over, the first
    /// sample's then the second's.
    pairs: []u16 = &.{},

    fn deinit(t: *Taps, gpa: Allocator) void {
        gpa.free(t.first);
        gpa.free(t.w);
        gpa.free(t.pairs);
    }

    fn pairUp(t: *Taps, gpa: Allocator) Allocator.Error!void {
        const k: usize = t.k;
        const count = t.first.len / 2;
        t.pairs = try gpa.alloc(u16, count * k * 8);
        for (0..count) |p| {
            for (0..k) |i| {
                const at = t.pairs[(p * k + i) * 8 ..][0..8];
                at[0..4].* = @splat(t.w[p * 2 * k + i]);
                at[4..8].* = @splat(t.w[(p * 2 + 1) * k + i]);
            }
        }
    }
};

fn taps(gpa: Allocator, src: u32, dst: u32) Allocator.Error!Taps {
    const sf: f32 = @floatFromInt(src);
    const df: f32 = @floatFromInt(dst);
    const down = dst < src;
    const f: f32 = if (down) df / sf else 1;
    const g: f32 = if (down) 1 else sf / df;
    const window: f32 = 1 / f;
    const most: usize = @as(usize, @intFromFloat(@ceil(window))) * 2 + 3;
    const first = try gpa.alloc(u32, dst);
    errdefer gpa.free(first);
    const count = try gpa.alloc(u32, dst);
    defer gpa.free(count);
    const all = try gpa.alloc(i32, @as(usize, dst) * most);
    defer gpa.free(all);
    var k: u32 = 1;
    for (0..dst) |j| {
        const jf: f32 = @floatFromInt(j);
        const centre = (jf + 0.5) * sf / df - 0.5;
        var l: i64 = @intFromFloat(@ceil(centre - window));
        const r: i64 = @intFromFloat(@floor(centre + window));
        const w = all[j * most ..][0..most];
        var lead: i64 = -1;
        var n: usize = 0;
        while (l <= r) : (l += 1) {
            var dist = jf + 0.5 - ((@as(f32, @floatFromInt(l)) + 0.5) * df / sf);
            dist *= g;
            if (dist < 0) dist = -dist;
            const v: f32 = if (dist >= 1) 0 else 1 - dist;
            const weight: i32 = @intFromFloat(256 * (v * f) + 0.5);
            if (l < 0 or l >= src or weight == 0) continue;
            if (lead < 0) lead = l;
            const slot: usize = @intCast(l - lead);
            if (slot >= most) break;
            while (n < slot) : (n += 1) w[n] = 0;
            if (slot == n) {
                w[n] = weight;
                n += 1;
            } else w[slot] += weight;
        }
        if (n == 0) {
            lead = std.math.clamp(@as(i64, @intFromFloat(@floor(centre))), 0, @as(i64, src) - 1);
            w[0] = 1;
            n = 1;
        }
        // The weights of one sample add up to 256: what is missing goes to the largest.
        var sum: i32 = 0;
        var top: usize = 0;
        for (0..n) |i| {
            sum += w[i];
            if (w[i] > w[top]) top = i;
        }
        w[top] += 256 - sum;
        first[j] = @intCast(lead);
        count[j] = @intCast(n);
        k = @max(k, count[j]);
    }
    k = @min(k, src);
    const packed_w = try gpa.alloc(u16, @as(usize, dst) * k);
    errdefer gpa.free(packed_w);
    @memset(packed_w, 0);
    for (0..dst) |j| {
        // A window that would run off the end is moved back, its weights with it.
        var lead = first[j];
        var skip: u32 = 0;
        if (lead + k > src) {
            skip = lead + k - src;
            lead = src - k;
        }
        const n = @min(count[j], k - skip);
        for (0..n) |i| packed_w[j * k + skip + i] = @intCast(std.math.clamp(all[j * most + i], 0, 256));
        first[j] = lead;
    }
    return .{ .k = k, .first = first, .w = packed_w };
}

const Lanes = @Vector(16, u16);

/// A picture of `n` bytes per pixel made smaller to `dw` by `dh`. The result is from `gpa`.
pub fn fit(gpa: Allocator, src: []const u8, sw: u32, sh: u32, n: u32, dw: u32, dh: u32) Allocator.Error![]u8 {
    var cols = try taps(gpa, sw, dw);
    defer cols.deinit(gpa);
    var rows = try taps(gpa, sh, dh);
    defer rows.deinit(gpa);
    if (n == 4 and cols.k <= 6) try cols.pairUp(gpa);
    const out = try bulk.alloc(gpa, u8, @as(usize, dw) * dh * n);
    errdefer bulk.free(gpa, out);
    // Source rows made narrow are kept while result rows still need them.
    const most: usize = rows.k;
    const line = @as(usize, dw) * n;
    const ring = try gpa.alloc(u8, line * most);
    defer gpa.free(ring);
    var have_to: u32 = 0;
    var held: [16][]const u8 = undefined;
    for (0..dh) |y| {
        const first = rows.first[y];
        if (have_to < first) have_to = first;
        while (have_to < first + rows.k) : (have_to += 1) {
            narrow(src[@as(usize, have_to) * sw * n ..][0 .. @as(usize, sw) * n], ring[(have_to % most) * line ..][0..line], &cols, n);
        }
        const dst = out[y * line ..][0..line];
        const w = rows.w[y * most ..][0..most];
        if (most > held.len) {
            for (dst, 0..) |*o, x| {
                var acc: u32 = 128;
                for (w, 0..) |k, i| acc +%= @as(u32, ring[((first + i) % most) * line + x]) *% k;
                o.* = @truncate(acc >> 8);
            }
            continue;
        }
        for (0..most) |i| held[i] = ring[((first + i) % most) * line ..][0..line];
        switch (most) {
            inline 1...6 => |k| blend(k, dst, held[0..k], w[0..k]),
            else => blendAny(dst, held[0..most], w),
        }
    }
    return out;
}

/// One row from `k` rows by their weights. No sum passes 16 bits: the weights of a sample add up to 256.
fn blend(comptime k: usize, dst: []u8, from: *const [k][]const u8, w: *const [k]u16) void {
    const line = dst.len;
    var x: usize = 0;
    while (x + 16 <= line) : (x += 16) {
        var acc: Lanes = @splat(128);
        inline for (0..k) |i| acc +%= @as(Lanes, @as(@Vector(16, u8), from[i][x..][0..16].*)) *% @as(Lanes, @splat(w[i]));
        dst[x..][0..16].* = @as(@Vector(16, u8), @truncate(acc >> @splat(8)));
    }
    while (x < line) : (x += 1) {
        var acc: u32 = 128;
        inline for (0..k) |i| acc +%= @as(u32, from[i][x]) *% w[i];
        dst[x] = @truncate(acc >> 8);
    }
}

fn blendAny(dst: []u8, from: []const []const u8, w: []const u16) void {
    for (dst, 0..) |*o, x| {
        var acc: u32 = 128;
        for (from, w) |row, k| acc +%= @as(u32, row[x]) *% k;
        o.* = @truncate(acc >> 8);
    }
}

fn narrow(src: []const u8, dst: []u8, cols: *const Taps, n: u32) void {
    switch (cols.k) {
        inline 1...6 => |k| switch (n) {
            inline 1, 4 => |c| narrowBy(k, c, src, dst, cols),
            else => narrowAny(src, dst, cols, n),
        },
        else => narrowAny(src, dst, cols, n),
    }
}

fn narrowBy(comptime k: usize, comptime n: usize, src: []const u8, dst: []u8, cols: *const Taps) void {
    const dw = cols.first.len;
    if (src.len < @as(usize, cols.first[dw - 1] + k) * n or dst.len < dw * n) return;
    if (n == 1) {
        for (dst[0..dw], cols.first, 0..) |*o, first, x| {
            const w = cols.w[x * k ..][0..k];
            const s = src[first..][0..k];
            var acc: u32 = 128;
            inline for (0..k) |i| acc +%= @as(u32, s[i]) *% w[i];
            o.* = @truncate(acc >> 8);
        }
        return;
    }
    var done: usize = 0;
    if (cols.pairs.len == (dw / 2) * k * 8) {
        const Two = @Vector(8, u16);
        while (done + 2 <= dw) : (done += 2) {
            const s0 = src[@as(usize, cols.first[done]) * 4 ..][0 .. k * 4];
            const s1 = src[@as(usize, cols.first[done + 1]) * 4 ..][0 .. k * 4];
            const w = cols.pairs[(done / 2) * k * 8 ..][0 .. k * 8];
            var acc: Two = @splat(128);
            inline for (0..k) |i| {
                const a: @Vector(4, u8) = s0[i * 4 ..][0..4].*;
                const b: @Vector(4, u8) = s1[i * 4 ..][0..4].*;
                const both: @Vector(8, u8) = @shuffle(u8, a, b, [8]i32{ 0, 1, 2, 3, -1, -2, -3, -4 });
                acc +%= @as(Two, both) *% @as(Two, w[i * 8 ..][0..8].*);
            }
            dst[done * 4 ..][0..8].* = @as(@Vector(8, u8), @truncate(acc >> @splat(8)));
        }
    }
    const V = @Vector(4, u16);
    for (cols.first[done..], done..) |first, x| {
        const w = cols.w[x * k ..][0..k];
        const s = src[@as(usize, first) * 4 ..][0 .. k * 4];
        var acc: V = @splat(128);
        inline for (0..k) |i| acc +%= @as(V, @as(@Vector(4, u8), s[i * 4 ..][0..4].*)) *% @as(V, @splat(w[i]));
        dst[x * 4 ..][0..4].* = @as(@Vector(4, u8), @truncate(acc >> @splat(8)));
    }
}

fn narrowAny(src: []const u8, dst: []u8, cols: *const Taps, n: u32) void {
    const k = cols.k;
    for (cols.first, 0..) |first, x| {
        const w = cols.w[x * k ..][0..k];
        for (0..n) |c| {
            var acc: u32 = 128;
            var at = @as(usize, first) * n + c;
            for (w) |weight| {
                acc +%= @as(u32, src[at]) *% weight;
                at += n;
            }
            dst[x * n + c] = @truncate(acc >> 8);
        }
    }
}

/// Gathers rows of a picture into one that is `1 << shift` times smaller each way, averaging as mupdf does: whole
/// squares by a shift, what is left over at the right and bottom by a division.
pub const Halver = struct {
    gpa: Allocator,
    w: u32,
    n: u32,
    shift: u5,
    out_w: u32,
    acc: []u32,
    rows: u32 = 0,
    out: []u8 = &.{},
    used: usize = 0,

    pub fn init(gpa: Allocator, w: u32, n: u32, shift: u5) Allocator.Error!Halver {
        const f = @as(u32, 1) << shift;
        const out_w = (w + f - 1) / f;
        const acc = try gpa.alloc(u32, @as(usize, out_w) * n);
        @memset(acc, 0);
        return .{ .gpa = gpa, .w = w, .n = n, .shift = shift, .out_w = out_w, .acc = acc };
    }

    pub fn deinit(h: *Halver) void {
        h.gpa.free(h.acc);
        bulk.free(h.gpa, h.out);
        h.out = &.{};
    }

    /// Makes room for a picture of `rows` rows gathered, so that none of it is moved later.
    pub fn reserve(h: *Halver, rows: usize) Allocator.Error!void {
        const f = @as(usize, 1) << h.shift;
        try h.grow(@as(usize, h.out_w) * h.n * ((rows + f - 1) >> h.shift));
    }

    fn grow(h: *Halver, to: usize) Allocator.Error!void {
        if (to <= h.out.len) return;
        const more = try bulk.alloc(h.gpa, u8, to);
        @memcpy(more[0..h.used], h.out[0..h.used]);
        bulk.free(h.gpa, h.out);
        h.out = more;
    }

    fn room(h: *Halver, n: usize) Allocator.Error![]u8 {
        if (h.used + n > h.out.len) try h.grow(@max(h.used + n, h.out.len * 2, 4096));
        const at = h.used;
        h.used += n;
        return h.out[at..][0..n];
    }

    pub fn row(h: *Halver, src: []const u8) Allocator.Error!void {
        if (h.shift == 0) {
            const count = @as(usize, h.w) * h.n;
            @memcpy(try h.room(count), src[0..count]);
            return;
        }
        const n = h.n;
        const f = @as(usize, 1) << h.shift;
        if (n == 1) {
            const whole = h.w >> h.shift;
            var x: usize = 0;
            if (f == 2) {
                // Sixteen samples are eight pairs: each pair's sum is the low byte of a word plus its high byte.
                const Words = @Vector(8, u16);
                while (x + 8 <= whole) : (x += 8) {
                    const words: Words = @bitCast(src[x * 2 ..][0..16].*);
                    const sums = (words & @as(Words, @splat(0xff))) + (words >> @splat(8));
                    h.acc[x..][0..8].* = @as(@Vector(8, u32), h.acc[x..][0..8].*) +% @as(@Vector(8, u32), sums);
                }
            }
            while (x < whole) : (x += 1) {
                var sum: u32 = 0;
                for (src[x * f ..][0..f]) |v| sum +%= v;
                h.acc[x] +%= sum;
            }
            for (whole * f..h.w) |i| h.acc[whole] +%= src[i];
        } else if (n == 4) {
            const Four = @Vector(4, u32);
            const whole = h.w >> h.shift;
            for (0..whole) |x| {
                var sum: Four = @splat(0);
                for (0..f) |k| sum +%= @as(Four, @as(@Vector(4, u8), src[(x * f + k) * 4 ..][0..4].*));
                h.acc[x * 4 ..][0..4].* = @as(Four, h.acc[x * 4 ..][0..4].*) +% sum;
            }
            for (whole * f..h.w) |i| {
                for (0..4) |c| h.acc[whole * 4 + c] +%= src[i * 4 + c];
            }
        } else {
            for (0..h.w) |x| {
                const o = (x >> h.shift) * n;
                for (0..n) |c| h.acc[o + c] += src[x * n + c];
            }
        }
        h.rows += 1;
        if (h.rows == f) try h.flush();
    }

    /// A row of three bytes a pixel for a gatherer of four: the fourth is 255.
    pub fn rowRgb(h: *Halver, src: []const u8) Allocator.Error!void {
        std.debug.assert(h.n == 4);
        const w: usize = h.w;
        if (h.shift == 0) {
            const dst = try h.room(w * 4);
            // Four bytes are read for three: all but the last pixel have a byte after them.
            for (0..w - 1) |x| {
                const v = std.mem.readInt(u32, src[x * 3 ..][0..4], .little) | 0xff00_0000;
                std.mem.writeInt(u32, dst[x * 4 ..][0..4], v, .little);
            }
            dst[(w - 1) * 4 ..][0..4].* = .{ src[(w - 1) * 3], src[(w - 1) * 3 + 1], src[(w - 1) * 3 + 2], 255 };
            return;
        }
        const f = @as(usize, 1) << h.shift;
        const whole = h.w >> h.shift;
        for (0..whole) |x| {
            var r: u32 = 0;
            var g: u32 = 0;
            var b: u32 = 0;
            for (0..f) |k| {
                const p = src[(x * f + k) * 3 ..][0..3];
                r +%= p[0];
                g +%= p[1];
                b +%= p[2];
            }
            const a = h.acc[x * 4 ..][0..4];
            a[0] +%= r;
            a[1] +%= g;
            a[2] +%= b;
            a[3] +%= @intCast(255 * f);
        }
        for (whole * f..w) |i| {
            const a = h.acc[whole * 4 ..][0..4];
            a[0] +%= src[i * 3];
            a[1] +%= src[i * 3 + 1];
            a[2] +%= src[i * 3 + 2];
            a[3] +%= 255;
        }
        h.rows += 1;
        if (h.rows == f) try h.flush();
    }

    fn flush(h: *Halver) Allocator.Error!void {
        if (h.rows == 0) return;
        const f = @as(u32, 1) << h.shift;
        const n = h.n;
        const dst = try h.room(@as(usize, h.out_w) * n);
        const whole = h.w >> h.shift;
        if (h.rows == f) {
            const by: u5 = h.shift * 2;
            for (0..whole * n) |i| dst[i] = @intCast(h.acc[i] >> by);
        } else {
            const div = h.rows * f;
            for (0..whole * n) |i| dst[i] = @intCast(h.acc[i] / div);
        }
        if (whole < h.out_w) {
            const div = h.rows * (h.w - whole * f);
            for (0..n) |c| dst[whole * n + c] = @intCast(h.acc[whole * n + c] / div);
        }
        @memset(h.acc, 0);
        h.rows = 0;
    }

    /// The gathered picture; the caller owns it.
    pub fn finish(h: *Halver) Allocator.Error![]u8 {
        try h.flush();
        var out = h.out;
        if (h.used != out.len) {
            out = try bulk.alloc(h.gpa, u8, h.used);
            @memcpy(out, h.out[0..h.used]);
            bulk.free(h.gpa, h.out);
        }
        h.out = &.{};
        h.used = 0;
        return out;
    }
};

const pair_counts: [256][4]u8 = counts: {
    @setEvalBranchQuota(10000);
    var t: [256][4]u8 = undefined;
    for (0..256) |v| {
        for (0..4) |k| t[v][k] = @popCount(@as(u8, @intCast((v >> (6 - 2 * k)) & 3)));
    }
    break :counts t;
};

/// A picture of one bit a sample, rows of `stride` bytes with the first sample in the top bit, as a picture of
/// bytes `1 << shift` times smaller each way: a clear bit is worth `v0`, a set one `v1`, and each byte is the
/// mean of its square as `Halver` takes it. The caller owns the result.
pub fn bits(gpa: Allocator, src: []const u8, w: u32, h: u32, stride: usize, shift: u5, v0: u8, v1: u8) Allocator.Error![]u8 {
    const f = @as(u32, 1) << shift;
    const out_w = (w + f - 1) / f;
    const out_h = (h + f - 1) / f;
    const out = try bulk.alloc(gpa, u8, @as(usize, out_w) * out_h);
    errdefer gpa.free(out);
    if (out.len == 0) return out;
    const used = (w + 7) / 8;
    const last_mask: u8 = if (w & 7 == 0) 0xff else @as(u8, 0xff) << @intCast(8 - (w & 7));
    if (shift == 0) {
        var table: [256][8]u8 = undefined;
        for (0..256) |v| {
            for (0..8) |k| table[v][k] = if ((v >> @intCast(7 - k)) & 1 != 0) v1 else v0;
        }
        for (0..h) |y| {
            const dst = out[y * w ..][0..w];
            const at = y * stride;
            if (at + used > src.len) {
                @memset(dst, v0);
                continue;
            }
            const row = src[at..][0..used];
            const whole = w / 8;
            for (row[0..whole], 0..) |v, i| dst[i * 8 ..][0..8].* = table[v];
            for (whole * 8..w) |x| dst[x] = table[row[whole]][x & 7];
        }
        return out;
    }
    const acc = try gpa.alloc(u32, out_w);
    defer gpa.free(acc);
    const whole = w >> shift;
    const lo: u32 = v0;
    const hi: u32 = v1;
    for (0..out_h) |oy| {
        @memset(acc, 0);
        const y0 = oy * f;
        const y1 = @min(y0 + f, h);
        for (y0..y1) |y| {
            const at = y * stride;
            if (at + used > src.len) continue;
            const row = src[at..][0..used];
            const tail = row[used - 1] & last_mask;
            switch (shift) {
                1 => {
                    for (row[0 .. used - 1], 0..) |v, i| {
                        const c = pair_counts[v];
                        inline for (0..4) |k| acc[i * 4 + k] += c[k];
                    }
                    const c = pair_counts[tail];
                    for (0..4) |k| {
                        if ((used - 1) * 4 + k < out_w) acc[(used - 1) * 4 + k] += c[k];
                    }
                },
                2 => {
                    for (row[0 .. used - 1], 0..) |v, i| {
                        acc[i * 2] += @popCount(v >> 4);
                        acc[i * 2 + 1] += @popCount(v & 15);
                    }
                    acc[(used - 1) * 2] += @popCount(tail >> 4);
                    if ((used - 1) * 2 + 1 < out_w) acc[(used - 1) * 2 + 1] += @popCount(tail & 15);
                },
                else => {
                    const each = f / 8;
                    var x: usize = 0;
                    var i: usize = 0;
                    while (i + each <= used - 1) : (x += 1) {
                        var n: u32 = 0;
                        var k: usize = 0;
                        while (k + 8 <= each) : (k += 8) n += @popCount(std.mem.readInt(u64, row[i + k ..][0..8], .little));
                        while (k < each) : (k += 1) n += @popCount(row[i + k]);
                        acc[x] += n;
                        i += each;
                    }
                    while (i < used - 1) : (i += 1) acc[x] += @popCount(row[i]);
                    acc[(used - 1) / each] += @popCount(tail);
                },
            }
        }
        const rows: u32 = @intCast(y1 - y0);
        const dst = out[oy * out_w ..][0..out_w];
        if (rows == f) {
            const by: u5 = shift * 2;
            const all = f * f;
            for (dst[0..whole], acc[0..whole]) |*o, n| o.* = @intCast((n * hi + (all - n) * lo) >> by);
        } else {
            const all = rows * f;
            for (dst[0..whole], acc[0..whole]) |*o, n| o.* = @intCast((n * hi + (all - n) * lo) / all);
        }
        if (whole < out_w) {
            const all = rows * (w - whole * f);
            const n = acc[whole];
            dst[whole] = @intCast((n * hi + (all - n) * lo) / all);
        }
    }
    return out;
}

test "one-bit pictures average as their bytes would" {
    const gpa = std.testing.allocator;
    var rng = std.Random.DefaultPrng.init(7);
    const r = rng.random();
    const sizes = [_][2]u32{ .{ 1, 1 }, .{ 7, 3 }, .{ 8, 8 }, .{ 9, 5 }, .{ 37, 21 }, .{ 64, 64 }, .{ 130, 67 }, .{ 257, 33 } };
    for (sizes) |wh| {
        const w = wh[0];
        const h = wh[1];
        const stride = (w + 7) / 8 + 1;
        const src = try gpa.alloc(u8, stride * h);
        defer gpa.free(src);
        r.bytes(src);
        const line = try gpa.alloc(u8, w);
        defer gpa.free(line);
        for ([_][2]u8{ .{ 0, 255 }, .{ 255, 0 }, .{ 40, 200 } }) |v| {
            var shift: u5 = 0;
            while (shift <= 5) : (shift += 1) {
                const got = try bits(gpa, src, w, h, stride, shift, v[0], v[1]);
                defer gpa.free(got);
                var halver = try Halver.init(gpa, w, 1, shift);
                defer halver.deinit();
                for (0..h) |y| {
                    for (line, 0..) |*o, x| o.* = if ((src[y * stride + x / 8] >> @intCast(7 - (x & 7))) & 1 != 0) v[1] else v[0];
                    try halver.row(line);
                }
                const want = try halver.finish();
                defer gpa.free(want);
                try std.testing.expectEqualSlices(u8, want, got);
            }
        }
    }
}

test "the quick ways of gathering rows agree with the plain one" {
    const gpa = std.testing.allocator;
    var rng = std.Random.DefaultPrng.init(11);
    const r = rng.random();
    for ([_][2]u32{ .{ 1, 1 }, .{ 2, 2 }, .{ 17, 5 }, .{ 40, 9 }, .{ 131, 6 } }) |wh| {
        const w = wh[0];
        const rows = wh[1];
        const rgb = try gpa.alloc(u8, w * 3);
        defer gpa.free(rgb);
        const px = try gpa.alloc(u8, w * 4);
        defer gpa.free(px);
        const grey = try gpa.alloc(u8, w * 2);
        defer gpa.free(grey);
        var shift: u5 = 0;
        while (shift <= 3) : (shift += 1) {
            var quick = try Halver.init(gpa, w, 4, shift);
            defer quick.deinit();
            var plain = try Halver.init(gpa, w * 4, 1, 0);
            defer plain.deinit();
            // The plain gatherer of two-byte pixels stands in for a slow one of any width.
            var two = try Halver.init(gpa, w, 2, shift);
            defer two.deinit();
            var one_a = try Halver.init(gpa, w, 1, shift);
            defer one_a.deinit();
            var one_b = try Halver.init(gpa, w, 1, shift);
            defer one_b.deinit();
            var four = try Halver.init(gpa, w, 4, shift);
            defer four.deinit();
            for (0..rows) |_| {
                r.bytes(rgb);
                for (0..w) |x| {
                    px[x * 4 ..][0..4].* = .{ rgb[x * 3], rgb[x * 3 + 1], rgb[x * 3 + 2], 255 };
                    grey[x * 2] = rgb[x * 3];
                    grey[x * 2 + 1] = rgb[x * 3 + 1];
                }
                try quick.rowRgb(rgb);
                try four.row(px);
                try two.row(grey);
                for (0..w) |x| px[x] = rgb[x * 3];
                try one_a.row(px[0..w]);
                for (0..w) |x| px[x] = rgb[x * 3 + 1];
                try one_b.row(px[0..w]);
            }
            const a = try quick.finish();
            defer gpa.free(a);
            const b = try four.finish();
            defer gpa.free(b);
            try std.testing.expectEqualSlices(u8, b, a);
            const c = try two.finish();
            defer gpa.free(c);
            const d = try one_a.finish();
            defer gpa.free(d);
            const e = try one_b.finish();
            defer gpa.free(e);
            for (0..d.len) |i| {
                try std.testing.expectEqual(c[i * 2], d[i]);
                try std.testing.expectEqual(c[i * 2 + 1], e[i]);
                try std.testing.expectEqual(a[i * 4], d[i]);
                try std.testing.expectEqual(a[i * 4 + 1], e[i]);
                try std.testing.expectEqual(@as(u8, 255), a[i * 4 + 3]);
            }
        }
    }
}

test "halving averages squares and leftovers" {
    const gpa = std.testing.allocator;
    var h = try Halver.init(gpa, 5, 1, 1);
    defer h.deinit();
    try h.row(&.{ 10, 20, 30, 40, 50 });
    try h.row(&.{ 10, 20, 30, 41, 60 });
    try h.row(&.{ 100, 101, 0, 0, 7 });
    const out = try h.finish();
    defer gpa.free(out);
    try std.testing.expectEqualSlices(u8, &.{ 15, 35, 55, 100, 0, 7 }, out);
}

test "pixels of four bytes are fitted as each of their bytes would be alone" {
    const gpa = std.testing.allocator;
    var rng = std.Random.DefaultPrng.init(21);
    const r = rng.random();
    for ([_][4]u32{ .{ 9, 7, 4, 3 }, .{ 40, 31, 13, 30 }, .{ 64, 20, 63, 7 }, .{ 100, 50, 17, 9 }, .{ 33, 9, 16, 5 }, .{ 300, 4, 20, 3 } }) |c| {
        const sw = c[0];
        const sh = c[1];
        const px = try gpa.alloc(u8, sw * sh * 4);
        defer gpa.free(px);
        r.bytes(px);
        const all = try fit(gpa, px, sw, sh, 4, c[2], c[3]);
        defer gpa.free(all);
        const one = try gpa.alloc(u8, sw * sh);
        defer gpa.free(one);
        for (0..4) |lane| {
            for (one, 0..) |*o, i| o.* = px[i * 4 + lane];
            const part = try fit(gpa, one, sw, sh, 1, c[2], c[3]);
            defer gpa.free(part);
            for (part, 0..) |v, i| try std.testing.expectEqual(v, all[i * 4 + lane]);
        }
    }
}

test "fitting keeps flat colour flat and averages" {
    const gpa = std.testing.allocator;
    var src: [64 * 4]u8 = undefined;
    for (0..64) |i| src[i * 4 ..][0..4].* = .{ 200, 100, 50, 255 };
    const flat = try fit(gpa, &src, 8, 8, 4, 3, 5);
    defer gpa.free(flat);
    for (0..15) |i| try std.testing.expectEqualSlices(u8, &.{ 200, 100, 50, 255 }, flat[i * 4 ..][0..4]);

    // A row of 0 and 255 in turn made half as wide: each result sample is a tent over four source samples.
    var bars: [8]u8 = .{ 0, 255, 0, 255, 0, 255, 0, 255 };
    const half = try fit(gpa, &bars, 8, 1, 1, 4, 1);
    defer gpa.free(half);
    try std.testing.expectEqual(@as(usize, 4), half.len);
    try std.testing.expectEqual(@as(u8, 128), half[1]);
    try std.testing.expectEqual(@as(u8, 128), half[2]);
}
