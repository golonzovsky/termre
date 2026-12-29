//! Pictures: samples of any depth and colour space turned into pixels, kept at the sizes draws ask for.
const std = @import("std");
const pdf = @import("pdf.zig");
const color = @import("color.zig");
const cv = @import("canvas.zig");
const geom = @import("geom.zig");
const jpeg = @import("jpeg.zig");
const ccitt = @import("ccitt.zig");
const jbig2 = @import("jbig2.zig");
const scaling = @import("scale.zig");
const func = @import("func.zig");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");
const Dict = pdf.Dict;
const Pixel = cv.Pixel;
const Matrix = geom.Matrix;

/// A picture in memory: one byte a pixel (a level of grey, of one ink, or of coverage) or four (red, green, blue
/// and alpha, colour multiplied by alpha).
pub const Tile = struct {
    w: u32 = 0,
    h: u32 = 0,
    n: u8 = 1,
    data: []u8 = &.{},
    /// For one byte a pixel that is not plain grey: the pixel each level stands for.
    lut: ?[]Pixel = null,
    solid: bool = true,

    pub fn size(t: Tile) usize {
        return t.data.len + (if (t.lut) |l| l.len * 4 else 0);
    }

    pub fn free(t: Tile, gpa: Allocator) void {
        bulk.free(gpa, t.data);
        if (t.lut) |l| gpa.free(l);
    }
};

pub const Use = enum(u8) {
    /// Colours to paint.
    picture,
    /// One bit a sample, painted in the current colour where the sample says so: the tile holds coverage.
    stencil,
    /// Grey as coverage for another picture.
    alpha,
};

fn key2(d: *const Dict, doc: *pdf.Doc, long: []const u8, short: []const u8) pdf.Obj {
    const v = doc.get(d, long);
    return if (v.isNull()) doc.get(d, short) else v;
}

pub const Info = struct {
    w: u32,
    h: u32,
    stencil: bool,
    interpolate: bool,

    pub fn of(doc: *pdf.Doc, d: *const Dict) ?Info {
        const w = key2(d, doc, "Width", "W").toInt();
        const h = key2(d, doc, "Height", "H").toInt();
        if (w <= 0 or h <= 0 or w > 1 << 20 or h > 1 << 20 or w * h > 1 << 28) return null;
        return .{
            .w = @intCast(w),
            .h = @intCast(h),
            .stencil = key2(d, doc, "ImageMask", "IM").truth(),
            .interpolate = key2(d, doc, "Interpolate", "I").truth(),
        };
    }
};

var inks: color.InkTable = undefined;
var inks_made = false;

fn unpack(src: []const u8, bpc: u32, out: []u8) void {
    switch (bpc) {
        8 => @memcpy(out, src[0..out.len]),
        16 => for (out, 0..) |*o, i| {
            o.* = src[i * 2];
        },
        1 => for (out, 0..) |*o, i| {
            o.* = (src[i >> 3] >> @intCast(7 - (i & 7))) & 1;
        },
        2 => for (out, 0..) |*o, i| {
            o.* = (src[i >> 2] >> @intCast(6 - (i & 3) * 2)) & 3;
        },
        else => for (out, 0..) |*o, i| {
            o.* = (src[i >> 1] >> @intCast(4 - (i & 1) * 4)) & 15;
        },
    }
}

/// What each raw sample up to `top` becomes under a Decode range of `lo` to `hi`.
fn levels(lo: f64, hi: f64, top: u32) [256]u8 {
    const add: i32 = @intFromFloat(std.math.clamp(lo, -1000, 1000) * 255);
    const mul: i32 = @intFromFloat(std.math.clamp(hi - lo, -1000, 1000) * 255);
    var map: [256]u8 = undefined;
    for (0..256) |v| {
        const full: i32 = @intCast(@min(v, top) * 255 / top);
        // A product over 255, rounded as mupdf rounds it: a range of 0 to 1 leaves every sample as it is.
        var x = full * mul + 128;
        x += x >> 8;
        map[v] = @intCast(std.math.clamp((x >> 8) + add, 0, 255));
    }
    return map;
}

test "a Decode range of nought to one changes nothing, and one to nought turns it over" {
    const same = levels(0, 1, 255);
    try std.testing.expectEqualSlices(u8, &identity, &same);
    const over = levels(1, 0, 255);
    for (over, 0..) |v, i| try std.testing.expectEqual(255 - i, @as(usize, v));
    const bit = levels(0, 1, 1);
    try std.testing.expectEqual(@as(u8, 0), bit[0]);
    try std.testing.expectEqual(@as(u8, 255), bit[1]);
    const four = levels(0, 1, 15);
    try std.testing.expectEqual(@as(u8, 17), four[1]);
    try std.testing.expectEqual(@as(u8, 255), four[15]);
    const part = levels(0.25, 0.75, 255);
    try std.testing.expectEqual(@as(u8, 63), part[0]);
    try std.testing.expectEqual(@as(u8, 190), part[255]);
}

/// Decodes a picture stream into a tile `1 << shift` times smaller each way than the picture. Null when the
/// picture cannot be decoded. The tile is from `gpa`; `scratch` is for what is needed on the way.
pub fn load(doc: *pdf.Doc, gpa: Allocator, scratch: Allocator, s: *const pdf.Stream, space_in: ?*const color.Space, use: Use, shift: u5) Allocator.Error!?Tile {
    const d = &s.dict;
    const info = Info.of(doc, d) orelse return null;
    var bpc: u32 = if (use == .stencil) 1 else @intCast(std.math.clamp(key2(d, doc, "BitsPerComponent", "BPC").intOr(8), 1, 16));
    if (bpc != 1 and bpc != 2 and bpc != 4 and bpc != 8 and bpc != 16) return null;
    const dec = try doc.decodeImage(scratch, s);
    var src = dec.data;
    var sw = info.w;
    var sh = info.h;
    var left = shift;
    var ncomp: u32 = 1;
    // Three samples a pixel held in four bytes, the fourth 255.
    var padded = false;
    var space: *const color.Space = space_in orelse &color.Space.gray;
    switch (dec.kind) {
        .plain => {
            if (use == .picture) ncomp = if (space.kind == .indexed) 1 else space.n;
        },
        .dct => {
            const transform: i64 = if (dec.parms) |p| doc.get(p, "ColorTransform").intOr(-1) else -1;
            const by: u2 = @intCast(@min(shift, 3));
            const pic = (try jpeg.decode(scratch, dec.data, .{
                .shrink = by,
                .transform = @intCast(std.math.clamp(transform, -1, 2)),
                .pixels = use == .picture,
            })) orelse return null;
            src = pic.data;
            sw = pic.w;
            sh = pic.h;
            ncomp = pic.n;
            padded = pic.step == 4 and pic.n == 3;
            bpc = 8;
            left = shift - by;
            if (use == .picture and (space_in == null or (space.kind != .indexed and space.n != ncomp) or (space.kind == .indexed and ncomp != 1))) {
                space = switch (ncomp) {
                    1 => &color.Space.gray,
                    3 => &color.Space.rgb,
                    else => &color.Space.cmyk,
                };
            }
        },
        .ccitt => {
            var fp = ccitt.Params{ .columns = 1728 };
            if (dec.parms) |p| {
                fp.k = @intCast(std.math.clamp(doc.get(p, "K").intOr(0), -1, 1 << 20));
                fp.columns = @intCast(std.math.clamp(doc.get(p, "Columns").intOr(1728), 1, 1 << 20));
                fp.black_is_1 = doc.get(p, "BlackIs1").truth();
                fp.byte_align = doc.get(p, "EncodedByteAlign").truth();
                fp.end_of_line = doc.get(p, "EndOfLine").truth();
                const eob = doc.get(p, "EndOfBlock");
                fp.end_of_block = eob.isNull() or eob.truth();
            }
            const rows = try ccitt.decode(scratch, dec.data, fp, info.h);
            bpc = 1;
            src = rows;
            if (fp.columns != info.w) {
                // Rows as wide as the stream says, cut or filled out to the picture's width.
                const from = (fp.columns + 7) / 8;
                const to = (info.w + 7) / 8;
                const fitted = try bulk.alloc(scratch, u8, @as(usize, to) * info.h);
                @memset(fitted, if (fp.black_is_1) 0 else 0xff);
                for (0..info.h) |y| {
                    const n = @min(from, to);
                    @memcpy(fitted[y * to ..][0..n], rows[y * from ..][0..n]);
                }
                src = fitted;
            }
        },
        .jbig2 => {
            var shared: []const u8 = &.{};
            if (dec.parms) |p| {
                const g = doc.get(p, "JBIG2Globals");
                if (g == .stream) shared = try doc.decode(scratch, g.stream);
            }
            src = (try jbig2.decode(scratch, dec.data, shared, info.w, info.h)) orelse return null;
            bpc = 1;
        },
        else => return null,
    }
    if (ncomp == 0 or ncomp > func.max_out) return null;

    // What each raw sample becomes after the picture's Decode array.
    var maps: [func.max_out][256]u8 = undefined;
    var dvals: [func.max_out * 2]f64 = undefined;
    const dn = doc.nums(key2(d, doc, "Decode", "D"), &dvals);
    const top: u32 = if (bpc >= 8) 255 else (@as(u32, 1) << @intCast(bpc)) - 1;
    const indexed = use == .picture and space.kind == .indexed;
    for (0..ncomp) |c| {
        var lo: f64 = 0;
        var hi: f64 = 1;
        if (dn >= (c + 1) * 2 and !indexed) {
            lo = dvals[c * 2];
            hi = dvals[c * 2 + 1];
            // A range in the units of the space itself, not 0 to 1.
            if (use == .picture and space.kind == .lab) {
                lo = 0;
                hi = 1;
            }
        }
        maps[c] = levels(lo, hi, top);
    }

    // Samples in these ranges are left out of the picture.
    var keyed = false;
    var key_lo: [func.max_out]u8 = undefined;
    var key_hi: [func.max_out]u8 = undefined;
    if (use == .picture) {
        const mask = doc.get(d, "Mask");
        if (mask == .array and mask.array.len >= ncomp * 2) {
            keyed = true;
            for (0..ncomp) |c| {
                const scale_down: u6 = if (bpc == 16) 8 else 0;
                key_lo[c] = @intCast(std.math.clamp(doc.item(mask.array, c * 2).toInt() >> scale_down, 0, 255));
                key_hi[c] = @intCast(std.math.clamp(doc.item(mask.array, c * 2 + 1).toInt() >> scale_down, 0, 255));
            }
        }
    }

    const Mode = enum { level, palette, rgb, cmyk, other };
    var mode: Mode = .level;
    var lut: ?[]Pixel = null;
    errdefer if (lut) |l| gpa.free(l);
    var palette: [256]Pixel = @splat(cv.rgb(0, 0, 0));
    if (use == .picture) {
        switch (space.kind) {
            .gray => {
                mode = .level;
                if (space.tone) |t| {
                    const l = try gpa.alloc(Pixel, 256);
                    for (l, t.grey) |*p, g| p.* = cv.rgb(g, g, g);
                    lut = l;
                }
            },
            .rgb => mode = .rgb,
            .cmyk => mode = .cmyk,
            .indexed => {
                mode = .palette;
                const count = @min(space.table.len / 3, 256);
                for (0..count) |i| palette[i] = cv.rgb(space.table[i * 3], space.table[i * 3 + 1], space.table[i * 3 + 2]);
            },
            .tint => {
                if (space.n == 1 and space.ramp.len == 768) {
                    mode = .level;
                    const l = try gpa.alloc(Pixel, 256);
                    for (l, 0..) |*p, i| p.* = cv.rgb(space.ramp[i * 3], space.ramp[i * 3 + 1], space.ramp[i * 3 + 2]);
                    lut = l;
                } else mode = .other;
            },
            else => mode = .other,
        }
    }
    if (mode == .cmyk and !inks_made) {
        inks.fill();
        inks_made = true;
    }
    const n: u32 = if (mode == .level and !keyed) 1 else 4;
    const row_bytes = if (padded) @as(usize, sw) * 4 else (@as(usize, sw) * ncomp * bpc + 7) / 8;
    if (bpc == 1 and n == 1 and ncomp == 1) {
        // Bits are averaged where they lie, without a byte for each.
        const flip: u8 = if (use == .stencil) 255 else 0;
        const data = try scaling.bits(gpa, src, sw, sh, row_bytes, left, maps[0][0] ^ flip, maps[0][1] ^ flip);
        const f = @as(u32, 1) << left;
        const out_w = (sw + f - 1) / f;
        if (out_w == 0 or data.len < out_w) {
            gpa.free(data);
            if (lut) |l| gpa.free(l);
            return null;
        }
        return .{ .w = out_w, .h = @intCast(data.len / out_w), .n = 1, .data = data, .lut = lut, .solid = true };
    }
    const raw = try scratch.alloc(u8, @as(usize, sw) * ncomp);
    const line = try scratch.alloc(u8, @as(usize, sw) * n);
    const blank = try scratch.alloc(u8, row_bytes);
    @memset(blank, 0);
    var halver = try scaling.Halver.init(gpa, sw, n, left);
    defer halver.deinit();
    try halver.reserve(sh);
    var mixed_from: [1024]u64 = @splat(0);
    var mixed_to: [1024]Pixel = undefined;
    var memo_in: [func.max_out]u8 = @splat(0);
    var memo_out: Pixel = 0;
    var memo_set = false;
    var solid = true;
    const plain_bytes = bpc == 8 and !keyed and mode == .level and std.mem.eql(u8, &maps[0], &identity);
    const plain_rgb = bpc == 8 and !keyed and mode == .rgb and ncomp == 3 and
        std.mem.eql(u8, &maps[0], &identity) and std.mem.eql(u8, &maps[1], &identity) and std.mem.eql(u8, &maps[2], &identity);
    for (0..sh) |y| {
        const at = y * row_bytes;
        const src_row = if (at + row_bytes <= src.len) src[at .. at + row_bytes] else blank;
        if (plain_bytes or (plain_rgb and padded)) {
            try halver.row(src_row);
            continue;
        }
        if (plain_rgb) {
            try halver.rowRgb(src_row);
            continue;
        }
        if (padded) {
            for (0..sw) |x| raw[x * 3 ..][0..3].* = src_row[x * 4 ..][0..3].*;
        } else unpack(src_row, bpc, raw);
        switch (mode) {
            .level => {
                if (!keyed) {
                    const m = &maps[0];
                    if (use == .stencil) {
                        for (line, raw) |*o, v| o.* = 255 - m[v];
                    } else for (line, raw) |*o, v| {
                        o.* = m[v];
                    }
                } else for (0..sw) |x| {
                    const v = raw[x];
                    var px: Pixel = 0;
                    if (v < key_lo[0] or v > key_hi[0]) {
                        const g = maps[0][v];
                        px = if (lut) |l| l[g] else cv.rgb(g, g, g);
                    } else solid = false;
                    line[x * 4 ..][0..4].* = @bitCast(px);
                }
            },
            .palette => for (0..sw) |x| {
                const v = raw[x];
                var px = palette[v];
                if (keyed and v >= key_lo[0] and v <= key_hi[0]) {
                    px = 0;
                    solid = false;
                }
                line[x * 4 ..][0..4].* = @bitCast(px);
            },
            .rgb => for (0..sw) |x| {
                const r = raw[x * 3];
                const g = raw[x * 3 + 1];
                const b = raw[x * 3 + 2];
                var px = cv.rgb(maps[0][r], maps[1][g], maps[2][b]);
                if (keyed and r >= key_lo[0] and r <= key_hi[0] and g >= key_lo[1] and g <= key_hi[1] and b >= key_lo[2] and b <= key_hi[2]) {
                    px = 0;
                    solid = false;
                }
                line[x * 4 ..][0..4].* = @bitCast(px);
            },
            .cmyk => {
                const table = &inks;
                for (0..sw) |x| {
                    const c4 = raw[x * 4 ..][0..4];
                    // Mixing four inks costs far more than looking: flat paper and print repeat their colours.
                    const mixture: u32 = @bitCast(c4.*);
                    const slot = (mixture *% 0x9E37_79B1) >> 22;
                    var px: Pixel = undefined;
                    if (mixed_from[slot] == @as(u64, mixture) | 1 << 32) {
                        px = mixed_to[slot];
                    } else {
                        px = table.word(maps[0][c4[0]], maps[1][c4[1]], maps[2][c4[2]], maps[3][c4[3]]) | 0xff00_0000;
                        mixed_from[slot] = @as(u64, mixture) | 1 << 32;
                        mixed_to[slot] = px;
                    }
                    if (keyed) {
                        var hit = true;
                        for (0..4) |c| {
                            if (c4[c] < key_lo[c] or c4[c] > key_hi[c]) hit = false;
                        }
                        if (hit) {
                            px = 0;
                            solid = false;
                        }
                    }
                    line[x * 4 ..][0..4].* = @bitCast(px);
                }
            },
            .other => for (0..sw) |x| {
                const cs = raw[x * ncomp ..][0..ncomp];
                if (!memo_set or !std.mem.eql(u8, cs, memo_in[0..ncomp])) {
                    var vals: [func.max_out]f64 = undefined;
                    for (0..ncomp) |c| {
                        const v = @as(f64, @floatFromInt(maps[c][cs[c]])) / 255.0;
                        vals[c] = v;
                        if (space.kind == .lab) vals[c] = if (c == 0) v * 100 else space.range[(c - 1) * 2] + v * (space.range[(c - 1) * 2 + 1] - space.range[(c - 1) * 2]);
                    }
                    const out = space.toRgb(vals[0..ncomp]);
                    memo_out = cv.rgb(out[0], out[1], out[2]);
                    @memcpy(memo_in[0..ncomp], cs);
                    memo_set = true;
                }
                var px = memo_out;
                if (keyed) {
                    var hit = true;
                    for (0..ncomp) |c| {
                        if (cs[c] < key_lo[c] or cs[c] > key_hi[c]) hit = false;
                    }
                    if (hit) {
                        px = 0;
                        solid = false;
                    }
                }
                line[x * 4 ..][0..4].* = @bitCast(px);
            },
        }
        try halver.row(line);
    }
    const out_w = halver.out_w;
    const data = try halver.finish();
    if (out_w == 0 or data.len < out_w * n) {
        gpa.free(data);
        if (lut) |l| gpa.free(l);
        return null;
    }
    // As mupdf has it: samples averaged in the picture's own colours, then turned into the page's.
    if (mode == .rgb and n == 4) {
        if (space.tone) |t| t.pixels(data);
    }
    return .{ .w = out_w, .h = @intCast(data.len / (@as(usize, out_w) * n)), .n = @intCast(n), .data = data, .lut = lut, .solid = solid };
}

const identity: [256]u8 = blk: {
    var t: [256]u8 = undefined;
    for (0..256) |i| t[i] = i;
    break :blk t;
};

/// The matrix of a picture with its edges moved outwards onto whole pixels, as mupdf moves them.
pub fn gridfit(m_in: Matrix) Matrix {
    const eps: f32 = 0.001;
    const tiny: f32 = std.math.floatEps(f32);
    var a: f32 = @floatCast(m_in.a);
    var b: f32 = @floatCast(m_in.b);
    var c: f32 = @floatCast(m_in.c);
    var d: f32 = @floatCast(m_in.d);
    var e: f32 = @floatCast(m_in.e);
    var f: f32 = @floatCast(m_in.f);
    const fit = struct {
        fn one(size: *f32, at: *f32) void {
            if (size.* > 0) {
                var g = @trunc(at.*);
                if (g - at.* > eps) g -= 1;
                size.* += at.* - g;
                at.* = g;
                g = @trunc(size.*);
                if (size.* - g > eps) g += 1;
                size.* = g;
            } else if (size.* < 0) {
                var g = @trunc(at.*);
                if (at.* - g > eps) g += 1;
                size.* += at.* - g;
                at.* = g;
                g = @trunc(size.*);
                if (g - size.* > eps) g -= 1;
                size.* = g;
            }
        }
    }.one;
    if (@abs(b) < tiny and @abs(c) < tiny) {
        fit(&a, &e);
        fit(&d, &f);
    } else if (@abs(a) < tiny and @abs(d) < tiny) {
        fit(&b, &f);
        fit(&c, &e);
    }
    return .{ .a = a, .b = b, .c = c, .d = d, .e = e, .f = f };
}

/// How many halvings leave a picture still larger than the size it is drawn at, by mupdf's rule.
pub fn halvings(w: u32, h: u32, m: Matrix) u5 {
    var dx: u32 = @intFromFloat(@min(@as(f32, @floatCast(std.math.hypot(m.a, m.b))), 1e9));
    var dy: u32 = @intFromFloat(@min(@as(f32, @floatCast(std.math.hypot(m.c, m.d))), 1e9));
    dx = @min(dx, w);
    dy = @min(dy, h);
    var l: u5 = 0;
    if (dx > 0 and dy > 0) {
        while (l < 6 and (w >> (l + 1)) >= dx + 2 and (h >> (l + 1)) >= dy + 2) l += 1;
    }
    return l;
}

/// Pictures kept between draws: decoded tiles by picture and halvings, and tiles fitted to the size they were
/// drawn at.
/// Pictures kept between draws: those fitted to the pixels they land on, ready to set down again, and those decoded,
/// which the fitted ones are made from. Each kind has its own share of a quarter of a gigabyte, what mupdf's store
/// holds by default, and gives up its oldest first.
pub const Store = struct {
    gpa: Allocator,
    tiles: std.AutoHashMapUnmanaged(Key, Tile) = .empty,
    /// The keys of each kind in the order they came; those before `head` are gone.
    order: [2]std.ArrayList(Key) = .{ .empty, .empty },
    head: [2]usize = .{ 0, 0 },
    bytes: [2]usize = .{ 0, 0 },
    cap: [2]usize = .{ 64 << 20, 192 << 20 },

    pub const fitted: u8 = 0x80;
    /// A fitted one that belongs to one place on the page.
    pub const placed: u8 = 0x40;

    pub const Key = struct {
        id: usize,
        use: Use,
        /// Halvings for a decoded tile; for a fitted one the size and how it is turned.
        shift: u8 = 0,
        w: u32 = 0,
        h: u32 = 0,
        turn: u8 = 0,
        /// For a placed one: the pixels it covers and the bits of the matrix that put it there.
        box: [4]i32 = .{ 0, 0, 0, 0 },
        mat: [6]u64 = .{ 0, 0, 0, 0, 0, 0 },

        fn kind(k: Key) usize {
            return if (k.turn & fitted != 0) 1 else 0;
        }
    };

    pub fn init(gpa: Allocator) Store {
        return .{ .gpa = gpa };
    }

    pub fn deinit(s: *Store) void {
        s.clear();
        s.tiles.deinit(s.gpa);
        for (&s.order) |*o| o.deinit(s.gpa);
    }

    pub fn clear(s: *Store) void {
        var it = s.tiles.valueIterator();
        while (it.next()) |t| t.free(s.gpa);
        s.tiles.clearRetainingCapacity();
        for (&s.order) |*o| o.clearRetainingCapacity();
        s.head = .{ 0, 0 };
        s.bytes = .{ 0, 0 };
    }

    /// Makes room before a draw; nothing is dropped while one is under way.
    pub fn trim(s: *Store) void {
        for (0..2) |k| {
            const order = &s.order[k];
            while (s.bytes[k] > s.cap[k] and s.head[k] < order.items.len) {
                const key = order.items[s.head[k]];
                s.head[k] += 1;
                if (s.tiles.fetchRemove(key)) |gone| {
                    s.bytes[k] -= @min(s.bytes[k], gone.value.size());
                    gone.value.free(s.gpa);
                }
            }
            if (s.head[k] > 64 and s.head[k] * 2 > order.items.len) {
                const live = order.items.len - s.head[k];
                std.mem.copyForwards(Key, order.items[0..live], order.items[s.head[k]..]);
                order.shrinkRetainingCapacity(live);
                s.head[k] = 0;
            }
        }
    }

    pub fn get(s: *Store, key: Key) ?Tile {
        return s.tiles.get(key);
    }

    /// Takes over a tile. When it cannot be kept the caller still owns it and gets false.
    pub fn put(s: *Store, key: Key, t: Tile) bool {
        if (key.id == 0 or s.tiles.contains(key)) return false;
        const k = key.kind();
        s.order[k].append(s.gpa, key) catch return false;
        s.tiles.put(s.gpa, key, t) catch {
            _ = s.order[k].pop();
            return false;
        };
        s.bytes[k] += t.size();
        return true;
    }
};

test "kept pictures leave oldest first, each kind within its own share" {
    const gpa = std.testing.allocator;
    var s = Store.init(gpa);
    defer s.deinit();
    s.cap = .{ 250, 100 };
    for (1..200) |i| {
        const plain = Tile{ .w = 10, .h = 10, .n = 1, .data = try bulk.alloc(gpa, u8, 100) };
        try std.testing.expect(s.put(.{ .id = i, .use = .picture, .shift = 1 }, plain));
        const ready = Tile{ .w = 6, .h = 10, .n = 1, .data = try bulk.alloc(gpa, u8, 60) };
        try std.testing.expect(s.put(.{ .id = i, .use = .picture, .w = 6, .h = 10, .turn = Store.fitted }, ready));
        try std.testing.expect(!s.put(.{ .id = i, .use = .picture, .shift = 1 }, plain));
        s.trim();
        try std.testing.expect(s.bytes[0] <= 250 and s.bytes[1] <= 100);
        // The newest of each kind is always there, and one older decoded one.
        try std.testing.expect(s.get(.{ .id = i, .use = .picture, .shift = 1 }) != null);
        try std.testing.expect(s.get(.{ .id = i, .use = .picture, .w = 6, .h = 10, .turn = Store.fitted }) != null);
        if (i > 1) try std.testing.expect(s.get(.{ .id = i - 1, .use = .picture, .shift = 1 }) != null);
        if (i > 2) try std.testing.expect(s.get(.{ .id = i - 2, .use = .picture, .shift = 1 }) == null);
        if (i > 1) try std.testing.expect(s.get(.{ .id = i - 1, .use = .picture, .w = 6, .h = 10, .turn = Store.fitted }) == null);
        try std.testing.expect(s.order[0].items.len - s.head[0] == s.tiles.count() - 1);
        try std.testing.expect(s.order[0].items.len < 140);
    }
}

/// A tile turned: bit 0 mirrors left to right, bit 1 top to bottom, bit 2 swaps the axes first.
pub fn turned(gpa: Allocator, t: Tile, turn: u8) Allocator.Error![]u8 {
    const n: usize = t.n;
    const swap = turn & 4 != 0;
    const ow: usize = if (swap) t.h else t.w;
    const oh: usize = if (swap) t.w else t.h;
    const out = try bulk.alloc(gpa, u8, ow * oh * n);
    for (0..oh) |y| {
        const sy = if (turn & 2 != 0) oh - 1 - y else y;
        for (0..ow) |x| {
            const sx = if (turn & 1 != 0) ow - 1 - x else x;
            const from = if (swap) (sx * t.w + sy) * n else (sy * t.w + sx) * n;
            @memcpy(out[(y * ow + x) * n ..][0..n], t.data[from..][0..n]);
        }
    }
    return out;
}

test "edges move out to whole pixels" {
    const m = gridfit(.{ .a = 10.4, .d = -20.2, .e = 5.7, .f = 100.5 });
    try std.testing.expectEqual(Matrix{ .a = 12, .d = -21, .e = 5, .f = 101 }, m);
    const turned_m = gridfit(.{ .a = 0, .b = 7.5, .c = -3.2, .d = 0, .e = 9.9, .f = 1.25 });
    try std.testing.expectEqual(Matrix{ .a = 0, .b = 8, .c = -4, .d = 0, .e = 10, .f = 1 }, turned_m);
    try std.testing.expectEqual(@as(u5, 2), halvings(1000, 800, .{ .a = 200, .d = 150 }));
    try std.testing.expectEqual(@as(u5, 0), halvings(1000, 800, .{ .a = 700, .d = 500 }));
}
