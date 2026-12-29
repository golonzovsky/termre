//! Stream filters: Flate, LZW, ASCII85, ASCIIHex, RunLength, and the PNG and TIFF predictors.
const std = @import("std");
const Allocator = std.mem.Allocator;
const inflating = @import("inflate.zig");

/// Inflates zlib data, keeping whatever came out before an error.
pub fn inflate(gpa: Allocator, data: []const u8, hint: usize) ![]u8 {
    const out = try inflating.inflate(gpa, data, true, if (hint > 0) hint else data.len * 3);
    if (out.len > 0 or data.len < 3) return out;
    gpa.free(out);
    // Old Acrobat writes a zlib header that declares a smaller window than the data uses; some files have none.
    const bare = try inflating.inflate(gpa, data[2..], false, data.len * 3);
    if (bare.len > 0) return bare;
    gpa.free(bare);
    return inflating.inflate(gpa, data, false, data.len * 3);
}

pub fn lzw(gpa: Allocator, data: []const u8, early: bool) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    try out.ensureTotalCapacity(gpa, data.len * 3);
    const Entry = struct { prev: u16, len: u16, first: u8, last: u8 };
    var table: [4096]Entry = undefined;
    for (0..256) |i| table[i] = .{ .prev = 0xffff, .len = 1, .first = @intCast(i), .last = @intCast(i) };
    var next: u32 = 258;
    var bits: u5 = 9;
    var acc: u32 = 0;
    var have: u5 = 0;
    var prev: u32 = 0xffff;
    var at: usize = 0;
    const off: u32 = if (early) 1 else 0;
    while (true) {
        while (have < bits) {
            if (at >= data.len) return out.toOwnedSlice(gpa);
            acc = (acc << 8) | data[at];
            at += 1;
            have += 8;
        }
        const code: u32 = (acc >> (have - bits)) & ((@as(u32, 1) << bits) - 1);
        have -= bits;
        if (code == 257) break;
        if (code == 256) {
            next = 258;
            bits = 9;
            prev = 0xffff;
            continue;
        }
        var cur = code;
        if (code >= next) {
            // The code about to be made: the last string plus its own first byte.
            if (prev == 0xffff or code != next) break;
            cur = prev;
        }
        const len: usize = table[cur].len;
        const extra: usize = if (code >= next) 1 else 0;
        const start = out.items.len;
        try out.resize(gpa, start + len + extra);
        var i = len;
        var c = cur;
        while (i > 0) : (i -= 1) {
            out.items[start + i - 1] = table[c].last;
            c = table[c].prev;
        }
        const first = out.items[start];
        if (extra == 1) out.items[start + len] = first;
        if (prev != 0xffff and next < 4096) {
            table[next] = .{ .prev = @intCast(prev), .len = table[prev].len + 1, .first = table[prev].first, .last = first };
            next += 1;
            if (next + off >= (@as(u32, 1) << bits) and bits < 12) bits += 1;
        }
        prev = code;
    }
    return out.toOwnedSlice(gpa);
}

pub fn ascii85(gpa: Allocator, data: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    try out.ensureTotalCapacity(gpa, data.len);
    var group: [5]u32 = undefined;
    var n: usize = 0;
    for (data) |ch| {
        if (ch == '~') break;
        if (ch == 'z' and n == 0) {
            try out.appendSlice(gpa, &.{ 0, 0, 0, 0 });
            continue;
        }
        if (ch < '!' or ch > 'u') continue;
        group[n] = ch - '!';
        n += 1;
        if (n == 5) {
            const v: u32 = ((group[0] *% 85 +% group[1]) *% 85 +% group[2]) *% 85 *% 85 +% group[3] *% 85 +% group[4];
            try out.appendSlice(gpa, &.{ @truncate(v >> 24), @truncate(v >> 16), @truncate(v >> 8), @truncate(v) });
            n = 0;
        }
    }
    if (n > 1) {
        for (n..5) |i| group[i] = 84;
        const v: u32 = ((group[0] *% 85 +% group[1]) *% 85 +% group[2]) *% 85 *% 85 +% group[3] *% 85 +% group[4];
        const bytes = [4]u8{ @truncate(v >> 24), @truncate(v >> 16), @truncate(v >> 8), @truncate(v) };
        try out.appendSlice(gpa, bytes[0 .. n - 1]);
    }
    return out.toOwnedSlice(gpa);
}

pub fn hexValue(c: u8) ?u8 {
    return switch (c) {
        '0'...'9' => c - '0',
        'a'...'f' => c - 'a' + 10,
        'A'...'F' => c - 'A' + 10,
        else => null,
    };
}

pub fn asciiHex(gpa: Allocator, data: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    try out.ensureTotalCapacity(gpa, data.len / 2 + 1);
    var hi: ?u8 = null;
    for (data) |ch| {
        if (ch == '>') break;
        const v = hexValue(ch) orelse continue;
        if (hi) |h| {
            out.appendAssumeCapacity(h << 4 | v);
            hi = null;
        } else hi = v;
    }
    if (hi) |h| out.appendAssumeCapacity(h << 4);
    return out.toOwnedSlice(gpa);
}

pub fn runLength(gpa: Allocator, data: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    var at: usize = 0;
    while (at < data.len) {
        const n = data[at];
        at += 1;
        if (n == 128) break;
        if (n < 128) {
            const end = @min(data.len, at + n + 1);
            try out.appendSlice(gpa, data[at..end]);
            at = end;
        } else {
            if (at >= data.len) break;
            try out.appendNTimes(gpa, data[at], 257 - @as(usize, n));
            at += 1;
        }
    }
    return out.toOwnedSlice(gpa);
}

fn paeth(a: u8, b: u8, c: u8) u8 {
    const p = @as(i32, a) + @as(i32, b) - @as(i32, c);
    const pa = @abs(p - @as(i32, a));
    const pb = @abs(p - @as(i32, b));
    const pc = @abs(p - @as(i32, c));
    return if (pa <= pb and pa <= pc) a else if (pb <= pc) b else c;
}

/// A row plus the row above. `cur` may start before `line` in the same memory: each stretch is read before it is
/// written, and what is written ends before what is still to be read.
fn addRows(cur: []u8, line: []const u8, prior: []const u8) void {
    const V = @Vector(16, u8);
    var i: usize = 0;
    while (i + 16 <= cur.len) : (i += 16) {
        const a: V = line[i..][0..16].*;
        const b: V = prior[i..][0..16].*;
        cur[i..][0..16].* = a +% b;
    }
    while (i < cur.len) : (i += 1) cur[i] = line[i] +% prior[i];
}

/// The Paeth rule a pixel of `bpp` bytes at a time, each byte in its own lane.
fn paethPixels(comptime bpp: usize, cur: []u8, line: []const u8, prior: []const u8) void {
    const V = @Vector(4, i16);
    const n = cur.len;
    var left: V = @splat(0);
    var corner: V = @splat(0);
    var i: usize = 0;
    // Four bytes are read for a pixel of three, so the last pixels are left to the plain loop.
    while (i + 4 <= n) : (i += bpp) {
        const up: V = @as(@Vector(4, u8), prior[i..][0..4].*);
        const x: V = @as(@Vector(4, u8), line[i..][0..4].*);
        const pa = @abs(up - corner);
        const pb = @abs(left - corner);
        const pc = @abs(left + up - corner - corner);
        const rest = @select(i16, pb <= pc, up, corner);
        const guess = @select(i16, pa <= pb, @select(i16, pa <= pc, left, rest), rest);
        const v = (x + guess) & @as(V, @splat(255));
        const bytes: [4]u8 = @as(@Vector(4, u8), @truncate(@as(@Vector(4, u16), @bitCast(v))));
        cur[i..][0..bpp].* = bytes[0..bpp].*;
        left = v;
        corner = up;
    }
    while (i < n) : (i += 1) {
        const a: u8 = if (i >= bpp) cur[i - bpp] else 0;
        const c: u8 = if (i >= bpp) prior[i - bpp] else 0;
        cur[i] = line[i] +% paeth(a, prior[i], c);
    }
}

/// Undoes a predictor in place; returns the part of `d` that holds the result.
pub fn unpredict(d: []u8, pred: u32, colors: u32, bpc: u32, cols: u32) []u8 {
    if (pred < 2) return d;
    const bpp: usize = @max(1, (colors * bpc + 7) / 8);
    const row: usize = (@as(usize, colors) * bpc * cols + 7) / 8;
    if (row == 0) return d;
    if (pred == 2) {
        if (bpc == 8) {
            var base: usize = 0;
            while (base + row <= d.len) : (base += row) {
                for (bpp..row) |i| d[base + i] +%= d[base + i - bpp];
            }
        } else if (bpc == 16) {
            var base: usize = 0;
            while (base + row <= d.len) : (base += row) {
                var i: usize = bpp;
                while (i + 1 < row) : (i += 2) {
                    const prev = @as(u16, d[base + i - bpp]) << 8 | d[base + i - bpp + 1];
                    const v = (@as(u16, d[base + i]) << 8 | d[base + i + 1]) +% prev;
                    d[base + i] = @truncate(v >> 8);
                    d[base + i + 1] = @truncate(v);
                }
            }
        }
        return d;
    }
    var src: usize = 0;
    var dst: usize = 0;
    var first = true;
    while (src + 1 <= d.len) {
        const ft = d[src];
        const n = @min(row, d.len - src - 1);
        if (n == 0) break;
        const line = d[src + 1 .. src + 1 + n];
        // The row moves one byte down for each row before it, so it never overtakes what it reads.
        const prior: []const u8 = if (first) &.{} else d[dst - row .. dst];
        const cur = d[dst .. dst + n];
        // What a row has for the pixel to its left and the row above is nought where there is none, which turns
        // each rule into a simpler one at the row's start and on the first row.
        const head = @min(bpp, n);
        switch (ft) {
            1 => {
                std.mem.copyForwards(u8, cur[0..head], line[0..head]);
                for (head..n) |i| cur[i] = line[i] +% cur[i - bpp];
            },
            2 => if (first) std.mem.copyForwards(u8, cur, line) else addRows(cur, line, prior[0..n]),
            3 => if (first) {
                std.mem.copyForwards(u8, cur[0..head], line[0..head]);
                for (head..n) |i| cur[i] = line[i] +% (cur[i - bpp] >> 1);
            } else {
                for (0..head) |i| cur[i] = line[i] +% (prior[i] >> 1);
                for (head..n) |i| cur[i] = line[i] +% @as(u8, @truncate((@as(u32, cur[i - bpp]) + prior[i]) >> 1));
            },
            4 => if (first) {
                std.mem.copyForwards(u8, cur[0..head], line[0..head]);
                for (head..n) |i| cur[i] = line[i] +% cur[i - bpp];
            } else switch (bpp) {
                inline 3, 4 => |wide| paethPixels(wide, cur, line, prior[0..n]),
                else => {
                    for (0..head) |i| cur[i] = line[i] +% prior[i];
                    for (head..n) |i| cur[i] = line[i] +% paeth(cur[i - bpp], prior[i], prior[i - bpp]);
                },
            },
            else => std.mem.copyForwards(u8, cur, line),
        }
        src += 1 + n;
        dst += n;
        first = false;
        if (n < row) break;
    }
    return d[0..dst];
}

test "lzw" {
    const gpa = std.testing.allocator;
    // "-----A---B" from the PDF reference.
    const out = try lzw(gpa, &.{ 0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01 }, true);
    defer gpa.free(out);
    try std.testing.expectEqualSlices(u8, &.{ 45, 45, 45, 45, 45, 65, 45, 45, 45, 66 }, out);
}

test "ascii85 and hex and run length" {
    const gpa = std.testing.allocator;
    const a = try ascii85(gpa, "87cURD]i,\"Ebo80~>");
    defer gpa.free(a);
    try std.testing.expectEqualStrings("Hello World!", a);
    const h = try asciiHex(gpa, "48 65 6c6C 6f7>");
    defer gpa.free(h);
    try std.testing.expectEqualSlices(u8, "Hello\x70", h);
    const r = try runLength(gpa, &.{ 2, 'a', 'b', 'c', 254, 'x', 128, 9 });
    defer gpa.free(r);
    try std.testing.expectEqualStrings("abcxxx", r);
}

test "every png rule, row length and pixel width against the rule as the format states it" {
    const gpa = std.testing.allocator;
    var rng = std.Random.DefaultPrng.init(3);
    const r = rng.random();
    for ([_]u32{ 1, 2, 3, 4, 6, 8 }) |bpp| {
        for ([_]u32{ 1, 2, 5, 16, 17, 40 }) |cols| {
            const row: usize = bpp * cols;
            for (0..6) |round| {
                const rows: usize = 1 + round;
                // The last row is cut short on odd rounds.
                const len = (row + 1) * rows - (if (round % 2 == 1) @min(row - 1, 3) else 0);
                const d = try gpa.alloc(u8, len);
                defer gpa.free(d);
                r.bytes(d);
                var at: usize = 0;
                while (at < len) : (at += row + 1) d[at] = if (round == 5) 4 else r.uintLessThan(u8, 6);
                const want = try gpa.alloc(u8, len);
                defer gpa.free(want);
                var out: usize = 0;
                var src: usize = 0;
                var y: usize = 0;
                while (src < len) : (y += 1) {
                    const n = @min(row, len - src - 1);
                    if (n == 0) break;
                    for (0..n) |i| {
                        const a: u8 = if (i >= bpp) want[out + i - bpp] else 0;
                        const b: u8 = if (y > 0) want[out + i - row] else 0;
                        const c: u8 = if (y > 0 and i >= bpp) want[out + i - row - bpp] else 0;
                        const x = d[src + 1 + i];
                        want[out + i] = switch (d[src]) {
                            1 => x +% a,
                            2 => x +% b,
                            3 => x +% @as(u8, @truncate((@as(u32, a) + b) / 2)),
                            4 => x +% paeth(a, b, c),
                            else => x,
                        };
                    }
                    src += 1 + n;
                    out += n;
                    if (n < row) break;
                }
                const got = unpredict(d, 12, bpp, 8, cols);
                try std.testing.expectEqualSlices(u8, want[0..out], got);
            }
        }
    }
}

test "png predictors" {
    var up = [_]u8{ 2, 1, 2, 3, 2, 1, 1, 1, 1, 5, 5, 5, 4, 1, 1, 1 };
    const got = unpredict(&up, 12, 1, 8, 3);
    try std.testing.expectEqualSlices(u8, &.{ 1, 2, 3, 2, 3, 4, 5, 10, 15, 6, 11, 16 }, got);
    var tiff = [_]u8{ 1, 1, 1, 10, 5, 5 };
    try std.testing.expectEqualSlices(u8, &.{ 1, 2, 3, 10, 15, 20 }, unpredict(&tiff, 2, 1, 8, 3));
}
