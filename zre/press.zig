//! What mupdf makes of colours on a page, or in a form, whose transparency group is in DeviceCMYK: it draws there in
//! four inks and turns the whole to red, green and blue at the end, so nothing keeps the colour it was given. Grey
//! goes to black ink alone, and comes back lighter than the black made of red, green and blue.
//! `press.bin` is sampled from mupdf's drawing of such a page: a grid of 17 steps each of red, green and blue
//! (blue outermost), then the 256 greys, three bytes each.
const std = @import("std");
const color = @import("color.zig");

const table = @embedFile("press.bin");
const steps = 17;
const greys = table[steps * steps * steps * 3 ..];

pub fn grey(g: u8) [3]u8 {
    return greys[@as(usize, g) * 3 ..][0..3].*;
}

/// Between the eight colours of the grid around it.
pub fn rgb(c: [3]u8) [3]u8 {
    var cell: [3]usize = undefined;
    var far: [3]u64 = undefined;
    for (c, 0..) |v, i| {
        const p = @as(usize, v) * (steps - 1);
        cell[i] = @min(p / 255, steps - 2);
        far[i] = p - cell[i] * 255;
    }
    var sum: [3]u64 = @splat(0);
    for (0..8) |corner| {
        const dr = corner & 1;
        const dg = (corner >> 1) & 1;
        const db = corner >> 2;
        const w = (if (dr == 1) far[0] else 255 - far[0]) * (if (dg == 1) far[1] else 255 - far[1]) * (if (db == 1) far[2] else 255 - far[2]);
        const at = (((cell[2] + db) * steps + cell[1] + dg) * steps + cell[0] + dr) * 3;
        for (&sum, 0..) |*s, k| s.* += w * table[at + k];
    }
    const whole = 255 * 255 * 255;
    return .{ @intCast((sum[0] + whole / 2) / whole), @intCast((sum[1] + whole / 2) / whole), @intCast((sum[2] + whole / 2) / whole) };
}

/// A colour by what it came down to when it was set; four inks are turned to colour the same way everywhere.
pub fn of(ground: color.Kind, c: [3]u8) [3]u8 {
    return switch (ground) {
        .gray => grey(c[0]),
        .rgb => rgb(c),
        else => c,
    };
}

/// Pixels of four bytes, the fourth kept.
pub fn pixels(ground: color.Kind, dst: []u8, src: []const u8) void {
    var last: u32 = 0;
    var made: [3]u8 = of(ground, .{ 0, 0, 0 });
    var i: usize = 0;
    while (i + 4 <= src.len) : (i += 4) {
        const word = @as(u32, @bitCast(src[i..][0..4].*)) & 0x00ff_ffff;
        if (word != last) {
            last = word;
            made = of(ground, src[i..][0..3].*);
        }
        dst[i..][0..3].* = made;
        dst[i + 3] = src[i + 3];
    }
}

test "the table holds what mupdf drew" {
    try std.testing.expectEqual(@as(usize, (steps * steps * steps + 256) * 3), table.len);
    try std.testing.expectEqual([3]u8{ 237, 30, 36 }, rgb(.{ 255, 0, 0 }));
    try std.testing.expectEqual([3]u8{ 59, 83, 164 }, rgb(.{ 0, 0, 255 }));
    try std.testing.expectEqual([3]u8{ 8, 7, 6 }, rgb(.{ 0, 0, 0 }));
    try std.testing.expectEqual([3]u8{ 255, 255, 255 }, rgb(.{ 255, 255, 255 }));
    try std.testing.expectEqual([3]u8{ 35, 31, 32 }, grey(0));
    try std.testing.expectEqual([3]u8{ 255, 255, 255 }, grey(255));
    // On the grid a colour is the grid's own; between two it lies between them.
    const at = rgb(.{ 255 * 3 / 16, 0, 0 });
    const lo = rgb(.{ 255 * 2 / 16, 0, 0 });
    const hi = rgb(.{ 255 * 4 / 16, 0, 0 });
    for (0..3) |k| try std.testing.expect(at[k] >= @min(lo[k], hi[k]) and at[k] <= @max(lo[k], hi[k]));
    try std.testing.expectEqual([3]u8{ 9, 200, 3 }, of(.cmyk, .{ 9, 200, 3 }));
    const src = [_]u8{ 255, 0, 0, 77, 255, 0, 0, 78, 0, 0, 0, 255 };
    var dst: [12]u8 = undefined;
    pixels(.rgb, &dst, &src);
    try std.testing.expectEqualSlices(u8, &.{ 237, 30, 36, 77, 237, 30, 36, 78, 8, 7, 6, 255 }, &dst);
    pixels(.gray, &dst, &src);
    try std.testing.expectEqualSlices(u8, &.{ 255, 255, 255, 77, 255, 255, 255, 78, 35, 31, 32, 255 }, &dst);
}
