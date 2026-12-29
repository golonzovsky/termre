//! Inflating: the deflate format read through tables, a whole symbol to a lookup for all but the rarest codes.
//! Whatever came out before damage or the end of the data is given, as zlib gives it to mupdf.
const std = @import("std");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");

/// Codes up to this long are read by one lookup; longer ones, which are rare by their nature, bit by bit.
const quick_bits = 10;

const Table = struct {
    /// For each run of `quick_bits` bits: the length of the code that starts it in the top bits, its symbol below.
    /// Nought when the code is longer.
    quick: [1 << quick_bits]u16,
    /// For each length: one past the last code of that length, moved up to 16 bits; where its codes start; and the
    /// place of its first symbol in `symbols`.
    top: [17]u32,
    first_code: [16]u16,
    first_at: [16]u16,
    symbols: [288]u16,

    /// False when the lengths describe more codes than there is room for.
    fn build(t: *Table, lengths: []const u8) bool {
        var counts: [17]u32 = @splat(0);
        for (lengths) |l| counts[l] += 1;
        counts[0] = 0;
        @memset(&t.quick, 0);
        var next: [16]u32 = undefined;
        var code: u32 = 0;
        var at: u32 = 0;
        for (1..16) |len| {
            next[len] = code;
            t.first_code[len] = @intCast(code);
            t.first_at[len] = @intCast(at);
            code += counts[len];
            if (code > @as(u32, 1) << @intCast(len)) return false;
            t.top[len] = code << @intCast(16 - len);
            code <<= 1;
            at += counts[len];
        }
        t.top[16] = 0x10000;
        for (lengths, 0..) |l, sym| {
            if (l == 0) continue;
            const c = next[l];
            next[l] += 1;
            t.symbols[c - t.first_code[l] + t.first_at[l]] = @intCast(sym);
            if (l <= quick_bits) {
                // Codes come most significant bit first; the stream is read least significant first.
                var j: usize = @bitReverse(@as(u16, @intCast(c))) >> @intCast(16 - @as(u32, l));
                const entry: u16 = @intCast(@as(u32, l) << 9 | sym);
                while (j < t.quick.len) : (j += @as(usize, 1) << @intCast(l)) t.quick[j] = entry;
            }
        }
        return true;
    }
};

const length_base = [29]u16{ 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258 };
const length_extra = [29]u8{ 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0 };
const dist_base = [30]u16{ 1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577 };
const dist_extra = [30]u8{ 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13 };
const order = [19]u8{ 16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15 };

const State = struct {
    data: []const u8,
    pos: usize = 0,
    bits: u64 = 0,
    /// Below nought once more bits were taken than the data holds.
    have: i32 = 0,
    gpa: Allocator,
    out: []u8,
    n: usize = 0,

    inline fn refill(s: *State) void {
        if (s.pos + 8 <= s.data.len and s.have >= 0) {
            const have: u6 = @intCast(s.have);
            s.bits |= std.mem.readInt(u64, s.data[s.pos..][0..8], .little) << have;
            s.pos += (63 - @as(usize, have)) >> 3;
            s.have |= 56;
            return;
        }
        while (s.have <= 56 and s.pos < s.data.len) {
            s.bits |= @as(u64, s.data[s.pos]) << @intCast(s.have);
            s.pos += 1;
            s.have += 8;
        }
    }

    inline fn take(s: *State, n: u6) u32 {
        const v: u32 = @truncate(s.bits & ((@as(u64, 1) << n) - 1));
        s.bits >>= n;
        s.have -= n;
        return v;
    }

    inline fn symbol(s: *State, t: *const Table) ?u32 {
        const e = t.quick[@as(usize, @truncate(s.bits)) & (t.quick.len - 1)];
        if (e != 0) {
            const len: u6 = @intCast(e >> 9);
            s.bits >>= len;
            s.have -= len;
            return e & 511;
        }
        return s.slow(t);
    }

    fn slow(s: *State, t: *const Table) ?u32 {
        const k: u32 = @bitReverse(@as(u16, @truncate(s.bits)));
        var len: u32 = quick_bits + 1;
        while (len < 16 and k >= t.top[len]) len += 1;
        if (len >= 16) return null;
        const at = (k >> @intCast(16 - len)) - t.first_code[len] + t.first_at[len];
        if (at >= t.symbols.len) return null;
        s.bits >>= @intCast(len);
        s.have -= @intCast(len);
        return t.symbols[at];
    }

    fn room(s: *State, more: usize) Allocator.Error!void {
        if (s.out.len - s.n >= more) return;
        const bigger = try bulk.alloc(s.gpa, u8, @max(s.out.len * 2, s.n + more));
        @memcpy(bigger[0..s.n], s.out[0..s.n]);
        bulk.free(s.gpa, s.out);
        s.out = bigger;
    }

    /// One block of codes. False when the data is damaged or runs out.
    fn codes(s: *State, lit: *const Table, dist: *const Table) Allocator.Error!bool {
        while (true) {
            // The longest match and the eight bytes a copy may write past it.
            if (s.out.len - s.n < 300) try s.room(300);
            // 56 bits hold a length and a distance at their longest: 15 and 5, 15 and 13.
            s.refill();
            var sym = s.symbol(lit) orelse return false;
            if (s.have < 0) return false;
            if (sym < 256) {
                s.out[s.n] = @intCast(sym);
                s.n += 1;
                // A second and a third literal fit in what is left of the bits.
                sym = s.symbol(lit) orelse return false;
                if (s.have < 0) return false;
                if (sym < 256) {
                    s.out[s.n] = @intCast(sym);
                    s.n += 1;
                    sym = s.symbol(lit) orelse return false;
                    if (s.have < 0) return false;
                    if (sym < 256) {
                        s.out[s.n] = @intCast(sym);
                        s.n += 1;
                        continue;
                    }
                }
                if (s.have < 48) s.refill();
            }
            const kept = s.n;
            if (sym == 256) return true;
            if (sym > 285) return false;
            const len: usize = length_base[sym - 257] + s.take(@intCast(length_extra[sym - 257]));
            const dsym = s.symbol(dist) orelse return false;
            if (dsym > 29) return false;
            const back: usize = dist_base[dsym] + s.take(@intCast(dist_extra[dsym]));
            if (s.have < 0 or back > kept) return false;
            const from = s.out.ptr + (kept - back);
            const to = s.out.ptr + kept;
            if (back >= 8) {
                // Eight bytes at a time; what is written past the match is written over by what follows.
                var i: usize = 0;
                while (i < len) : (i += 8) (to + i)[0..8].* = (from + i)[0..8].*;
            } else if (back == 1) {
                @memset(to[0..len], from[0]);
            } else {
                for (0..len) |i| to[i] = from[i];
            }
            s.n = kept + len;
        }
    }

    fn stored(s: *State) Allocator.Error!bool {
        // Back to whole bytes: what was read ahead is given back.
        const ahead: usize = @intCast(@divFloor(s.have, 8));
        s.pos -= @min(s.pos, ahead);
        s.bits = 0;
        s.have = 0;
        if (s.pos + 4 > s.data.len) return false;
        const len: usize = std.mem.readInt(u16, s.data[s.pos..][0..2], .little);
        const inv: usize = std.mem.readInt(u16, s.data[s.pos + 2 ..][0..2], .little);
        if (len != inv ^ 0xffff) return false;
        s.pos += 4;
        const got = @min(len, s.data.len - s.pos);
        try s.room(got);
        @memcpy(s.out[s.n..][0..got], s.data[s.pos..][0..got]);
        s.n += got;
        s.pos += got;
        return got == len;
    }

    fn dynamic(s: *State, lit: *Table, dist: *Table) bool {
        s.refill();
        const nlit: usize = s.take(5) + 257;
        const ndist: usize = s.take(5) + 1;
        const ncode: usize = s.take(4) + 4;
        if (nlit > 286 or ndist > 30) return false;
        var small: [19]u8 = @splat(0);
        for (0..ncode) |i| {
            if (s.have < 3) s.refill();
            small[order[i]] = @intCast(s.take(3));
        }
        if (s.have < 0) return false;
        var pre: Table = undefined;
        if (!pre.build(&small)) return false;
        var lengths: [286 + 30]u8 = @splat(0);
        var i: usize = 0;
        while (i < nlit + ndist) {
            s.refill();
            const c = s.symbol(&pre) orelse return false;
            if (s.have < 0) return false;
            if (c < 16) {
                lengths[i] = @intCast(c);
                i += 1;
                continue;
            }
            var fill: u8 = 0;
            var count: usize = 0;
            if (c == 16) {
                if (i == 0) return false;
                fill = lengths[i - 1];
                count = 3 + s.take(2);
            } else if (c == 17) {
                count = 3 + s.take(3);
            } else {
                count = 11 + s.take(7);
            }
            if (s.have < 0 or i + count > nlit + ndist) return false;
            @memset(lengths[i..][0..count], fill);
            i += count;
        }
        if (lengths[256] == 0) return false;
        return lit.build(lengths[0..nlit]) and dist.build(lengths[nlit..][0..ndist]);
    }
};

const fixed: [2]Table = tables: {
    @setEvalBranchQuota(200000);
    var lengths: [288]u8 = undefined;
    for (0..288) |i| lengths[i] = if (i < 144) 8 else if (i < 256) 9 else if (i < 280) 7 else 8;
    var both: [2]Table = undefined;
    _ = both[0].build(&lengths);
    const fives: [30]u8 = @splat(5);
    _ = both[1].build(&fives);
    break :tables both;
};

/// Inflates deflate data, behind a zlib header when `wrapped`; a header that is not one gives nothing. The result
/// is from `gpa` and is whatever came out before the data ended or went wrong.
pub fn inflate(gpa: Allocator, data: []const u8, wrapped: bool, hint: usize) Allocator.Error![]u8 {
    var s = State{ .data = data, .gpa = gpa, .out = try bulk.alloc(gpa, u8, @max(hint, 256) + 300) };
    errdefer bulk.free(gpa, s.out);
    var sound = true;
    if (wrapped) {
        sound = data.len >= 2 and data[0] & 15 == 8 and data[0] >> 4 <= 7 and (@as(u32, data[0]) << 8 | data[1]) % 31 == 0 and data[1] & 0x20 == 0;
        s.pos = 2;
    }
    var lit: Table = undefined;
    var dist: Table = undefined;
    while (sound) {
        s.refill();
        const last = s.take(1);
        const kind = s.take(2);
        if (s.have < 0) break;
        const went = switch (kind) {
            0 => try s.stored(),
            1 => try s.codes(&fixed[0], &fixed[1]),
            2 => s.dynamic(&lit, &dist) and try s.codes(&lit, &dist),
            else => false,
        };
        if (!went or last == 1) break;
    }
    if (gpa.resize(s.out, s.n)) return s.out[0..s.n];
    const exact = try bulk.alloc(gpa, u8, s.n);
    @memcpy(exact, s.out[0..s.n]);
    bulk.free(gpa, s.out);
    return exact;
}

fn deflated(gpa: Allocator, raw: []const u8, level: std.compress.flate.Compress.Options) ![]u8 {
    const flate = std.compress.flate;
    var packed_ = try std.Io.Writer.Allocating.initCapacity(gpa, 4096);
    errdefer packed_.deinit();
    const window = try gpa.alloc(u8, flate.max_window_len);
    defer gpa.free(window);
    var c = try flate.Compress.init(&packed_.writer, window, .zlib, level);
    try c.writer.writeAll(raw);
    try c.finish();
    return packed_.toOwnedSlice();
}

test "what was deflated comes back, whole or as far as the data goes" {
    const gpa = std.testing.allocator;
    var rng = std.Random.DefaultPrng.init(5);
    const r = rng.random();
    var texts: [7][]u8 = undefined;
    for (&texts, 0..) |*t, kind| {
        const len: usize = switch (kind) {
            0 => 0,
            1 => 1,
            2 => 700,
            3 => 70000,
            4 => 300000,
            5 => 40000,
            else => 150000,
        };
        t.* = try gpa.alloc(u8, len);
        for (t.*, 0..) |*b, i| b.* = switch (kind) {
            // Noise, which is stored as it is; words, which make matches; runs; and numbers as a page has them.
            2, 5 => r.int(u8),
            3 => "the quick brown fox jumps over the lazy dog "[(i * 7 + (i / 13) * 3) % 44],
            4 => if (i % 5000 < 4000) 0 else @truncate(i),
            else => "0123456789 .-\n"[r.uintLessThan(usize, 14)],
        };
    }
    defer for (texts) |t| gpa.free(t);
    for (texts) |t| {
        for ([_]std.compress.flate.Compress.Options{ .level_1, .level_4, .level_9 }) |level| {
            const z = try deflated(gpa, t, level);
            defer gpa.free(z);
            const back = try inflate(gpa, z, true, 0);
            defer gpa.free(back);
            try std.testing.expectEqualSlices(u8, t, back);
            const bare = try inflate(gpa, z[2..], false, 10);
            defer gpa.free(bare);
            try std.testing.expectEqualSlices(u8, t, bare);
            // Cut short anywhere, what comes out is the start of the text.
            for (0..12) |_| {
                const keep = r.uintAtMost(usize, z.len);
                const part = try inflate(gpa, z[0..keep], true, 0);
                defer gpa.free(part);
                try std.testing.expect(part.len <= t.len);
                try std.testing.expectEqualSlices(u8, t[0..part.len], part);
            }
            // Damaged anywhere, it ends without harm.
            if (z.len > 8) {
                const hurt = try gpa.dupe(u8, z);
                defer gpa.free(hurt);
                for (0..12) |_| {
                    hurt[2 + r.uintLessThan(usize, z.len - 2)] ^= @as(u8, 1) << r.int(u3);
                    const part = try inflate(gpa, hurt, true, 0);
                    gpa.free(part);
                }
            }
        }
    }
}

test "fixed codes, stored bytes and what is not zlib at all" {
    const gpa = std.testing.allocator;
    const hello = try inflate(gpa, &.{ 0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x06, 0x2c, 0x02, 0x15 }, true, 0);
    defer gpa.free(hello);
    try std.testing.expectEqualStrings("hello", hello);
    const plain = try inflate(gpa, &.{ 0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff, 'h', 'e', 'l', 'l', 'o', 0x06, 0x2c, 0x02, 0x15 }, true, 0);
    defer gpa.free(plain);
    try std.testing.expectEqualStrings("hello", plain);
    // A stored block cut short gives the bytes that are there.
    const short = try inflate(gpa, &.{ 0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff, 'h', 'e' }, true, 0);
    defer gpa.free(short);
    try std.testing.expectEqualStrings("he", short);
    const none = try inflate(gpa, "not zlib", true, 0);
    defer gpa.free(none);
    try std.testing.expectEqual(@as(usize, 0), none.len);
    // A run that reaches back one byte, and a distance before the start, which ends it.
    const run = try inflate(gpa, &.{ 0x4b, 0x04, 0x23, 0x00 }, false, 0);
    defer gpa.free(run);
    try std.testing.expect(run.len >= 1 and run[0] == 'a');
    for (run) |b| try std.testing.expectEqual(@as(u8, 'a'), b);
}
