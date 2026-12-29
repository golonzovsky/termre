//! Points, matrices and boxes.
const std = @import("std");

pub const Point = struct {
    x: f64,
    y: f64,
};

pub const Matrix = struct {
    a: f64 = 1,
    b: f64 = 0,
    c: f64 = 0,
    d: f64 = 1,
    e: f64 = 0,
    f: f64 = 0,

    pub const identity: Matrix = .{};

    pub fn from(v: [6]f64) Matrix {
        return .{ .a = v[0], .b = v[1], .c = v[2], .d = v[3], .e = v[4], .f = v[5] };
    }

    pub fn scale(sx: f64, sy: f64) Matrix {
        return .{ .a = sx, .d = sy };
    }

    pub fn translate(tx: f64, ty: f64) Matrix {
        return .{ .e = tx, .f = ty };
    }

    /// `m` applied first, then `n`.
    pub fn mul(m: Matrix, n: Matrix) Matrix {
        return .{
            .a = m.a * n.a + m.b * n.c,
            .b = m.a * n.b + m.b * n.d,
            .c = m.c * n.a + m.d * n.c,
            .d = m.c * n.b + m.d * n.d,
            .e = m.e * n.a + m.f * n.c + n.e,
            .f = m.e * n.b + m.f * n.d + n.f,
        };
    }

    pub fn apply(m: Matrix, x: f64, y: f64) Point {
        return .{ .x = x * m.a + y * m.c + m.e, .y = x * m.b + y * m.d + m.f };
    }

    /// The linear part alone.
    pub fn turn(m: Matrix, x: f64, y: f64) Point {
        return .{ .x = x * m.a + y * m.c, .y = x * m.b + y * m.d };
    }

    pub fn det(m: Matrix) f64 {
        return m.a * m.d - m.b * m.c;
    }

    pub fn invert(m: Matrix) ?Matrix {
        const dt = m.det();
        if (dt == 0 or dt != dt or @abs(dt) < 1e-300) return null;
        const r = 1 / dt;
        const a = m.d * r;
        const b = -m.b * r;
        const c = -m.c * r;
        const d = m.a * r;
        return .{ .a = a, .b = b, .c = c, .d = d, .e = -m.e * a - m.f * c, .f = -m.e * b - m.f * d };
    }

    /// How much a length grows under the matrix, as the root of the area's growth.
    pub fn expansion(m: Matrix) f64 {
        return @sqrt(@abs(m.det()));
    }

    /// Whether boxes with upright sides stay so.
    pub fn rectilinear(m: Matrix) bool {
        return (m.b == 0 and m.c == 0) or (m.a == 0 and m.d == 0);
    }

    pub fn box(m: Matrix, r: Rect) Rect {
        const p0 = m.apply(r.x0, r.y0);
        const p1 = m.apply(r.x1, r.y0);
        const p2 = m.apply(r.x1, r.y1);
        const p3 = m.apply(r.x0, r.y1);
        return .{
            .x0 = @min(@min(p0.x, p1.x), @min(p2.x, p3.x)),
            .y0 = @min(@min(p0.y, p1.y), @min(p2.y, p3.y)),
            .x1 = @max(@max(p0.x, p1.x), @max(p2.x, p3.x)),
            .y1 = @max(@max(p0.y, p1.y), @max(p2.y, p3.y)),
        };
    }
};

pub const Rect = struct {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,

    pub const empty: Rect = .{ .x0 = 0, .y0 = 0, .x1 = 0, .y1 = 0 };
    pub const nothing: Rect = .{ .x0 = std.math.inf(f64), .y0 = std.math.inf(f64), .x1 = -std.math.inf(f64), .y1 = -std.math.inf(f64) };
    pub const everything: Rect = .{ .x0 = -1e30, .y0 = -1e30, .x1 = 1e30, .y1 = 1e30 };

    pub fn isEmpty(r: Rect) bool {
        return !(r.x1 > r.x0 and r.y1 > r.y0);
    }

    pub fn add(r: *Rect, x: f64, y: f64) void {
        r.x0 = @min(r.x0, x);
        r.y0 = @min(r.y0, y);
        r.x1 = @max(r.x1, x);
        r.y1 = @max(r.y1, y);
    }

    pub fn join(r: Rect, o: Rect) Rect {
        if (o.x1 < o.x0) return r;
        if (r.x1 < r.x0) return o;
        return .{ .x0 = @min(r.x0, o.x0), .y0 = @min(r.y0, o.y0), .x1 = @max(r.x1, o.x1), .y1 = @max(r.y1, o.y1) };
    }

    pub fn meet(r: Rect, o: Rect) Rect {
        return .{ .x0 = @max(r.x0, o.x0), .y0 = @max(r.y0, o.y0), .x1 = @min(r.x1, o.x1), .y1 = @min(r.y1, o.y1) };
    }

    pub fn grow(r: Rect, by: f64) Rect {
        return .{ .x0 = r.x0 - by, .y0 = r.y0 - by, .x1 = r.x1 + by, .y1 = r.y1 + by };
    }

    /// The whole pixels a clip of this box leaves, by mupdf's rule: it puts every edge on its grid of samples
    /// first, 17 across a pixel and 15 down, so a far edge less than one sample into a pixel leaves that pixel out.
    pub fn round(r: Rect) IRect {
        return .{
            .x0 = toInt(@floor(r.x0)),
            .y0 = toInt(@floor(r.y0)),
            .x1 = toInt(@ceil(@floor(r.x1 * 17) / 17)),
            .y1 = toInt(@ceil(@floor(r.y1 * 15) / 15)),
        };
    }

    pub fn cover(r: Rect) IRect {
        return .{ .x0 = toInt(@floor(r.x0)), .y0 = toInt(@floor(r.y0)), .x1 = toInt(@ceil(r.x1)), .y1 = toInt(@ceil(r.y1)) };
    }
};

pub fn toInt(v: f64) i32 {
    if (v != v) return 0;
    return @intFromFloat(std.math.clamp(v, -1.0e9, 1.0e9));
}

pub const IRect = struct {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,

    pub fn isEmpty(r: IRect) bool {
        return r.x1 <= r.x0 or r.y1 <= r.y0;
    }

    pub fn meet(r: IRect, o: IRect) IRect {
        return .{ .x0 = @max(r.x0, o.x0), .y0 = @max(r.y0, o.y0), .x1 = @min(r.x1, o.x1), .y1 = @min(r.y1, o.y1) };
    }

    pub fn join(r: IRect, o: IRect) IRect {
        if (o.isEmpty()) return r;
        if (r.isEmpty()) return o;
        return .{ .x0 = @min(r.x0, o.x0), .y0 = @min(r.y0, o.y0), .x1 = @max(r.x1, o.x1), .y1 = @max(r.y1, o.y1) };
    }

    pub fn width(r: IRect) usize {
        return if (r.x1 > r.x0) @intCast(r.x1 - r.x0) else 0;
    }

    pub fn height(r: IRect) usize {
        return if (r.y1 > r.y0) @intCast(r.y1 - r.y0) else 0;
    }

    pub fn toRect(r: IRect) Rect {
        return .{ .x0 = @floatFromInt(r.x0), .y0 = @floatFromInt(r.y0), .x1 = @floatFromInt(r.x1), .y1 = @floatFromInt(r.y1) };
    }

    pub fn eql(r: IRect, o: IRect) bool {
        return r.x0 == o.x0 and r.y0 == o.y0 and r.x1 == o.x1 and r.y1 == o.y1;
    }
};

test "matrix" {
    const m = Matrix.scale(2, 3).mul(Matrix.translate(10, 20));
    const p = m.apply(1, 1);
    try std.testing.expectEqual(@as(f64, 12), p.x);
    try std.testing.expectEqual(@as(f64, 23), p.y);
    const back = m.invert().?.apply(p.x, p.y);
    try std.testing.expectApproxEqAbs(@as(f64, 1), back.x, 1e-12);
    try std.testing.expectApproxEqAbs(@as(f64, 1), back.y, 1e-12);
    try std.testing.expect(Matrix.from(.{ 0, 0, 0, 0, 1, 1 }).invert() == null);
    const r = (Rect{ .x0 = 0.0005, .y0 = 0.4, .x1 = 10.0004, .y1 = 9.6 }).round();
    try std.testing.expect(r.eql(.{ .x0 = 0, .y0 = 0, .x1 = 10, .y1 = 10 }));
    // One sample is a 17th of a pixel across and a 15th down: less than that into a pixel does not take it.
    const near = (Rect{ .x0 = 0.99, .y0 = 0.99, .x1 = 10.058, .y1 = 10.066 }).round();
    try std.testing.expect(near.eql(.{ .x0 = 0, .y0 = 0, .x1 = 10, .y1 = 10 }));
    const past = (Rect{ .x0 = -0.01, .y0 = -0.01, .x1 = 10.06, .y1 = 10.067 }).round();
    try std.testing.expect(past.eql(.{ .x0 = -1, .y0 = -1, .x1 = 11, .y1 = 11 }));
}
