//! CMaps: how the bytes of a string become character codes and CIDs, and how codes become text.
const std = @import("std");
const pdf = @import("pdf.zig");
const Allocator = std.mem.Allocator;

const Space = struct { bytes: u8, lo: u32, hi: u32 };
const Range = struct { lo: u32, hi: u32, to: u32 };
/// A range of codes whose text is `to`, `to + 1`, ... or, when `len` is not 0, the UTF-16 string at `to` in the pool
/// (for a single code).
const Text = struct { lo: u32, hi: u32, to: u32, len: u32 = 0 };

pub const Char = struct {
    code: u32,
    cid: u32,
    bytes: u8,
};

pub const CMap = struct {
    spaces: []const Space = &.{},
    ranges: []const Range = &.{},
    texts: []const Text = &.{},
    pool: []const u16 = &.{},
    vertical: bool = false,
    /// Codes are their own CIDs, two bytes each.
    identity: bool = false,

    pub const identity_h: CMap = .{ .identity = true };
    pub const identity_v: CMap = .{ .identity = true, .vertical = true };

    /// Reads the next character of a string.
    pub fn next(m: *const CMap, s: []const u8, at: usize) Char {
        if (m.identity) {
            if (at + 2 > s.len) return .{ .code = s[at], .cid = s[at], .bytes = 1 };
            const code = @as(u32, s[at]) << 8 | s[at + 1];
            return .{ .code = code, .cid = code, .bytes = 2 };
        }
        var code: u32 = 0;
        var n: u8 = 0;
        while (n < 4 and at + n < s.len) {
            code = code << 8 | s[at + n];
            n += 1;
            for (m.spaces) |sp| {
                if (sp.bytes == n and code >= sp.lo and code <= sp.hi) return .{ .code = code, .cid = m.cid(code), .bytes = n };
            }
        }
        // Nothing fits: a damaged string moves on by one byte, or by two when the map has no one-byte codes.
        var short = m.spaces.len == 0;
        for (m.spaces) |sp| {
            if (sp.bytes == 1) short = true;
        }
        if (!short and at + 2 <= s.len) {
            const c2 = @as(u32, s[at]) << 8 | s[at + 1];
            return .{ .code = c2, .cid = m.cid(c2), .bytes = 2 };
        }
        return .{ .code = s[at], .cid = m.cid(s[at]), .bytes = 1 };
    }

    pub fn cid(m: *const CMap, code: u32) u32 {
        if (m.identity) return code;
        var lo: usize = 0;
        var hi: usize = m.ranges.len;
        while (lo < hi) {
            const mid = (lo + hi) / 2;
            if (m.ranges[mid].hi < code) lo = mid + 1 else hi = mid;
        }
        if (lo < m.ranges.len and m.ranges[lo].lo <= code) return m.ranges[lo].to + (code - m.ranges[lo].lo);
        return 0;
    }

    /// The text of a code as UTF-16 units into `out`; how many were written, 0 for no entry.
    pub fn text(m: *const CMap, code: u32, out: []u16) usize {
        var lo: usize = 0;
        var hi: usize = m.texts.len;
        while (lo < hi) {
            const mid = (lo + hi) / 2;
            if (m.texts[mid].hi < code) lo = mid + 1 else hi = mid;
        }
        if (lo >= m.texts.len or m.texts[lo].lo > code) return 0;
        const t = m.texts[lo];
        if (t.len == 0) {
            const v = t.to + (code - t.lo);
            if (v < 0x10000) {
                if (out.len < 1) return 0;
                out[0] = @intCast(v);
                return 1;
            }
            if (out.len < 2) return 0;
            out[0] = @intCast(0xD800 + ((v - 0x10000) >> 10));
            out[1] = @intCast(0xDC00 + ((v - 0x10000) & 0x3ff));
            return 2;
        }
        const n = @min(t.len, out.len);
        @memcpy(out[0..n], m.pool[t.to .. t.to + n]);
        // The last unit counts up along a range.
        if (n > 0) out[n - 1] +%= @intCast((code - t.lo) & 0xffff);
        return n;
    }
};

fn value(s: []const u8) u32 {
    var v: u32 = 0;
    for (s[0..@min(s.len, 4)]) |b| v = v << 8 | b;
    return v;
}

fn byRangeLo(_: void, a: Range, b: Range) bool {
    return a.lo < b.lo;
}

fn byTextLo(_: void, a: Text, b: Text) bool {
    return a.lo < b.lo;
}

/// Reads a CMap program. Memory from `a`.
pub fn parse(a: Allocator, src: []const u8) Allocator.Error!*const CMap {
    var spaces: std.ArrayList(Space) = .empty;
    var ranges: std.ArrayList(Range) = .empty;
    var texts: std.ArrayList(Text) = .empty;
    var pool: std.ArrayList(u16) = .empty;
    var m = CMap{};
    var lex = pdf.Lexer{ .data = src };
    var last_name: []const u8 = "";
    const Mode = enum { none, space, cid_range, cid_char, bf_range, bf_char, skip };
    var mode: Mode = .none;
    var held: [3]pdf.Token = undefined;
    var n: usize = 0;
    const utf16 = struct {
        fn add(al: Allocator, p: *std.ArrayList(u16), s: []const u8) Allocator.Error!Text {
            const start: u32 = @intCast(p.items.len);
            var i: usize = 0;
            while (i + 2 <= s.len) : (i += 2) try p.append(al, @as(u16, s[i]) << 8 | s[i + 1]);
            if (s.len == 1) try p.append(al, s[0]);
            return .{ .lo = 0, .hi = 0, .to = start, .len = @intCast(p.items.len - start) };
        }
    }.add;
    while (true) {
        const t = try lex.next(a);
        switch (t) {
            .eof => break,
            .name => |nm| {
                last_name = nm;
                continue;
            },
            .keyword => |k| {
                if (pdf.eq(k, "begincodespacerange")) {
                    mode = .space;
                } else if (pdf.eq(k, "begincidrange")) {
                    mode = .cid_range;
                } else if (pdf.eq(k, "begincidchar")) {
                    mode = .cid_char;
                } else if (pdf.eq(k, "beginbfrange")) {
                    mode = .bf_range;
                } else if (pdf.eq(k, "beginbfchar")) {
                    mode = .bf_char;
                } else if (pdf.eq(k, "beginnotdefrange") or pdf.eq(k, "beginnotdefchar")) {
                    mode = .skip;
                } else if (std.mem.startsWith(u8, k, "end")) {
                    mode = .none;
                } else if (pdf.eq(k, "def") and pdf.eq(last_name, "WMode")) {
                    // The value was the token before `def`.
                    if (n > 0 and held[n - 1] == .int) m.vertical = held[n - 1].int == 1;
                }
                n = 0;
                continue;
            },
            .array_open => {
                // The texts of a range, one string per code.
                if (mode == .bf_range and n == 2 and held[0] == .string and held[1] == .string) {
                    var code = value(held[0].string);
                    const hi = value(held[1].string);
                    while (true) {
                        const e = try lex.next(a);
                        if (e != .string) break;
                        if (code <= hi) {
                            var tx = try utf16(a, &pool, e.string);
                            tx.lo = code;
                            tx.hi = code;
                            try texts.append(a, tx);
                        }
                        code +%= 1;
                    }
                }
                n = 0;
                continue;
            },
            else => {},
        }
        if (mode == .none) {
            held[0] = t;
            n = 1;
            continue;
        }
        if (n < 3) {
            held[n] = t;
            n += 1;
        }
        switch (mode) {
            .space => if (n == 2) {
                if (held[0] == .string and held[1] == .string and held[0].string.len >= 1 and held[0].string.len <= 4)
                    try spaces.append(a, .{ .bytes = @intCast(held[0].string.len), .lo = value(held[0].string), .hi = value(held[1].string) });
                n = 0;
            },
            .cid_range => if (n == 3) {
                if (held[0] == .string and held[1] == .string and held[2] == .int)
                    try ranges.append(a, .{ .lo = value(held[0].string), .hi = value(held[1].string), .to = @intCast(@max(held[2].int, 0)) });
                n = 0;
            },
            .cid_char => if (n == 2) {
                if (held[0] == .string and held[1] == .int)
                    try ranges.append(a, .{ .lo = value(held[0].string), .hi = value(held[0].string), .to = @intCast(@max(held[1].int, 0)) });
                n = 0;
            },
            .bf_char => if (n == 2) {
                if (held[0] == .string and held[1] == .string) {
                    var tx = try utf16(a, &pool, held[1].string);
                    tx.lo = value(held[0].string);
                    tx.hi = tx.lo;
                    try texts.append(a, tx);
                }
                n = 0;
            },
            .bf_range => if (n == 3) {
                if (held[0] == .string and held[1] == .string and held[2] == .string) {
                    var tx = try utf16(a, &pool, held[2].string);
                    tx.lo = value(held[0].string);
                    tx.hi = @max(value(held[1].string), tx.lo);
                    try texts.append(a, tx);
                }
                n = 0;
            },
            .skip => if (n == 3) {
                n = 0;
            },
            .none => {},
        }
    }
    std.mem.sort(Range, ranges.items, {}, byRangeLo);
    std.mem.sort(Text, texts.items, {}, byTextLo);
    m.spaces = spaces.items;
    m.ranges = ranges.items;
    m.texts = texts.items;
    m.pool = pool.items;
    const out = try a.create(CMap);
    out.* = m;
    return out;
}

test "codes, CIDs and text" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const m = try parse(arena.allocator(),
        \\/CIDInit /ProcSet findresource begin 12 dict begin begincmap
        \\/WMode 1 def
        \\2 begincodespacerange <00> <7F> <8000> <FFFF> endcodespacerange
        \\2 begincidrange <20> <7e> 1 <8140> <817e> 633 endcidrange
        \\1 begincidchar <8200> 7000 endcidchar
        \\2 beginbfchar <0041> <0058> <0042> <D83DDE00> endbfchar
        \\2 beginbfrange <0010> <0012> <0061> <0020> <0021> [<00660069> <0031>] endbfrange
        \\endcmap
    );
    try std.testing.expect(m.vertical);
    const s = [_]u8{ 0x41, 0x81, 0x41, 0x82, 0x00, 0x7f };
    var c = m.next(&s, 0);
    try std.testing.expectEqual(Char{ .code = 0x41, .cid = 34, .bytes = 1 }, c);
    c = m.next(&s, 1);
    try std.testing.expectEqual(Char{ .code = 0x8141, .cid = 634, .bytes = 2 }, c);
    c = m.next(&s, 3);
    try std.testing.expectEqual(@as(u32, 7000), c.cid);
    c = m.next(&s, 5);
    try std.testing.expectEqual(Char{ .code = 0x7f, .cid = 0, .bytes = 1 }, c);
    var out: [8]u16 = undefined;
    try std.testing.expectEqual(@as(usize, 1), m.text(0x41, &out));
    try std.testing.expectEqual(@as(u16, 0x58), out[0]);
    try std.testing.expectEqual(@as(usize, 2), m.text(0x42, &out));
    try std.testing.expectEqual([2]u16{ 0xD83D, 0xDE00 }, out[0..2].*);
    try std.testing.expectEqual(@as(usize, 1), m.text(0x11, &out));
    try std.testing.expectEqual(@as(u16, 0x62), out[0]);
    try std.testing.expectEqual(@as(usize, 2), m.text(0x20, &out));
    try std.testing.expectEqual([2]u16{ 0x66, 0x69 }, out[0..2].*);
    try std.testing.expectEqual(@as(usize, 1), m.text(0x21, &out));
    try std.testing.expectEqual(@as(usize, 0), m.text(0x99, &out));
    const id = CMap.identity_h;
    try std.testing.expectEqual(Char{ .code = 0x8141, .cid = 0x8141, .bytes = 2 }, id.next(&s, 1));
}
