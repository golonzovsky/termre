//! Where a document points: its outline, the links of a page, and the name it gives itself.
const std = @import("std");
const pdf = @import("pdf.zig");
const Allocator = std.mem.Allocator;
const Obj = pdf.Obj;
const Dict = pdf.Dict;

/// A place in the document (`page` from 0, `x` and `y` in the page's own space, 0 for unsaid) or an address.
pub const Target = struct { page: i64 = -1, x: f64 = 0, y: f64 = 0, uri: []const u8 = "" };
pub const Item = struct { title: []const u8, depth: u32, at: Target };
pub const Link = struct { x0: f64, y0: f64, x1: f64, y1: f64, at: Target };

const max_items = 100_000;
const max_depth = 64;

const doc_18 = [8]u16{ 0x2D8, 0x2C7, 0x2C6, 0x2D9, 0x2DD, 0x2DB, 0x2DA, 0x2DC };
const doc_80 = [33]u16{
    0x2022, 0x2020, 0x2021, 0x2026, 0x2014, 0x2013, 0x192,  0x2044, 0x2039, 0x203A, 0x2212,
    0x2030, 0x201E, 0x201C, 0x201D, 0x2018, 0x2019, 0x201A, 0x2122, 0xFB01, 0xFB02, 0x141,
    0x152,  0x160,  0x178,  0x17D,  0x131,  0x142,  0x153,  0x161,  0x17E,  0,      0x20AC,
};

fn push(out: *std.ArrayList(u8), a: Allocator, c: u32) Allocator.Error!void {
    if (!((c >= 32 and c != 127) or c == 9 or c == 10)) return;
    var buf: [4]u8 = undefined;
    const ok: u21 = if (c > 0x10ffff or (c >= 0xd800 and c < 0xe000)) 0xfffd else @intCast(c);
    const n = std.unicode.utf8Encode(ok, &buf) catch return;
    try out.appendSlice(a, buf[0..n]);
}

fn utf16(a: Allocator, b: []const u8, big: bool) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    const n = (b.len - 2) / 2;
    const at = struct {
        fn unit(bytes: []const u8, k: usize, be: bool) u32 {
            const hi: u32 = bytes[2 + k * 2 + @intFromBool(!be)];
            const lo: u32 = bytes[2 + k * 2 + @intFromBool(be)];
            return hi << 8 | lo;
        }
    };
    var k: usize = 0;
    while (k < n) {
        const c = at.unit(b, k, big);
        // ESC, a language, perhaps a country, ESC: a note on the language, not text.
        if (c == 27 and k + 2 < n and at.unit(b, k + 2, big) == 27) {
            k += 3;
        } else if (c == 27 and k + 3 < n and at.unit(b, k + 3, big) == 27) {
            k += 4;
        } else if (c >= 0xd800 and c < 0xdc00 and k + 1 < n and at.unit(b, k + 1, big) >= 0xdc00 and at.unit(b, k + 1, big) < 0xe000) {
            try push(&out, a, 0x10000 + (c - 0xd800) * 1024 + at.unit(b, k + 1, big) - 0xdc00);
            k += 2;
        } else {
            try push(&out, a, if (c >= 0xd800 and c < 0xe000) 0xfffd else c);
            k += 1;
        }
    }
    return out.items;
}

/// A text string of a document as UTF-8, without control characters.
pub fn pdfText(a: Allocator, b: []const u8) Allocator.Error![]const u8 {
    if (b.len >= 2 and b[0] == 0xfe and b[1] == 0xff) return utf16(a, b, true);
    if (b.len >= 2 and b[0] == 0xff and b[1] == 0xfe) return utf16(a, b, false);
    var out: std.ArrayList(u8) = .empty;
    if (b.len >= 3 and b[0] == 0xef and b[1] == 0xbb and b[2] == 0xbf) {
        var i: usize = 3;
        while (i < b.len) {
            const len = std.unicode.utf8ByteSequenceLength(b[i]) catch 0;
            if (len == 0 or i + len > b.len) {
                try push(&out, a, 0xfffd);
                i += 1;
                continue;
            }
            const c = std.unicode.utf8Decode(b[i .. i + len]) catch {
                try push(&out, a, 0xfffd);
                i += 1;
                continue;
            };
            try push(&out, a, c);
            i += len;
        }
        return out.items;
    }
    for (b) |x| {
        const c: u32 = if (x >= 0x18 and x < 0x20) doc_18[x - 0x18] else if (x >= 0x80 and x <= 0xa0) doc_80[x - 0x80] else x;
        try push(&out, a, c);
    }
    return out.items;
}

const Nav = struct {
    doc: *pdf.Doc,
    a: Allocator,
    pages: std.AutoHashMapUnmanaged(u32, i64) = .empty,
    dests: ?*const Dict = null,
    names: ?*const Dict = null,

    fn open(doc: *pdf.Doc, a: Allocator) Allocator.Error!Nav {
        var nav = Nav{ .doc = doc, .a = a };
        for (doc.pages.items, 0..) |p, i| {
            if (p.num == 0) continue;
            const slot = try nav.pages.getOrPut(a, p.num);
            if (!slot.found_existing) slot.value_ptr.* = @intCast(i);
        }
        nav.dests = doc.getDict(&doc.root, "Dests");
        if (doc.getDict(&doc.root, "Names")) |names| nav.names = doc.getDict(names, "Dests");
        return nav;
    }

    fn order(nav: *Nav, held: Obj, key: []const u8) std.math.Order {
        const v = nav.doc.resolve(held);
        if (v.isNull()) return .lt;
        return std.mem.order(u8, v.text(), key);
    }

    fn named(nav: *Nav, node: *const Dict, key: []const u8, depth: u32, fuel: *u32) ?Obj {
        if (depth > 32 or fuel.* == 0) return null;
        fuel.* -= 1;
        const doc = nav.doc;
        const kv = doc.get(node, "Names").items();
        const n = kv.len / 2;
        var lo: usize = 0;
        var hi = n;
        while (lo < hi) {
            const mid = (lo + hi) / 2;
            switch (nav.order(kv[mid * 2], key)) {
                .eq => return kv[mid * 2 + 1],
                .lt => lo = mid + 1,
                .gt => hi = mid,
            }
        }
        // Some producers leave the leaf unsorted.
        for (0..n) |i| {
            if (nav.order(kv[i * 2], key) == .eq) return kv[i * 2 + 1];
        }
        for (doc.get(node, "Kids").items()) |k| {
            const kid = doc.resolve(k);
            if (kid != .dict) continue;
            const lim = doc.get(kid.dict, "Limits").items();
            if (lim.len == 2 and (nav.order(lim[0], key) == .gt or nav.order(lim[1], key) == .lt)) continue;
            if (nav.named(kid.dict, key, depth + 1, fuel)) |v| return v;
        }
        return null;
    }

    fn explicit(nav: *Nav, arr: []const Obj) Target {
        var t = Target{};
        if (arr.len == 0) return t;
        switch (arr[0]) {
            .ref => |r| {
                t.page = nav.pages.get(r.num) orelse -1;
                if (t.page < 0) {
                    const v = nav.doc.resolve(arr[0]);
                    if (v == .int) t.page = v.int;
                }
            },
            .int => |k| t.page = k,
            else => {},
        }
        if (t.page < 0 or t.page >= nav.doc.pages.items.len) return .{};
        if (arr.len < 2) return t;
        const doc = nav.doc;
        const fit = doc.item(arr, 1).text();
        if (pdf.eq(fit, "XYZ")) {
            t.x = doc.item(arr, 2).num();
            t.y = doc.item(arr, 3).num();
        } else if (pdf.eq(fit, "FitH") or pdf.eq(fit, "FitBH")) {
            t.y = doc.item(arr, 2).num();
        } else if (pdf.eq(fit, "FitV") or pdf.eq(fit, "FitBV")) {
            t.x = doc.item(arr, 2).num();
        } else if (pdf.eq(fit, "FitR")) {
            t.x = doc.item(arr, 2).num();
            t.y = doc.item(arr, 5).num();
        }
        return t;
    }

    fn dest(nav: *Nav, o: Obj, depth: u32) Target {
        if (depth > 8) return .{};
        switch (o) {
            .array => |arr| return nav.explicit(arr),
            .dict => |d| {
                const inner = nav.doc.get(d, "D");
                return if (inner.isNull()) .{} else nav.dest(inner, depth + 1);
            },
            .name, .string => |key| {
                var hit: Obj = if (nav.dests) |d| d.get(key) else .null;
                if (hit.isNull()) {
                    var fuel: u32 = 100_000;
                    if (nav.names) |tree| hit = nav.named(tree, key, 0, &fuel) orelse .null;
                }
                const v = nav.doc.resolve(hit);
                return if (v.isNull()) .{} else nav.dest(v, depth + 1);
            },
            else => return .{},
        }
    }

    fn target(nav: *Nav, item: *const Dict) Allocator.Error!Target {
        const doc = nav.doc;
        const d = doc.get(item, "Dest");
        if (!d.isNull()) return nav.dest(d, 0);
        const act = doc.getDict(item, "A") orelse return .{};
        const s = doc.get(act, "S");
        if (s.isName("GoTo")) {
            const to = doc.get(act, "D");
            if (!to.isNull()) return nav.dest(to, 0);
        }
        if (s.isName("URI")) {
            const u = doc.get(act, "URI");
            if (u.isNull()) return .{};
            const b = u.text();
            return .{ .uri = if (std.unicode.utf8ValidateSlice(b)) b else try pdfText(nav.a, b) };
        }
        return .{};
    }

    fn walk(nav: *Nav, parent: *const Dict, depth: u32, seen: *std.AutoHashMapUnmanaged(u32, void), out: *std.ArrayList(Item)) Allocator.Error!void {
        if (depth >= max_depth) return;
        var from = parent;
        var key: []const u8 = "First";
        while (out.items.len < max_items) {
            const held = from.get(key);
            if (held == .ref) {
                const slot = try seen.getOrPut(nav.a, held.ref.num);
                if (slot.found_existing) return;
            }
            const v = nav.doc.resolve(held);
            if (v != .dict) return;
            const item = v.dict;
            const title = try pdfText(nav.a, nav.doc.get(item, "Title").text());
            try out.append(nav.a, .{ .title = title, .depth = depth, .at = try nav.target(item) });
            try nav.walk(item, depth + 1, seen, out);
            from = item;
            key = "Next";
        }
    }
};

/// The outline in reading order, everything from `a`.
pub fn outline(doc: *pdf.Doc, a: Allocator) Allocator.Error![]Item {
    var out: std.ArrayList(Item) = .empty;
    const top = doc.getDict(&doc.root, "Outlines") orelse return out.items;
    var nav = try Nav.open(doc, a);
    var seen: std.AutoHashMapUnmanaged(u32, void) = .empty;
    try nav.walk(top, 0, &seen, &out);
    return out.items;
}

/// The links of page `n`, their boxes in the page's own space, everything from `a`.
pub fn links(doc: *pdf.Doc, a: Allocator, n: usize) Allocator.Error![]Link {
    var out: std.ArrayList(Link) = .empty;
    if (n >= doc.pages.items.len) return out.items;
    const annots = doc.get(doc.pages.items[n].dict, "Annots").items();
    if (annots.len == 0) return out.items;
    var nav = try Nav.open(doc, a);
    for (annots) |held| {
        const d = doc.resolve(held).asDict() orelse continue;
        if (!doc.get(d, "Subtype").isName("Link")) continue;
        var r: [4]f64 = undefined;
        if (doc.nums(d.get("Rect"), &r) < 4) continue;
        try out.append(a, .{ .x0 = @min(r[0], r[2]), .y0 = @min(r[1], r[3]), .x1 = @max(r[0], r[2]), .y1 = @max(r[1], r[3]), .at = try nav.target(d) });
    }
    return out.items;
}

fn hex(a: Allocator, b: []const u8) Allocator.Error![]const u8 {
    const out = try a.alloc(u8, b.len * 2);
    for (b, 0..) |v, i| {
        out[i * 2] = "0123456789abcdef"[v >> 4];
        out[i * 2 + 1] = "0123456789abcdef"[v & 15];
    }
    return out;
}

/// The first half of the document's ID as lowercase hex; nothing when the file has none.
pub fn docId(doc: *pdf.Doc, gpa: Allocator, a: Allocator) Allocator.Error![]const u8 {
    const two = doc.get(&doc.trailer, "ID").items();
    if (two.len == 2) {
        const id = doc.resolve(two[0]);
        if (id == .string and id.string.len > 0) return hex(a, id.string);
    }
    // A file put back together has no trailer to ask: the last ID written in it is the one.
    const data = doc.data;
    var end = data.len;
    while (std.mem.lastIndexOf(u8, data[0..end], "/ID")) |at| {
        end = at;
        var i = at + 3;
        while (i < data.len and (data[i] == 32 or (data[i] >= 9 and data[i] <= 13))) i += 1;
        if (i >= data.len or data[i] != '[') continue;
        var p = pdf.Parser.init(gpa, a, data, i);
        defer p.deinit();
        const arr = (try p.object()).items();
        if (arr.len == 2 and arr[0] == .string and arr[0].string.len > 0) return hex(a, arr[0].string);
    }
    return "";
}

test "text strings in their three codings" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try std.testing.expectEqualStrings("A\u{2022}b", try pdfText(a, "A\x80\x07b"));
    try std.testing.expectEqualStrings("Hé\u{1F600}", try pdfText(a, "\xfe\xff\x00H\x00\xe9\xd8\x3d\xde\x00"));
    try std.testing.expectEqualStrings("Hé", try pdfText(a, "\xff\xfeH\x00\xe9\x00"));
    try std.testing.expectEqualStrings("ab", try pdfText(a, "\xfe\xff\x00a\x00\x1b\x00e\x00n\x00\x1b\x00b"));
    try std.testing.expectEqualStrings("é\u{fffd}", try pdfText(a, "\xef\xbb\xbf\xc3\xa9\xff"));
}

test "outline, named destinations, links and the id" {
    const gpa = std.testing.allocator;
    const body = "%PDF-1.4\n" ++
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Names << /Dests 9 0 R >> /Dests << /old [4 0 R /FitH 300] >> >>\nendobj\n" ++
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n" ++
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Annots [10 0 R 11 0 R 12 0 R] >>\nendobj\n" ++
        "4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] >>\nendobj\n" ++
        "5 0 obj\n<< /First 6 0 R >>\nendobj\n" ++
        "6 0 obj\n<< /Title (One) /Dest [3 0 R /XYZ 10 390 0] /First 7 0 R /Next 8 0 R >>\nendobj\n" ++
        "7 0 obj\n<< /Title <FEFF00540077006F> /Dest (deep) >>\nendobj\n" ++
        "8 0 obj\n<< /Title (Web) /A << /S /URI /URI (http://example.org/) >> /Next 6 0 R >>\nendobj\n" ++
        "9 0 obj\n<< /Kids [<< /Limits [(a) (m)] /Names [(deep) << /D [4 0 R /XYZ 5 200 0] >>] >> << /Limits [(n) (z)] /Names [(x) [3 0 R /Fit]] >>] >>\nendobj\n" ++
        "10 0 obj\n<< /Subtype /Link /Rect [50 20 10 40] /Dest /old >>\nendobj\n" ++
        "11 0 obj\n<< /Subtype /Link /Rect [1 2 3 4] /A << /S /GoTo /D (x) >> >>\nendobj\n" ++
        "12 0 obj\n<< /Subtype /Text /Rect [1 2 3 4] >>\nendobj\n" ++
        "trailer\n<< /Root 1 0 R /ID [<00ABff> <01>] >>\n";
    const doc = try pdf.Doc.open(gpa, body);
    defer doc.close();
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const a = arena.allocator();

    const items = try outline(doc, a);
    // The loop back from the third item to the first ends the walk.
    try std.testing.expectEqual(@as(usize, 3), items.len);
    try std.testing.expectEqualStrings("One", items[0].title);
    try std.testing.expectEqual(@as(i64, 0), items[0].at.page);
    try std.testing.expectEqual(@as(f64, 390), items[0].at.y);
    try std.testing.expectEqualStrings("Two", items[1].title);
    try std.testing.expectEqual(@as(u32, 1), items[1].depth);
    try std.testing.expectEqual(@as(i64, 1), items[1].at.page);
    try std.testing.expectEqual(@as(f64, 200), items[1].at.y);
    try std.testing.expectEqualStrings("http://example.org/", items[2].at.uri);
    try std.testing.expectEqual(@as(i64, -1), items[2].at.page);

    const found = try links(doc, a, 0);
    try std.testing.expectEqual(@as(usize, 2), found.len);
    try std.testing.expectEqual(@as(f64, 10), found[0].x0);
    try std.testing.expectEqual(@as(f64, 50), found[0].x1);
    try std.testing.expectEqual(@as(i64, 1), found[0].at.page);
    try std.testing.expectEqual(@as(f64, 300), found[0].at.y);
    try std.testing.expectEqual(@as(i64, 0), found[1].at.page);

    try std.testing.expectEqualStrings("00abff", try docId(doc, gpa, a));
}
