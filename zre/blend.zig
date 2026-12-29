//! Blend modes other than normal, a pixel at a time.
const std = @import("std");
const canvas = @import("canvas.zig");
const Pixel = canvas.Pixel;
const Blend = canvas.Blend;

fn lum(c: [3]f32) f32 {
    return 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
}

fn clipColor(c0: [3]f32) [3]f32 {
    var c = c0;
    const l = lum(c);
    const n = @min(c[0], @min(c[1], c[2]));
    const x = @max(c[0], @max(c[1], c[2]));
    if (n < 0) {
        for (&c) |*v| v.* = l + (v.* - l) * l / (l - n);
    }
    if (x > 1) {
        for (&c) |*v| v.* = l + (v.* - l) * (1 - l) / (x - l);
    }
    return c;
}

fn setLum(c: [3]f32, l: f32) [3]f32 {
    const d = l - lum(c);
    return clipColor(.{ c[0] + d, c[1] + d, c[2] + d });
}

fn sat(c: [3]f32) f32 {
    return @max(c[0], @max(c[1], c[2])) - @min(c[0], @min(c[1], c[2]));
}

fn setSat(c: [3]f32, s: f32) [3]f32 {
    var lo: usize = 0;
    var hi: usize = 0;
    for (1..3) |i| {
        if (c[i] < c[lo]) lo = i;
        if (c[i] >= c[hi]) hi = i;
    }
    if (hi == lo) return .{ 0, 0, 0 };
    const mid = 3 - lo - hi;
    var out: [3]f32 = .{ 0, 0, 0 };
    out[mid] = (c[mid] - c[lo]) * s / (c[hi] - c[lo]);
    out[hi] = s;
    return out;
}

fn channel(mode: Blend, b: f32, s: f32) f32 {
    return switch (mode) {
        .multiply => b * s,
        .screen => b + s - b * s,
        .overlay => channel(.hard_light, s, b),
        .darken => @min(b, s),
        .lighten => @max(b, s),
        .color_dodge => if (b == 0) 0 else if (s >= 1) 1 else @min(1, b / (1 - s)),
        .color_burn => if (b >= 1) 1 else if (s <= 0) 0 else 1 - @min(1, (1 - b) / s),
        .hard_light => if (s <= 0.5) b * 2 * s else b + (2 * s - 1) - b * (2 * s - 1),
        .soft_light => blk: {
            if (s <= 0.5) break :blk b - (1 - 2 * s) * b * (1 - b);
            const d = if (b <= 0.25) ((16 * b - 12) * b + 4) * b else @sqrt(b);
            break :blk b + (2 * s - 1) * (d - b);
        },
        .difference => @abs(b - s),
        .exclusion => b + s - 2 * b * s,
        else => s,
    };
}

/// The colour of source over backdrop under `mode`, for colours without alpha.
pub fn mixed(mode: Blend, b: [3]f32, s: [3]f32) [3]f32 {
    return switch (mode) {
        .hue => setLum(setSat(s, sat(b)), lum(b)),
        .saturation => setLum(setSat(b, sat(s)), lum(b)),
        .color => setLum(s, lum(b)),
        .luminosity => setLum(b, lum(s)),
        else => .{ channel(mode, b[0], s[0]), channel(mode, b[1], s[1]), channel(mode, b[2], s[2]) },
    };
}

fn one(d: Pixel, s: Pixel, a: u32, mode: Blend) Pixel {
    const sa = @as(f32, @floatFromInt(s >> 24)) * @as(f32, @floatFromInt(a)) / (255.0 * 256.0);
    if (sa <= 0) return d;
    const da = @as(f32, @floatFromInt(d >> 24)) / 255.0;
    var sc: [3]f32 = undefined;
    var dc: [3]f32 = undefined;
    const s_alpha: f32 = @floatFromInt(@max(s >> 24, 1));
    const d_alpha: f32 = @floatFromInt(@max(d >> 24, 1));
    inline for (0..3) |k| {
        sc[k] = @min(1, @as(f32, @floatFromInt((s >> (8 * k)) & 255)) / s_alpha);
        dc[k] = @min(1, @as(f32, @floatFromInt((d >> (8 * k)) & 255)) / d_alpha);
    }
    const m = mixed(mode, dc, sc);
    const ra = sa + da - sa * da;
    var out: Pixel = @as(Pixel, @intFromFloat(@min(255, ra * 255 + 0.5))) << 24;
    inline for (0..3) |k| {
        // Premultiplied: backdrop alone, source alone, and the part where both are.
        const v = (1 - sa) * da * dc[k] + (1 - da) * sa * sc[k] + sa * da * m[k];
        out |= @as(Pixel, @intFromFloat(std.math.clamp(v * 255 + 0.5, 0, 255))) << (8 * k);
    }
    return out;
}

pub fn row(dst: []Pixel, src: []const Pixel, cov: []const u8, alpha: u32, mode: Blend) void {
    for (dst, src, cov) |*d, s, c| {
        if (c == 0) continue;
        d.* = one(d.*, s, (canvas.expand(c) * alpha) >> 8, mode);
    }
}

test "multiply and screen" {
    var d = [_]Pixel{canvas.rgb(128, 255, 0)};
    row(&d, &.{canvas.rgb(128, 128, 128)}, &.{255}, 256, .multiply);
    try std.testing.expectEqual(canvas.rgb(64, 128, 0), d[0]);
    d[0] = canvas.rgb(128, 255, 0);
    row(&d, &.{canvas.rgb(128, 128, 128)}, &.{255}, 256, .screen);
    try std.testing.expectEqual(canvas.rgb(192, 255, 128), d[0]);
    d[0] = canvas.rgb(10, 20, 30);
    row(&d, &.{canvas.rgb(128, 128, 128)}, &.{0}, 256, .multiply);
    try std.testing.expectEqual(canvas.rgb(10, 20, 30), d[0]);
}
