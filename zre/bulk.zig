//! Large buffers without the marker bytes a safe build writes over every block as it is made and as it is freed:
//! a picture's worth of them costs as much as drawing it.
const std = @import("std");
const Allocator = std.mem.Allocator;
const Alignment = std.mem.Alignment;

pub fn alloc(gpa: Allocator, comptime T: type, n: usize) Allocator.Error![]T {
    if (n == 0) return &.{};
    const bytes = std.math.mul(usize, n, @sizeOf(T)) catch return error.OutOfMemory;
    const p = gpa.rawAlloc(bytes, .of(T), @returnAddress()) orelse return error.OutOfMemory;
    return @as([*]T, @ptrCast(@alignCast(p)))[0..n];
}

pub fn free(gpa: Allocator, buf: anytype) void {
    const T = @typeInfo(@TypeOf(buf)).pointer.child;
    if (buf.len == 0) return;
    const p: [*]u8 = @ptrCast(@constCast(buf.ptr));
    gpa.rawFree(p[0 .. buf.len * @sizeOf(T)], .of(T), @returnAddress());
}

extern "c" fn malloc_trim(pad: usize) c_int;

/// Hands what has been freed back to the system. glibc keeps it until the topmost block of its heap goes too, and
/// one small block left there holds a book's worth; other C libraries need no telling.
pub fn giveBack() void {
    const builtin = @import("builtin");
    if (comptime builtin.link_libc and builtin.os.tag == .linux and builtin.abi.isGnu()) _ = malloc_trim(0);
}

test "what is made can be freed either way" {
    const gpa = std.testing.allocator;
    const a = try alloc(gpa, u32, 100);
    a[99] = 7;
    free(gpa, a);
    const b = try alloc(gpa, u8, 33);
    b[32] = 1;
    gpa.free(b);
    const c = try gpa.alloc(u8, 33);
    free(gpa, @as([]const u8, c));
    try std.testing.expectEqual(@as(usize, 0), (try alloc(gpa, u8, 0)).len);
}
