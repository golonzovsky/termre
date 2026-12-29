//! Paths: building them, flattening them for a fill, and outlining a stroke.
const std = @import("std");
const geom = @import("geom.zig");
const raster = @import("raster.zig");
const Allocator = std.mem.Allocator;
const Point = geom.Point;
const Matrix = geom.Matrix;
const Raster = raster.Raster;

/// How far a flattened curve may stray from the true one, in pixels.
pub const tolerance: f64 = 0.0625;

pub const Verb = enum(u8) { move, line, curve, close };

pub const Path = struct {
    verbs: std.ArrayList(Verb) = .empty,
    pts: std.ArrayList(Point) = .empty,
    start: Point = .{ .x = 0, .y = 0 },
    cur: Point = .{ .x = 0, .y = 0 },
    open: bool = false,

    pub fn deinit(p: *Path, gpa: Allocator) void {
        p.verbs.deinit(gpa);
        p.pts.deinit(gpa);
    }

    pub fn clear(p: *Path) void {
        p.verbs.clearRetainingCapacity();
        p.pts.clearRetainingCapacity();
        p.open = false;
    }

    pub fn isEmpty(p: *const Path) bool {
        return p.verbs.items.len == 0;
    }

    pub fn moveTo(p: *Path, gpa: Allocator, x: f64, y: f64) Allocator.Error!void {
        // A move right after a move replaces it.
        if (p.verbs.items.len > 0 and p.verbs.items[p.verbs.items.len - 1] == .move) {
            p.pts.items[p.pts.items.len - 1] = .{ .x = x, .y = y };
        } else {
            try p.verbs.append(gpa, .move);
            try p.pts.append(gpa, .{ .x = x, .y = y });
        }
        p.start = .{ .x = x, .y = y };
        p.cur = p.start;
        p.open = true;
    }

    pub fn lineTo(p: *Path, gpa: Allocator, x: f64, y: f64) Allocator.Error!void {
        if (!p.open) return p.moveTo(gpa, x, y);
        try p.verbs.append(gpa, .line);
        try p.pts.append(gpa, .{ .x = x, .y = y });
        p.cur = .{ .x = x, .y = y };
    }

    pub fn curveTo(p: *Path, gpa: Allocator, x1: f64, y1: f64, x2: f64, y2: f64, x3: f64, y3: f64) Allocator.Error!void {
        if (!p.open) try p.moveTo(gpa, x1, y1);
        try p.verbs.append(gpa, .curve);
        try p.pts.appendSlice(gpa, &.{ .{ .x = x1, .y = y1 }, .{ .x = x2, .y = y2 }, .{ .x = x3, .y = y3 } });
        p.cur = .{ .x = x3, .y = y3 };
    }

    pub fn quadTo(p: *Path, gpa: Allocator, qx: f64, qy: f64, x: f64, y: f64) Allocator.Error!void {
        if (!p.open) try p.moveTo(gpa, qx, qy);
        const c = p.cur;
        try p.curveTo(gpa, c.x + (qx - c.x) * (2.0 / 3.0), c.y + (qy - c.y) * (2.0 / 3.0), x + (qx - x) * (2.0 / 3.0), y + (qy - y) * (2.0 / 3.0), x, y);
    }

    pub fn close(p: *Path, gpa: Allocator) Allocator.Error!void {
        if (!p.open) return;
        if (p.verbs.items.len > 0 and p.verbs.items[p.verbs.items.len - 1] == .close) return;
        try p.verbs.append(gpa, .close);
        p.cur = p.start;
    }

    pub fn rect(p: *Path, gpa: Allocator, x: f64, y: f64, w: f64, h: f64) Allocator.Error!void {
        try p.moveTo(gpa, x, y);
        try p.lineTo(gpa, x + w, y);
        try p.lineTo(gpa, x + w, y + h);
        try p.lineTo(gpa, x, y + h);
        try p.close(gpa);
    }

    /// The box of the path's points under `m`; curves are bounded by their control points.
    pub fn bounds(p: *const Path, m: Matrix) geom.Rect {
        var r = geom.Rect.nothing;
        for (p.pts.items) |q| {
            const d = m.apply(q.x, q.y);
            r.add(d.x, d.y);
        }
        return r;
    }

    /// The device box of the path when it is one upright rectangle, as a clip that needs no mask.
    pub fn asBox(p: *const Path, m: Matrix) ?geom.Rect {
        if (!m.rectilinear()) return null;
        var n: usize = 0;
        var corners: [5]Point = undefined;
        for (p.verbs.items, 0..) |v, i| {
            switch (v) {
                .move => if (i != 0) return null,
                .line => {},
                .close => if (i + 1 != p.verbs.items.len) return null,
                .curve => return null,
            }
        }
        if (p.pts.items.len < 4 or p.pts.items.len > 5) return null;
        for (p.pts.items) |q| {
            corners[n] = m.apply(q.x, q.y);
            n += 1;
        }
        if (n == 5 and (corners[4].x != corners[0].x or corners[4].y != corners[0].y)) return null;
        const a = corners[0];
        const b = corners[1];
        const c = corners[2];
        const d = corners[3];
        const upright = (a.x == b.x and b.y == c.y and c.x == d.x and d.y == a.y) or (a.y == b.y and b.x == c.x and c.y == d.y and d.x == a.x);
        if (!upright) return null;
        return .{ .x0 = @min(a.x, c.x), .y0 = @min(a.y, c.y), .x1 = @max(a.x, c.x), .y1 = @max(a.y, c.y) };
    }
};

fn pieces(dd: f64, tol: f64) usize {
    const n = @ceil(@sqrt(0.75 * dd / tol));
    if (!(n >= 1)) return 1;
    return @intFromFloat(@min(n, 512));
}

fn bend(a: Point, b: Point, c: Point, d: Point) f64 {
    const ux = a.x - 2 * b.x + c.x;
    const uy = a.y - 2 * b.y + c.y;
    const vx = b.x - 2 * c.x + d.x;
    const vy = b.y - 2 * c.y + d.y;
    return @sqrt(@max(ux * ux + uy * uy, vx * vx + vy * vy));
}

inline fn along(a: Point, b: Point, c: Point, d: Point, t: f64) Point {
    const u = 1 - t;
    const w0 = u * u * u;
    const w1 = 3 * u * u * t;
    const w2 = 3 * u * t * t;
    const w3 = t * t * t;
    return .{ .x = w0 * a.x + w1 * b.x + w2 * c.x + w3 * d.x, .y = w0 * a.y + w1 * b.y + w2 * c.y + w3 * d.y };
}

/// Adds the path's outline for a fill; open subpaths are closed.
pub fn fill(p: *const Path, m: Matrix, r: *Raster) void {
    var start = Point{ .x = 0, .y = 0 };
    var cur = start;
    var k: usize = 0;
    const pts = p.pts.items;
    for (p.verbs.items) |v| {
        switch (v) {
            .move => {
                if (cur.x != start.x or cur.y != start.y) r.line(cur.x, cur.y, start.x, start.y);
                start = m.apply(pts[k].x, pts[k].y);
                cur = start;
                k += 1;
            },
            .line => {
                const q = m.apply(pts[k].x, pts[k].y);
                r.line(cur.x, cur.y, q.x, q.y);
                cur = q;
                k += 1;
            },
            .curve => {
                const b = m.apply(pts[k].x, pts[k].y);
                const c = m.apply(pts[k + 1].x, pts[k + 1].y);
                const d = m.apply(pts[k + 2].x, pts[k + 2].y);
                const n = pieces(bend(cur, b, c, d), tolerance);
                const step = 1.0 / @as(f64, @floatFromInt(n));
                var last = cur;
                for (1..n) |i| {
                    const q = along(cur, b, c, d, step * @as(f64, @floatFromInt(i)));
                    r.line(last.x, last.y, q.x, q.y);
                    last = q;
                }
                r.line(last.x, last.y, d.x, d.y);
                cur = d;
                k += 3;
            },
            .close => {
                if (cur.x != start.x or cur.y != start.y) r.line(cur.x, cur.y, start.x, start.y);
                cur = start;
            },
        }
    }
    if (cur.x != start.x or cur.y != start.y) r.line(cur.x, cur.y, start.x, start.y);
}

pub const Cap = enum(u8) { butt, round, square };
pub const Join = enum(u8) { miter, round, bevel };

pub const Stroke = struct {
    width: f64 = 1,
    cap: Cap = .butt,
    join: Join = .miter,
    miter_limit: f64 = 10,
    dashes: []const f64 = &.{},
    phase: f64 = 0,
};

const Pen = struct {
    r: *Raster,
    m: Matrix,
    hw: f64,
    cap: Cap,
    join: Join,
    miter_limit: f64,
    /// The angle between points on a round join or cap.
    arc: f64,

    fn shape(pen: *Pen, pts: []const Point) void {
        var dev: [40]Point = undefined;
        var area: f64 = 0;
        for (pts, 0..) |q, i| dev[i] = pen.m.apply(q.x, q.y);
        for (0..pts.len) |i| {
            const a = dev[i];
            const b = dev[(i + 1) % pts.len];
            area += a.x * b.y - b.x * a.y;
        }
        // Every piece turns the same way, so that pieces lying over each other add up instead of cancelling.
        if (area >= 0) {
            for (0..pts.len) |i| {
                const a = dev[i];
                const b = dev[(i + 1) % pts.len];
                pen.r.line(a.x, a.y, b.x, b.y);
            }
        } else {
            for (0..pts.len) |i| {
                const a = dev[(i + 1) % pts.len];
                const b = dev[i];
                pen.r.line(a.x, a.y, b.x, b.y);
            }
        }
    }

    /// A pie around `c` from `c + from` turned by `sweep` radians.
    fn pie(pen: *Pen, c: Point, from: Point, sweep: f64) void {
        const total: usize = @intFromFloat(@min(@max(@ceil(@abs(sweep) / pen.arc), 1), 720));
        const step = sweep / @as(f64, @floatFromInt(total));
        var done: usize = 0;
        while (done < total) {
            var pts: [40]Point = undefined;
            const take = @min(total - done, 36);
            pts[0] = c;
            // Points between the two ends sit a little outside the circle, so the polygon has the circle's area.
            const out = 1 / @cos(step * 0.5);
            for (0..take + 1) |i| {
                const ang = step * @as(f64, @floatFromInt(done + i));
                const far: f64 = if (done + i == 0 or done + i == total) 1 else out;
                const cs = @cos(ang) * far;
                const sn = @sin(ang) * far;
                pts[i + 1] = .{ .x = c.x + from.x * cs - from.y * sn, .y = c.y + from.x * sn + from.y * cs };
            }
            pen.shape(pts[0 .. take + 2]);
            done += take;
        }
    }

    fn joint(pen: *Pen, p: Point, d0: Point, d1: Point) void {
        const cross = d0.x * d1.y - d0.y * d1.x;
        const dot = d0.x * d1.x + d0.y * d1.y;
        if (@abs(cross) < 1e-6 and dot > 0) return;
        const s: f64 = if (cross > 0) -pen.hw else pen.hw;
        const n0 = Point{ .x = -d0.y * s, .y = d0.x * s };
        const n1 = Point{ .x = -d1.y * s, .y = d1.x * s };
        const a = Point{ .x = p.x + n0.x, .y = p.y + n0.y };
        const b = Point{ .x = p.x + n1.x, .y = p.y + n1.y };
        switch (pen.join) {
            .round => {
                const ang = std.math.atan2(cross, dot);
                pen.pie(p, n0, ang);
                return;
            },
            .miter => {
                if (dot > -1 + 1e-9) {
                    const ratio2 = 2 / (1 + dot);
                    if (ratio2 <= pen.miter_limit * pen.miter_limit) {
                        const k = 1 / (1 + dot);
                        const tip = Point{ .x = p.x + (n0.x + n1.x) * k, .y = p.y + (n0.y + n1.y) * k };
                        pen.shape(&.{ p, a, tip, b });
                        return;
                    }
                }
            },
            .bevel => {},
        }
        pen.shape(&.{ p, a, b });
    }

    /// The end of a line at `p`, which runs on towards `d`.
    fn end(pen: *Pen, p: Point, d: Point) void {
        const n = Point{ .x = -d.y * pen.hw, .y = d.x * pen.hw };
        switch (pen.cap) {
            .butt => {},
            .square => pen.shape(&.{
                .{ .x = p.x + n.x, .y = p.y + n.y },
                .{ .x = p.x + n.x + d.x * pen.hw, .y = p.y + n.y + d.y * pen.hw },
                .{ .x = p.x - n.x + d.x * pen.hw, .y = p.y - n.y + d.y * pen.hw },
                .{ .x = p.x - n.x, .y = p.y - n.y },
            }),
            .round => pen.pie(p, n, -std.math.pi),
        }
    }

    fn blob(pen: *Pen, p: Point) void {
        switch (pen.cap) {
            .butt => {},
            .square => pen.shape(&.{
                .{ .x = p.x - pen.hw, .y = p.y - pen.hw },
                .{ .x = p.x + pen.hw, .y = p.y - pen.hw },
                .{ .x = p.x + pen.hw, .y = p.y + pen.hw },
                .{ .x = p.x - pen.hw, .y = p.y + pen.hw },
            }),
            .round => pen.pie(p, .{ .x = pen.hw, .y = 0 }, 2 * std.math.pi),
        }
    }

    const Seg = struct {
        d: Point,
        len: f64,
    };

    fn seg(a: Point, b: Point) Seg {
        const dx = b.x - a.x;
        const dy = b.y - a.y;
        const len = @sqrt(dx * dx + dy * dy);
        return .{ .d = if (len > 0) .{ .x = dx / len, .y = dy / len } else .{ .x = 1, .y = 0 }, .len = len };
    }

    /// Where the inner edges of two segments meeting at `p` cross, when both are long enough for the crossing to lie
    /// beside them; with it the two pieces meet without lying over each other. `left` tells which side is inner.
    fn inner(pen: *const Pen, p: Point, s0: Seg, s1: Seg, left: *bool) ?Point {
        const cross = s0.d.x * s1.d.y - s0.d.y * s1.d.x;
        const dot = s0.d.x * s1.d.x + s0.d.y * s1.d.y;
        if (@abs(cross) < 1e-9 or dot < -0.999) return null;
        const reach = pen.hw * @abs(cross) / (1 + dot);
        if (reach > 0.5 * @min(s0.len, s1.len)) return null;
        left.* = cross > 0;
        const k: f64 = (if (cross > 0) pen.hw else -pen.hw) / (1 + dot);
        return .{ .x = p.x - (s0.d.y + s1.d.y) * k, .y = p.y + (s0.d.x + s1.d.x) * k };
    }

    fn polyline(pen: *Pen, pts: []const Point, closed: bool) void {
        if (pts.len == 0) return;
        if (pts.len == 1) return pen.blob(pts[0]);
        const n = pts.len;
        if (closed and n == 2) {
            // A line and its way back: one piece, with what a round join adds at each end.
            const one = seg(pts[0], pts[1]);
            if (!(one.len > 0)) return pen.blob(pts[0]);
            const nx = -one.d.y * pen.hw;
            const ny = one.d.x * pen.hw;
            pen.shape(&.{
                .{ .x = pts[0].x + nx, .y = pts[0].y + ny },
                .{ .x = pts[1].x + nx, .y = pts[1].y + ny },
                .{ .x = pts[1].x - nx, .y = pts[1].y - ny },
                .{ .x = pts[0].x - nx, .y = pts[0].y - ny },
            });
            if (pen.join == .round) {
                pen.pie(pts[1], .{ .x = nx, .y = ny }, -std.math.pi);
                pen.pie(pts[0], .{ .x = -nx, .y = -ny }, -std.math.pi);
            }
            return;
        }
        const segs = if (closed) n else n - 1;
        var prev = if (closed) seg(pts[n - 1], pts[0]) else Seg{ .d = .{ .x = 0, .y = 0 }, .len = 0 };
        var cur = seg(pts[0], pts[1 % n]);
        for (0..segs) |i| {
            const a = pts[i];
            const b = pts[(i + 1) % n];
            const has_prev = closed or i > 0;
            const has_next = closed or i + 1 < segs;
            const next = if (has_next) seg(b, pts[(i + 2) % n]) else Seg{ .d = .{ .x = 0, .y = 0 }, .len = 0 };
            const nx = -cur.d.y * pen.hw;
            const ny = cur.d.x * pen.hw;
            var la = Point{ .x = a.x + nx, .y = a.y + ny };
            var ra = Point{ .x = a.x - nx, .y = a.y - ny };
            var lb = Point{ .x = b.x + nx, .y = b.y + ny };
            var rb = Point{ .x = b.x - nx, .y = b.y - ny };
            var left = false;
            if (has_prev) {
                if (pen.inner(a, prev, cur, &left)) |q| {
                    if (left) la = q else ra = q;
                }
            }
            if (has_next) {
                if (pen.inner(b, cur, next, &left)) |q| {
                    if (left) lb = q else rb = q;
                }
            }
            pen.shape(&.{ la, lb, b, rb, ra, a });
            if (has_prev) pen.joint(a, prev.d, cur.d) else pen.end(a, .{ .x = -cur.d.x, .y = -cur.d.y });
            if (!has_next) pen.end(b, cur.d);
            prev = cur;
            cur = next;
        }
    }
};

const Dasher = struct {
    pen: *Pen,
    gpa: Allocator,
    out: *std.ArrayList(Point),
    dashes: []const f64,
    phase: f64,

    fn run(ds: *Dasher, pts: []const Point, closed: bool) Allocator.Error!void {
        var index: usize = 0;
        var on = true;
        var left = ds.dashes[0];
        var skip = ds.phase;
        var guard: usize = 0;
        while (skip > 0 and guard < 100000) : (guard += 1) {
            if (skip >= left) {
                skip -= left;
                index = (index + 1) % ds.dashes.len;
                left = ds.dashes[index];
                on = !on;
            } else {
                left -= skip;
                skip = 0;
            }
        }
        ds.out.clearRetainingCapacity();
        const n = pts.len;
        const segs = if (closed) n else n - 1;
        if (on) try ds.out.append(ds.gpa, pts[0]);
        var made: usize = 0;
        for (0..segs) |i| {
            const a = pts[i];
            const b = pts[(i + 1) % n];
            const dx = b.x - a.x;
            const dy = b.y - a.y;
            const len = @sqrt(dx * dx + dy * dy);
            if (!(len > 0)) continue;
            var at: f64 = 0;
            while (len - at > left and made < 1_000_000) : (made += 1) {
                at += left;
                const q = Point{ .x = a.x + dx * at / len, .y = a.y + dy * at / len };
                if (on) {
                    try ds.out.append(ds.gpa, q);
                    ds.pen.polyline(ds.out.items, false);
                    ds.out.clearRetainingCapacity();
                } else try ds.out.append(ds.gpa, q);
                on = !on;
                index = (index + 1) % ds.dashes.len;
                left = ds.dashes[index];
            }
            left -= len - at;
            if (on) try ds.out.append(ds.gpa, b);
        }
        if (on and ds.out.items.len > 0) ds.pen.polyline(ds.out.items, false);
        ds.out.clearRetainingCapacity();
    }
};

/// Adds the outline of the path stroked with `s`. `work` is scratch space.
pub fn stroke(p: *const Path, s: Stroke, m: Matrix, r: *Raster, gpa: Allocator, work: *std.ArrayList(Point)) Allocator.Error!void {
    const grow = @max(m.expansion(), 1e-9);
    const hw = s.width * 0.5;
    const tol = tolerance / grow;
    const radius = @max(hw * grow, 0.01);
    var pen = Pen{
        .r = r,
        .m = m,
        .hw = hw,
        .cap = s.cap,
        .join = s.join,
        .miter_limit = s.miter_limit,
        .arc = std.math.clamp(2 * std.math.acos(1 - @min(tolerance / radius, 1)), 0.02, 1.2),
    };
    var total: f64 = 0;
    var usable = s.dashes.len > 0;
    for (s.dashes) |d| {
        if (!(d >= 0)) usable = false;
        total += d;
    }
    if (!(total > 0)) usable = false;
    var pieces_out: std.ArrayList(Point) = .empty;
    defer pieces_out.deinit(gpa);
    var ds = Dasher{ .pen = &pen, .gpa = gpa, .out = &pieces_out, .dashes = s.dashes, .phase = if (usable) @mod(s.phase, total * 2) else 0 };

    const Sub = struct {
        fn flush(pn: *Pen, dsh: *Dasher, dashed: bool, pts: *std.ArrayList(Point), closed: bool) Allocator.Error!void {
            if (pts.items.len == 0) return;
            var list = pts.items;
            if (closed and list.len > 1 and list[0].x == list[list.len - 1].x and list[0].y == list[list.len - 1].y) list = list[0 .. list.len - 1];
            if (dashed and list.len > 1) try dsh.run(list, closed) else pn.polyline(list, closed and list.len > 1);
            pts.clearRetainingCapacity();
        }
    };

    work.clearRetainingCapacity();
    var k: usize = 0;
    const pts = p.pts.items;
    var cur = Point{ .x = 0, .y = 0 };
    for (p.verbs.items) |v| {
        switch (v) {
            .move => {
                try Sub.flush(&pen, &ds, usable, work, false);
                cur = pts[k];
                try work.append(gpa, cur);
                k += 1;
            },
            .line => {
                const q = pts[k];
                if (q.x != cur.x or q.y != cur.y) try work.append(gpa, q);
                cur = q;
                k += 1;
            },
            .curve => {
                const b = pts[k];
                const c = pts[k + 1];
                const d = pts[k + 2];
                const n = pieces(bend(cur, b, c, d), tol);
                const step = 1.0 / @as(f64, @floatFromInt(n));
                var last = cur;
                for (1..n + 1) |i| {
                    const q = if (i == n) d else along(cur, b, c, d, step * @as(f64, @floatFromInt(i)));
                    if (q.x != last.x or q.y != last.y) try work.append(gpa, q);
                    last = q;
                }
                cur = d;
                k += 3;
            },
            .close => {
                const first = if (work.items.len > 0) work.items[0] else cur;
                try Sub.flush(&pen, &ds, usable, work, true);
                cur = first;
                try work.append(gpa, cur);
            },
        }
    }
    // A lone point left by a close has nothing to draw.
    if (work.items.len == 1 and p.verbs.items.len > 0 and p.verbs.items[p.verbs.items.len - 1] == .close) work.clearRetainingCapacity();
    try Sub.flush(&pen, &ds, usable, work, false);
}

fn render(r: *Raster, box: geom.IRect, map: []u8) void {
    @memset(map, 0);
    var sink = raster.MapSink{ .map = map, .box = box };
    r.sweep(.nonzero, &sink);
}

fn sumOf(map: []const u8) f64 {
    var t: f64 = 0;
    for (map) |v| t += @floatFromInt(v);
    return t / 255;
}

test "fill of a curve" {
    const gpa = std.testing.allocator;
    var p = Path{};
    defer p.deinit(gpa);
    // A circle of radius 10 from four curves.
    const k = 0.5522847498 * 10;
    try p.moveTo(gpa, 10, 0);
    try p.curveTo(gpa, 10, k, k, 10, 0, 10);
    try p.curveTo(gpa, -k, 10, -10, k, -10, 0);
    try p.curveTo(gpa, -10, -k, -k, -10, 0, -10);
    try p.curveTo(gpa, k, -10, 10, -k, 10, 0);
    var r = Raster.init(gpa);
    defer r.deinit();
    const box = geom.IRect{ .x0 = 0, .y0 = 0, .x1 = 32, .y1 = 32 };
    try r.begin(box);
    fill(&p, Matrix.translate(16, 16), &r);
    var map: [1024]u8 = undefined;
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, std.math.pi * 100.0), sumOf(&map), 2.5);
    try std.testing.expectEqual(@as(u8, 255), map[16 * 32 + 16]);
    try std.testing.expectEqual(@as(u8, 0), map[2 * 32 + 2]);
}

test "strokes" {
    const gpa = std.testing.allocator;
    var p = Path{};
    defer p.deinit(gpa);
    var work: std.ArrayList(Point) = .empty;
    defer work.deinit(gpa);
    var r = Raster.init(gpa);
    defer r.deinit();
    const box = geom.IRect{ .x0 = 0, .y0 = 0, .x1 = 40, .y1 = 40 };
    var map: [1600]u8 = undefined;

    try p.moveTo(gpa, 5, 10);
    try p.lineTo(gpa, 25, 10);
    try r.begin(box);
    try stroke(&p, .{ .width = 4 }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 80), sumOf(&map), 0.01);

    try r.begin(box);
    try stroke(&p, .{ .width = 4, .cap = .square }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 96), sumOf(&map), 0.01);

    try r.begin(box);
    try stroke(&p, .{ .width = 4, .cap = .round }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 80 + std.math.pi * 4.0), sumOf(&map), 0.15);

    // Dashes of 4 on and 2 off over a length of 20: 4+4+4+2 drawn.
    try r.begin(box);
    try stroke(&p, .{ .width = 2, .dashes = &.{ 4, 2 } }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 28), sumOf(&map), 0.01);
    try std.testing.expectEqual(@as(u8, 0), map[10 * 40 + 10]);
    try std.testing.expectEqual(@as(u8, 255), map[10 * 40 + 12]);

    // A corner: mitred it is a full square corner, bevelled it lacks half of the corner square.
    p.clear();
    try p.moveTo(gpa, 10, 30);
    try p.lineTo(gpa, 10, 10);
    try p.lineTo(gpa, 30, 10);
    try r.begin(box);
    try stroke(&p, .{ .width = 4 }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectEqual(@as(u8, 255), map[8 * 40 + 8]);
    const mitred = sumOf(&map);
    try r.begin(box);
    try stroke(&p, .{ .width = 4, .join = .bevel }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 2), mitred - sumOf(&map), 0.01);

    // A closed box has four corners and no ends.
    p.clear();
    try p.rect(gpa, 10, 10, 20, 20);
    try r.begin(box);
    try stroke(&p, .{ .width = 2 }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 22 * 22 - 18 * 18), sumOf(&map), 0.01);

    // A thin corner: the two arms do not lie over each other where they meet.
    p.clear();
    try p.moveTo(gpa, 10, 30);
    try p.lineTo(gpa, 10, 10);
    try p.lineTo(gpa, 30, 10);
    try r.begin(box);
    try stroke(&p, .{ .width = 1 }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    // Eighty pixels are half covered, each kept as 128 of 255.
    try std.testing.expectApproxEqAbs(@as(f64, 40 + 80.0 * 0.5 / 255.0), sumOf(&map), 0.01);
    try std.testing.expectEqual(@as(u8, 191), map[10 * 40 + 10]);

    // A line closed back onto itself is drawn once.
    p.clear();
    try p.moveTo(gpa, 5, 10.25);
    try p.lineTo(gpa, 25, 10.25);
    try p.close(gpa);
    try r.begin(box);
    try stroke(&p, .{ .width = 1.5, .cap = .square }, Matrix.identity, &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 30 + 20.0 * 0.5 / 255.0), sumOf(&map), 0.01);
    try std.testing.expectEqual(@as(u8, 128), map[9 * 40 + 12]);

    // Width follows the matrix: a line twice as long and thrice as thick.
    p.clear();
    try p.moveTo(gpa, 2, 5);
    try p.lineTo(gpa, 12, 5);
    try r.begin(box);
    try stroke(&p, .{ .width = 2 }, Matrix.scale(2, 3), &r, gpa, &work);
    render(&r, box, &map);
    try std.testing.expectApproxEqAbs(@as(f64, 120), sumOf(&map), 0.01);
}

test "a box is seen as a box" {
    const gpa = std.testing.allocator;
    var p = Path{};
    defer p.deinit(gpa);
    try p.rect(gpa, 1, 2, 3, 4);
    const b = p.asBox(Matrix.scale(2, -2)).?;
    try std.testing.expectEqual(@as(f64, 2), b.x0);
    try std.testing.expectEqual(@as(f64, -12), b.y0);
    try std.testing.expectEqual(@as(f64, 8), b.x1);
    try std.testing.expect(p.asBox(Matrix.from(.{ 1, 0.2, 0, 1, 0, 0 })) == null);
    try p.lineTo(gpa, 9, 9);
    try std.testing.expect(p.asBox(Matrix.identity) == null);
}
