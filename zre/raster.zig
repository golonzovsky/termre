//! Area coverage of polygons: each edge adds the signed area it sweeps to the cells it crosses, and a running sum
//! along each row turns that into coverage.
const std = @import("std");
const geom = @import("geom.zig");
const Allocator = std.mem.Allocator;
const IRect = geom.IRect;

pub const Rule = enum { nonzero, even_odd };

pub const Raster = struct {
    gpa: Allocator,
    /// One cell per pixel of the window plus two spare at the end of each row; all zero between uses.
    acc: []f32 = &.{},
    lo: []i32 = &.{},
    hi: []i32 = &.{},
    cov: []u8 = &.{},
    win: IRect = .{ .x0 = 0, .y0 = 0, .x1 = 0, .y1 = 0 },
    w: i32 = 0,
    h: i32 = 0,
    stride: usize = 0,
    y_min: i32 = 0,
    y_max: i32 = 0,
    /// The box of everything added, before it was cut to the window.
    seen: geom.Rect = geom.Rect.nothing,

    pub fn init(gpa: Allocator) Raster {
        return .{ .gpa = gpa };
    }

    pub fn deinit(r: *Raster) void {
        r.gpa.free(r.acc);
        r.gpa.free(r.lo);
        r.gpa.free(r.hi);
        r.gpa.free(r.cov);
    }

    /// Starts a shape that will be seen through `win`.
    pub fn begin(r: *Raster, win: IRect) Allocator.Error!void {
        const w = win.width();
        const h = win.height();
        const need = (w + 2) * h;
        if (need > r.acc.len) {
            r.gpa.free(r.acc);
            r.acc = &.{};
            r.acc = try r.gpa.alloc(f32, need + need / 4);
            @memset(r.acc, 0);
        }
        if (h > r.lo.len) {
            r.gpa.free(r.lo);
            r.gpa.free(r.hi);
            r.lo = &.{};
            r.hi = &.{};
            r.lo = try r.gpa.alloc(i32, h + h / 4);
            r.hi = try r.gpa.alloc(i32, h + h / 4);
        }
        if (w + 2 > r.cov.len) {
            r.gpa.free(r.cov);
            r.cov = &.{};
            r.cov = try r.gpa.alloc(u8, w + 2 + w / 4);
        }
        r.win = win;
        r.w = @intCast(w);
        r.h = @intCast(h);
        r.stride = w + 2;
        r.y_min = r.h;
        r.y_max = 0;
        r.seen = geom.Rect.nothing;
    }

    pub fn isEmpty(r: *const Raster) bool {
        return r.y_min >= r.y_max;
    }

    /// An edge in device space.
    pub fn line(r: *Raster, ax: f64, ay: f64, bx: f64, by: f64) void {
        r.seen.add(ax, ay);
        r.seen.add(bx, by);
        const ox: f64 = @floatFromInt(r.win.x0);
        const oy: f64 = @floatFromInt(r.win.y0);
        var x0: f32 = @floatCast(std.math.clamp(ax - ox, -1.0e6, 1.0e6));
        var y0: f32 = @floatCast(std.math.clamp(ay - oy, -1.0e6, 1.0e6));
        var x1: f32 = @floatCast(std.math.clamp(bx - ox, -1.0e6, 1.0e6));
        var y1: f32 = @floatCast(std.math.clamp(by - oy, -1.0e6, 1.0e6));
        if (y0 == y1 or !(x0 == x0 and x1 == x1 and y0 == y0 and y1 == y1)) return;
        var dir: f32 = 1;
        if (y0 > y1) {
            dir = -1;
            std.mem.swap(f32, &x0, &x1);
            std.mem.swap(f32, &y0, &y1);
        }
        const hf: f32 = @floatFromInt(r.h);
        if (y1 <= 0 or y0 >= hf) return;
        const dxdy = (x1 - x0) / (y1 - y0);
        if (y0 < 0) {
            x0 -= y0 * dxdy;
            y0 = 0;
        }
        if (y1 > hf) {
            x1 -= (y1 - hf) * dxdy;
            y1 = hf;
        }
        const wf: f32 = @floatFromInt(r.w);
        // Left of the window an edge still closes off everything to its right; right of it it does nothing.
        if (x0 <= 0 and x1 <= 0) return r.upright(y0, y1, dir);
        if (x0 >= wf and x1 >= wf) return;
        if (x0 < 0) {
            const ym = std.math.clamp(y0 - x0 / dxdy, y0, y1);
            r.upright(y0, ym, dir);
            x0 = 0;
            y0 = ym;
        } else if (x1 < 0) {
            const ym = std.math.clamp(y0 - x0 / dxdy, y0, y1);
            r.upright(ym, y1, dir);
            x1 = 0;
            y1 = ym;
        }
        if (x0 > wf) {
            const ym = std.math.clamp(y0 + (wf - x0) / dxdy, y0, y1);
            x0 = wf;
            y0 = ym;
        } else if (x1 > wf) {
            const ym = std.math.clamp(y0 + (wf - x0) / dxdy, y0, y1);
            x1 = wf;
            y1 = ym;
        }
        if (y1 > y0) r.slanted(x0, y0, x1, y1, dir, dxdy);
    }

    fn touch(r: *Raster, y: i32, x_lo: i32, x_hi: i32) void {
        const i: usize = @intCast(y);
        if (y < r.y_min or y >= r.y_max) {
            // Rows between the old range and this one have not been touched yet.
            if (r.y_min >= r.y_max) {
                r.y_min = y;
                r.y_max = y + 1;
                r.lo[i] = x_lo;
                r.hi[i] = x_hi;
                return;
            }
            while (r.y_min > y) {
                r.y_min -= 1;
                r.lo[@intCast(r.y_min)] = std.math.maxInt(i32);
                r.hi[@intCast(r.y_min)] = 0;
            }
            while (r.y_max <= y) {
                r.lo[@intCast(r.y_max)] = std.math.maxInt(i32);
                r.hi[@intCast(r.y_max)] = 0;
                r.y_max += 1;
            }
        }
        if (x_lo < r.lo[i]) r.lo[i] = x_lo;
        if (x_hi > r.hi[i]) r.hi[i] = x_hi;
    }

    fn upright(r: *Raster, y0: f32, y1: f32, dir: f32) void {
        if (y1 <= y0) return;
        var y: i32 = @intFromFloat(y0);
        const last: i32 = @min(r.h - 1, @as(i32, @intFromFloat(@ceil(y1))) - 1);
        while (y <= last) : (y += 1) {
            const top: f32 = @max(y0, @as(f32, @floatFromInt(y)));
            const bottom: f32 = @min(y1, @as(f32, @floatFromInt(y + 1)));
            r.acc[@as(usize, @intCast(y)) * r.stride] += (bottom - top) * dir;
            r.touch(y, 0, 1);
        }
    }

    fn slanted(r: *Raster, x_start: f32, y0: f32, x_end: f32, y1: f32, dir: f32, dxdy: f32) void {
        var x = x_start;
        var y: i32 = @intFromFloat(y0);
        const last: i32 = @min(r.h - 1, @as(i32, @intFromFloat(@ceil(y1))) - 1);
        const wf: f32 = @floatFromInt(r.w);
        while (y <= last) : (y += 1) {
            const top: f32 = @max(y0, @as(f32, @floatFromInt(y)));
            const bottom: f32 = @min(y1, @as(f32, @floatFromInt(y + 1)));
            const dy = bottom - top;
            var xn = if (y == last) x_end else x + dxdy * dy;
            xn = std.math.clamp(xn, 0, wf);
            const d = dy * dir;
            const xa = @min(x, xn);
            const xb = @max(x, xn);
            const fa = @floor(xa);
            const ia: i32 = @intFromFloat(fa);
            const ib: i32 = @intFromFloat(@ceil(xb));
            const row = r.acc[@as(usize, @intCast(y)) * r.stride ..];
            const ua: usize = @intCast(ia);
            if (ib <= ia + 1) {
                const mid = 0.5 * (x + xn) - fa;
                row[ua] += d - d * mid;
                row[ua + 1] += d * mid;
            } else {
                const s = 1 / (xb - xa);
                const head = xa - fa;
                const a0 = 0.5 * s * (1 - head) * (1 - head);
                const tail = xb - @as(f32, @floatFromInt(ib)) + 1;
                const am = 0.5 * s * tail * tail;
                row[ua] += d * a0;
                const ub: usize = @intCast(ib);
                if (ib == ia + 2) {
                    row[ua + 1] += d * (1 - a0 - am);
                } else {
                    const a1 = s * (1.5 - head);
                    row[ua + 1] += d * (a1 - a0);
                    for (ua + 2..ub - 1) |i| row[i] += d * s;
                    const a2 = a1 + @as(f32, @floatFromInt(ib - ia - 3)) * s;
                    row[ub - 1] += d * (1 - a2 - am);
                }
                row[ub] += d * am;
            }
            r.touch(y, ia, @max(ib, ia + 1) + 1);
            x = xn;
        }
    }

    inline fn level(sum: f32, rule: Rule) u8 {
        var t = @abs(sum);
        if (rule == .even_odd) {
            t -= 2 * @floor(t * 0.5);
            if (t > 1) t = 2 - t;
        } else if (t > 1) t = 1;
        return @intFromFloat(t * 255 + 0.5);
    }

    /// Hands every covered stretch to `sink` (`run(y, x0, x1, level)` for a stretch of one level, `row(y, x, levels)`
    /// for one that varies) in device coordinates, and leaves the rasteriser empty.
    pub fn sweep(r: *Raster, rule: Rule, sink: anytype) void {
        const Zeros = @Vector(8, u32);
        var y = r.y_min;
        while (y < r.y_max) : (y += 1) {
            const i: usize = @intCast(y);
            const lo = r.lo[i];
            const hi = @min(r.hi[i], r.w + 1);
            if (lo >= hi) continue;
            const row = r.acc[i * r.stride ..][0..r.stride];
            const dy = y + r.win.y0;
            var sum: f32 = 0;
            var x: usize = @intCast(lo);
            const end: usize = @intCast(hi);
            const w: usize = @intCast(r.w);
            var from: usize = x;
            while (x < end) {
                if (x + 8 <= end and @reduce(.Or, @as(Zeros, @bitCast(row[x..][0..8].*))) == 0) {
                    if (x > from) sink.row(dy, @as(i32, @intCast(from)) + r.win.x0, r.cov[from..x]);
                    var stop = x + 8;
                    while (stop + 8 <= end and @reduce(.Or, @as(Zeros, @bitCast(row[stop..][0..8].*))) == 0) stop += 8;
                    const c = level(sum, rule);
                    const till = @min(stop, w);
                    if (c != 0 and till > x) sink.run(dy, @as(i32, @intCast(x)) + r.win.x0, @as(i32, @intCast(till)) + r.win.x0, c);
                    x = stop;
                    from = x;
                    continue;
                }
                sum += row[x];
                row[x] = 0;
                r.cov[x] = level(sum, rule);
                x += 1;
            }
            const till = @min(x, w);
            if (till > from) sink.row(dy, @as(i32, @intCast(from)) + r.win.x0, r.cov[from..till]);
            // What lies right of the last edge is inside when the shape runs past the window.
            if (x < w) {
                const c = level(sum, rule);
                if (c != 0) sink.run(dy, @as(i32, @intCast(x)) + r.win.x0, r.win.x1, c);
            }
        }
        r.y_min = r.h;
        r.y_max = 0;
    }

    /// Forgets the shape without drawing it.
    pub fn discard(r: *Raster) void {
        var y = r.y_min;
        while (y < r.y_max) : (y += 1) {
            const i: usize = @intCast(y);
            const lo = r.lo[i];
            const hi = @min(r.hi[i], r.w + 2);
            if (lo < hi) @memset(r.acc[i * r.stride ..][@intCast(lo)..@intCast(hi)], 0);
        }
        r.y_min = r.h;
        r.y_max = 0;
    }
};

/// Collects coverage into a byte map, for tests and masks.
pub const MapSink = struct {
    map: []u8,
    box: IRect,

    pub fn run(s: *MapSink, y: i32, x0: i32, x1: i32, c: u8) void {
        const w = s.box.width();
        const base = @as(usize, @intCast(y - s.box.y0)) * w;
        @memset(s.map[base + @as(usize, @intCast(x0 - s.box.x0)) .. base + @as(usize, @intCast(x1 - s.box.x0))], c);
    }

    pub fn row(s: *MapSink, y: i32, x: i32, levels: []const u8) void {
        const w = s.box.width();
        const base = @as(usize, @intCast(y - s.box.y0)) * w + @as(usize, @intCast(x - s.box.x0));
        @memcpy(s.map[base .. base + levels.len], levels);
    }
};

fn poly(r: *Raster, pts: []const [2]f64) void {
    for (pts, 0..) |p, i| {
        const q = pts[(i + 1) % pts.len];
        r.line(p[0], p[1], q[0], q[1]);
    }
}

fn drawn(r: *Raster, box: IRect, rule: Rule, map: []u8) void {
    @memset(map, 0);
    var sink = MapSink{ .map = map, .box = box };
    r.sweep(rule, &sink);
}

test "a box with edges between pixels" {
    var r = Raster.init(std.testing.allocator);
    defer r.deinit();
    const box = IRect{ .x0 = 0, .y0 = 0, .x1 = 6, .y1 = 4 };
    try r.begin(box);
    poly(&r, &.{ .{ 1.5, 1 }, .{ 4.25, 1 }, .{ 4.25, 3.5 }, .{ 1.5, 3.5 } });
    var map: [24]u8 = undefined;
    drawn(&r, box, .nonzero, &map);
    try std.testing.expectEqualSlices(u8, &.{ 0, 0, 0, 0, 0, 0 }, map[0..6]);
    try std.testing.expectEqualSlices(u8, &.{ 0, 128, 255, 255, 64, 0 }, map[6..12]);
    try std.testing.expectEqualSlices(u8, &.{ 0, 64, 128, 128, 32, 0 }, map[18..24]);
    for (r.acc) |v| try std.testing.expect(v == 0);
}

test "a triangle covers half its box" {
    var r = Raster.init(std.testing.allocator);
    defer r.deinit();
    const box = IRect{ .x0 = 10, .y0 = 20, .x1 = 26, .y1 = 36 };
    try r.begin(box);
    poly(&r, &.{ .{ 10, 20 }, .{ 26, 36 }, .{ 10, 36 } });
    var map: [256]u8 = undefined;
    drawn(&r, box, .nonzero, &map);
    var total: u32 = 0;
    for (map) |v| total += v;
    try std.testing.expectApproxEqAbs(@as(f64, 128 * 255), @as(f64, @floatFromInt(total)), 64);
    try std.testing.expectEqual(@as(u8, 128), map[0]);
    try std.testing.expectEqual(@as(u8, 255), map[16 * 8]);
    try std.testing.expectEqual(@as(u8, 0), map[15]);
}

test "even-odd leaves a hole where nonzero does not" {
    var r = Raster.init(std.testing.allocator);
    defer r.deinit();
    const box = IRect{ .x0 = 0, .y0 = 0, .x1 = 40, .y1 = 12 };
    var map: [480]u8 = undefined;
    for ([_]Rule{ .nonzero, .even_odd }) |rule| {
        try r.begin(box);
        poly(&r, &.{ .{ 2, 2 }, .{ 38, 2 }, .{ 38, 10 }, .{ 2, 10 } });
        poly(&r, &.{ .{ 5, 4 }, .{ 30, 4 }, .{ 30, 8 }, .{ 5, 8 } });
        drawn(&r, box, rule, &map);
        try std.testing.expectEqual(@as(u8, 255), map[3 * 40 + 3]);
        try std.testing.expectEqual(@as(u8, if (rule == .nonzero) 255 else 0), map[5 * 40 + 20]);
        try std.testing.expectEqual(@as(u8, 255), map[5 * 40 + 34]);
        try std.testing.expectEqual(@as(u8, 0), map[5 * 40 + 39]);
    }
}

test "a shape larger than the window fills it" {
    var r = Raster.init(std.testing.allocator);
    defer r.deinit();
    const box = IRect{ .x0 = 5, .y0 = 5, .x1 = 30, .y1 = 9 };
    try r.begin(box);
    poly(&r, &.{ .{ -100, -50 }, .{ 200, -50 }, .{ 200, 80 }, .{ -100, 80 } });
    var map: [100]u8 = undefined;
    drawn(&r, box, .nonzero, &map);
    for (map) |v| try std.testing.expectEqual(@as(u8, 255), v);
    try r.begin(box);
    poly(&r, &.{ .{ 17.5, -50 }, .{ 200, -50 }, .{ 200, 80 }, .{ 17.5, 80 } });
    drawn(&r, box, .nonzero, &map);
    try std.testing.expectEqualSlices(u8, &.{ 0, 0, 128, 255, 255 }, map[10..15]);
    try std.testing.expectEqual(@as(u8, 255), map[24]);
    try r.begin(box);
    poly(&r, &.{ .{ -20, 0 }, .{ 12, 7 }, .{ -20, 14 } });
    drawn(&r, box, .nonzero, &map);
    try std.testing.expectEqual(@as(u8, 255), map[25 * 2]);
    try std.testing.expectEqual(@as(u8, 0), map[25 * 2 + 8]);
}
