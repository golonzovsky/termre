//! Pixels: surfaces of premultiplied RGBA, the ways of putting colour on them, clips and layers.
const std = @import("std");
const builtin = @import("builtin");
const geom = @import("geom.zig");
const raster = @import("raster.zig");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");
const IRect = geom.IRect;
const Raster = raster.Raster;

/// Whether this CPU moves bytes about within a vector in one step; without that, shuffles are done a byte at a time.
const byte_shuffle = switch (builtin.cpu.arch) {
    .x86_64 => std.Target.x86.featureSetHas(builtin.cpu.features, .ssse3),
    else => true,
};

/// A pixel is red in the lowest byte, then green, blue and alpha, with colour already multiplied by alpha.
pub const Pixel = u32;

pub inline fn rgb(r: u32, g: u32, b: u32) Pixel {
    return r | g << 8 | b << 16 | 0xff00_0000;
}

/// 0..255 to 0..256, so that a shift can stand in for a division by 255.
pub inline fn expand(a: u32) u32 {
    return a + (a >> 7);
}

const Lanes = @Vector(16, u16);
const Bytes = @Vector(16, u8);
const each_pixel = [16]i32{ 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3 };
const alpha_of = [16]i32{ 3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15 };

inline fn mix1(d: Pixel, s: Pixel, a: u32) Pixel {
    const na = 256 - a;
    const rb = (((s & 0x00ff00ff) * a + (d & 0x00ff00ff) * na) >> 8) & 0x00ff00ff;
    const ga = (((s >> 8) & 0x00ff00ff) * a + ((d >> 8) & 0x00ff00ff) * na) & 0xff00ff00;
    return rb | ga;
}

/// One colour at one strength over a stretch. `s` has full alpha; `a` is 0..256.
pub fn tint(dst: []Pixel, s: Pixel, a: u32) void {
    if (a >= 256) return @memset(dst, s);
    if (a == 0) return;
    const sv: Lanes = @as(Bytes, @bitCast([4]Pixel{ s, s, s, s }));
    const add = sv * @as(Lanes, @splat(@intCast(a)));
    const keep: Lanes = @splat(@intCast(256 - a));
    var i: usize = 0;
    while (i + 4 <= dst.len) : (i += 4) {
        const d: Lanes = @as(Bytes, @bitCast(dst[i..][0..4].*));
        dst[i..][0..4].* = @bitCast(@as(Bytes, @truncate((add + d * keep) >> @splat(8))));
    }
    while (i < dst.len) : (i += 1) dst[i] = mix1(dst[i], s, a);
}

/// One colour through a row of coverage. `alpha` is 0..256.
pub fn tintRow(dst: []Pixel, s: Pixel, cov: []const u8, alpha: u32) void {
    const sv: Lanes = @as(Bytes, @bitCast([4]Pixel{ s, s, s, s }));
    var i: usize = 0;
    if (alpha >= 256) {
        while (i + 4 <= dst.len) : (i += 4) {
            const word: u32 = @bitCast(cov[i..][0..4].*);
            if (word == 0) continue;
            if (word == 0xffff_ffff) {
                dst[i..][0..4].* = .{ s, s, s, s };
                continue;
            }
            const c: @Vector(4, u16) = @as(@Vector(4, u8), cov[i..][0..4].*);
            const a4 = c + (c >> @splat(7));
            const a: Lanes = @shuffle(u16, a4, undefined, each_pixel);
            const d: Lanes = @as(Bytes, @bitCast(dst[i..][0..4].*));
            dst[i..][0..4].* = @bitCast(@as(Bytes, @truncate((sv * a + d * (@as(Lanes, @splat(256)) - a)) >> @splat(8))));
        }
        while (i < dst.len) : (i += 1) {
            if (cov[i] != 0) dst[i] = mix1(dst[i], s, expand(cov[i]));
        }
        return;
    }
    const al: @Vector(4, u16) = @splat(@intCast(alpha));
    while (i + 4 <= dst.len) : (i += 4) {
        const word: u32 = @bitCast(cov[i..][0..4].*);
        if (word == 0) continue;
        const c: @Vector(4, u16) = @as(@Vector(4, u8), cov[i..][0..4].*);
        const a4 = ((c + (c >> @splat(7))) * al) >> @splat(8);
        const a: Lanes = @shuffle(u16, a4, undefined, each_pixel);
        const d: Lanes = @as(Bytes, @bitCast(dst[i..][0..4].*));
        dst[i..][0..4].* = @bitCast(@as(Bytes, @truncate((sv * a + d * (@as(Lanes, @splat(256)) - a)) >> @splat(8))));
    }
    while (i < dst.len) : (i += 1) {
        if (cov[i] != 0) dst[i] = mix1(dst[i], s, (expand(cov[i]) * alpha) >> 8);
    }
}

inline fn over1(d: Pixel, s: Pixel, a: u32) Pixel {
    // Rounded up, so that what the source adds and what is kept of the backdrop never pass a whole.
    const na = 256 - (((s >> 24) * a + 255) >> 8);
    const rb = (((s & 0x00ff00ff) * a + (d & 0x00ff00ff) * na) >> 8) & 0x00ff00ff;
    const ga = (((s >> 8) & 0x00ff00ff) * a + ((d >> 8) & 0x00ff00ff) * na) & 0xff00ff00;
    return rb | ga;
}

/// Pixels over pixels at one strength, 0..256.
pub fn over(dst: []Pixel, src: []const Pixel, a: u32) void {
    if (a == 0) return;
    var i: usize = 0;
    if (a >= 256) {
        while (i + 4 <= dst.len) : (i += 4) {
            const sb: Bytes = @bitCast(src[i..][0..4].*);
            const alphas: @Vector(4, u8) = @shuffle(u8, sb, undefined, [4]i32{ 3, 7, 11, 15 });
            const word: u32 = @bitCast(alphas);
            if (word == 0xffff_ffff) {
                dst[i..][0..4].* = src[i..][0..4].*;
                continue;
            }
            if (word == 0) continue;
            const s: Lanes = sb;
            const sa: Lanes = @shuffle(u8, sb, undefined, alpha_of);
            const d: Lanes = @as(Bytes, @bitCast(dst[i..][0..4].*));
            dst[i..][0..4].* = @bitCast(@as(Bytes, @truncate((s * @as(Lanes, @splat(256)) + d * (@as(Lanes, @splat(256)) - sa)) >> @splat(8))));
        }
        while (i < dst.len) : (i += 1) dst[i] = over1(dst[i], src[i], 256);
        return;
    }
    const av: Lanes = @splat(@intCast(a));
    while (i + 4 <= dst.len) : (i += 4) {
        const sb: Bytes = @bitCast(src[i..][0..4].*);
        const s: Lanes = sb;
        const sa: Lanes = @shuffle(u8, sb, undefined, alpha_of);
        const keep = @as(Lanes, @splat(256)) - ((sa * av + @as(Lanes, @splat(255))) >> @splat(8));
        const d: Lanes = @as(Bytes, @bitCast(dst[i..][0..4].*));
        dst[i..][0..4].* = @bitCast(@as(Bytes, @truncate((s * av + d * keep) >> @splat(8))));
    }
    while (i < dst.len) : (i += 1) dst[i] = over1(dst[i], src[i], a);
}

/// Pixels over pixels through a row of coverage.
pub fn overRow(dst: []Pixel, src: []const Pixel, cov: []const u8, alpha: u32) void {
    for (dst, src, cov) |*d, s, c| {
        if (c == 0) continue;
        const a = (expand(c) * alpha) >> 8;
        d.* = if (a >= 256 and s >> 24 == 255) s else over1(d.*, s, a);
    }
}

pub const Surface = struct {
    px: []Pixel,
    box: IRect,
    stride: usize,

    pub fn init(gpa: Allocator, box: IRect, fill_with: Pixel) Allocator.Error!Surface {
        const px = try bulk.alloc(gpa, Pixel, box.width() * box.height());
        // White and clear are one byte over and over, which is filled faster than words are.
        const byte: u8 = @truncate(fill_with);
        if (fill_with == @as(Pixel, byte) * 0x0101_0101) @memset(std.mem.sliceAsBytes(px), byte) else @memset(px, fill_with);
        return .{ .px = px, .box = box, .stride = box.width() };
    }

    pub fn deinit(s: *Surface, gpa: Allocator) void {
        bulk.free(gpa, s.px);
        s.px = &.{};
    }

    pub inline fn span(s: *const Surface, y: i32, x0: i32, x1: i32) []Pixel {
        const base = @as(usize, @intCast(y - s.box.y0)) * s.stride;
        return s.px[base + @as(usize, @intCast(x0 - s.box.x0)) .. base + @as(usize, @intCast(x1 - s.box.x0))];
    }

    /// Writes the pixels of `want` as RGB bytes, white where the surface does not reach.
    pub fn packRgb(s: *const Surface, want: IRect, out: []u8) void {
        const w = want.width();
        var y = want.y0;
        var o: usize = 0;
        while (y < want.y1) : (y += 1) {
            const line = out[o .. o + w * 3];
            o += w * 3;
            const inside = want.meet(s.box);
            if (y < s.box.y0 or y >= s.box.y1 or inside.isEmpty()) {
                @memset(line, 255);
                continue;
            }
            const lead: usize = @intCast(inside.x0 - want.x0);
            const px = s.span(y, inside.x0, inside.x1);
            @memset(line[0 .. lead * 3], 255);
            @memset(line[(lead + px.len) * 3 ..], 255);
            var q = line[lead * 3 ..];
            var i: usize = 0;
            if (comptime byte_shuffle) {
                // Four pixels are twelve bytes; the store of sixteen is cut back by the next one.
                while (i + 8 <= px.len) : (i += 4) {
                    const b: Bytes = @bitCast(px[i..][0..4].*);
                    const packed_: Bytes = @shuffle(u8, b, undefined, [16]i32{ 0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 0, 0, 0, 0 });
                    q[i * 3 ..][0..16].* = packed_;
                }
            } else if (comptime builtin.cpu.arch.endian() == .little) {
                if (px.len >= 5 and q.len >= px.len * 3) {
                    // Four pixels are two words of 64 bits; in each, the second pixel moves down a byte to meet the
                    // first, which makes six bytes. Each store of eight is cut back by the next, and the last
                    // pixels are left to the loop below, so every store ends inside the row.
                    const Pair = @Vector(2, u64);
                    const groups = (px.len - 1) / 4;
                    var from = px.ptr;
                    var to = q.ptr;
                    const end = from + groups * 4;
                    while (from != end) {
                        const v = @as(*align(1) const Pair, @ptrCast(from)).*;
                        const six = (v & @as(Pair, @splat(0x0000_0000_00ff_ffff))) | ((v >> @splat(8)) & @as(Pair, @splat(0x0000_ffff_ff00_0000)));
                        @as(*align(1) u64, @ptrCast(to)).* = six[0];
                        @as(*align(1) u64, @ptrCast(to + 6)).* = six[1];
                        from += 4;
                        to += 12;
                    }
                    i = groups * 4;
                }
            }
            while (i < px.len) : (i += 1) {
                const v = px[i];
                q[i * 3] = @truncate(v);
                q[i * 3 + 1] = @truncate(v >> 8);
                q[i * 3 + 2] = @truncate(v >> 16);
            }
        }
    }
};

pub const Mask = struct {
    data: []u8,
    box: IRect,

    pub inline fn span(m: *const Mask, y: i32, x0: i32, x1: i32) []u8 {
        const w = m.box.width();
        const base = @as(usize, @intCast(y - m.box.y0)) * w;
        return m.data[base + @as(usize, @intCast(x0 - m.box.x0)) .. base + @as(usize, @intCast(x1 - m.box.x0))];
    }
};

pub const Clip = struct {
    box: IRect,
    /// Coverage inside `box`; none means all of the box is inside. Its own box contains `box`.
    mask: ?*const Mask = null,
};

/// What gives each pixel its colour when it is not one colour: `fetch` fills `out` with the pixels of row `y`
/// from `x` on.
pub const Shader = struct {
    ctx: *anyopaque,
    fetch: *const fn (ctx: *anyopaque, y: i32, x: i32, out: []Pixel) void,
    /// Every pixel it gives has full alpha, so at full strength they can be set straight down.
    solid: bool = false,
};

pub const Blend = enum(u8) {
    normal,
    multiply,
    screen,
    overlay,
    darken,
    lighten,
    color_dodge,
    color_burn,
    hard_light,
    soft_light,
    difference,
    exclusion,
    hue,
    saturation,
    color,
    luminosity,
};

pub const Paint = struct {
    /// With full alpha.
    color: Pixel = 0xff00_0000,
    /// 0..256.
    alpha: u32 = 256,
    shader: ?Shader = null,
    blend: Blend = .normal,
};

fn thin(tmp: []u8, cov: []const u8, m: []const u8) void {
    for (tmp, cov, m) |*t, c, k| t.* = @intCast((@as(u32, c) * expand(k)) >> 8);
}

fn thinRun(tmp: []u8, c: u8, m: []const u8) void {
    const e = expand(c);
    for (tmp, m) |*t, k| t.* = @intCast((@as(u32, k) * e) >> 8);
}

const blending = @import("blend.zig");

/// Takes coverage from the rasteriser and paints.
const Painter = struct {
    surf: *const Surface,
    paint: Paint,
    mask: ?*const Mask,
    cov: []u8,
    px: []Pixel,

    pub fn run(p: *Painter, y: i32, x0: i32, x1: i32, c: u8) void {
        const dst = p.surf.span(y, x0, x1);
        if (p.mask) |m| {
            const tmp = p.cov[0..dst.len];
            thinRun(tmp, c, m.span(y, x0, x1));
            return p.put(dst, y, x0, tmp);
        }
        if (p.paint.shader == null and p.paint.blend == .normal) return tint(dst, p.paint.color, (expand(c) * p.paint.alpha) >> 8);
        const a = (expand(c) * p.paint.alpha) >> 8;
        if (p.paint.blend == .normal) {
            const sh = p.paint.shader.?;
            if (a >= 256 and sh.solid) return sh.fetch(sh.ctx, y, x0, dst);
            const src = p.px[0..dst.len];
            sh.fetch(sh.ctx, y, x0, src);
            return over(dst, src, a);
        }
        const tmp = p.cov[0..dst.len];
        @memset(tmp, c);
        p.put(dst, y, x0, tmp);
    }

    pub fn row(p: *Painter, y: i32, x: i32, cov: []const u8) void {
        const x1 = x + @as(i32, @intCast(cov.len));
        const dst = p.surf.span(y, x, x1);
        if (p.mask) |m| {
            const tmp = p.cov[0..dst.len];
            thin(tmp, cov, m.span(y, x, x1));
            return p.put(dst, y, x, tmp);
        }
        p.put(dst, y, x, cov);
    }

    fn put(p: *Painter, dst: []Pixel, y: i32, x: i32, cov: []const u8) void {
        if (p.paint.blend != .normal) {
            const src = p.px[0..dst.len];
            if (p.paint.shader) |sh| sh.fetch(sh.ctx, y, x, src) else @memset(src, p.paint.color);
            return blending.row(dst, src, cov, p.paint.alpha, p.paint.blend);
        }
        if (p.paint.shader) |sh| {
            const src = p.px[0..dst.len];
            sh.fetch(sh.ctx, y, x, src);
            return overRow(dst, src, cov, p.paint.alpha);
        }
        tintRow(dst, p.paint.color, cov, p.paint.alpha);
    }
};

/// Takes coverage from the rasteriser into a mask, through the mask before it.
const Masker = struct {
    out: *Mask,
    under: ?*const Mask,

    pub fn run(k: *Masker, y: i32, x0: i32, x1: i32, c: u8) void {
        const dst = k.out.span(y, x0, x1);
        if (k.under) |m| thinRun(dst, c, m.span(y, x0, x1)) else @memset(dst, c);
    }

    pub fn row(k: *Masker, y: i32, x: i32, cov: []const u8) void {
        const x1 = x + @as(i32, @intCast(cov.len));
        const dst = k.out.span(y, x, x1);
        if (k.under) |m| thin(dst, cov, m.span(y, x, x1)) else @memcpy(dst, cov);
    }
};

pub const Canvas = struct {
    gpa: Allocator,
    ras: Raster,
    surf: *Surface,
    cov: []u8 = &.{},
    px: []Pixel = &.{},
    /// Masks live until the save that made them is undone.
    masks: std.ArrayList(*Mask) = .empty,

    pub fn init(gpa: Allocator, surf: *Surface) Canvas {
        return .{ .gpa = gpa, .ras = Raster.init(gpa), .surf = surf };
    }

    pub fn deinit(c: *Canvas) void {
        c.dropMasks(0);
        c.masks.deinit(c.gpa);
        c.ras.deinit();
        c.gpa.free(c.cov);
        c.gpa.free(c.px);
    }

    pub fn room(c: *Canvas, n: usize) Allocator.Error!void {
        if (n > c.cov.len) {
            c.gpa.free(c.cov);
            c.cov = &.{};
            c.cov = try c.gpa.alloc(u8, n + n / 4 + 64);
        }
        if (n > c.px.len) {
            c.gpa.free(c.px);
            c.px = &.{};
            c.px = try c.gpa.alloc(Pixel, n + n / 4 + 64);
        }
    }

    pub fn maskMark(c: *const Canvas) usize {
        return c.masks.items.len;
    }

    pub fn dropMasks(c: *Canvas, mark: usize) void {
        while (c.masks.items.len > mark) {
            const m = c.masks.pop().?;
            c.gpa.free(m.data);
            c.gpa.destroy(m);
        }
    }

    pub fn newMask(c: *Canvas, box: IRect) Allocator.Error!*Mask {
        const m = try c.gpa.create(Mask);
        errdefer c.gpa.destroy(m);
        m.* = .{ .data = try c.gpa.alloc(u8, box.width() * box.height()), .box = box };
        errdefer c.gpa.free(m.data);
        @memset(m.data, 0);
        try c.masks.append(c.gpa, m);
        return m;
    }

    /// Starts a shape; edges go to `c.ras`. False when nothing of `bounds` can show.
    pub fn begin(c: *Canvas, clip: Clip, bounds: geom.Rect) Allocator.Error!bool {
        const win = clip.box.meet(c.surf.box).meet(bounds.cover());
        if (win.isEmpty()) return false;
        try c.ras.begin(win);
        try c.room(win.width() + 2);
        return true;
    }

    /// Paints the shape begun with `begin`.
    pub fn fill(c: *Canvas, clip: Clip, rule: raster.Rule, paint: Paint) void {
        var p = Painter{ .surf = c.surf, .paint = paint, .mask = clip.mask, .cov = c.cov, .px = c.px };
        c.ras.sweep(rule, &p);
    }

    /// Paints a box of whole pixels.
    pub fn fillBox(c: *Canvas, clip: Clip, box: IRect, paint: Paint) Allocator.Error!void {
        const b = box.meet(clip.box).meet(c.surf.box);
        if (b.isEmpty()) return;
        try c.room(b.width() + 2);
        var p = Painter{ .surf = c.surf, .paint = paint, .mask = clip.mask, .cov = c.cov, .px = c.px };
        var y = b.y0;
        while (y < b.y1) : (y += 1) p.run(y, b.x0, b.x1, 255);
    }

    /// Paints through a map of coverage whose top left is at `x`, `y`.
    pub fn stamp(c: *Canvas, clip: Clip, x: i32, y: i32, w: usize, h: usize, map: []const u8, paint: Paint) Allocator.Error!void {
        const full = IRect{ .x0 = x, .y0 = y, .x1 = x + @as(i32, @intCast(w)), .y1 = y + @as(i32, @intCast(h)) };
        const b = full.meet(clip.box).meet(c.surf.box);
        if (b.isEmpty()) return;
        const skip: usize = @intCast(b.x0 - x);
        if (clip.mask == null and paint.shader == null and paint.blend == .normal) {
            // One colour through the map and nothing else in the way, as every letter is: straight to the rows.
            const wide = b.width();
            var to = @as(usize, @intCast(b.y0 - c.surf.box.y0)) * c.surf.stride + @as(usize, @intCast(b.x0 - c.surf.box.x0));
            var from = @as(usize, @intCast(b.y0 - y)) * w + skip;
            for (0..b.height()) |_| {
                tintRow(c.surf.px[to..][0..wide], paint.color, map[from..][0..wide], paint.alpha);
                to += c.surf.stride;
                from += w;
            }
            return;
        }
        try c.room(b.width() + 2);
        var p = Painter{ .surf = c.surf, .paint = paint, .mask = clip.mask, .cov = c.cov, .px = c.px };
        var yy = b.y0;
        while (yy < b.y1) : (yy += 1) {
            const base = @as(usize, @intCast(yy - y)) * w + skip;
            p.row(yy, b.x0, map[base .. base + b.width()]);
        }
    }

    /// The clip cut down to the shape begun with `begin`. With `begin` false the result should be `nothing`.
    pub fn clipTo(c: *Canvas, clip: Clip, rule: raster.Rule) Allocator.Error!Clip {
        const box = c.ras.win;
        const m = try c.newMask(box);
        var k = Masker{ .out = m, .under = clip.mask };
        c.ras.sweep(rule, &k);
        return .{ .box = box, .mask = m };
    }

    pub const nothing: Clip = .{ .box = .{ .x0 = 0, .y0 = 0, .x1 = 0, .y1 = 0 } };
};

test "tint and over" {
    var d: [9]Pixel = @splat(rgb(255, 255, 255));
    tint(&d, rgb(0, 0, 0), 128);
    for (d) |v| try std.testing.expectEqual(rgb(127, 127, 127), v);
    var e: [9]Pixel = @splat(rgb(255, 255, 255));
    const cov = [_]u8{ 0, 255, 128, 64, 0, 255, 255, 255, 255 };
    tintRow(&e, rgb(255, 0, 0), &cov, 256);
    try std.testing.expectEqual(rgb(255, 255, 255), e[0]);
    try std.testing.expectEqual(rgb(255, 0, 0), e[1]);
    try std.testing.expectEqual(rgb(255, 126, 126), e[2]);
    try std.testing.expectEqual(rgb(255, 191, 191), e[3]);
    try std.testing.expectEqual(rgb(255, 0, 0), e[8]);
    var f: [5]Pixel = @splat(rgb(0, 0, 255));
    // Half red, premultiplied, over blue.
    const half: [5]Pixel = @splat(128 | 128 << 24);
    over(&f, &half, 256);
    for (f) |v| try std.testing.expectEqual(@as(Pixel, 128 | 127 << 16 | 255 << 24), v);
    var g: [9]Pixel = @splat(rgb(0, 0, 255));
    const whole: [9]Pixel = .{ rgb(9, 8, 7), rgb(9, 8, 7), 0, rgb(9, 8, 7), rgb(1, 2, 3), 0, 0, 0, rgb(4, 4, 4) };
    over(&g, &whole, 256);
    try std.testing.expectEqual(rgb(9, 8, 7), g[1]);
    try std.testing.expectEqual(rgb(0, 0, 255), g[2]);
    try std.testing.expectEqual(rgb(1, 2, 3), g[4]);
    try std.testing.expectEqual(rgb(0, 0, 255), g[6]);
    try std.testing.expectEqual(rgb(4, 4, 4), g[8]);
    over(&g, &whole, 128);
    try std.testing.expectEqual(rgb(9, 8, 7), g[1]);
    try std.testing.expectEqual(rgb(0, 0, 255), g[2]);
    // No strength and no opacity of a white source may push a white backdrop past white.
    for (1..256) |alpha| {
        for (1..257) |strength| {
            const v: Pixel = @intCast(alpha);
            const src: [5]Pixel = @splat(v | v << 8 | v << 16 | v << 24);
            var dst: [5]Pixel = @splat(rgb(255, 255, 255));
            over(&dst, &src, @intCast(strength));
            var part: [5]u8 = @splat(@intCast(strength - 1));
            var dst2: [5]Pixel = @splat(rgb(255, 255, 255));
            overRow(&dst2, &src, &part, 256);
            part = @splat(255);
            overRow(&dst2, &src, &part, @intCast(strength));
            for (dst) |p| try std.testing.expect(p >> 24 >= 254 and p & 255 >= 254 and (p >> 8) & 255 >= 254);
            for (dst2) |p| try std.testing.expect(p >> 24 >= 253 and p & 255 >= 253 and (p >> 8) & 255 >= 253);
        }
    }
}

test "pack" {
    const gpa = std.testing.allocator;
    var s = try Surface.init(gpa, .{ .x0 = 0, .y0 = 0, .x1 = 11, .y1 = 2 }, rgb(1, 2, 3));
    defer s.deinit(gpa);
    s.px[10] = rgb(7, 8, 9);
    var out: [13 * 2 * 3]u8 = undefined;
    s.packRgb(.{ .x0 = -1, .y0 = 0, .x1 = 12, .y1 = 2 }, &out);
    try std.testing.expectEqualSlices(u8, &.{ 255, 255, 255, 1, 2, 3 }, out[0..6]);
    try std.testing.expectEqualSlices(u8, &.{ 1, 2, 3, 7, 8, 9, 255, 255, 255, 255, 255, 255, 1, 2, 3 }, out[30..45]);
    // Every width, so that the paired and the single stores each meet the end of a row.
    for (1..40) |w| {
        var t = try Surface.init(gpa, .{ .x0 = 0, .y0 = 0, .x1 = @intCast(w), .y1 = 3 }, 0);
        defer t.deinit(gpa);
        for (t.px, 0..) |*p, i| p.* = @truncate(i *% 0x9e3779b1 +% 0x12345);
        const got = try gpa.alloc(u8, w * 3 * 3 + 2);
        defer gpa.free(got);
        @memset(got, 0xee);
        t.packRgb(t.box, got[0 .. w * 9]);
        for (t.px, 0..) |p, i| {
            try std.testing.expectEqual(@as(u8, @truncate(p)), got[i * 3]);
            try std.testing.expectEqual(@as(u8, @truncate(p >> 8)), got[i * 3 + 1]);
            try std.testing.expectEqual(@as(u8, @truncate(p >> 16)), got[i * 3 + 2]);
        }
        try std.testing.expectEqual(@as(u8, 0xee), got[w * 9]);
    }
}

test "fill and clip" {
    const gpa = std.testing.allocator;
    var s = try Surface.init(gpa, .{ .x0 = 0, .y0 = 0, .x1 = 20, .y1 = 10 }, rgb(255, 255, 255));
    defer s.deinit(gpa);
    var c = Canvas.init(gpa, &s);
    defer c.deinit();
    const all = Clip{ .box = s.box };
    const Box = struct {
        fn add(r: *Raster, x0: f64, y0: f64, x1: f64, y1: f64) void {
            r.line(x0, y0, x1, y0);
            r.line(x1, y0, x1, y1);
            r.line(x1, y1, x0, y1);
            r.line(x0, y1, x0, y0);
        }
    };
    // A clip of the left half and a bit: x < 10.5.
    try std.testing.expect(try c.begin(all, .{ .x0 = 0, .y0 = 0, .x1 = 10.5, .y1 = 10 }));
    Box.add(&c.ras, 0, 0, 10.5, 10);
    const clip = try c.clipTo(all, .nonzero);
    try std.testing.expect(try c.begin(clip, .{ .x0 = 5, .y0 = 2, .x1 = 15, .y1 = 4 }));
    Box.add(&c.ras, 5, 2, 15, 4);
    c.fill(clip, .nonzero, .{ .color = rgb(0, 0, 0) });
    try std.testing.expectEqual(rgb(255, 255, 255), s.px[2 * 20 + 4]);
    try std.testing.expectEqual(rgb(0, 0, 0), s.px[2 * 20 + 5]);
    try std.testing.expectEqual(rgb(0, 0, 0), s.px[2 * 20 + 9]);
    try std.testing.expectEqual(rgb(126, 126, 126), s.px[2 * 20 + 10]);
    try std.testing.expectEqual(rgb(255, 255, 255), s.px[2 * 20 + 11]);
    try std.testing.expectEqual(rgb(255, 255, 255), s.px[4 * 20 + 7]);
    c.dropMasks(0);
}
