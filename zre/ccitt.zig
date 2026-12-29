//! Fax coding (CCITT groups 3 and 4): rows of black and white runs, each row coded alone or against the one above.
const std = @import("std");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");

pub const Params = struct {
    k: i32 = 0,
    columns: u32 = 1728,
    rows: u32 = 0,
    black_is_1: bool = false,
    byte_align: bool = false,
    end_of_line: bool = false,
    end_of_block: bool = true,
};

const Code = struct { run: u16, bits: []const u8 };

const white_codes = [_]Code{
    .{ .run = 0, .bits = "00110101" },      .{ .run = 1, .bits = "000111" },        .{ .run = 2, .bits = "0111" },
    .{ .run = 3, .bits = "1000" },          .{ .run = 4, .bits = "1011" },          .{ .run = 5, .bits = "1100" },
    .{ .run = 6, .bits = "1110" },          .{ .run = 7, .bits = "1111" },          .{ .run = 8, .bits = "10011" },
    .{ .run = 9, .bits = "10100" },         .{ .run = 10, .bits = "00111" },        .{ .run = 11, .bits = "01000" },
    .{ .run = 12, .bits = "001000" },       .{ .run = 13, .bits = "000011" },       .{ .run = 14, .bits = "110100" },
    .{ .run = 15, .bits = "110101" },       .{ .run = 16, .bits = "101010" },       .{ .run = 17, .bits = "101011" },
    .{ .run = 18, .bits = "0100111" },      .{ .run = 19, .bits = "0001100" },      .{ .run = 20, .bits = "0001000" },
    .{ .run = 21, .bits = "0010111" },      .{ .run = 22, .bits = "0000011" },      .{ .run = 23, .bits = "0000100" },
    .{ .run = 24, .bits = "0101000" },      .{ .run = 25, .bits = "0101011" },      .{ .run = 26, .bits = "0010011" },
    .{ .run = 27, .bits = "0100100" },      .{ .run = 28, .bits = "0011000" },      .{ .run = 29, .bits = "00000010" },
    .{ .run = 30, .bits = "00000011" },     .{ .run = 31, .bits = "00011010" },     .{ .run = 32, .bits = "00011011" },
    .{ .run = 33, .bits = "00010010" },     .{ .run = 34, .bits = "00010011" },     .{ .run = 35, .bits = "00010100" },
    .{ .run = 36, .bits = "00010101" },     .{ .run = 37, .bits = "00010110" },     .{ .run = 38, .bits = "00010111" },
    .{ .run = 39, .bits = "00101000" },     .{ .run = 40, .bits = "00101001" },     .{ .run = 41, .bits = "00101010" },
    .{ .run = 42, .bits = "00101011" },     .{ .run = 43, .bits = "00101100" },     .{ .run = 44, .bits = "00101101" },
    .{ .run = 45, .bits = "00000100" },     .{ .run = 46, .bits = "00000101" },     .{ .run = 47, .bits = "00001010" },
    .{ .run = 48, .bits = "00001011" },     .{ .run = 49, .bits = "01010010" },     .{ .run = 50, .bits = "01010011" },
    .{ .run = 51, .bits = "01010100" },     .{ .run = 52, .bits = "01010101" },     .{ .run = 53, .bits = "00100100" },
    .{ .run = 54, .bits = "00100101" },     .{ .run = 55, .bits = "01011000" },     .{ .run = 56, .bits = "01011001" },
    .{ .run = 57, .bits = "01011010" },     .{ .run = 58, .bits = "01011011" },     .{ .run = 59, .bits = "01001010" },
    .{ .run = 60, .bits = "01001011" },     .{ .run = 61, .bits = "00110010" },     .{ .run = 62, .bits = "00110011" },
    .{ .run = 63, .bits = "00110100" },     .{ .run = 64, .bits = "11011" },        .{ .run = 128, .bits = "10010" },
    .{ .run = 192, .bits = "010111" },      .{ .run = 256, .bits = "0110111" },     .{ .run = 320, .bits = "00110110" },
    .{ .run = 384, .bits = "00110111" },    .{ .run = 448, .bits = "01100100" },    .{ .run = 512, .bits = "01100101" },
    .{ .run = 576, .bits = "01101000" },    .{ .run = 640, .bits = "01100111" },    .{ .run = 704, .bits = "011001100" },
    .{ .run = 768, .bits = "011001101" },   .{ .run = 832, .bits = "011010010" },   .{ .run = 896, .bits = "011010011" },
    .{ .run = 960, .bits = "011010100" },   .{ .run = 1024, .bits = "011010101" },  .{ .run = 1088, .bits = "011010110" },
    .{ .run = 1152, .bits = "011010111" },  .{ .run = 1216, .bits = "011011000" },  .{ .run = 1280, .bits = "011011001" },
    .{ .run = 1344, .bits = "011011010" },  .{ .run = 1408, .bits = "011011011" },  .{ .run = 1472, .bits = "010011000" },
    .{ .run = 1536, .bits = "010011001" },  .{ .run = 1600, .bits = "010011010" },  .{ .run = 1664, .bits = "011000" },
    .{ .run = 1728, .bits = "010011011" },
};

const black_codes = [_]Code{
    .{ .run = 0, .bits = "0000110111" },      .{ .run = 1, .bits = "010" },             .{ .run = 2, .bits = "11" },
    .{ .run = 3, .bits = "10" },              .{ .run = 4, .bits = "011" },             .{ .run = 5, .bits = "0011" },
    .{ .run = 6, .bits = "0010" },            .{ .run = 7, .bits = "00011" },           .{ .run = 8, .bits = "000101" },
    .{ .run = 9, .bits = "000100" },          .{ .run = 10, .bits = "0000100" },        .{ .run = 11, .bits = "0000101" },
    .{ .run = 12, .bits = "0000111" },        .{ .run = 13, .bits = "00000100" },       .{ .run = 14, .bits = "00000111" },
    .{ .run = 15, .bits = "000011000" },      .{ .run = 16, .bits = "0000010111" },     .{ .run = 17, .bits = "0000011000" },
    .{ .run = 18, .bits = "0000001000" },     .{ .run = 19, .bits = "00001100111" },    .{ .run = 20, .bits = "00001101000" },
    .{ .run = 21, .bits = "00001101100" },    .{ .run = 22, .bits = "00000110111" },    .{ .run = 23, .bits = "00000101000" },
    .{ .run = 24, .bits = "00000010111" },    .{ .run = 25, .bits = "00000011000" },    .{ .run = 26, .bits = "000011001010" },
    .{ .run = 27, .bits = "000011001011" },   .{ .run = 28, .bits = "000011001100" },   .{ .run = 29, .bits = "000011001101" },
    .{ .run = 30, .bits = "000001101000" },   .{ .run = 31, .bits = "000001101001" },   .{ .run = 32, .bits = "000001101010" },
    .{ .run = 33, .bits = "000001101011" },   .{ .run = 34, .bits = "000011010010" },   .{ .run = 35, .bits = "000011010011" },
    .{ .run = 36, .bits = "000011010100" },   .{ .run = 37, .bits = "000011010101" },   .{ .run = 38, .bits = "000011010110" },
    .{ .run = 39, .bits = "000011010111" },   .{ .run = 40, .bits = "000001101100" },   .{ .run = 41, .bits = "000001101101" },
    .{ .run = 42, .bits = "000011011010" },   .{ .run = 43, .bits = "000011011011" },   .{ .run = 44, .bits = "000001010100" },
    .{ .run = 45, .bits = "000001010101" },   .{ .run = 46, .bits = "000001010110" },   .{ .run = 47, .bits = "000001010111" },
    .{ .run = 48, .bits = "000001100100" },   .{ .run = 49, .bits = "000001100101" },   .{ .run = 50, .bits = "000001010010" },
    .{ .run = 51, .bits = "000001010011" },   .{ .run = 52, .bits = "000000100100" },   .{ .run = 53, .bits = "000000110111" },
    .{ .run = 54, .bits = "000000111000" },   .{ .run = 55, .bits = "000000100111" },   .{ .run = 56, .bits = "000000101000" },
    .{ .run = 57, .bits = "000001011000" },   .{ .run = 58, .bits = "000001011001" },   .{ .run = 59, .bits = "000000101011" },
    .{ .run = 60, .bits = "000000101100" },   .{ .run = 61, .bits = "000001011010" },   .{ .run = 62, .bits = "000001100110" },
    .{ .run = 63, .bits = "000001100111" },   .{ .run = 64, .bits = "0000001111" },     .{ .run = 128, .bits = "000011001000" },
    .{ .run = 192, .bits = "000011001001" },  .{ .run = 256, .bits = "000001011011" },  .{ .run = 320, .bits = "000000110011" },
    .{ .run = 384, .bits = "000000110100" },  .{ .run = 448, .bits = "000000110101" },  .{ .run = 512, .bits = "0000001101100" },
    .{ .run = 576, .bits = "0000001101101" }, .{ .run = 640, .bits = "0000001001010" }, .{ .run = 704, .bits = "0000001001011" },
    .{ .run = 768, .bits = "0000001001100" }, .{ .run = 832, .bits = "0000001001101" }, .{ .run = 896, .bits = "0000001110010" },
    .{ .run = 960, .bits = "0000001110011" }, .{ .run = 1024, .bits = "0000001110100" }, .{ .run = 1088, .bits = "0000001110101" },
    .{ .run = 1152, .bits = "0000001110110" }, .{ .run = 1216, .bits = "0000001110111" }, .{ .run = 1280, .bits = "0000001010010" },
    .{ .run = 1344, .bits = "0000001010011" }, .{ .run = 1408, .bits = "0000001010100" }, .{ .run = 1472, .bits = "0000001010101" },
    .{ .run = 1536, .bits = "0000001011010" }, .{ .run = 1600, .bits = "0000001011011" }, .{ .run = 1664, .bits = "0000001100100" },
    .{ .run = 1728, .bits = "0000001100101" },
};

const more_codes = [_]Code{
    .{ .run = 1792, .bits = "00000001000" },  .{ .run = 1856, .bits = "00000001100" },  .{ .run = 1920, .bits = "00000001101" },
    .{ .run = 1984, .bits = "000000010010" }, .{ .run = 2048, .bits = "000000010011" }, .{ .run = 2112, .bits = "000000010100" },
    .{ .run = 2176, .bits = "000000010101" }, .{ .run = 2240, .bits = "000000010110" }, .{ .run = 2304, .bits = "000000010111" },
    .{ .run = 2368, .bits = "000000011100" }, .{ .run = 2432, .bits = "000000011101" }, .{ .run = 2496, .bits = "000000011110" },
    .{ .run = 2560, .bits = "000000011111" },
};

/// What 13 bits of the stream start with: a run and how many bits spell it; no bits when no code fits.
const Entry = packed struct { run: u12, len: u4 };

fn table(comptime codes: []const Code) [8192]Entry {
    @setEvalBranchQuota(400000);
    var t: [8192]Entry = @splat(.{ .run = 0, .len = 0 });
    for ([_][]const Code{ codes, &more_codes }) |list| {
        for (list) |c| {
            var v: u32 = 0;
            for (c.bits) |b| v = v << 1 | (b - '0');
            const spare = 13 - c.bits.len;
            const from = v << spare;
            for (from..from + (1 << spare)) |i| t[i] = .{ .run = c.run, .len = c.bits.len };
        }
    }
    return t;
}

const white_table = table(&white_codes);
const black_table = table(&black_codes);

const Bits = struct {
    d: []const u8,
    pos: usize = 0,

    inline fn peek(b: *const Bits, n: u5) u32 {
        if (n > 24) unreachable;
        const at = b.pos >> 3;
        var w: u32 = 0;
        inline for (0..4) |i| w = w << 8 | (if (at + i < b.d.len) b.d[at + i] else 0);
        return (w << @intCast(b.pos & 7)) >> @intCast(@as(u6, 32) - n);
    }

    inline fn done(b: *const Bits) bool {
        return b.pos >= b.d.len * 8;
    }
};

const Row = struct {
    /// Where the colour changes, white first; ends with three entries at the width.
    at: []u32,
    n: usize = 0,
    /// How far the row is filled.
    a: u32 = 0,

    fn add(r: *Row, to: u32, black: bool, columns: u32) void {
        const end = @min(to, columns);
        if (end <= r.a) return;
        if ((r.n & 1 == 1) != black and r.n + 4 < r.at.len) {
            r.at[r.n] = r.a;
            r.n += 1;
        }
        r.a = end;
    }

    fn close(r: *Row, columns: u32) void {
        for (0..3) |i| r.at[r.n + i] = columns;
    }
};

fn runOf(b: *Bits, black: bool) ?u32 {
    var total: u32 = 0;
    while (true) {
        const e = (if (black) &black_table else &white_table)[b.peek(13)];
        if (e.len == 0) return null;
        b.pos += e.len;
        total += e.run;
        if (e.run < 64) return total;
        if (total > 1 << 24) return null;
    }
}

/// Decodes into rows of bits, the first pixel in the top bit, each row starting on a byte: `rows` of them, what the
/// stream does not give left white. A set bit is white unless the stream says black is 1.
pub fn decode(gpa: Allocator, data: []const u8, p: Params, rows: u32) Allocator.Error![]u8 {
    var used: usize = 0;
    return decodeCounting(gpa, data, p, rows, &used);
}

/// As `decode`, and says how many bytes of the stream the rows and the mark that ends them took.
pub fn decodeCounting(gpa: Allocator, data: []const u8, p: Params, rows: u32, used: *usize) Allocator.Error![]u8 {
    const columns = @max(p.columns, 1);
    const stride: usize = (columns + 7) / 8;
    const out = try bulk.alloc(gpa, u8, stride * rows);
    errdefer bulk.free(gpa, out);
    // Black is a set bit while decoding.
    @memset(out, 0);
    var above = Row{ .at = try gpa.alloc(u32, columns + 8) };
    defer gpa.free(above.at);
    var here = Row{ .at = try gpa.alloc(u32, columns + 8) };
    defer gpa.free(here.at);
    above.close(columns);
    var b = Bits{ .d = data };
    var y: u32 = 0;
    var two_d = p.k < 0;
    rows: while (y < rows) {
        here.n = 0;
        here.a = 0;
        var started = false;
        var black = false;
        var ends: u32 = 0;
        var bi: usize = 0;
        if (p.k > 0) two_d = y % @as(u32, @intCast(p.k)) != 0;
        var tagged = false;
        var bad = false;
        while (true) {
            if (b.done()) {
                if (!started) break :rows;
                break;
            }
            const head = b.peek(12);
            if (head == 0) {
                b.pos += 1;
                continue;
            }
            if (head == 1) {
                b.pos += 12;
                ends += 1;
                if (p.k > 0) {
                    two_d = b.peek(1) == 0;
                    b.pos += 1;
                    tagged = true;
                }
                if (started) break;
                if (ends == @as(u32, if (p.k < 0) 2 else 6)) break :rows;
                continue;
            }
            if (p.k > 0 and !started and !tagged) {
                two_d = b.peek(1) == 0;
                b.pos += 1;
                tagged = true;
                continue;
            }
            ends = 0;
            if (!two_d) {
                const run = runOf(&b, black) orelse {
                    bad = true;
                    break;
                };
                here.add(here.a + run, black, columns);
                black = !black;
                started = true;
            } else {
                // The first change above that lies past where this row is and turns to the other colour.
                const a0: i64 = if (started) here.a else -1;
                while (bi > 0 and above.at[bi - 1] > a0) bi -= 1;
                while (bi < above.n and (above.at[bi] <= a0 or (bi & 1 == 1) != black)) bi += 1;
                const b1: i64 = if (bi < above.n) above.at[bi] else columns;
                const b2: i64 = if (bi + 1 < above.n) above.at[bi + 1] else columns;
                const seven = b.peek(7);
                var shift: i64 = 0;
                if (seven >> 6 == 1) {
                    b.pos += 1;
                } else if (seven >> 4 == 0b011) {
                    b.pos += 3;
                    shift = 1;
                } else if (seven >> 4 == 0b010) {
                    b.pos += 3;
                    shift = -1;
                } else if (seven >> 4 == 0b001) {
                    b.pos += 3;
                    const first = runOf(&b, black) orelse {
                        bad = true;
                        break;
                    };
                    const second = runOf(&b, !black) orelse {
                        bad = true;
                        break;
                    };
                    here.add(here.a + first, black, columns);
                    here.add(here.a + second, !black, columns);
                    started = true;
                    if (here.a >= columns) break;
                    continue;
                } else if (seven >> 3 == 0b0001) {
                    b.pos += 4;
                    here.add(@intCast(b2), black, columns);
                    started = true;
                    if (here.a >= columns) break;
                    continue;
                } else if (seven >> 1 == 0b000011) {
                    b.pos += 6;
                    shift = 2;
                } else if (seven >> 1 == 0b000010) {
                    b.pos += 6;
                    shift = -2;
                } else if (seven == 0b0000011) {
                    b.pos += 7;
                    shift = 3;
                } else if (seven == 0b0000010) {
                    b.pos += 7;
                    shift = -3;
                } else {
                    bad = true;
                    break;
                }
                const a1 = std.math.clamp(b1 + shift, @max(a0, 0), @as(i64, columns));
                here.add(@intCast(a1), black, columns);
                black = !black;
                started = true;
            }
            if (here.a >= columns) break;
        }
        // The row as bits.
        const line = out[@as(usize, y) * stride ..][0..stride];
        var i: usize = 0;
        while (i < here.n) : (i += 2) {
            const from = here.at[i];
            const to = if (i + 1 < here.n) here.at[i + 1] else here.a;
            setBits(line, from, @min(to, columns));
        }
        here.close(columns);
        std.mem.swap(Row, &above, &here);
        y += 1;
        if (bad) break;
        if (p.byte_align and !p.end_of_line) b.pos = (b.pos + 7) & ~@as(usize, 7);
    }
    if (b.peek(12) == 1 and b.peek(24) == 0x001001) b.pos += 24;
    used.* = @min((b.pos + 7) / 8, data.len);
    if (!p.black_is_1) {
        for (out) |*v| v.* = ~v.*;
    }
    return out;
}

fn setBits(line: []u8, from: u32, to: u32) void {
    if (from >= to) return;
    var x = from;
    while (x < to and x & 7 != 0) : (x += 1) line[x >> 3] |= @as(u8, 0x80) >> @intCast(x & 7);
    while (x + 8 <= to) : (x += 8) line[x >> 3] = 0xff;
    while (x < to) : (x += 1) line[x >> 3] |= @as(u8, 0x80) >> @intCast(x & 7);
}

const Writer = struct {
    out: std.ArrayList(u8) = .empty,
    cur: u32 = 0,
    n: u4 = 0,

    fn put(w: *Writer, gpa: Allocator, bits: []const u8) !void {
        for (bits) |c| {
            w.cur = w.cur << 1 | (c - '0');
            w.n += 1;
            if (w.n == 8) {
                try w.out.append(gpa, @intCast(w.cur));
                w.cur = 0;
                w.n = 0;
            }
        }
    }

    fn flush(w: *Writer, gpa: Allocator) !void {
        while (w.n != 0) try w.put(gpa, "0");
    }
};

test "one row after another, each on its own" {
    const gpa = std.testing.allocator;
    var w = Writer{};
    defer w.out.deinit(gpa);
    // Sixteen columns: 3 white, 5 black, 8 white; then all white; then 16 black.
    try w.put(gpa, "1000" ++ "0011" ++ "10011");
    try w.put(gpa, "101010");
    try w.put(gpa, "00110101" ++ "0000010111");
    try w.flush(gpa);
    const out = try decode(gpa, w.out.items, .{ .k = 0, .columns = 16 }, 4);
    defer gpa.free(out);
    try std.testing.expectEqualSlices(u8, &.{ 0b11100000, 0xff, 0xff, 0xff, 0, 0, 0xff, 0xff }, out);
}

test "rows coded against the row above" {
    const gpa = std.testing.allocator;
    var w = Writer{};
    defer w.out.deinit(gpa);
    // Row 1: across, 4 white and 6 black, then the rest follows the (all white) row above.
    try w.put(gpa, "001" ++ "1011" ++ "0010" ++ "1");
    // Row 2: both changes one to the right of the ones above, then the end.
    try w.put(gpa, "011" ++ "011" ++ "1");
    // Row 3: the black run above is passed over, leaving the row white.
    try w.put(gpa, "0001" ++ "1");
    // Row 4: starts black at once: the change is at the row's first pixel, three left of nothing above.
    try w.put(gpa, "001" ++ "00110101" ++ "11" ++ "1");
    try w.put(gpa, "000000000001000000000001");
    try w.flush(gpa);
    const out = try decode(gpa, w.out.items, .{ .k = -1, .columns = 16, .black_is_1 = true }, 6);
    defer gpa.free(out);
    try std.testing.expectEqualSlices(u8, &.{
        0b00001111, 0b11000000,
        0b00000111, 0b11100000,
        0,          0,
        0b11000000, 0,
        0,          0,
        0,          0,
    }, out);
}
