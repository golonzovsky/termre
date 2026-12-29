//! PDF fonts: which glyph a code stands for, how wide it is, and where its outline comes from.
const std = @import("std");
const pdf = @import("pdf.zig");
const geom = @import("geom.zig");
const pathing = @import("path.zig");
const names = @import("names.zig");
const ttf = @import("ttf.zig");
const cffm = @import("cff.zig");
const type1 = @import("type1.zig");
const cmapm = @import("cmap.zig");
const textm = @import("text.zig");
const Allocator = std.mem.Allocator;
const Obj = pdf.Obj;
const Dict = pdf.Dict;
const Matrix = geom.Matrix;
const Path = pathing.Path;
const CMap = cmapm.CMap;

pub const Program = union(enum) {
    none,
    sfnt: ttf.Sfnt,
    cff: cffm.Cff,
    type1: type1.Type1,
};

pub const Kind = enum(u8) { simple, composite, type3 };

const WidthRun = struct {
    first: u32,
    last: u32,
    /// One width for the whole run, or one per CID.
    each: []const f32 = &.{},
    all: f32 = 0,
};

/// The most code points one code can read as.
pub const max_text = 24;

pub const Glyph = struct {
    code: u32,
    cid: u32,
    gid: u32,
    /// The advance in text units (thousandths of the font size, divided by 1000).
    width: f64,
    bytes: u8,
    /// A single byte 32: the word space applies.
    space: bool,
};

pub const Font = struct {
    id: u32 = 0,
    kind: Kind = .simple,
    program: Program = .none,
    /// Glyph units to text units.
    matrix: Matrix = .{ .a = 0.001, .d = 0.001 },
    vertical: bool = false,
    gids: [256]u32 = @splat(0),
    widths: [256]f32 = @splat(0),
    cmap: *const CMap = &CMap.identity_h,
    /// Two bytes per CID, from CIDToGIDMap.
    cid_map: []const u8 = &.{},
    /// For a CID-keyed CFF program: the glyph of each CID.
    cid_gids: []const u32 = &.{},
    default_width: f32 = 1,
    runs: []const WidthRun = &.{},
    to_unicode: ?*const CMap = null,
    unicode: [256]u32 = @splat(0),
    /// The font program is a stand-in for one the file does not carry.
    substitute: bool = false,
    /// A stand-in whose glyphs are widened or narrowed to the widths the document states.
    stretch: bool = false,
    stretches: [256]f32 = @splat(1),
    /// Something about this font cannot be honoured.
    gap: bool = false,
    procs: [256]?*const pdf.Stream = @splat(null),
    resources: ?*const Dict = null,
    bold: bool = false,
    italic: bool = false,
    mono: bool = false,
    name: []const u8 = "",

    pub fn next(f: *const Font, s: []const u8, at: usize) Glyph {
        if (f.kind != .composite) {
            const c = s[at];
            return .{ .code = c, .cid = c, .gid = f.gids[c], .width = f.widths[c], .bytes = 1, .space = c == 32 };
        }
        const ch = f.cmap.next(s, at);
        return .{ .code = ch.code, .cid = ch.cid, .gid = f.gidOf(ch.cid), .width = f.widthOf(ch.cid), .bytes = ch.bytes, .space = ch.bytes == 1 and ch.code == 32 };
    }

    /// What a code reads as, into `out`; how many code points.
    pub fn textOf(f: *const Font, code: u32, out: *[max_text]u32) usize {
        if (f.to_unicode) |m| {
            var units: [8]u16 = undefined;
            const got = m.text(code, &units);
            // As in mupdf: a lone tab or line end is a space, and any other lone control code is no reading at
            // all, so the glyph's name decides.
            if (got == 1 and units[0] >= 8 and units[0] <= 13) units[0] = ' ';
            const bad = got == 1 and (units[0] < 32 or (units[0] >= 127 and units[0] < 160));
            if (got > 0 and !bad) {
                var n: usize = 0;
                var i: usize = 0;
                while (i < got) {
                    var u: u32 = units[i];
                    i += 1;
                    if (u >= 0xd800 and u < 0xdc00 and i < got and units[i] >= 0xdc00 and units[i] < 0xe000) {
                        u = 0x10000 + ((u - 0xd800) << 10) + (units[i] - 0xdc00);
                        i += 1;
                    }
                    n += textm.expanded(u, out[n..][0..3]);
                }
                return n;
            }
        }
        if (f.kind != .composite and f.unicode[code & 255] != 0) return textm.expanded(f.unicode[code & 255], out[0..3]);
        out[0] = 0xfffd;
        return 1;
    }

    fn gidOf(f: *const Font, cid: u32) u32 {
        if (f.cid_map.len > 0) {
            const at = @as(usize, cid) * 2;
            return if (at + 2 <= f.cid_map.len) @as(u32, f.cid_map[at]) << 8 | f.cid_map[at + 1] else 0;
        }
        if (f.cid_gids.len > 0) return if (cid < f.cid_gids.len) f.cid_gids[cid] else 0;
        return cid;
    }

    fn widthOf(f: *const Font, cid: u32) f64 {
        var lo: usize = 0;
        var hi: usize = f.runs.len;
        while (lo < hi) {
            const mid = (lo + hi) / 2;
            if (f.runs[mid].last < cid) lo = mid + 1 else hi = mid;
        }
        if (lo < f.runs.len and f.runs[lo].first <= cid) {
            const r = f.runs[lo];
            return if (r.each.len > 0) r.each[cid - r.first] else r.all;
        }
        return f.default_width;
    }

    /// Adds the outline of a glyph, its own units moved by `m`.
    pub fn outline(f: *const Font, gpa: Allocator, gid: u32, m: Matrix, path: *Path) Allocator.Error!bool {
        return switch (f.program) {
            .none => false,
            .sfnt => |*p| p.outline(gpa, gid, m, path, 0),
            .cff => |*p| p.outline(gpa, gid, m, path),
            .type1 => |*p| p.outline(gpa, gid, m, path),
        };
    }

    /// The advance the font program itself gives a glyph, in text units; 0 when unknown.
    pub fn ownAdvance(f: *const Font, gpa: Allocator, gid: u32) f64 {
        return switch (f.program) {
            .none => 0,
            .sfnt => |*p| @as(f64, @floatFromInt(p.advance(gid))) * f.matrix.a,
            .cff => |*p| p.advance(gpa, gid) * f.matrix.a,
            .type1 => |*p| p.advance(gpa, gid) * f.matrix.a,
        };
    }
};

var stand_ins: [32]struct { path: []const u8 = "", data: ?[]const u8 = null } = @splat(.{});

extern "c" fn fseek(f: *std.c.FILE, off: c_long, whence: c_int) c_int;
extern "c" fn ftell(f: *std.c.FILE) c_long;

/// A font file from the system, read once and kept for the life of the process.
fn systemFile(path: [:0]const u8) ?[]const u8 {
    for (&stand_ins) |*s| {
        if (s.path.len == 0) {
            s.path = path;
            const f = std.c.fopen(path, "rb") orelse return null;
            defer _ = std.c.fclose(f);
            if (fseek(f, 0, 2) != 0) return null;
            const size = ftell(f);
            if (size <= 0 or size > 64 << 20) return null;
            _ = fseek(f, 0, 0);
            const buf = std.heap.c_allocator.alloc(u8, @intCast(size)) catch return null;
            if (std.c.fread(buf.ptr, 1, buf.len, f) != buf.len) {
                std.heap.c_allocator.free(buf);
                return null;
            }
            s.data = buf;
            return buf;
        }
        if (std.mem.eql(u8, s.path, path)) return s.data;
    }
    return null;
}

const Style = struct { bold: bool = false, italic: bool = false, mono: bool = false, serif: bool = false, symbol: bool = false, dingbats: bool = false };

const base_names = [14][]const []const u8{
    &.{ "Courier", "CourierNew", "CourierNewPSMT" },
    &.{ "Courier-Bold", "CourierNew,Bold", "Courier,Bold", "CourierNewPS-BoldMT", "CourierNew-Bold" },
    &.{ "Courier-Oblique", "CourierNew,Italic", "Courier,Italic", "CourierNewPS-ItalicMT", "CourierNew-Italic" },
    &.{ "Courier-BoldOblique", "CourierNew,BoldItalic", "Courier,BoldItalic", "CourierNewPS-BoldItalicMT", "CourierNew-BoldItalic" },
    &.{ "Helvetica", "ArialMT", "Arial" },
    &.{ "Helvetica-Bold", "Arial-BoldMT", "Arial,Bold", "Arial-Bold", "Helvetica,Bold" },
    &.{ "Helvetica-Oblique", "Arial-ItalicMT", "Arial,Italic", "Arial-Italic", "Helvetica,Italic", "Helvetica-Italic" },
    &.{ "Helvetica-BoldOblique", "Arial-BoldItalicMT", "Arial,BoldItalic", "Arial-BoldItalic", "Helvetica,BoldItalic", "Helvetica-BoldItalic" },
    &.{ "Times-Roman", "TimesNewRomanPSMT", "TimesNewRoman", "TimesNewRomanPS" },
    &.{ "Times-Bold", "TimesNewRomanPS-BoldMT", "TimesNewRoman,Bold", "TimesNewRomanPS-Bold", "TimesNewRoman-Bold" },
    &.{ "Times-Italic", "TimesNewRomanPS-ItalicMT", "TimesNewRoman,Italic", "TimesNewRomanPS-Italic", "TimesNewRoman-Italic" },
    &.{ "Times-BoldItalic", "TimesNewRomanPS-BoldItalicMT", "TimesNewRoman,BoldItalic", "TimesNewRomanPS-BoldItalic", "TimesNewRoman-BoldItalic" },
    &.{ "Symbol", "Symbol,Italic", "Symbol,Bold", "Symbol,BoldItalic", "SymbolMT", "SymbolMT,Italic", "SymbolMT,Bold", "SymbolMT,BoldItalic" },
    &.{"ZapfDingbats"},
};

fn sameButSpaces(a: []const u8, b: []const u8) bool {
    var i: usize = 0;
    var k: usize = 0;
    while (true) {
        while (i < a.len and a[i] == ' ') i += 1;
        while (k < b.len and b[k] == ' ') k += 1;
        if (i == a.len or k == b.len) return i == a.len and k == b.len;
        if (a[i] != b[k]) return false;
        i += 1;
        k += 1;
    }
}

/// The style of one of the fourteen fonts every reader has, by any of the names it goes by.
fn standard14(name: []const u8) ?Style {
    for (base_names, 0..) |group, i| {
        for (group) |n| {
            if (!sameButSpaces(name, n)) continue;
            if (i == 12) return .{ .symbol = true };
            if (i == 13) return .{ .dingbats = true };
            return .{ .mono = i < 4, .serif = i >= 8, .bold = i % 4 == 1 or i % 4 == 3, .italic = i % 4 >= 2 };
        }
    }
    return null;
}

fn has(hay: []const u8, needle: []const u8) bool {
    return std.mem.find(u8, hay, needle) != null;
}

/// The style of the stand-in for a font the file does not carry, chosen as mupdf chooses.
fn styleOf(name: []const u8, flags: i64) Style {
    return .{
        .bold = has(name, "Bold") or flags & (1 << 18) != 0,
        .italic = has(name, "Italic") or has(name, "Oblique") or flags & (1 << 6) != 0,
        .mono = flags & 1 != 0,
        .serif = flags & 2 != 0,
    };
}

fn standIn(st: Style) ?[]const u8 {
    const urw = "/usr/share/fonts/opentype/urw-base35/";
    const lib = "/usr/share/fonts/truetype/liberation/Liberation";
    const mac = "/System/Library/Fonts/Supplemental/";
    if (st.symbol) return systemFile("/System/Library/Fonts/Symbol.ttf") orelse systemFile(urw ++ "StandardSymbolsPS.otf");
    if (st.dingbats) return systemFile("/System/Library/Fonts/ZapfDingbats.ttf") orelse systemFile(urw ++ "D050000L.otf");
    const which: usize = @as(usize, @intFromBool(st.bold)) * 2 + @intFromBool(st.italic);
    const family: usize = if (st.mono) 0 else if (st.serif) 1 else 2;
    // mupdf draws these names with its own copies of the URW faces, so those are tried before Liberation.
    const table = [3][4][3][:0]const u8{
        .{
            .{ mac ++ "Courier New.ttf", urw ++ "NimbusMonoPS-Regular.otf", lib ++ "Mono-Regular.ttf" },
            .{ mac ++ "Courier New Italic.ttf", urw ++ "NimbusMonoPS-Italic.otf", lib ++ "Mono-Italic.ttf" },
            .{ mac ++ "Courier New Bold.ttf", urw ++ "NimbusMonoPS-Bold.otf", lib ++ "Mono-Bold.ttf" },
            .{ mac ++ "Courier New Bold Italic.ttf", urw ++ "NimbusMonoPS-BoldItalic.otf", lib ++ "Mono-BoldItalic.ttf" },
        },
        .{
            .{ mac ++ "Times New Roman.ttf", urw ++ "NimbusRoman-Regular.otf", lib ++ "Serif-Regular.ttf" },
            .{ mac ++ "Times New Roman Italic.ttf", urw ++ "NimbusRoman-Italic.otf", lib ++ "Serif-Italic.ttf" },
            .{ mac ++ "Times New Roman Bold.ttf", urw ++ "NimbusRoman-Bold.otf", lib ++ "Serif-Bold.ttf" },
            .{ mac ++ "Times New Roman Bold Italic.ttf", urw ++ "NimbusRoman-BoldItalic.otf", lib ++ "Serif-BoldItalic.ttf" },
        },
        .{
            .{ mac ++ "Arial.ttf", urw ++ "NimbusSans-Regular.otf", lib ++ "Sans-Regular.ttf" },
            .{ mac ++ "Arial Italic.ttf", urw ++ "NimbusSans-Italic.otf", lib ++ "Sans-Italic.ttf" },
            .{ mac ++ "Arial Bold.ttf", urw ++ "NimbusSans-Bold.otf", lib ++ "Sans-Bold.ttf" },
            .{ mac ++ "Arial Bold Italic.ttf", urw ++ "NimbusSans-BoldItalic.otf", lib ++ "Sans-BoldItalic.ttf" },
        },
    };
    for (table[family][which]) |p| {
        if (systemFile(p)) |d| return d;
    }
    return null;
}

const Loader = struct {
    doc: *pdf.Doc,
    a: Allocator,
    gpa: Allocator,
    f: *Font,
    /// The OpenType container a CFF program came in, for its character maps.
    wrapper: ?ttf.Sfnt = null,

    /// Sets the font's program from the bytes of a font file.
    fn open(l: *Loader, bytes: []const u8) Allocator.Error!void {
        const f = l.f;
        if (ttf.Sfnt.isSfnt(bytes)) {
            const s = ttf.Sfnt.parse(bytes) orelse return;
            if (s.cff.len > 0 and s.glyf.len == 0) {
                if (try cffm.Cff.parse(l.a, bytes[s.cff.off..@min(bytes.len, s.cff.off + s.cff.len)])) |c| {
                    f.program = .{ .cff = c };
                    f.matrix = c.matrix;
                    l.wrapper = s;
                    return;
                }
            }
            f.program = .{ .sfnt = s };
            f.matrix = Matrix.scale(1.0 / @as(f64, @floatFromInt(s.units)), 1.0 / @as(f64, @floatFromInt(s.units)));
            return;
        }
        if (bytes.len > 4 and bytes[0] == 1 and bytes[1] == 0) {
            if (try cffm.Cff.parse(l.a, bytes)) |c| {
                f.program = .{ .cff = c };
                f.matrix = c.matrix;
                return;
            }
        }
        if (try type1.Type1.parse(l.a, bytes)) |t| {
            f.program = .{ .type1 = t };
            f.matrix = t.matrix;
            return;
        }
        if (try cffm.Cff.parse(l.a, bytes)) |c| {
            f.program = .{ .cff = c };
            f.matrix = c.matrix;
        }
    }

    fn fontFile(l: *Loader, fd: ?*const Dict) Allocator.Error!bool {
        const d = fd orelse return false;
        for ([_][]const u8{ "FontFile2", "FontFile3", "FontFile" }) |key| {
            const s = l.doc.get(d, key);
            if (s != .stream) continue;
            const bytes = try l.doc.decode(l.a, s.stream);
            if (bytes.len == 0) continue;
            try l.open(bytes);
            if (l.f.program != .none) return true;
        }
        return false;
    }

    /// A map from glyph names to glyphs for a program that has names.
    fn nameMap(l: *Loader, scratch: Allocator) Allocator.Error!std.StringHashMapUnmanaged(u32) {
        var map: std.StringHashMapUnmanaged(u32) = .empty;
        switch (l.f.program) {
            .cff => |*c| {
                if (c.is_cid) return map;
                const sid_of = try c.sids(scratch);
                try map.ensureTotalCapacity(scratch, @intCast(sid_of.len));
                for (sid_of, 0..) |sid, g| {
                    if (g == 0) continue;
                    const r = map.getOrPutAssumeCapacity(c.string(sid));
                    if (!r.found_existing) r.value_ptr.* = @intCast(g);
                }
            },
            .type1 => |*t| {
                try map.ensureTotalCapacity(scratch, @intCast(t.glyph_names.len));
                for (t.glyph_names, 0..) |n, g| {
                    const r = map.getOrPutAssumeCapacity(n);
                    if (!r.found_existing) r.value_ptr.* = @intCast(g);
                }
            },
            .sfnt => |*s| {
                const starts = try s.nameStarts(scratch);
                const n = s.namedCount();
                try map.ensureTotalCapacity(scratch, n);
                for (1..@max(n, 1)) |g| {
                    const name = s.nameOf(starts, @intCast(g));
                    if (name.len == 0) continue;
                    const r = map.getOrPutAssumeCapacity(name);
                    if (!r.found_existing) r.value_ptr.* = @intCast(g);
                }
            },
            .none => {},
        }
        return map;
    }

    fn simple(l: *Loader, d: *const Dict, scratch: Allocator) Allocator.Error!void {
        const doc = l.doc;
        const f = l.f;
        const fd = doc.getDict(d, "FontDescriptor");
        const flags: i64 = if (fd) |x| doc.get(x, "Flags").toInt() else 0;
        const base_font = bare(doc.get(d, "BaseFont").text());
        f.name = base_font;
        var symbolic = flags & 4 != 0 and flags & 32 == 0;
        const embedded = try l.fontFile(fd);
        var st = styleOf(base_font, flags);
        if (!embedded) {
            f.substitute = true;
            if (standard14(base_font)) |known| {
                st = known;
                if (st.symbol or st.dingbats) symbolic = true;
            } else if (fd == null) {
                st = .{ .serif = true };
            } else f.stretch = true;
            if (standIn(st)) |bytes| try l.open(bytes);
        }
        f.bold = st.bold;
        f.italic = st.italic;
        f.mono = st.mono;

        // The names the document gives the codes.
        var glyph: [256][]const u8 = @splat("");
        const enc = doc.get(d, "Encoding");
        var base: ?[]const []const u8 = null;
        if (enc == .name) {
            base = baseOf(enc.name);
        } else if (enc.asDict()) |ed| {
            base = baseOf(doc.get(ed, "BaseEncoding").text());
            if (base == null and !embedded and !symbolic) base = &names.standard;
        } else if (!embedded and !symbolic) base = &names.standard;
        if (base) |b| {
            for (&glyph, b) |*g, n| g.* = if (pdf.eq(n, ".notdef")) "" else n;
        }
        if (enc.asDict()) |ed| {
            var code: i64 = 0;
            for (doc.get(ed, "Differences").items()) |it| {
                const v = doc.resolve(it);
                if (v == .int) code = v.int;
                if (v == .name and code >= 0 and code < 256) {
                    glyph[@intCast(code)] = v.name;
                    code += 1;
                }
            }
        }

        // The code read through the program's own map, then the names where they find a glyph, as mupdf does.
        var by_name = try l.nameMap(scratch);
        const sub = doc.get(d, "Subtype");
        var truetype = f.program == .sfnt;
        if (sub.isName("Type1") or sub.isName("MMType1")) truetype = false;
        if (sub.isName("TrueType")) truetype = true;
        var own: usize = 0;
        var own_kind: enum { none, symbol, unicode, mac, adobe } = .none;
        const maps: ?*const ttf.Sfnt = switch (f.program) {
            .sfnt => |*s| s,
            else => if (l.wrapper) |*w| w else null,
        };
        if (maps) |s| {
            if (f.program == .sfnt and symbolic and s.map_symbol != 0) {
                own = s.map_symbol;
                own_kind = .symbol;
            } else if (s.map_unicode != 0) {
                own = s.map_unicode;
                own_kind = .unicode;
            } else if (s.map_mac != 0) {
                own = s.map_mac;
                own_kind = .mac;
            } else if (s.map_symbol != 0) {
                own = s.map_symbol;
                own_kind = .symbol;
            }
        } else if (f.program != .none) own_kind = .adobe;
        var sid_of: []const u32 = &.{};
        if (f.program == .cff) sid_of = try f.program.cff.sids(scratch);
        for (0..256) |i| {
            const code: u32 = @intCast(i);
            var g: u32 = 0;
            switch (own_kind) {
                .none => {},
                .adobe => switch (f.program) {
                    .cff => |*c| if (!c.is_cid) {
                        g = c.encoded(sid_of, @intCast(i));
                    },
                    .type1 => |*t| if (t.encoding[i].len > 0) {
                        g = by_name.get(t.encoding[i]) orelse 0;
                    },
                    else => {},
                },
                else => g = charIndex(maps.?, own, code),
            }
            const n = glyph[i];
            if (n.len > 0) {
                var found: u32 = 0;
                if (!truetype or own_kind == .adobe or own_kind == .none) {
                    found = l.byName(&by_name, n) orelse 0;
                } else if (!symbolic and own_kind == .unicode) {
                    const u = names.unicode(n);
                    if (u != 0) found = charIndex(maps.?, own, u);
                    if (found == 0) found = l.byName(&by_name, n) orelse 0;
                } else if (!symbolic and own_kind == .mac) {
                    if (names.codeIn(&names.mac_roman, n)) |mc| found = charIndex(maps.?, own, mc);
                    if (found == 0) found = l.byName(&by_name, n) orelse 0;
                } else if (own_kind != .symbol) {
                    found = l.byName(&by_name, n) orelse 0;
                }
                // A stand-in may know the character where it does not know the name.
                if (found == 0 and f.substitute and own_kind == .unicode) {
                    const u = names.unicode(n);
                    if (u != 0) found = charIndex(maps.?, own, u);
                }
                if (found != 0) g = found;
            }
            f.gids[i] = g;
        }
        if (f.program == .none) f.gap = true;

        // What the codes read as, from the names given or the program's own names for its glyphs.
        var named = false;
        for (0..256) |i| {
            var n = glyph[i];
            if (n.len == 0 and f.gids[i] != 0) {
                switch (f.program) {
                    .cff => |*c| if (!c.is_cid) {
                        n = c.string(c.sidOf(f.gids[i]));
                    },
                    .type1 => |*t| n = t.glyph_names[f.gids[i]],
                    else => {},
                }
            }
            if (n.len > 0) named = true;
            f.unicode[i] = if (n.len > 0) names.reading(n) else 0;
        }
        if (f.program == .sfnt or !named) {
            for (0..256) |i| {
                if (f.unicode[i] == 0 and f.gids[i] != 0 and glyph[i].len == 0) f.unicode[i] = names.reading(names.win_ansi[i]);
            }
        }

        const missing: f32 = if (fd) |x| @floatCast(@round(doc.get(x, "MissingWidth").num()) / 1000) else 0;
        const ws = doc.get(d, "Widths");
        if (ws == .array) {
            @memset(&f.widths, missing);
            var first = doc.get(d, "FirstChar").toInt();
            var last = doc.get(d, "LastChar").toInt();
            if (first < 0 or last > 255 or first > last) {
                first = 0;
                last = 0;
            }
            var i: i64 = 0;
            while (i < last - first + 1) : (i += 1) {
                const w = if (i < ws.array.len) doc.resolve(ws.array[@intCast(i)]) else Obj.null;
                f.widths[@intCast(first + i)] = @floatCast(@floor(w.num() + 0.5) / 1000);
            }
        } else {
            for (0..256) |i| f.widths[i] = @floatCast(f.ownAdvance(l.gpa, f.gids[i]));
        }
        if (f.stretch) {
            for (0..256) |i| {
                const real = f.ownAdvance(l.gpa, f.gids[i]);
                if (real > 0 and f.widths[i] > 0 and f.gids[i] != 0) f.stretches[i] = @floatCast(f.widths[i] / real);
            }
        }
    }

    /// A glyph by the name a document uses, trying the forms the same glyph goes by.
    fn byName(l: *Loader, map: *std.StringHashMapUnmanaged(u32), name: []const u8) ?u32 {
        _ = l;
        if (map.get(name)) |g| return g;
        const u = names.unicode(name);
        if (u == 0) return null;
        var buf: [16]u8 = undefined;
        const uni = std.fmt.bufPrint(&buf, "uni{X:0>4}", .{u}) catch return null;
        if (map.get(uni)) |g| return g;
        // Another name for the same character.
        var it = map.iterator();
        while (it.next()) |e| {
            if (e.key_ptr.len > 0 and e.key_ptr.*[0] == name[0] and names.unicode(e.key_ptr.*) == u) return e.value_ptr.*;
        }
        return null;
    }

    fn type3(l: *Loader, d: *const Dict) Allocator.Error!void {
        const doc = l.doc;
        const f = l.f;
        f.kind = .type3;
        var m: [6]f64 = .{ 0.001, 0, 0, 0.001, 0, 0 };
        _ = doc.nums(d.get("FontMatrix"), &m);
        f.matrix = Matrix.from(m);
        f.resources = doc.getDict(d, "Resources");
        const procs = doc.getDict(d, "CharProcs");
        var glyph: [256][]const u8 = @splat("");
        if (doc.getDict(d, "Encoding")) |ed| {
            var code: usize = 0;
            for (doc.get(ed, "Differences").items()) |it| {
                const v = doc.resolve(it);
                if (v.isNum()) {
                    code = @intCast(std.math.clamp(v.toInt(), 0, 255));
                } else if (v == .name) {
                    if (code < 256) glyph[code] = v.name;
                    code += 1;
                }
            }
        }
        for (0..256) |i| {
            if (glyph[i].len == 0) continue;
            f.unicode[i] = names.reading(glyph[i]);
            if (procs) |p| {
                const s = doc.get(p, glyph[i]);
                if (s == .stream) {
                    f.procs[i] = s.stream;
                    f.gids[i] = @intCast(i + 1);
                }
            }
        }
        const first: usize = @intCast(std.math.clamp(doc.get(d, "FirstChar").toInt(), 0, 255));
        for (doc.get(d, "Widths").items(), 0..) |w, i| {
            // Widths are in glyph units here, not thousandths.
            if (first + i < 256) f.widths[first + i] = @floatCast(doc.resolve(w).num() * f.matrix.a);
        }
    }

    fn composite(l: *Loader, d: *const Dict, scratch: Allocator) Allocator.Error!void {
        const doc = l.doc;
        const f = l.f;
        f.kind = .composite;
        const enc = doc.get(d, "Encoding");
        if (enc == .stream) {
            f.cmap = try cmapm.parse(l.a, try doc.decode(scratch, enc.stream));
        } else if (enc.isName("Identity-V")) {
            f.cmap = &CMap.identity_v;
        } else if (!enc.isName("Identity-H")) {
            // A named map this engine does not carry.
            f.gap = true;
            if (std.mem.endsWith(u8, enc.text(), "-V")) f.cmap = &CMap.identity_v;
        }
        f.vertical = f.cmap.vertical;
        const kids = doc.get(d, "DescendantFonts").items();
        const sub = doc.item(kids, 0).asDict() orelse {
            f.gap = true;
            return;
        };
        const fd = doc.getDict(sub, "FontDescriptor");
        const flags: i64 = if (fd) |x| doc.get(x, "Flags").toInt() else 0;
        f.name = bare(doc.get(sub, "BaseFont").text());
        const st = styleOf(f.name, flags);
        f.bold = st.bold;
        f.italic = st.italic;
        f.mono = st.mono;
        if (!try l.fontFile(fd)) f.gap = true;
        switch (f.program) {
            .cff => |*c| {
                // FreeType reads a glyph number as a CID only when the program stands alone.
                if (c.is_cid and l.wrapper == null) {
                    const cid_of = try c.sids(scratch);
                    var top: u32 = 0;
                    for (cid_of) |cid| top = @max(top, cid);
                    if (top < 1 << 20) {
                        const table = try l.a.alloc(u32, top + 1);
                        @memset(table, 0);
                        for (cid_of, 0..) |cid, g| {
                            if (g != 0 and table[cid] == 0) table[cid] = @intCast(g);
                        }
                        f.cid_gids = table;
                    }
                }
            },
            .sfnt => {
                const map = doc.get(sub, "CIDToGIDMap");
                if (map == .stream) f.cid_map = try doc.decode(l.a, map.stream);
            },
            else => {},
        }
        f.default_width = @floatCast(doc.get(sub, "DW").numOr(1000) / 1000);
        const w = doc.get(sub, "W").items();
        var runs: std.ArrayList(WidthRun) = .empty;
        var i: usize = 0;
        while (i + 1 < w.len) {
            const first = doc.item(w, i).toInt();
            const second = doc.item(w, i + 1);
            if (first < 0 or first > 0xffffff) break;
            if (second == .array) {
                const each = try l.a.alloc(f32, second.array.len);
                for (second.array, 0..) |v, k| each[k] = @floatCast(doc.resolve(v).num() / 1000);
                if (each.len > 0) try runs.append(l.a, .{ .first = @intCast(first), .last = @intCast(first + @as(i64, @intCast(each.len)) - 1), .each = each });
                i += 2;
            } else {
                if (i + 2 >= w.len) break;
                const last = second.toInt();
                if (last >= first and last <= 0xffffff)
                    try runs.append(l.a, .{ .first = @intCast(first), .last = @intCast(last), .all = @floatCast(doc.item(w, i + 2).num() / 1000) });
                i += 3;
            }
        }
        std.mem.sort(WidthRun, runs.items, {}, struct {
            fn lt(_: void, x: WidthRun, y: WidthRun) bool {
                return x.first < y.first;
            }
        }.lt);
        f.runs = runs.items;
    }
};

fn baseOf(n: []const u8) ?[]const []const u8 {
    if (pdf.eq(n, "WinAnsiEncoding")) return &names.win_ansi;
    if (pdf.eq(n, "MacRomanEncoding")) return &names.mac_roman;
    if (pdf.eq(n, "StandardEncoding")) return &names.standard;
    return null;
}

/// The glyph a character map gives a code, as mupdf asks: fonts that file their glyphs in the private area are tried
/// there too.
fn charIndex(s: *const ttf.Sfnt, map: usize, code: u32) u32 {
    var g = s.glyphFor(map, code);
    if (g == 0) g = s.glyphFor(map, 0xf000 | code);
    if (g == 0 and code == 0x22ef) g = s.glyphFor(map, 0x2026);
    return g;
}

/// The name of a font without the tag a subset carries.
pub fn bare(name: []const u8) []const u8 {
    if (name.len > 7 and name[6] == '+') {
        for (name[0..6]) |c| {
            if (c < 'A' or c > 'Z') return name;
        }
        return name[7..];
    }
    return name;
}

/// Reads a font dictionary. Memory that lives with the font comes from `a`; `gpa` is for scratch.
pub fn load(doc: *pdf.Doc, a: Allocator, gpa: Allocator, d: *const Dict, id: u32) Allocator.Error!*Font {
    const f = try a.create(Font);
    f.* = .{ .id = id };
    var scratch = std.heap.ArenaAllocator.init(gpa);
    defer scratch.deinit();
    var l = Loader{ .doc = doc, .a = a, .gpa = gpa, .f = f };
    const sub = doc.get(d, "Subtype");
    if (sub.isName("Type0")) {
        try l.composite(d, scratch.allocator());
    } else if (sub.isName("Type3")) {
        try l.type3(d);
    } else try l.simple(d, scratch.allocator());
    const tu = doc.get(d, "ToUnicode");
    if (tu == .stream) f.to_unicode = try cmapm.parse(a, try doc.decode(scratch.allocator(), tu.stream));
    return f;
}

test "names and styles" {
    try std.testing.expectEqualStrings("Times-Roman", bare("ABCDEF+Times-Roman"));
    try std.testing.expectEqualStrings("Abcdef+Times", bare("Abcdef+Times"));
    const st = standard14("Arial-BoldItalicMT").?;
    try std.testing.expect(st.bold and st.italic and !st.mono and !st.serif);
    try std.testing.expect(standard14("Times New Roman").?.serif);
    try std.testing.expect(standard14("Courier New,Bold").?.mono);
    try std.testing.expect(standard14("Garamond") == null);
    try std.testing.expect(styleOf("X", 1).mono);
    try std.testing.expect(styleOf("Garamond-BoldItalic", 2).serif);
}
