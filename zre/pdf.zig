//! PDF objects, the cross-reference table, object streams, the page tree.
const std = @import("std");
const filters = @import("filters.zig");
const Allocator = std.mem.Allocator;

pub const Ref = struct { num: u32, gen: u16 };

pub const Dict = struct {
    keys: []const []const u8 = &.{},
    vals: []const Obj = &.{},
    /// For a long one, the places of its keys in order: shorter first, and those of one length by their bytes.
    /// A page that draws each of its thousands of pictures once would otherwise read the whole list for each.
    order: []const u32 = &.{},

    fn before(a: []const u8, b: []const u8) bool {
        return if (a.len != b.len) a.len < b.len else std.mem.lessThan(u8, a, b);
    }

    fn sooner(d: *const Dict, x: u32, y: u32) bool {
        const kx = d.keys[x];
        const ky = d.keys[y];
        // Of two alike the first written comes first, and is the one found.
        if (kx.len == ky.len and std.mem.eql(u8, kx, ky)) return x < y;
        return before(kx, ky);
    }

    pub fn index(d: *Dict, a: Allocator) Allocator.Error!void {
        if (d.keys.len < 32) return;
        const order = try a.alloc(u32, d.keys.len);
        for (order, 0..) |*o, i| o.* = @intCast(i);
        std.mem.sort(u32, order, @as(*const Dict, d), sooner);
        d.order = order;
    }

    pub fn get(d: *const Dict, key: []const u8) Obj {
        if (key.len == 0) return .null;
        if (d.order.len == d.keys.len and d.order.len != 0) {
            var lo: usize = 0;
            var hi: usize = d.order.len;
            while (lo < hi) {
                const mid = (lo + hi) / 2;
                if (before(d.keys[d.order[mid]], key)) lo = mid + 1 else hi = mid;
            }
            if (lo == d.order.len) return .null;
            const at = d.order[lo];
            return if (d.keys[at].len == key.len and std.mem.eql(u8, d.keys[at], key)) d.vals[at] else .null;
        }
        // The last byte first: the names of a page's thousand pictures differ there, and are as long as each other.
        const last = key[key.len - 1];
        for (d.keys, 0..) |k, i| {
            if (k.len == key.len and k[k.len - 1] == last and std.mem.eql(u8, k, key)) return d.vals[i];
        }
        return .null;
    }
};

pub const Stream = struct {
    dict: Dict,
    raw: []const u8,
    num: u32,
};

pub const Obj = union(enum) {
    null,
    boolean: bool,
    int: i64,
    real: f64,
    name: []const u8,
    string: []const u8,
    array: []const Obj,
    dict: *const Dict,
    stream: *const Stream,
    ref: Ref,

    pub fn isNull(o: Obj) bool {
        return o == .null;
    }

    pub fn isNum(o: Obj) bool {
        return o == .int or o == .real;
    }

    pub fn num(o: Obj) f64 {
        return switch (o) {
            .int => |v| @floatFromInt(v),
            .real => |v| v,
            else => 0,
        };
    }

    pub fn numOr(o: Obj, or_: f64) f64 {
        return switch (o) {
            .int => |v| @floatFromInt(v),
            .real => |v| v,
            else => or_,
        };
    }

    pub fn toInt(o: Obj) i64 {
        return switch (o) {
            .int => |v| v,
            .real => |v| if (v != v) 0 else @intFromFloat(std.math.clamp(v, -9.0e18, 9.0e18)),
            else => 0,
        };
    }

    pub fn intOr(o: Obj, or_: i64) i64 {
        return if (o.isNum()) o.toInt() else or_;
    }

    /// The bytes of a name or a string, else nothing.
    pub fn text(o: Obj) []const u8 {
        return switch (o) {
            .name, .string => |s| s,
            else => "",
        };
    }

    pub fn isName(o: Obj, s: []const u8) bool {
        return o == .name and std.mem.eql(u8, o.name, s);
    }

    pub fn truth(o: Obj) bool {
        return o == .boolean and o.boolean;
    }

    /// The dictionary of a dictionary or a stream.
    pub fn asDict(o: Obj) ?*const Dict {
        return switch (o) {
            .dict => |d| d,
            .stream => |s| &s.dict,
            else => null,
        };
    }

    pub fn items(o: Obj) []const Obj {
        return if (o == .array) o.array else &.{};
    }

    /// An address that names this object for as long as the document is open: 0 for what has none.
    pub fn id(o: Obj) usize {
        return switch (o) {
            .dict => |d| @intFromPtr(d),
            .stream => |s| @intFromPtr(s),
            .array => |a| @intFromPtr(a.ptr),
            else => 0,
        };
    }
};

const space: u8 = 1;
const delim: u8 = 2;
const class: [256]u8 = blk: {
    var t: [256]u8 = @splat(0);
    for ([_]u8{ 0, 9, 10, 12, 13, 32 }) |c| t[c] = space;
    for ("()<>[]{}/%") |c| t[c] = delim;
    break :blk t;
};

pub inline fn isSpace(c: u8) bool {
    return class[c] == space;
}

pub inline fn isRegular(c: u8) bool {
    return class[c] == 0;
}

const pow10 = [_]f64{ 1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22 };

pub const Token = union(enum) {
    eof,
    int: i64,
    real: f64,
    name: []const u8,
    string: []const u8,
    array_open,
    array_close,
    dict_open,
    dict_close,
    keyword: []const u8,
};

pub const Lexer = struct {
    data: []const u8,
    pos: usize = 0,

    pub fn skipSpace(l: *Lexer) void {
        const d = l.data;
        var p = l.pos;
        while (p < d.len) {
            const c = d[p];
            if (class[c] == space) {
                p += 1;
            } else if (c == '%') {
                while (p < d.len and d[p] != '\n' and d[p] != '\r') p += 1;
            } else break;
        }
        l.pos = p;
    }

    /// Reads a number at the position; false (position unchanged) when there is none.
    fn number(l: *Lexer) ?Token {
        const d = l.data;
        var p = l.pos;
        var neg = false;
        while (p < d.len and (d[p] == '+' or d[p] == '-')) : (p += 1) {
            if (d[p] == '-') neg = true;
        }
        var mant: u64 = 0;
        var digits: u32 = 0;
        var dropped: u32 = 0;
        while (p < d.len and d[p] >= '0' and d[p] <= '9') : (p += 1) {
            if (mant < 100_000_000_000_000_000) mant = mant * 10 + (d[p] - '0') else dropped += 1;
            digits += 1;
        }
        if (p >= d.len or d[p] != '.') {
            if (digits == 0) return null;
            l.pos = p;
            if (dropped > 0) {
                const big: i64 = std.math.maxInt(i64);
                return .{ .int = if (neg) -big else big };
            }
            const v: i64 = @intCast(mant);
            return .{ .int = if (neg) -v else v };
        }
        p += 1;
        var frac: u32 = 0;
        while (p < d.len and d[p] >= '0' and d[p] <= '9') : (p += 1) {
            if (mant < 100_000_000_000_000_000) {
                mant = mant * 10 + (d[p] - '0');
                frac += 1;
            }
            digits += 1;
        }
        // A sign in the middle of a number ends it, as in "1.5-2".
        while (p < d.len and d[p] == '-') p += 1;
        if (digits == 0) {
            l.pos = p;
            return .{ .real = 0 };
        }
        l.pos = p;
        var v: f64 = @floatFromInt(mant);
        if (dropped > 0) v *= pow10[@min(dropped, 22)];
        if (frac > 0) v /= pow10[@min(frac, 22)];
        return .{ .real = if (neg) -v else v };
    }

    fn nameToken(l: *Lexer, a: Allocator) !Token {
        const d = l.data;
        const start = l.pos + 1;
        var p = start;
        var escaped = false;
        while (p < d.len and class[d[p]] == 0) : (p += 1) {
            if (d[p] == '#') escaped = true;
        }
        l.pos = p;
        if (!escaped) return .{ .name = d[start..p] };
        const out = try a.alloc(u8, p - start);
        var n: usize = 0;
        var i = start;
        while (i < p) : (i += 1) {
            if (d[i] == '#' and i + 2 < p and filters.hexValue(d[i + 1]) != null and filters.hexValue(d[i + 2]) != null) {
                out[n] = filters.hexValue(d[i + 1]).? << 4 | filters.hexValue(d[i + 2]).?;
                i += 2;
            } else out[n] = d[i];
            n += 1;
        }
        return .{ .name = out[0..n] };
    }

    fn literal(l: *Lexer, a: Allocator) !Token {
        const d = l.data;
        const start = l.pos + 1;
        var p = start;
        var depth: u32 = 1;
        var plain = true;
        while (p < d.len) : (p += 1) {
            const c = d[p];
            if (c == '\\') {
                plain = false;
                p += 1;
            } else if (c == '(') {
                depth += 1;
            } else if (c == ')') {
                depth -= 1;
                if (depth == 0) break;
            } else if (c == '\r') plain = false;
        }
        const end = @min(p, d.len);
        l.pos = @min(end + 1, d.len);
        if (plain) return .{ .string = d[start..end] };
        const out = try a.alloc(u8, end - start);
        var n: usize = 0;
        var i = start;
        while (i < end) : (i += 1) {
            var c = d[i];
            if (c == '\r') {
                if (i + 1 < end and d[i + 1] == '\n') i += 1;
                c = '\n';
            } else if (c == '\\') {
                i += 1;
                if (i >= end) break;
                c = d[i];
                switch (c) {
                    'n' => c = '\n',
                    'r' => c = '\r',
                    't' => c = '\t',
                    'b' => c = 8,
                    'f' => c = 12,
                    '0'...'7' => {
                        var v: u32 = c - '0';
                        var k: u32 = 1;
                        while (k < 3 and i + 1 < end and d[i + 1] >= '0' and d[i + 1] <= '7') : (k += 1) {
                            i += 1;
                            v = v * 8 + (d[i] - '0');
                        }
                        c = @truncate(v);
                    },
                    '\r' => {
                        if (i + 1 < end and d[i + 1] == '\n') i += 1;
                        continue;
                    },
                    '\n' => continue,
                    else => {},
                }
            }
            out[n] = c;
            n += 1;
        }
        return .{ .string = out[0..n] };
    }

    fn hexString(l: *Lexer, a: Allocator) !Token {
        const d = l.data;
        const start = l.pos + 1;
        const end = std.mem.findScalarPos(u8, d, start, '>') orelse d.len;
        l.pos = @min(end + 1, d.len);
        const out = try a.alloc(u8, (end - start + 1) / 2);
        var n: usize = 0;
        var hi: ?u8 = null;
        for (d[start..end]) |c| {
            const v = filters.hexValue(c) orelse continue;
            if (hi) |h| {
                out[n] = h << 4 | v;
                n += 1;
                hi = null;
            } else hi = v;
        }
        if (hi) |h| {
            out[n] = h << 4;
            n += 1;
        }
        return .{ .string = out[0..n] };
    }

    pub fn next(l: *Lexer, a: Allocator) !Token {
        l.skipSpace();
        const d = l.data;
        if (l.pos >= d.len) return .eof;
        const c = d[l.pos];
        switch (c) {
            '/' => return l.nameToken(a),
            '(' => return l.literal(a),
            '<' => {
                if (l.pos + 1 < d.len and d[l.pos + 1] == '<') {
                    l.pos += 2;
                    return .dict_open;
                }
                return l.hexString(a);
            },
            '>' => {
                if (l.pos + 1 < d.len and d[l.pos + 1] == '>') {
                    l.pos += 2;
                    return .dict_close;
                }
                l.pos += 1;
                return l.next(a);
            },
            '[' => {
                l.pos += 1;
                return .array_open;
            },
            ']' => {
                l.pos += 1;
                return .array_close;
            },
            '{', '}', ')' => {
                l.pos += 1;
                return .{ .keyword = d[l.pos - 1 .. l.pos] };
            },
            '0'...'9', '+', '-', '.' => {
                if (l.number()) |t| return t;
            },
            else => {},
        }
        const start = l.pos;
        var p = start + 1;
        while (p < d.len and class[d[p]] == 0) p += 1;
        l.pos = p;
        return .{ .keyword = d[start..p] };
    }
};

pub const Parser = struct {
    lex: Lexer,
    a: Allocator,
    gpa: Allocator,
    work: std.ArrayList(Obj) = .empty,

    pub fn init(gpa: Allocator, a: Allocator, data: []const u8, pos: usize) Parser {
        return .{ .lex = .{ .data = data, .pos = pos }, .a = a, .gpa = gpa };
    }

    pub fn deinit(p: *Parser) void {
        p.work.deinit(p.gpa);
    }

    pub fn object(p: *Parser) Allocator.Error!Obj {
        const t = try p.lex.next(p.a);
        return p.objectFrom(t, 0);
    }

    pub fn objectFrom(p: *Parser, t: Token, depth: u32) Allocator.Error!Obj {
        switch (t) {
            .eof, .array_close, .dict_close => return .null,
            .int => |v| {
                const save = p.lex.pos;
                if (v >= 0 and v <= std.math.maxInt(u32)) {
                    const g = try p.lex.next(p.a);
                    if (g == .int and g.int >= 0 and g.int <= 65535) {
                        const r = try p.lex.next(p.a);
                        if (r == .keyword and r.keyword.len == 1 and r.keyword[0] == 'R')
                            return .{ .ref = .{ .num = @intCast(v), .gen = @intCast(g.int) } };
                    }
                    p.lex.pos = save;
                }
                return .{ .int = v };
            },
            .real => |v| return .{ .real = v },
            .name => |s| return .{ .name = s },
            .string => |s| return .{ .string = s },
            .keyword => |k| {
                if (std.mem.eql(u8, k, "true")) return .{ .boolean = true };
                if (std.mem.eql(u8, k, "false")) return .{ .boolean = false };
                return .null;
            },
            .array_open => {
                if (depth > 100) return .null;
                const base = p.work.items.len;
                while (true) {
                    const e = try p.lex.next(p.a);
                    if (e == .array_close or e == .eof) break;
                    // An unknown word ends a damaged array.
                    if (e == .keyword and !std.mem.eql(u8, e.keyword, "true") and !std.mem.eql(u8, e.keyword, "false") and !std.mem.eql(u8, e.keyword, "null")) {
                        if (std.mem.eql(u8, e.keyword, "endobj") or std.mem.eql(u8, e.keyword, "obj") or std.mem.eql(u8, e.keyword, "stream")) break;
                        continue;
                    }
                    if (e == .dict_close) continue;
                    const v = try p.objectFrom(e, depth + 1);
                    try p.work.append(p.gpa, v);
                }
                const out = try p.a.dupe(Obj, p.work.items[base..]);
                p.work.shrinkRetainingCapacity(base);
                return .{ .array = out };
            },
            .dict_open => {
                if (depth > 100) return .null;
                const d = try p.a.create(Dict);
                d.* = try p.dictBody(depth);
                return .{ .dict = d };
            },
        }
    }

    pub fn dictBody(p: *Parser, depth: u32) Allocator.Error!Dict {
        const base = p.work.items.len;
        while (true) {
            const k = try p.lex.next(p.a);
            if (k == .dict_close or k == .eof) break;
            if (k == .keyword and (std.mem.eql(u8, k.keyword, "endobj") or std.mem.eql(u8, k.keyword, "stream") or std.mem.eql(u8, k.keyword, "endstream"))) {
                p.lex.pos -= k.keyword.len;
                break;
            }
            if (k != .name) continue;
            const save = p.lex.pos;
            const vt = try p.lex.next(p.a);
            if (vt == .dict_close or vt == .eof) break;
            if (vt == .keyword and (std.mem.eql(u8, vt.keyword, "endobj") or std.mem.eql(u8, vt.keyword, "stream"))) {
                p.lex.pos = save;
                break;
            }
            const v = try p.objectFrom(vt, depth + 1);
            try p.work.append(p.gpa, .{ .name = k.name });
            try p.work.append(p.gpa, v);
        }
        const n = (p.work.items.len - base) / 2;
        const keys = try p.a.alloc([]const u8, n);
        const vals = try p.a.alloc(Obj, n);
        for (0..n) |i| {
            keys[i] = p.work.items[base + i * 2].name;
            vals[i] = p.work.items[base + i * 2 + 1];
        }
        p.work.shrinkRetainingCapacity(base);
        var d = Dict{ .keys = keys, .vals = vals };
        try d.index(p.a);
        return d;
    }
};

const Entry = struct {
    kind: enum(u8) { unset, free, plain, packed_ } = .unset,
    gen: u16 = 0,
    /// Where in an object stream the object is.
    index: u32 = 0,
    /// The offset in the file, or the number of the object stream.
    at: u64 = 0,
};

const ObjStm = struct {
    data: []const u8,
    first: usize,
    nums: []u32,
    offs: []u32,
    late: bool = false,
};

pub const PageInfo = struct {
    num: u32,
    dict: *const Dict,
    resources: Obj,
    mediabox: Obj,
    cropbox: Obj,
    rotate: Obj,
};

pub const Page = struct {
    num: u32,
    dict: *const Dict,
    resources: ?*const Dict,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    rotate: i32,
    unit: f64,
    /// The crop box is smaller than the media box: content is cut at it.
    cropped: bool = false,

    pub fn sideways(p: Page) bool {
        return p.rotate == 90 or p.rotate == 270;
    }

    /// Width and height in points as shown.
    pub fn size(p: Page) [2]f64 {
        const w = (p.x1 - p.x0) * p.unit;
        const h = (p.y1 - p.y0) * p.unit;
        return if (p.sideways()) .{ h, w } else .{ w, h };
    }
};

pub const Error = error{ OutOfMemory, NotPdf, Encrypted };

pub const Doc = struct {
    gpa: Allocator,
    arena: std.heap.ArenaAllocator,
    /// What is read once the document is open: let go by `trim`, where `arena` lasts as long as the document.
    later: std.heap.ArenaAllocator,
    opened: bool = false,
    data: []const u8,
    entries: std.ArrayList(Entry) = .empty,
    objs: []Obj = &.{},
    state: []u8 = &.{},
    trailer: Dict = .{},
    root: Dict = .{},
    pages: std.ArrayList(PageInfo) = .empty,
    stms: std.AutoHashMapUnmanaged(u32, ?*ObjStm) = .empty,
    repaired: bool = false,

    /// Opens a document over `data`, which must outlive it.
    pub fn open(gpa: Allocator, data: []const u8) Error!*Doc {
        if (std.mem.find(u8, data[0..@min(data.len, 1024)], "%PDF-") == null and std.mem.find(u8, data[0..@min(data.len, 1024)], "%FDF-") == null) {
            if (std.mem.find(u8, data, " obj") == null) return error.NotPdf;
        }
        const doc = try gpa.create(Doc);
        doc.* = .{ .gpa = gpa, .arena = std.heap.ArenaAllocator.init(gpa), .later = std.heap.ArenaAllocator.init(gpa), .data = data };
        errdefer doc.close();
        const ok = doc.readXref() catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
        };
        if (ok) {
            try doc.prepare();
            if (doc.findRoot()) try doc.collectPages();
        }
        if (doc.pages.items.len == 0) {
            try doc.repair();
            if (!doc.findRoot()) return error.NotPdf;
            try doc.collectPages();
        }
        if (!doc.trailer.get("Encrypt").isNull()) return error.Encrypted;
        if (doc.pages.items.len == 0) return error.NotPdf;
        doc.opened = true;
        return doc;
    }

    pub fn close(doc: *Doc) void {
        const gpa = doc.gpa;
        doc.entries.deinit(gpa);
        doc.pages.deinit(gpa);
        doc.stms.deinit(gpa);
        gpa.free(doc.objs);
        gpa.free(doc.state);
        doc.later.deinit();
        doc.arena.deinit();
        gpa.destroy(doc);
    }

    fn alloc(doc: *Doc) Allocator {
        return if (doc.opened) doc.later.allocator() else doc.arena.allocator();
    }

    /// Lets go of every object read since the document was opened, once they hold more than `limit` bytes; true
    /// when it did. Nothing of theirs may be in use: a caller that keeps fonts or the like drops those too.
    pub fn trim(doc: *Doc, limit: usize) bool {
        if (doc.later.queryCapacity() <= limit) return false;
        for (doc.state) |*st| {
            if (st.* == loaded_late) st.* = 0;
        }
        var gone: std.ArrayList(u32) = .empty;
        defer gone.deinit(doc.gpa);
        var each = doc.stms.iterator();
        while (each.next()) |e| {
            const late = if (e.value_ptr.*) |st| st.late else true;
            if (late) gone.append(doc.gpa, e.key_ptr.*) catch return false;
        }
        for (gone.items) |num| _ = doc.stms.remove(num);
        _ = doc.later.reset(.free_all);
        return true;
    }

    const loaded = 2;
    const loaded_late = 3;

    fn prepare(doc: *Doc) !void {
        const n = doc.entries.items.len;
        doc.gpa.free(doc.objs);
        doc.gpa.free(doc.state);
        doc.objs = &.{};
        doc.state = &.{};
        doc.objs = try doc.gpa.alloc(Obj, n);
        doc.state = try doc.gpa.alloc(u8, n);
        @memset(doc.state, 0);
        doc.stms.clearRetainingCapacity();
    }

    fn findRoot(doc: *Doc) bool {
        const r = doc.resolve(doc.trailer.get("Root"));
        if (r.asDict()) |d| {
            doc.root = d.*;
            return doc.resolve(d.get("Pages")).asDict() != null;
        }
        return false;
    }

    fn setEntry(doc: *Doc, num: usize, e: Entry, force: bool) !void {
        if (num > 8_388_607) return;
        if (num >= doc.entries.items.len) try doc.entries.appendNTimes(doc.gpa, .{}, num + 1 - doc.entries.items.len);
        if (force or doc.entries.items[num].kind == .unset) doc.entries.items[num] = e;
    }

    fn readXref(doc: *Doc) !bool {
        const d = doc.data;
        const tail = d[d.len -| 2048..];
        const at = std.mem.findLast(u8, tail, "startxref") orelse return false;
        var lex = Lexer{ .data = d, .pos = d.len -| 2048 + at + 9 };
        const t = try lex.next(doc.alloc());
        if (t != .int or t.int < 0) return false;
        var next: ?u64 = @intCast(t.int);
        var seen: [64]u64 = undefined;
        var hops: usize = 0;
        var first = true;
        while (next) |off| {
            if (off >= d.len or hops >= seen.len) return !first;
            for (seen[0..hops]) |s| if (s == off) return true;
            seen[hops] = off;
            hops += 1;
            const tr = (try doc.readSection(off)) orelse return false;
            if (first) doc.trailer = tr;
            first = false;
            // A hybrid file keeps what newer readers need in a stream beside the table.
            const side = tr.get("XRefStm");
            if (side == .int and side.int > 0 and side.int < d.len) _ = try doc.readSection(@intCast(side.int));
            const prev = tr.get("Prev");
            next = if (prev == .int and prev.int > 0) @intCast(prev.int) else null;
        }
        return !first;
    }

    fn readSection(doc: *Doc, off: u64) !?Dict {
        const d = doc.data;
        var p = Parser.init(doc.gpa, doc.alloc(), d, @intCast(off));
        defer p.deinit();
        p.lex.skipSpace();
        if (std.mem.startsWith(u8, d[p.lex.pos..], "xref")) {
            p.lex.pos += 4;
            while (true) {
                const save = p.lex.pos;
                const a = try p.lex.next(p.a);
                if (a != .int) {
                    p.lex.pos = save;
                    break;
                }
                const b = try p.lex.next(p.a);
                if (b != .int or a.int < 0 or b.int < 0) return null;
                var num: usize = @intCast(a.int);
                var left: usize = @intCast(b.int);
                while (left > 0) : (left -= 1) {
                    p.lex.skipSpace();
                    const o = p.lex.number() orelse return null;
                    p.lex.skipSpace();
                    const g = p.lex.number() orelse return null;
                    p.lex.skipSpace();
                    if (p.lex.pos >= d.len) return null;
                    const kind = d[p.lex.pos];
                    if (kind != 'n' and kind != 'f') return null;
                    p.lex.pos += 1;
                    if (o != .int or g != .int) return null;
                    if (kind == 'n') {
                        try doc.setEntry(num, .{ .kind = .plain, .gen = @truncate(@as(u64, @bitCast(g.int))), .at = @bitCast(o.int) }, false);
                    } else try doc.setEntry(num, .{ .kind = .free }, false);
                    num += 1;
                }
            }
            const t = try p.lex.next(p.a);
            if (t != .keyword or !std.mem.eql(u8, t.keyword, "trailer")) return null;
            const dt = try p.lex.next(p.a);
            if (dt != .dict_open) return null;
            return try p.dictBody(0);
        }
        // A cross-reference stream.
        const a = try p.lex.next(p.a);
        const b = try p.lex.next(p.a);
        const c = try p.lex.next(p.a);
        if (a != .int or b != .int or c != .keyword or !std.mem.eql(u8, c.keyword, "obj")) return null;
        const dt = try p.lex.next(p.a);
        if (dt != .dict_open) return null;
        const dict = try p.dictBody(0);
        const s = (try doc.streamAfter(&p, dict, 0)) orelse return null;
        const body = try doc.decode(doc.gpa, s);
        defer doc.freeDecoded(doc.gpa, s, body);
        var w: [3]usize = .{ 0, 0, 0 };
        const wa = dict.get("W").items();
        if (wa.len < 3) return null;
        for (0..3) |i| w[i] = @intCast(std.math.clamp(wa[i].toInt(), 0, 8));
        const width = w[0] + w[1] + w[2];
        if (width == 0) return null;
        const size: i64 = dict.get("Size").toInt();
        const index = dict.get("Index").items();
        var at: usize = 0;
        var sub: usize = 0;
        while (true) : (sub += 2) {
            var start: i64 = 0;
            var count: i64 = size;
            if (index.len >= 2) {
                if (sub + 1 >= index.len) break;
                start = index[sub].toInt();
                count = index[sub + 1].toInt();
            } else if (sub > 0) break;
            if (start < 0 or count < 0) break;
            var num: usize = @intCast(start);
            var left: usize = @intCast(count);
            while (left > 0 and at + width <= body.len) : (left -= 1) {
                var f: [3]u64 = .{ 1, 0, 0 };
                var q = at;
                for (0..3) |i| {
                    if (w[i] == 0) continue;
                    var v: u64 = 0;
                    for (0..w[i]) |_| {
                        v = v << 8 | body[q];
                        q += 1;
                    }
                    f[i] = v;
                }
                at += width;
                switch (f[0]) {
                    0 => try doc.setEntry(num, .{ .kind = .free }, false),
                    1 => try doc.setEntry(num, .{ .kind = .plain, .gen = @truncate(f[2]), .at = f[1] }, false),
                    2 => try doc.setEntry(num, .{ .kind = .packed_, .index = @truncate(f[2]), .at = f[1] }, false),
                    else => {},
                }
                num += 1;
            }
        }
        return dict;
    }

    /// After a dictionary: the stream that follows it, if one does.
    fn streamAfter(doc: *Doc, p: *Parser, dict: Dict, num: u32) !?*const Stream {
        const d = doc.data;
        const save = p.lex.pos;
        const t = try p.lex.next(p.a);
        if (t != .keyword or !std.mem.eql(u8, t.keyword, "stream")) {
            p.lex.pos = save;
            return null;
        }
        var start = p.lex.pos;
        while (start < d.len and d[start] == ' ') start += 1;
        if (start < d.len and d[start] == '\r') start += 1;
        if (start < d.len and d[start] == '\n') start += 1;
        var end: ?usize = null;
        const len = doc.resolve(dict.get("Length"));
        if (len == .int and len.int >= 0 and start + @as(usize, @intCast(len.int)) <= d.len) {
            const e = start + @as(usize, @intCast(len.int));
            var q = e;
            while (q < d.len and isSpace(d[q])) q += 1;
            if (std.mem.startsWith(u8, d[q..], "endstream") or std.mem.startsWith(u8, d[q..], "endobj")) end = e;
        }
        if (end == null) {
            var e = std.mem.findPos(u8, d, start, "endstream") orelse d.len;
            if (e > start and d[e - 1] == '\n') e -= 1;
            if (e > start and d[e - 1] == '\r') e -= 1;
            end = e;
        }
        p.lex.pos = end.?;
        const s = try p.a.create(Stream);
        s.* = .{ .dict = dict, .raw = d[start..end.?], .num = num };
        return s;
    }

    fn loadPlain(doc: *Doc, num: u32, at: u64) !?Obj {
        const d = doc.data;
        if (at >= d.len) return null;
        var p = Parser.init(doc.gpa, doc.alloc(), d, @intCast(at));
        defer p.deinit();
        const a = try p.lex.next(p.a);
        const b = try p.lex.next(p.a);
        const c = try p.lex.next(p.a);
        if (a != .int or a.int != num or b != .int or c != .keyword or !std.mem.eql(u8, c.keyword, "obj")) return null;
        const t = try p.lex.next(p.a);
        if (t == .dict_open) {
            const dict = try p.dictBody(0);
            if (try doc.streamAfter(&p, dict, num)) |s| return Obj{ .stream = s };
            const dp = try p.a.create(Dict);
            dp.* = dict;
            return Obj{ .dict = dp };
        }
        if (t == .keyword and std.mem.eql(u8, t.keyword, "endobj")) return Obj.null;
        return try p.objectFrom(t, 0);
    }

    fn objStm(doc: *Doc, num: u32) !?*ObjStm {
        const slot = try doc.stms.getOrPut(doc.gpa, num);
        if (slot.found_existing) return slot.value_ptr.*;
        slot.value_ptr.* = null;
        const o = try doc.load(num);
        if (o != .stream) return null;
        const a = doc.alloc();
        const body = try doc.decode(a, o.stream);
        const n: usize = @intCast(std.math.clamp(o.stream.dict.get("N").toInt(), 0, 1 << 22));
        const first: usize = @intCast(std.math.clamp(o.stream.dict.get("First").toInt(), 0, @as(i64, @intCast(body.len))));
        const st = try a.create(ObjStm);
        st.* = .{ .data = body, .first = first, .nums = try a.alloc(u32, n), .offs = try a.alloc(u32, n), .late = doc.opened };
        var lex = Lexer{ .data = body[0..first] };
        var got: usize = 0;
        while (got < n) : (got += 1) {
            lex.skipSpace();
            const x = lex.number() orelse break;
            lex.skipSpace();
            const y = lex.number() orelse break;
            if (x != .int or y != .int or x.int < 0 or y.int < 0) break;
            st.nums[got] = @truncate(@as(u64, @intCast(x.int)));
            st.offs[got] = @truncate(@as(u64, @intCast(y.int)));
        }
        st.nums = st.nums[0..got];
        st.offs = st.offs[0..got];
        // getOrPut's slot may have moved while the stream was loaded.
        try doc.stms.put(doc.gpa, num, st);
        return st;
    }

    fn loadPacked(doc: *Doc, num: u32, stm: u32, index: u32) !?Obj {
        const st = (try doc.objStm(stm)) orelse return null;
        var i: usize = index;
        if (i >= st.nums.len or st.nums[i] != num) {
            i = std.mem.findScalar(u32, st.nums, num) orelse return null;
        }
        const at = st.first + st.offs[i];
        if (at >= st.data.len) return null;
        var p = Parser.init(doc.gpa, doc.alloc(), st.data, at);
        defer p.deinit();
        return try p.object();
    }

    pub fn load(doc: *Doc, num: u32) Allocator.Error!Obj {
        if (num >= doc.state.len) return .null;
        if (doc.state[num] >= loaded) return doc.objs[num];
        if (doc.state[num] == 1) return .null;
        doc.state[num] = 1;
        const e = doc.entries.items[num];
        var got: ?Obj = switch (e.kind) {
            .plain => try doc.loadPlain(num, e.at),
            .packed_ => try doc.loadPacked(num, @truncate(e.at), e.index),
            else => Obj.null,
        };
        if (got == null and !doc.repaired) {
            try doc.repair();
            return doc.load(num);
        }
        if (got == null) got = .null;
        // A repair inside may have replaced the tables.
        if (num >= doc.state.len) return .null;
        doc.objs[num] = got.?;
        doc.state[num] = if (doc.opened) loaded_late else loaded;
        return got.?;
    }

    pub fn resolve(doc: *Doc, o: Obj) Obj {
        var v = o;
        var hops: u32 = 0;
        while (v == .ref and hops < 32) : (hops += 1) {
            v = doc.load(v.ref.num) catch return .null;
        }
        return if (v == .ref) .null else v;
    }

    pub fn get(doc: *Doc, d: *const Dict, key: []const u8) Obj {
        const v = d.get(key);
        return if (v == .ref) doc.resolve(v) else v;
    }

    pub fn getDict(doc: *Doc, d: *const Dict, key: []const u8) ?*const Dict {
        return doc.get(d, key).asDict();
    }

    pub fn item(doc: *Doc, arr: []const Obj, i: usize) Obj {
        if (i >= arr.len) return .null;
        return if (arr[i] == .ref) doc.resolve(arr[i]) else arr[i];
    }

    /// The numbers of an array, as many as fit in `out`.
    pub fn nums(doc: *Doc, o: Obj, out: []f64) usize {
        const a = doc.resolve(o).items();
        const n = @min(a.len, out.len);
        for (0..n) |i| out[i] = doc.item(a, i).num();
        return n;
    }

    fn params(doc: *Doc, s: *const Stream, i: usize) ?*const Dict {
        var p = doc.get(&s.dict, "DecodeParms");
        if (p.isNull()) p = doc.get(&s.dict, "DP");
        if (p == .array) return doc.item(p.array, i).asDict();
        return if (i == 0) p.asDict() else null;
    }

    pub const Kind = enum { plain, dct, jpx, ccitt, jbig2 };
    pub const Decoded = struct {
        data: []const u8,
        /// What still has to be done to `data`: a picture format this layer does not decode.
        kind: Kind = .plain,
        parms: ?*const Dict = null,
        owned: bool = false,
    };

    /// The most bytes a picture's samples can come to, by its dictionary; 0 when it does not say. A buffer of
    /// that size from the start spares a large picture the copies of one that grows, which an arena keeps.
    fn pictureBytes(doc: *Doc, s: *const Stream, parms: ?*const Dict, packed_len: usize) usize {
        const d = &s.dict;
        var hv = doc.get(d, "Height");
        if (hv.isNull()) hv = doc.get(d, "H");
        var wv = doc.get(d, "Width");
        if (wv.isNull()) wv = doc.get(d, "W");
        const h: u64 = @intCast(std.math.clamp(hv.intOr(0), 0, 1 << 24));
        const w: u64 = @intCast(std.math.clamp(wv.intOr(0), 0, 1 << 24));
        if (h == 0 or w == 0) return 0;
        var bv = doc.get(d, "BitsPerComponent");
        if (bv.isNull()) bv = doc.get(d, "BPC");
        var row: u64 = (w * 4 * @as(u64, @intCast(std.math.clamp(bv.intOr(8), 1, 16))) + 7) / 8;
        if (parms) |pd| {
            if (doc.get(pd, "Predictor").intOr(1) > 1) {
                const colors: u64 = @intCast(std.math.clamp(doc.get(pd, "Colors").intOr(1), 1, 64));
                const bpc: u64 = @intCast(std.math.clamp(doc.get(pd, "BitsPerComponent").intOr(8), 1, 16));
                const cols: u64 = @intCast(std.math.clamp(doc.get(pd, "Columns").intOr(1), 1, 1 << 24));
                row = (colors * bpc * cols + 7) / 8 + 1;
            }
        }
        // Deflate gives at most 1032 bytes for one.
        return @intCast(@min(row * h, @as(u64, packed_len) *| 1032));
    }

    /// Runs the stream's filters up to the first picture format. `data` is the stream's own bytes when there was
    /// nothing to do, else memory from `a`.
    pub fn decodeImage(doc: *Doc, a: Allocator, s: *const Stream) Allocator.Error!Decoded {
        var f = doc.get(&s.dict, "Filter");
        if (f.isNull()) f = doc.get(&s.dict, "F");
        var one: [1]Obj = .{f};
        const list: []const Obj = if (f == .array) f.array else if (f == .name) &one else &.{};
        var cur: []const u8 = s.raw;
        var owned = false;
        for (list, 0..) |raw_name, i| {
            const name = doc.resolve(raw_name).text();
            const parms = doc.params(s, i);
            var out: []u8 = undefined;
            if (eq(name, "FlateDecode") or eq(name, "Fl")) {
                out = try filters.inflate(a, cur, if (i + 1 == list.len) doc.pictureBytes(s, parms, cur.len) else 0);
            } else if (eq(name, "LZWDecode") or eq(name, "LZW")) {
                const early = if (parms) |pd| doc.get(pd, "EarlyChange").intOr(1) != 0 else true;
                out = try filters.lzw(a, cur, early);
            } else if (eq(name, "ASCII85Decode") or eq(name, "A85")) {
                out = try filters.ascii85(a, cur);
            } else if (eq(name, "ASCIIHexDecode") or eq(name, "AHx")) {
                out = try filters.asciiHex(a, cur);
            } else if (eq(name, "RunLengthDecode") or eq(name, "RL")) {
                out = try filters.runLength(a, cur);
            } else if (eq(name, "Crypt")) {
                continue;
            } else {
                const kind: Kind = if (eq(name, "DCTDecode") or eq(name, "DCT")) .dct else if (eq(name, "JPXDecode")) .jpx else if (eq(name, "CCITTFaxDecode") or eq(name, "CCF")) .ccitt else if (eq(name, "JBIG2Decode")) .jbig2 else .plain;
                return .{ .data = cur, .kind = kind, .parms = parms, .owned = owned };
            }
            var res: []u8 = out;
            if (parms) |pd| {
                const pred = doc.get(pd, "Predictor").intOr(1);
                if (pred > 1 and (eq(name, "FlateDecode") or eq(name, "Fl") or eq(name, "LZWDecode") or eq(name, "LZW"))) {
                    const colors = std.math.clamp(doc.get(pd, "Colors").intOr(1), 1, 64);
                    const bpc = std.math.clamp(doc.get(pd, "BitsPerComponent").intOr(8), 1, 16);
                    const cols = std.math.clamp(doc.get(pd, "Columns").intOr(1), 1, 1 << 24);
                    res = filters.unpredict(out, @intCast(pred), @intCast(colors), @intCast(bpc), @intCast(cols));
                }
            }
            if (owned) a.free(@constCast(cur));
            // The freed size must be the allocated one.
            if (res.len != out.len) res = a.realloc(out, res.len) catch res;
            cur = res;
            owned = true;
        }
        return .{ .data = cur, .owned = owned };
    }

    /// The stream's bytes with every filter undone; a picture format is returned as it is.
    pub fn decode(doc: *Doc, a: Allocator, s: *const Stream) Allocator.Error![]const u8 {
        return (try doc.decodeImage(a, s)).data;
    }

    /// Frees what `decode` returned when it was allocated from `a`.
    pub fn freeDecoded(doc: *Doc, a: Allocator, s: *const Stream, data: []const u8) void {
        _ = doc;
        if (data.ptr != s.raw.ptr) a.free(data);
    }

    fn repair(doc: *Doc) Allocator.Error!void {
        doc.repaired = true;
        // The tables and the trailer this makes are kept for good, whenever it runs.
        const was = doc.opened;
        doc.opened = false;
        defer doc.opened = was;
        const d = doc.data;
        doc.entries.clearRetainingCapacity();
        var root: Obj = .null;
        var trailer: ?Dict = null;
        var packs: std.ArrayList(u32) = .empty;
        defer packs.deinit(doc.gpa);
        var p = Parser.init(doc.gpa, doc.alloc(), d, 0);
        defer p.deinit();
        var pos: usize = 0;
        while (std.mem.findPos(u8, d, pos, "obj")) |hit| {
            pos = hit + 3;
            if (hit >= 3 and std.mem.eql(u8, d[hit - 3 .. hit], "end")) continue;
            if (pos < d.len and isRegular(d[pos])) continue;
            // Back over the generation and the number.
            var q = hit;
            while (q > 0 and isSpace(d[q - 1])) q -= 1;
            const gen_end = q;
            while (q > 0 and d[q - 1] >= '0' and d[q - 1] <= '9') q -= 1;
            if (q == gen_end or q == hit) continue;
            const gen_start = q;
            while (q > 0 and isSpace(d[q - 1])) q -= 1;
            if (q == gen_start) continue;
            const num_end = q;
            while (q > 0 and d[q - 1] >= '0' and d[q - 1] <= '9') q -= 1;
            if (q == num_end or num_end - q > 9) continue;
            const num = std.fmt.parseInt(u32, d[q..num_end], 10) catch continue;
            const gen = std.fmt.parseInt(u32, d[gen_start..gen_end], 10) catch 0;
            try doc.setEntry(num, .{ .kind = .plain, .gen = @truncate(gen), .at = q }, true);
            p.lex.pos = pos;
            const t = try p.lex.next(p.a);
            if (t != .dict_open) continue;
            const dict = try p.dictBody(0);
            const ty = dict.get("Type");
            if (ty.isName("Catalog")) root = .{ .ref = .{ .num = num, .gen = @truncate(gen) } };
            p.lex.skipSpace();
            if (std.mem.startsWith(u8, d[p.lex.pos..], "stream")) {
                if (ty.isName("ObjStm")) try packs.append(doc.gpa, num);
                if (ty.isName("XRef") and !dict.get("Root").isNull()) trailer = dict;
                const body = p.lex.pos + 6;
                pos = std.mem.findPos(u8, d, body, "endstream") orelse d.len;
            } else pos = p.lex.pos;
        }
        pos = 0;
        while (std.mem.findPos(u8, d, pos, "trailer")) |hit| {
            pos = hit + 7;
            p.lex.pos = pos;
            const t = try p.lex.next(p.a);
            if (t != .dict_open) continue;
            const dict = try p.dictBody(0);
            if (!dict.get("Root").isNull()) trailer = dict;
        }
        try doc.prepare();
        // What an object stream holds gives way to a plain object of the same number.
        for (packs.items) |sn| {
            const st = (try doc.objStm(sn)) orelse continue;
            for (st.nums, 0..) |n, i| {
                if (n >= doc.entries.items.len or doc.entries.items[n].kind == .unset)
                    try doc.setEntry(n, .{ .kind = .packed_, .index = @intCast(i), .at = sn }, true);
            }
        }
        const kept = doc.entries.items.len;
        if (kept != doc.state.len) {
            doc.objs = try doc.gpa.realloc(doc.objs, kept);
            const old = doc.state.len;
            doc.state = try doc.gpa.realloc(doc.state, kept);
            if (kept > old) @memset(doc.state[old..], 0);
        }
        if (trailer) |t| {
            doc.trailer = t;
        } else if (!root.isNull()) {
            const keys = try doc.alloc().alloc([]const u8, 1);
            const vals = try doc.alloc().alloc(Obj, 1);
            keys[0] = "Root";
            vals[0] = root;
            doc.trailer = .{ .keys = keys, .vals = vals };
        }
    }

    fn collectPages(doc: *Doc) !void {
        doc.pages.clearRetainingCapacity();
        const seen = try doc.gpa.alloc(u8, doc.state.len);
        defer doc.gpa.free(seen);
        @memset(seen, 0);
        const none: PageInfo = .{ .num = 0, .dict = &doc.root, .resources = .null, .mediabox = .null, .cropbox = .null, .rotate = .null };
        try doc.walk(doc.root.get("Pages"), none, seen, 0);
    }

    fn walk(doc: *Doc, node: Obj, inherited: PageInfo, seen: []u8, depth: u32) Allocator.Error!void {
        if (depth > 256) return;
        var num: u32 = 0;
        if (node == .ref) {
            num = node.ref.num;
            if (num >= seen.len or seen[num] != 0) return;
            seen[num] = 1;
        }
        const d = doc.resolve(node).asDict() orelse return;
        var here = inherited;
        here.num = num;
        here.dict = d;
        inline for (.{ "Resources", "MediaBox", "CropBox", "Rotate" }, .{ "resources", "mediabox", "cropbox", "rotate" }) |key, field| {
            const v = d.get(key);
            if (!v.isNull()) @field(here, field) = v;
        }
        const kids = doc.get(d, "Kids");
        if (kids == .array and !d.get("Type").isName("Page")) {
            for (kids.array) |k| try doc.walk(k, here, seen, depth + 1);
            return;
        }
        try doc.pages.append(doc.gpa, here);
    }

    pub fn rect(doc: *Doc, o: Obj) ?[4]f64 {
        var r: [4]f64 = undefined;
        if (doc.nums(o, &r) != 4) return null;
        return .{ @min(r[0], r[2]), @min(r[1], r[3]), @max(r[0], r[2]), @max(r[1], r[3]) };
    }

    pub fn page(doc: *Doc, n: usize) ?Page {
        if (n >= doc.pages.items.len) return null;
        const info = doc.pages.items[n];
        var b = doc.rect(info.mediabox) orelse [4]f64{ 0, 0, 0, 0 };
        var cropped = false;
        if (doc.rect(info.cropbox)) |c| {
            cropped = c[0] > b[0] or c[2] < b[2] or c[1] > b[1] or c[3] < b[3];
            b = .{ @max(b[0], c[0]), @max(b[1], c[1]), @min(b[2], c[2]), @min(b[3], c[3]) };
        }
        if (!(b[2] > b[0] and b[3] > b[1])) b = .{ 0, 0, 612, 792 };
        if (b[2] - b[0] < 1 or b[3] - b[1] < 1) b = .{ 0, 0, 1, 1 };
        var rot: i64 = @mod(doc.resolve(info.rotate).toInt(), 360);
        rot = 90 * @divTrunc(rot + 45, 90);
        if (rot >= 360) rot = 0;
        const unit = doc.get(info.dict, "UserUnit").numOr(1);
        return .{
            .num = info.num,
            .dict = info.dict,
            .resources = doc.resolve(info.resources).asDict(),
            .x0 = b[0],
            .y0 = b[1],
            .x1 = b[2],
            .y1 = b[3],
            .rotate = @intCast(rot),
            .unit = if (unit > 0) unit else 1,
            .cropped = cropped,
        };
    }

    /// The page's content streams joined, from `a`.
    pub fn contents(doc: *Doc, a: Allocator, pg: Page) Allocator.Error![]const u8 {
        const c = doc.get(pg.dict, "Contents");
        if (c == .stream) return doc.decode(a, c.stream);
        var out: std.ArrayList(u8) = .empty;
        for (c.items()) |it| {
            const s = doc.resolve(it);
            if (s != .stream) continue;
            const part = try doc.decode(a, s.stream);
            try out.appendSlice(a, part);
            try out.append(a, '\n');
        }
        return out.items;
    }
};

pub fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn testDoc(body: []const u8) !*Doc {
    return Doc.open(std.testing.allocator, body);
}

test "a long dictionary finds what a short one would" {
    const gpa = std.testing.allocator;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const n = 500;
    const keys = try a.alloc([]const u8, n);
    const vals = try a.alloc(Obj, n);
    for (0..n) |i| {
        // Every seventh name is written a second time further on.
        keys[i] = try std.fmt.allocPrint(a, "Im{d}", .{if (i % 7 == 6) i - 6 else i * 3});
        vals[i] = .{ .int = @intCast(i) };
    }
    const plain = Dict{ .keys = keys, .vals = vals };
    var quick = plain;
    try quick.index(a);
    try std.testing.expectEqual(@as(usize, n), quick.order.len);
    for (keys) |k| try std.testing.expectEqual(plain.get(k).int, quick.get(k).int);
    for ([_][]const u8{ "Im", "Im1", "Im99999", "X", "Im2a", "zzzzzzzzzz", "" }) |k| {
        try std.testing.expectEqual(plain.get(k) == .null, quick.get(k) == .null);
    }
}

test "lexer" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var l = Lexer{ .data = "12 -3.50 .25 /Na#6de (a\\(b\\)\\101\\n) <48 656C6c6F7> [ ] << >> true % c\n q BT" };
    try std.testing.expectEqual(@as(i64, 12), (try l.next(a)).int);
    try std.testing.expectEqual(@as(f64, -3.5), (try l.next(a)).real);
    try std.testing.expectEqual(@as(f64, 0.25), (try l.next(a)).real);
    try std.testing.expectEqualStrings("Name", (try l.next(a)).name);
    try std.testing.expectEqualStrings("a(b)A\n", (try l.next(a)).string);
    try std.testing.expectEqualStrings("Hello\x70", (try l.next(a)).string);
    try std.testing.expect((try l.next(a)) == .array_open);
    try std.testing.expect((try l.next(a)) == .array_close);
    try std.testing.expect((try l.next(a)) == .dict_open);
    try std.testing.expect((try l.next(a)) == .dict_close);
    try std.testing.expectEqualStrings("true", (try l.next(a)).keyword);
    try std.testing.expectEqualStrings("q", (try l.next(a)).keyword);
    try std.testing.expectEqualStrings("BT", (try l.next(a)).keyword);
    try std.testing.expect((try l.next(a)) == .eof);
}

test "objects" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    var p = Parser.init(std.testing.allocator, arena.allocator(), "<< /A 1 /B [1 2 0 R 3.5 (s)] /C << /D /E >> /F 7 0 R /G null >>", 0);
    defer p.deinit();
    const o = try p.object();
    const d = o.dict;
    try std.testing.expectEqual(@as(i64, 1), d.get("A").int);
    const b = d.get("B").array;
    try std.testing.expectEqual(@as(usize, 4), b.len);
    try std.testing.expectEqual(@as(u32, 2), b[1].ref.num);
    try std.testing.expectEqualStrings("E", d.get("C").dict.get("D").name);
    try std.testing.expectEqual(@as(u32, 7), d.get("F").ref.num);
    try std.testing.expect(d.get("G").isNull() and d.get("Z").isNull());
}

pub const test_pdf =
    "%PDF-1.4\n" ++
    "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n" ++
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 200 100] >>\nendobj\n" ++
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Rotate 90 >>\nendobj\n" ++
    "4 0 obj\n<< /Length 6 0 R >>\nstream\n0 0 10 10 re f\nendstream\nendobj\n" ++
    "5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /CropBox [10 20 110 220] >>\nendobj\n" ++
    "6 0 obj\n14\nendobj\n";

fn withXref(comptime body: []const u8) []const u8 {
    comptime {
        @setEvalBranchQuota(100000);
        var table: []const u8 = "xref\n0 7\n0000000000 65535 f \n";
        for (1..7) |n| {
            const at = std.mem.find(u8, body, std.fmt.comptimePrint("\n{d} 0 obj", .{n})).? + 1;
            table = table ++ std.fmt.comptimePrint("{d:0>10} 00000 n \n", .{at});
        }
        return body ++ table ++ std.fmt.comptimePrint("trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{d}\n%%EOF\n", .{body.len});
    }
}

test "document with a table" {
    const doc = try testDoc(comptime withXref(test_pdf));
    defer doc.close();
    try std.testing.expect(!doc.repaired);
    try std.testing.expectEqual(@as(usize, 2), doc.pages.items.len);
    const p0 = doc.page(0).?;
    try std.testing.expectEqual(@as(i32, 90), p0.rotate);
    try std.testing.expectEqual([2]f64{ 100, 200 }, p0.size());
    const p1 = doc.page(1).?;
    try std.testing.expectEqual([2]f64{ 100, 200 }, p1.size());
    try std.testing.expectEqual(@as(f64, 10), p1.x0);
    const c = try doc.contents(std.testing.allocator, p0);
    try std.testing.expectEqualStrings("0 0 10 10 re f", c);
}

test "what was read after opening is let go and read again the same" {
    for ([_][]const u8{ comptime withXref(test_pdf), test_pdf }) |body| {
        const doc = try testDoc(body);
        defer doc.close();
        var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
        defer arena.deinit();
        const before = try doc.contents(arena.allocator(), doc.page(0).?);
        try std.testing.expect(doc.later.queryCapacity() > 0);
        try std.testing.expect(!doc.trim(1 << 30));
        try std.testing.expect(doc.trim(0));
        try std.testing.expectEqual(@as(usize, 0), doc.later.queryCapacity());
        for (doc.state) |st| try std.testing.expect(st != Doc.loaded_late);
        // The pages were read while opening, and stay.
        try std.testing.expectEqual(@as(usize, 2), doc.pages.items.len);
        try std.testing.expectEqual([2]f64{ 100, 200 }, doc.page(1).?.size());
        const after = try doc.contents(arena.allocator(), doc.page(0).?);
        try std.testing.expectEqualStrings(before, after);
    }
}

test "document without a table is repaired" {
    const doc = try testDoc(test_pdf);
    defer doc.close();
    try std.testing.expect(doc.repaired);
    try std.testing.expectEqual(@as(usize, 2), doc.pages.items.len);
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    try std.testing.expectEqualStrings("0 0 10 10 re f", try doc.contents(arena.allocator(), doc.page(0).?));
}

test "a table that points at the wrong places is repaired" {
    const good = comptime withXref(test_pdf);
    const bad = try std.testing.allocator.dupe(u8, good);
    defer std.testing.allocator.free(bad);
    const at = std.mem.find(u8, bad, "0 7\n").? + 4 + 20 * 3;
    @memcpy(bad[at .. at + 10], "0000000007");
    const doc = try testDoc(bad);
    defer doc.close();
    try std.testing.expect(doc.repaired);
    try std.testing.expectEqual(@as(usize, 2), doc.pages.items.len);
}
