const std = @import("std");

const Self = @This();

pub const frame_ns: i64 = 7 * std.time.ns_per_ms;
const omega: f32 = 60.0;

// Critically damped spring on the distance left: a held key settles at a steady speed.
left: f32 = 0,
velocity: f32 = 0,
owed: i32 = 0,
last_ns: i64 = 0,

pub fn active(self: *const Self) bool {
    return self.owed != 0 or self.left != 0;
}

pub fn push(self: *Self, px: i32, now_ns: i64) void {
    if (!self.active()) self.last_ns = now_ns - frame_ns;
    self.left += @floatFromInt(px);
    self.owed += px;
}

pub fn step(self: *Self, now_ns: i64) i32 {
    const dt = @as(f32, @floatFromInt(@max(0, now_ns - self.last_ns))) / std.time.ns_per_s;
    self.last_ns = now_ns;
    const c = self.velocity + omega * self.left;
    const decay = @exp(-omega * dt);
    self.left = (self.left + c * dt) * decay;
    self.velocity = (self.velocity - c * omega * dt) * decay;
    if (@abs(self.left) < 0.5) {
        const px = self.owed;
        self.* = .{};
        return px;
    }
    const keep: i32 = @intFromFloat(@round(self.left));
    defer self.owed = keep;
    return self.owed - keep;
}

test "every pushed pixel is scrolled, without overshoot" {
    var anim: Self = .{};
    var now: i64 = 1_000_000_000;
    var moved: i32 = 0;
    var frames: usize = 0;
    anim.push(100, now);
    while (anim.active()) : (frames += 1) {
        if (frames == 3) anim.push(100, now);
        const px = anim.step(now);
        try std.testing.expect(px >= 0);
        moved += px;
        now += frame_ns;
    }
    try std.testing.expectEqual(@as(i32, 200), moved);
    try std.testing.expect(frames < 40);
}

test "a late frame lands on the target" {
    var anim: Self = .{};
    anim.push(-100, 0);
    try std.testing.expectEqual(@as(i32, -100), anim.step(std.time.ns_per_s));
    try std.testing.expect(!anim.active());
}
