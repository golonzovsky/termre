//! Pictures written out as PNG.
const std = @import("std");
const Allocator = std.mem.Allocator;
const flate = std.compress.flate;

fn chunk(out: *std.ArrayList(u8), a: Allocator, kind: *const [4]u8, data: []const u8) Allocator.Error!void {
    var word: [4]u8 = undefined;
    std.mem.writeInt(u32, &word, @intCast(data.len), .big);
    try out.appendSlice(a, &word);
    try out.appendSlice(a, kind);
    try out.appendSlice(a, data);
    var crc = std.hash.Crc32.init();
    crc.update(kind);
    crc.update(data);
    std.mem.writeInt(u32, &word, crc.final(), .big);
    try out.appendSlice(a, &word);
}

/// A PNG of `w` by `h` pixels from rows of three bytes each; the caller frees it.
pub fn encode(gpa: Allocator, rgb: []const u8, w: u32, h: u32) Allocator.Error![]u8 {
    const row = @as(usize, w) * 3;
    std.debug.assert(rgb.len >= row * h);
    var packed_rows: std.Io.Writer.Allocating = try .initCapacity(gpa, @max(64, rgb.len / 4));
    defer packed_rows.deinit();
    const window = try gpa.alloc(u8, flate.max_window_len);
    defer gpa.free(window);
    var c = flate.Compress.init(&packed_rows.writer, window, .zlib, .level_4) catch return error.OutOfMemory;
    for (0..h) |y| {
        c.writer.writeByte(0) catch return error.OutOfMemory;
        c.writer.writeAll(rgb[y * row ..][0..row]) catch return error.OutOfMemory;
    }
    c.finish() catch return error.OutOfMemory;

    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    try out.appendSlice(gpa, "\x89PNG\r\n\x1a\n");
    var head: [13]u8 = undefined;
    std.mem.writeInt(u32, head[0..4], w, .big);
    std.mem.writeInt(u32, head[4..8], h, .big);
    head[8..13].* = .{ 8, 2, 0, 0, 0 };
    try chunk(&out, gpa, "IHDR", &head);
    try chunk(&out, gpa, "IDAT", packed_rows.written());
    try chunk(&out, gpa, "IEND", "");
    return out.toOwnedSlice(gpa);
}

test "a picture comes back as it went in" {
    const gpa = std.testing.allocator;
    var rgb: [40 * 30 * 3]u8 = undefined;
    for (&rgb, 0..) |*v, i| v.* = @truncate((i / 3) * 7 + i % 3 * 50);
    const file = try encode(gpa, &rgb, 40, 30);
    defer gpa.free(file);
    try std.testing.expectEqualStrings("\x89PNG\r\n\x1a\n", file[0..8]);
    try std.testing.expectEqualStrings("IHDR", file[12..16]);
    try std.testing.expectEqualStrings("IDAT", file[37..41]);
    const len = std.mem.readInt(u32, file[33..37], .big);
    var in: std.Io.Reader = .fixed(file[41..][0..len]);
    var back: std.Io.Writer.Allocating = .init(gpa);
    defer back.deinit();
    var d = flate.Decompress.init(&in, .zlib, &.{});
    _ = try d.reader.streamRemaining(&back.writer);
    const rows = back.written();
    try std.testing.expectEqual(@as(usize, 30 * (1 + 40 * 3)), rows.len);
    for (0..30) |y| {
        try std.testing.expectEqual(@as(u8, 0), rows[y * 121]);
        try std.testing.expectEqualSlices(u8, rgb[y * 120 ..][0..120], rows[y * 121 + 1 ..][0..120]);
    }
    try std.testing.expectEqualStrings("IEND", file[file.len - 8 .. file.len - 4]);
}
