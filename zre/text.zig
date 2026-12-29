//! The text of a page as it was drawn: characters gathered into lines, and what can be asked of them.
const std = @import("std");
const Allocator = std.mem.Allocator;

/// One character: `x0,y0` is its origin on the baseline and `x1,y1` the origin of what follows, in points from the
/// page's top left.
pub const Ch = struct {
    u: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    size: f32,
    font: u32,
};

pub const Line = struct {
    chars: []Ch,
    /// How many characters had been drawn on the page before this line's first.
    start: usize,
};

/// Something drawn that is not text: where in the order of drawing, and where on the page.
pub const Mark = struct { at: usize, rect: Rect };

/// A run of lines that belong together, or (`art`) a drawing.
pub const Block = struct { art: bool, first: usize = 0, count: usize = 0, rect: Rect };

pub const Style = struct { bold: bool = false, italic: bool = false, mono: bool = false };

pub const Rect = struct {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,

    pub const none: Rect = .{ .x0 = 1.0e30, .y0 = 1.0e30, .x1 = -1.0e30, .y1 = -1.0e30 };
    pub const zero: Rect = .{ .x0 = 0, .y0 = 0, .x1 = 0, .y1 = 0 };

    pub fn join(a: Rect, b: Rect) Rect {
        if (a.x1 < a.x0) return b;
        if (b.x1 < b.x0) return a;
        return .{ .x0 = @min(a.x0, b.x0), .y0 = @min(a.y0, b.y0), .x1 = @max(a.x1, b.x1), .y1 = @max(a.y1, b.y1) };
    }

    fn area(r: Rect) f32 {
        return if (r.x1 > r.x0 and r.y1 > r.y0) (r.x1 - r.x0) * (r.y1 - r.y0) else 0;
    }

    pub fn overlap(a: Rect, b: Rect) f32 {
        return area(.{ .x0 = @max(a.x0, b.x0), .y0 = @max(a.y0, b.y0), .x1 = @min(a.x1, b.x1), .y1 = @min(a.y1, b.y1) });
    }
};

pub fn pushUtf8(out: *std.ArrayList(u8), a: Allocator, cp: u32) Allocator.Error!void {
    var buf: [4]u8 = undefined;
    const ok: u21 = if (cp > 0x10ffff or (cp >= 0xd800 and cp < 0xe000)) 0xfffd else @intCast(cp);
    const n = std.unicode.utf8Encode(ok, &buf) catch 0;
    try out.appendSlice(a, buf[0..n]);
}

/// What a code point reads as: ligatures come apart, as in mupdf.
pub fn expanded(u: u32, out: *[3]u32) usize {
    const parts: []const u32 = switch (u) {
        0xfb00 => &.{ 'f', 'f' },
        0xfb01 => &.{ 'f', 'i' },
        0xfb02 => &.{ 'f', 'l' },
        0xfb03 => &.{ 'f', 'f', 'i' },
        0xfb04 => &.{ 'f', 'f', 'l' },
        0xfb05, 0xfb06 => &.{ 's', 't' },
        0xa0 => &.{' '},
        else => &.{u},
    };
    @memcpy(out[0..parts.len], parts);
    return parts.len;
}

fn isSpace(u: u32) bool {
    return u == 32 or u == 9 or u == 0xa0;
}

fn isHyphen(u: u32) bool {
    return u == 45 or u == 0xad or u == 0x2010 or u == 0x2011;
}

fn fold(u: u32) u32 {
    if (u >= 65 and u <= 90) return u + 32;
    if (u >= 0xc0 and u <= 0xde and u != 0xd7) return u + 32;
    if (u >= 0x410 and u <= 0x42f) return u + 32;
    if (u >= 0x400 and u <= 0x40f) return u + 80;
    if (u >= 0x391 and u <= 0x3a9 and u != 0x3a2) return u + 32;
    if (isSpace(u)) return 32;
    return u;
}

fn boxOf(c: Ch) Rect {
    return .{ .x0 = @min(c.x0, c.x1), .y0 = c.y0 - c.size * 0.8, .x1 = @max(c.x0, c.x1), .y1 = c.y0 + c.size * 0.2 };
}

pub const Page = struct {
    lines: []Line = &.{},
    /// By `Ch.font`.
    styles: []const Style = &.{},
    marks: []const Mark = &.{},
    w: f32 = 0,
    h: f32 = 0,

    /// Groups characters, in the order they were drawn, into lines; a gap wide enough to be a word space becomes
    /// one. Everything is from `a`.
    pub fn build(a: Allocator, glyphs: []const Ch) Allocator.Error!Page {
        var lines: std.ArrayList(Line) = .empty;
        var cur: std.ArrayList(Ch) = .empty;
        var start: usize = 0;
        for (glyphs, 0..) |g, seen| {
            if (cur.items.len > 0) {
                const prev = cur.items[cur.items.len - 1];
                const dx = prev.x1 - prev.x0;
                const dy = prev.y1 - prev.y0;
                const len = @sqrt(dx * dx + dy * dy);
                const ux: f32 = if (len > 0) dx / len else 1;
                const uy: f32 = if (len > 0) dy / len else 0;
                const ox = g.x0 - prev.x1;
                const oy = g.y0 - prev.y1;
                const along = ox * ux + oy * uy;
                const off = @abs(-ox * uy + oy * ux);
                const size = @max(g.size, 0.01);
                const same = off < @max(prev.size, 0.01) * 0.8 and along > -size * 0.8 and along < size * 0.8;
                if (same) {
                    if (along > size * 0.15 and !isSpace(prev.u) and !isSpace(g.u)) {
                        try cur.append(a, .{ .u = 32, .x0 = prev.x1, .y0 = prev.y1, .x1 = g.x0, .y1 = g.y0, .size = prev.size, .font = prev.font });
                    }
                } else {
                    try lines.append(a, .{ .chars = try cur.toOwnedSlice(a), .start = start });
                    start = seen;
                }
            }
            try cur.append(a, g);
        }
        if (cur.items.len > 0) try lines.append(a, .{ .chars = try cur.toOwnedSlice(a), .start = start });
        return .{ .lines = lines.items };
    }

    /// Every place `needle` occurs, without regard to case and across line breaks (a hyphen at a line's end may be
    /// dropped): one rectangle for each line a hit touches, and an empty rectangle after each hit.
    pub fn search(t: *const Page, a: Allocator, needle: []const u8, out: *std.ArrayList(Rect)) Allocator.Error!void {
        var want: std.ArrayList(u32) = .empty;
        defer want.deinit(a);
        var view = std.unicode.Utf8View.initUnchecked(needle).iterator();
        if (!std.unicode.utf8ValidateSlice(needle)) return;
        while (view.nextCodepoint()) |c| {
            const f = fold(c);
            if (f == 32 and (want.items.len == 0 or want.items[want.items.len - 1] == 32)) continue;
            try want.append(a, f);
        }
        while (want.items.len > 0 and want.items[want.items.len - 1] == 32) want.items.len -= 1;
        if (want.items.len == 0) return;
        const Flat = struct { u: u32, box: Rect, row: u32, soft: bool };
        var flat: std.ArrayList(Flat) = .empty;
        defer flat.deinit(a);
        for (t.lines, 0..) |l, li| {
            var n = l.chars.len;
            while (n > 0 and isSpace(l.chars[n - 1].u)) n -= 1;
            for (l.chars[0..n], 0..) |c, k| {
                const f = fold(c.u);
                if (f == 32 and (flat.items.len == 0 or flat.items[flat.items.len - 1].u == 32)) continue;
                try flat.append(a, .{ .u = f, .box = boxOf(c), .row = @intCast(li), .soft = k + 1 == n and isHyphen(c.u) and n > 1 });
            }
            if (n > 0 and flat.items.len > 0) {
                const last = flat.items[flat.items.len - 1];
                if (last.u != 32 and !last.soft) try flat.append(a, .{ .u = 32, .box = Rect.zero, .row = @intCast(li), .soft = false });
            }
        }
        const fl = flat.items;
        var i: usize = 0;
        while (i < fl.len) {
            var j = i;
            var k: usize = 0;
            while (k < want.items.len and j < fl.len) {
                if (fl[j].soft and fl[j].u != want.items[k]) {
                    j += 1;
                    continue;
                }
                if (fl[j].u != want.items[k]) break;
                j += 1;
                k += 1;
            }
            if (k != want.items.len) {
                i += 1;
                continue;
            }
            var row = fl[i].row;
            var r = Rect.none;
            for (fl[i..j]) |m| {
                if (m.box.x1 <= m.box.x0 and m.box.y1 <= m.box.y0) continue;
                if (m.row != row and r.x1 > r.x0) {
                    try out.append(a, r);
                    r = Rect.none;
                }
                row = m.row;
                r = r.join(m.box);
            }
            if (r.x1 > r.x0) try out.append(a, r);
            try out.append(a, Rect.zero);
            i = j;
        }
    }

    /// The box around everything that is not a space; empty when the page has no text.
    pub fn bounds(t: *const Page) Rect {
        var r = Rect.none;
        for (t.lines) |l| {
            for (l.chars) |c| {
                if (!isSpace(c.u)) r = r.join(boxOf(c));
            }
        }
        return if (r.x1 < r.x0) Rect.zero else r;
    }

    const Spot = struct { line: usize, char: usize };

    fn nearest(t: *const Page, x: f32, y: f32) Spot {
        var best = Spot{ .line = 0, .char = 0 };
        var far: f32 = 1.0e30;
        for (t.lines, 0..) |l, li| {
            for (l.chars, 0..) |c, ci| {
                const b = boxOf(c);
                const dx: f32 = if (x < b.x0) b.x0 - x else if (x > b.x1) x - b.x1 else 0;
                const dy: f32 = if (y < b.y0) b.y0 - y else if (y > b.y1) y - b.y1 else 0;
                const d = dx + dy * 4;
                if (d < far) {
                    far = d;
                    best = .{ .line = li, .char = ci };
                }
            }
        }
        return best;
    }

    /// The text between two points in reading order, with one rectangle for each line it covers.
    pub fn select(t: *const Page, a: Allocator, ax: f32, ay: f32, bx: f32, by: f32, out: *std.ArrayList(u8), rects: *std.ArrayList(Rect)) Allocator.Error!void {
        if (t.lines.len == 0) return;
        const p = t.nearest(ax, ay);
        const q = t.nearest(bx, by);
        const forward = p.line < q.line or (p.line == q.line and p.char <= q.char);
        const from = if (forward) p else q;
        const to = if (forward) q else p;
        var li = from.line;
        while (li <= to.line) : (li += 1) {
            const l = t.lines[li];
            const lo = if (li == from.line) from.char else 0;
            const hi = if (li == to.line) @min(to.char + 1, l.chars.len) else l.chars.len;
            var r = Rect.none;
            for (l.chars[@min(lo, hi)..hi]) |c| {
                try pushUtf8(out, a, c.u);
                r = r.join(boxOf(c));
            }
            if (r.x1 > r.x0) try rects.append(a, r);
            if (li != to.line) try out.append(a, '\n');
        }
    }

    /// The text of the line at or nearest to a point; nothing when none is within `reach`.
    pub fn lineAt(t: *const Page, a: Allocator, x: f32, y: f32, reach: f32, out: *std.ArrayList(u8)) Allocator.Error!void {
        var best: ?usize = null;
        var far = reach;
        for (t.lines, 0..) |l, li| {
            var r = Rect.none;
            for (l.chars) |c| r = r.join(boxOf(c));
            if (r.x1 < r.x0) continue;
            const dx: f32 = if (x < r.x0) r.x0 - x else if (x > r.x1) x - r.x1 else 0;
            const dy: f32 = if (y < r.y0) r.y0 - y else if (y > r.y1) y - r.y1 else 0;
            const d = @sqrt(dx * dx + dy * dy);
            if (d < far) {
                far = d;
                best = li;
            }
        }
        const li = best orelse return;
        for (t.lines[li].chars) |c| try pushUtf8(out, a, c.u);
    }

    fn lineRect(l: Line) Rect {
        var r = Rect.none;
        for (l.chars) |c| {
            if (!isSpace(c.u)) r = r.join(boxOf(c));
        }
        return r;
    }

    /// The page as blocks in the order it was drawn: lines less than a line and a half apart share a block, and a
    /// drawing between two lines parts them.
    pub fn blocks(t: *const Page, a: Allocator) Allocator.Error![]Block {
        var out: std.ArrayList(Block) = .empty;
        var mi: usize = 0;
        var open = false;
        for (t.lines, 0..) |l, li| {
            while (mi < t.marks.len and t.marks[mi].at <= l.start) : (mi += 1) {
                try out.append(a, .{ .art = true, .rect = t.marks[mi].rect });
                open = false;
            }
            var near = false;
            if (open and li > 0) {
                const before = t.lines[li - 1].chars;
                const p = before[before.len - 1];
                const g = l.chars[0];
                const dx = p.x1 - p.x0;
                const dy = p.y1 - p.y0;
                const len = @sqrt(dx * dx + dy * dy);
                const ux: f32 = if (len > 0) dx / len else 1;
                const uy: f32 = if (len > 0) dy / len else 0;
                const off = @abs(-(g.x0 - p.x1) * uy + (g.y0 - p.y1) * ux);
                near = off <= @max(p.size, 0.01) * 1.5;
            }
            if (near) {
                const last = &out.items[out.items.len - 1];
                last.count += 1;
                last.rect = last.rect.join(lineRect(l));
            } else {
                try out.append(a, .{ .art = false, .first = li, .count = 1, .rect = lineRect(l) });
                open = true;
            }
        }
        while (mi < t.marks.len) : (mi += 1) try out.append(a, .{ .art = true, .rect = t.marks[mi].rect });
        return out.items;
    }

    /// The size most of the page's text is set in, to the nearest point; 10 when there is none.
    pub fn bodySize(t: *const Page) f32 {
        var counts: [200]u32 = @splat(0);
        for (t.lines) |l| {
            for (l.chars) |c| {
                if (c.u <= 32 or !(c.size >= 0)) continue;
                const i: usize = @intFromFloat(@min(c.size + 0.5, 1000));
                if (i < 200) counts[i] += 1;
            }
        }
        var best: usize = 10;
        var most: u32 = 0;
        for (4..200) |i| {
            if (counts[i] > most) {
                most = counts[i];
                best = i;
            }
        }
        return @floatFromInt(best);
    }
};

pub const ev_page_start: u8 = 0;
pub const ev_line: u8 = 1;
pub const ev_block_end: u8 = 2;
pub const ev_image: u8 = 3;
pub const ev_page_end: u8 = 4;

/// A drawing the events may turn into a picture: asked for with its rectangle, answered with a file name or
/// nothing.
pub const Picture = struct {
    ctx: *anyopaque,
    make: *const fn (ctx: *anyopaque, r: Rect, number: u32, name: *[32]u8) ?usize,
};

fn putU32(out: *std.ArrayList(u8), a: Allocator, v: u32) Allocator.Error!void {
    var b: [4]u8 = undefined;
    std.mem.writeInt(u32, &b, v, .little);
    try out.appendSlice(a, &b);
}

/// The page as the events the reader's Markdown writer takes: a body size, lines of styled characters, block ends
/// and pictures of whatever is a drawing and not a frame around text. Each event is a kind byte and then: for the
/// page start a float; for a line a count and that many 16-byte characters (code point, bold, italic, mono, a
/// spare byte, size, baseline y); for a picture a length and its file name. Returns how many pictures were made.
pub fn events(t: *const Page, a: Allocator, images: u32, pic: Picture, out: *std.ArrayList(u8)) Allocator.Error!u32 {
    const all = try t.blocks(a);
    try out.append(a, ev_page_start);
    try putU32(out, a, @bitCast(t.bodySize()));
    const footer = t.h - t.h * 0.05;
    var pending = Rect.none;
    var made: u32 = 0;
    var bi: usize = 0;
    var line: std.ArrayList(Ch) = .empty;
    while (true) {
        const last = bi >= all.len;
        const flush = last or !all[bi].art;
        if (!last and all[bi].rect.y0 >= footer) {
            bi += 1;
            continue;
        }
        if (flush and pending.x1 > pending.x0) {
            const r = Rect{ .x0 = @max(pending.x0, 0), .y0 = @max(pending.y0, 0), .x1 = @min(pending.x1, t.w), .y1 = @min(pending.y1, t.h) };
            pending = Rect.none;
            const w = r.x1 - r.x0;
            const h = r.y1 - r.y0;
            var covered: f32 = 0;
            for (all) |b| {
                if (!b.art) covered += b.rect.overlap(r);
            }
            const whole = w > 0.95 * t.w and h > 0.95 * t.h;
            if (w >= 30 and h >= 30 and !whole and covered / (w * h) <= 0.25) {
                var name: [32]u8 = undefined;
                if (pic.make(pic.ctx, r, images + made + 1, &name)) |n| {
                    made += 1;
                    try out.append(a, ev_image);
                    try putU32(out, a, @intCast(n));
                    try out.appendSlice(a, name[0..n]);
                }
            }
        }
        if (last) break;
        const b = all[bi];
        bi += 1;
        if (b.art) {
            pending = pending.join(b.rect);
            continue;
        }
        line.clearRetainingCapacity();
        for (b.first..b.first + b.count) |li| {
            try line.appendSlice(a, t.lines[li].chars);
            // A word broken over two lines comes out whole.
            if (li + 1 < b.first + b.count and line.items.len > 1 and isHyphen(line.items[line.items.len - 1].u)) {
                const next = t.lines[li + 1].chars[0].u;
                if (next >= 'a' and next <= 'z') {
                    line.items.len -= 1;
                    continue;
                }
            }
            try out.append(a, ev_line);
            try putU32(out, a, @intCast(line.items.len));
            for (line.items) |c| {
                const s: Style = if (c.font < t.styles.len) t.styles[c.font] else .{};
                try putU32(out, a, c.u);
                try out.appendSlice(a, &.{ @intFromBool(s.bold), @intFromBool(s.italic), @intFromBool(s.mono), 0 });
                try putU32(out, a, @bitCast(c.size));
                try putU32(out, a, @bitCast(c.y0));
            }
            line.clearRetainingCapacity();
        }
        try out.append(a, ev_block_end);
    }
    try out.append(a, ev_page_end);
    return made;
}

fn word(a: Allocator, list: *std.ArrayList(Ch), s: []const u8, x: f32, y: f32) !f32 {
    var at = x;
    for (s) |c| {
        try list.append(a, .{ .u = c, .x0 = at, .y0 = y, .x1 = at + 5, .y1 = y, .size = 10, .font = 0 });
        at += 5;
    }
    return at;
}

test "lines, search across a break, selection" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var chars: std.ArrayList(Ch) = .empty;
    var x = try word(a, &chars, "Hello", 10, 20);
    x = try word(a, &chars, "wor-", x + 4, 20);
    _ = try word(a, &chars, "ld again", 10, 32);
    var page = try Page.build(a, chars.items);
    page.w = 200;
    page.h = 100;
    try std.testing.expectEqual(@as(usize, 2), page.lines.len);
    // The gap between the words became a space.
    try std.testing.expectEqual(@as(u32, ' '), page.lines[0].chars[5].u);

    var hits: std.ArrayList(Rect) = .empty;
    try page.search(a, "hello WORLD", &hits);
    // One rectangle on each line, then the empty one that ends the hit.
    try std.testing.expectEqual(@as(usize, 3), hits.items.len);
    try std.testing.expectEqual(@as(f32, 10), hits.items[0].x0);
    try std.testing.expectEqual(@as(f32, 20), hits.items[1].x1);
    try std.testing.expectEqual(@as(f32, 0), hits.items[2].x1);

    var text_out: std.ArrayList(u8) = .empty;
    var rects: std.ArrayList(Rect) = .empty;
    try page.select(a, 10, 20, 100, 20, &text_out, &rects);
    try std.testing.expectEqualStrings("Hello wor-", text_out.items);
    text_out.clearRetainingCapacity();
    try page.lineAt(a, 12, 34, 24, &text_out);
    try std.testing.expectEqualStrings("ld again", text_out.items);
    try std.testing.expectEqual(@as(f32, 10), page.bodySize());
    const b = page.bounds();
    try std.testing.expectEqual(@as(f32, 12), b.y0);
}

test "events join a broken word and skip nothing else" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var chars: std.ArrayList(Ch) = .empty;
    _ = try word(a, &chars, "wor-", 10, 20);
    _ = try word(a, &chars, "ld", 10, 32);
    var page = try Page.build(a, chars.items);
    page.w = 200;
    page.h = 400;
    const none = struct {
        fn make(_: *anyopaque, _: Rect, _: u32, _: *[32]u8) ?usize {
            return null;
        }
    };
    var dummy: u8 = 0;
    var out: std.ArrayList(u8) = .empty;
    const made = try events(&page, a, 0, .{ .ctx = @ptrCast(&dummy), .make = none.make }, &out);
    try std.testing.expectEqual(@as(u32, 0), made);
    // Page start with a float, one line of five characters, block end, page end.
    try std.testing.expectEqual(@as(usize, 1 + 4 + 1 + 4 + 5 * 16 + 1 + 1), out.items.len);
    try std.testing.expectEqual(ev_line, out.items[5]);
    try std.testing.expectEqual(@as(u8, 5), out.items[6]);
    try std.testing.expectEqual(@as(u8, 'w'), out.items[10]);
    try std.testing.expectEqual(@as(u8, 'l'), out.items[10 + 16 * 3]);
}
