//! Glyphs drawn once and kept: coverage maps by font, glyph, shape and place within a pixel.
const std = @import("std");
const geom = @import("geom.zig");
const pathing = @import("path.zig");
const raster = @import("raster.zig");
const fonts = @import("font.zig");
const Allocator = std.mem.Allocator;
const Matrix = geom.Matrix;

pub const Key = struct {
    font: u32,
    gid: u32,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    qe: u8,
    qf: u8,
};

pub const Glyph = struct {
    /// Where the map's top left lies from the pixel the glyph was placed at.
    left: i32 = 0,
    top: i32 = 0,
    w: u32 = 0,
    h: u32 = 0,
    at: u32 = 0,
};

pub const Place = struct {
    /// The whole pixel the glyph goes to, and its place within it in 256ths.
    x: i32,
    y: i32,
    qe: u8,
    qf: u8,
};

/// Splits a glyph's place into a pixel and a part of one, by mupdf's rule: fewer steps as glyphs get larger, and
/// none across the line of upright text.
pub fn place(m: Matrix, size: f64) Place {
    var q: i32 = 192;
    var r: f32 = 0.125;
    if (size >= 48) {
        q = 0;
        r = 0.5;
    } else if (size >= 24) {
        q = 128;
        r = 0.25;
    }
    var qmin: i32 = 192;
    var rmin: f32 = 0.125;
    if (size >= 8) {
        qmin = 0;
        rmin = 0.5;
    } else if (size >= 4) {
        qmin = 128;
        rmin = 0.25;
    }
    var hq = q;
    var vq = q;
    var hr = r;
    var vr = r;
    if (m.a == 0 and m.d == 0) {
        hq = qmin;
        hr = rmin;
    }
    if (m.b == 0 and m.c == 0) {
        vq = qmin;
        vr = rmin;
    }
    const e = @as(f32, @floatCast(m.e)) + hr;
    const f = @as(f32, @floatCast(m.f)) + vr;
    const pe = @floor(e);
    const pf = @floor(f);
    return .{
        .x = geom.toInt(pe),
        .y = geom.toInt(pf),
        .qe = @intCast(@as(i32, @intFromFloat((e - pe) * 256)) & hq),
        .qf = @intCast(@as(i32, @intFromFloat((f - pf) * 256)) & vq),
    };
}

pub const Glyphs = struct {
    gpa: Allocator,
    map: std.AutoHashMapUnmanaged(Key, Glyph) = .empty,
    pool: std.ArrayList(u8) = .empty,
    ras: raster.Raster,
    path: pathing.Path = .{},
    cap: usize = 24 << 20,

    pub fn init(gpa: Allocator) Glyphs {
        return .{ .gpa = gpa, .ras = raster.Raster.init(gpa) };
    }

    pub fn clear(g: *Glyphs) void {
        g.map.clearRetainingCapacity();
        g.pool.clearRetainingCapacity();
    }

    pub fn deinit(g: *Glyphs) void {
        g.map.deinit(g.gpa);
        g.pool.deinit(g.gpa);
        g.ras.deinit();
        g.path.deinit(g.gpa);
    }

    pub fn bytes(g: *const Glyphs, it: Glyph) []const u8 {
        return g.pool.items[it.at .. it.at + it.w * it.h];
    }

    /// The map of a glyph under `m` (glyph units to pixels, without the move) at a place within a pixel.
    pub fn get(g: *Glyphs, font: *const fonts.Font, gid: u32, m: Matrix, qe: u8, qf: u8) Allocator.Error!Glyph {
        const key = Key{
            .font = font.id,
            .gid = gid,
            .a = @bitCast(@as(f32, @floatCast(m.a))),
            .b = @bitCast(@as(f32, @floatCast(m.b))),
            .c = @bitCast(@as(f32, @floatCast(m.c))),
            .d = @bitCast(@as(f32, @floatCast(m.d))),
            .qe = qe,
            .qf = qf,
        };
        if (g.map.get(key)) |hit| return hit;
        var out = Glyph{};
        g.path.clear();
        var full = m;
        full.e = @as(f64, @floatFromInt(qe)) / 256.0;
        full.f = @as(f64, @floatFromInt(qf)) / 256.0;
        if (try font.outline(g.gpa, gid, .identity, &g.path) and !g.path.isEmpty()) {
            const box = g.path.bounds(full).cover();
            const w = box.width();
            const h = box.height();
            if (w > 0 and h > 0 and w <= 4096 and h <= 4096) {
                if (g.pool.items.len + w * h > g.cap) {
                    g.map.clearRetainingCapacity();
                    g.pool.clearRetainingCapacity();
                }
                try g.ras.begin(box);
                pathing.fill(&g.path, full, &g.ras);
                const at = g.pool.items.len;
                try g.pool.resize(g.gpa, at + w * h);
                @memset(g.pool.items[at..], 0);
                var sink = raster.MapSink{ .map = g.pool.items[at..], .box = box };
                g.ras.sweep(.nonzero, &sink);
                out = .{ .left = box.x0, .top = box.y0, .w = @intCast(w), .h = @intCast(h), .at = @intCast(at) };
            }
        }
        try g.map.put(g.gpa, key, out);
        return out;
    }
};

test "placing within a pixel" {
    const upright = Matrix{ .a = 12, .d = -12, .e = 100.3, .f = 50.6 };
    const p = place(upright, 12);
    try std.testing.expectEqual(Place{ .x = 100, .y = 51, .qe = 64, .qf = 0 }, p);
    const big = place(.{ .a = 60, .d = -60, .e = 100.3, .f = 50.6 }, 60);
    try std.testing.expectEqual(Place{ .x = 100, .y = 51, .qe = 0, .qf = 0 }, big);
    const turned = place(.{ .a = 0, .b = 12, .c = -12, .d = 0, .e = 10.9, .f = 7.3 }, 12);
    try std.testing.expectEqual(Place{ .x = 11, .y = 7, .qe = 0, .qf = 64 }, turned);
}
