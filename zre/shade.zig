//! Colour that changes across what it fills: along a line or between two circles, and tiles laid side by side.
const std = @import("std");
const pdf = @import("pdf.zig");
const color = @import("color.zig");
const cv = @import("canvas.zig");
const geom = @import("geom.zig");
const func = @import("func.zig");
const Allocator = std.mem.Allocator;
const Matrix = geom.Matrix;
const Pixel = cv.Pixel;

pub const Shade = struct {
    radial: bool,
    coords: [6]f64,
    extend: [2]bool = .{ false, false },
    /// The colours from the start of the shading to its end.
    table: [256]Pixel,
    /// From pixels to the space the shading is given in.
    inv: Matrix = .{},

    /// Reads an axial or radial shading. Nothing for the other kinds and for what cannot be read.
    pub fn load(doc: *pdf.Doc, a: Allocator, d: *const pdf.Dict, space: *const color.Space) Allocator.Error!?Shade {
        const kind = doc.get(d, "ShadingType").toInt();
        if (kind != 2 and kind != 3) return null;
        var s = Shade{ .radial = kind == 3, .coords = @splat(0), .table = undefined };
        if (doc.nums(doc.get(d, "Coords"), &s.coords) != @as(usize, if (s.radial) 6 else 4)) return null;
        var dom: [2]f64 = .{ 0, 1 };
        _ = doc.nums(doc.get(d, "Domain"), &dom);
        const ext = doc.get(d, "Extend");
        if (ext == .array and ext.array.len >= 2) s.extend = .{ doc.item(ext.array, 0).truth(), doc.item(ext.array, 1).truth() };
        const f = doc.get(d, "Function");
        var funs: [func.max_out]*const func.Function = undefined;
        var n: usize = 0;
        if (f == .array) {
            for (f.array) |one| {
                if (n == funs.len) return null;
                funs[n] = (try func.load(doc, a, one, 0)) orelse return null;
                n += 1;
            }
        } else {
            funs[0] = (try func.load(doc, a, f, 0)) orelse return null;
            n = 1;
        }
        if (n == 0) return null;
        for (&s.table, 0..) |*px, i| {
            const t = dom[0] + (@as(f64, @floatFromInt(i)) / 255.0) * (dom[1] - dom[0]);
            var out: [func.max_out]f64 = @splat(0);
            if (n == 1) {
                funs[0].eval(&.{t}, &out);
            } else for (funs[0..n], 0..) |one, k| {
                var v: [func.max_out]f64 = @splat(0);
                one.eval(&.{t}, &v);
                out[k] = v[0];
            }
            const c = space.toRgb(out[0..space.n]);
            px.* = cv.rgb(c[0], c[1], c[2]);
        }
        return s;
    }

    pub fn shader(s: *Shade) cv.Shader {
        return .{ .ctx = @ptrCast(s), .fetch = fetch };
    }

    fn fetch(ctx: *anyopaque, y: i32, x: i32, out: []Pixel) void {
        const s: *const Shade = @ptrCast(@alignCast(ctx));
        const m = s.inv;
        if (!s.radial) {
            const dx = s.coords[2] - s.coords[0];
            const dy = s.coords[3] - s.coords[1];
            const len2 = dx * dx + dy * dy;
            if (len2 <= 0) return @memset(out, 0);
            const step = (m.a * dx + m.b * dy) / len2;
            const p = m.apply(@floatFromInt(x), @floatFromInt(y));
            var t = ((p.x - s.coords[0]) * dx + (p.y - s.coords[1]) * dy) / len2;
            for (out) |*o| {
                o.* = s.at(t);
                t += step;
            }
            return;
        }
        const x0 = s.coords[0];
        const y0 = s.coords[1];
        const r0 = s.coords[2];
        const cdx = s.coords[3] - x0;
        const cdy = s.coords[4] - y0;
        const dr = s.coords[5] - r0;
        const qa = cdx * cdx + cdy * cdy - dr * dr;
        for (out, 0..) |*o, i| {
            const p = m.apply(@as(f64, @floatFromInt(x)) + @as(f64, @floatFromInt(i)) + 0.5, @as(f64, @floatFromInt(y)) + 0.5);
            const px = p.x - x0;
            const py = p.y - y0;
            const qb = px * cdx + py * cdy + r0 * dr;
            const qc = px * px + py * py - r0 * r0;
            var roots: [2]f64 = undefined;
            var n: usize = 0;
            if (@abs(qa) < 1e-12) {
                if (@abs(qb) > 1e-12) {
                    roots[0] = qc / (2 * qb);
                    n = 1;
                }
            } else {
                const disc = qb * qb - qa * qc;
                if (disc >= 0) {
                    const root = @sqrt(disc);
                    const one = (qb + root) / qa;
                    const two = (qb - root) / qa;
                    roots = .{ @max(one, two), @min(one, two) };
                    n = 2;
                }
            }
            o.* = 0;
            for (roots[0..n]) |t| {
                if (r0 + t * dr < 0) continue;
                if ((t < 0 and !s.extend[0]) or (t > 1 and !s.extend[1])) continue;
                o.* = s.table[@intFromFloat(std.math.clamp(t, 0, 1) * 255)];
                break;
            }
        }
    }

    inline fn at(s: *const Shade, t: f64) Pixel {
        if (t < 0) return if (s.extend[0]) s.table[0] else 0;
        if (t > 1) return if (s.extend[1]) s.table[255] else 0;
        return s.table[@intFromFloat(t * 255)];
    }
};

/// A small picture laid again and again, each `step` apart in the pattern's own space.
pub const Tile = struct {
    surf: cv.Surface,
    /// From pixels to the pattern's space.
    inv: Matrix,
    /// The corner of the cell and its steps in the pattern's space, and pixels of the tile to a unit of it.
    x0: f64,
    y0: f64,
    step_x: f64,
    step_y: f64,
    sx: f64,
    sy: f64,

    pub fn shader(t: *Tile) cv.Shader {
        return .{ .ctx = @ptrCast(t), .fetch = fetch };
    }

    fn fetch(ctx: *anyopaque, y: i32, x: i32, out: []Pixel) void {
        const t: *const Tile = @ptrCast(@alignCast(ctx));
        const w: i64 = @intCast(t.surf.box.width());
        const h: i64 = @intCast(t.surf.box.height());
        for (out, 0..) |*o, i| {
            const p = t.inv.apply(@as(f64, @floatFromInt(x)) + @as(f64, @floatFromInt(i)) + 0.5, @as(f64, @floatFromInt(y)) + 0.5);
            const u = @mod(p.x - t.x0, t.step_x) * t.sx;
            const v = @mod(p.y - t.y0, t.step_y) * t.sy;
            const tx: i64 = @intFromFloat(@floor(u));
            const ty: i64 = @intFromFloat(@floor(v));
            o.* = if (tx >= 0 and tx < w and ty >= 0 and ty < h) t.surf.px[@intCast(ty * w + tx)] else 0;
        }
    }
};

test "a line of colour and a ring of it" {
    var s = Shade{ .radial = false, .coords = .{ 0, 0, 100, 0, 0, 0 }, .table = undefined, .extend = .{ true, false } };
    for (&s.table, 0..) |*p, i| p.* = cv.rgb(@intCast(i), 0, 0);
    var out: [4]Pixel = undefined;
    Shade.fetch(@ptrCast(&s), 5, -10, out[0..1]);
    try std.testing.expectEqual(cv.rgb(0, 0, 0), out[0]);
    Shade.fetch(@ptrCast(&s), 5, 50, out[0..2]);
    try std.testing.expectEqual(cv.rgb(127, 0, 0), out[0]);
    try std.testing.expectEqual(cv.rgb(130, 0, 0), out[1]);
    Shade.fetch(@ptrCast(&s), 5, 101, out[0..1]);
    try std.testing.expectEqual(@as(Pixel, 0), out[0]);

    var r = Shade{ .radial = true, .coords = .{ 0, 0, 0, 0, 0, 100 }, .table = s.table };
    Shade.fetch(@ptrCast(&r), 0, 49, out[0..1]);
    try std.testing.expectEqual(cv.rgb(126, 0, 0), out[0]);
    Shade.fetch(@ptrCast(&r), 0, 120, out[0..1]);
    try std.testing.expectEqual(@as(Pixel, 0), out[0]);
    r.extend[1] = true;
    Shade.fetch(@ptrCast(&r), 0, 120, out[0..1]);
    try std.testing.expectEqual(cv.rgb(255, 0, 0), out[0]);
}
