//! Runs a page's content: the graphics state, the operators, and what each puts on the canvas.
const std = @import("std");
const pdf = @import("pdf.zig");
const geom = @import("geom.zig");
const pathing = @import("path.zig");
const raster = @import("raster.zig");
const cv = @import("canvas.zig");
const color = @import("color.zig");
const func = @import("func.zig");
const fonts = @import("font.zig");
const glyphs = @import("glyphs.zig");
const image = @import("image.zig");
const scaling = @import("scale.zig");
const shading = @import("shade.zig");
const textm = @import("text.zig");
const Allocator = std.mem.Allocator;
const bulk = @import("bulk.zig");
const press = @import("press.zig");
const Obj = pdf.Obj;
const Dict = pdf.Dict;
const Matrix = geom.Matrix;
const Path = pathing.Path;
const Space = color.Space;

/// The kinds of thing a draw can meet and not draw as the page asks, in the order of the bits `re_gaps` reports.
pub const Gap = enum(u3) { tiling, shading, image, font, failure, group, mask, clip };

pub const Gaps = struct {
    counts: [8]u64 = @splat(0),

    pub fn note(g: *Gaps, what: Gap) void {
        g.counts[@intFromEnum(what)] += 1;
    }

    pub fn bits(g: *const Gaps) u32 {
        var out: u32 = 0;
        for (g.counts, 0..) |c, i| {
            if (c != 0) out |= @as(u32, 1) << @intCast(i);
        }
        return out;
    }
};

/// What lives as long as the document is open.
pub const Cache = struct {
    gpa: Allocator,
    arena: std.heap.ArenaAllocator,
    spaces: std.AutoHashMapUnmanaged(usize, ?*const Space) = .empty,
    tones: color.Tones,
    fonts: std.AutoHashMapUnmanaged(usize, *const fonts.Font) = .empty,
    glyphs: glyphs.Glyphs,
    pictures: image.Store,

    pub fn init(gpa: Allocator) Cache {
        return .{ .gpa = gpa, .arena = std.heap.ArenaAllocator.init(gpa), .tones = .{ .gpa = gpa }, .glyphs = glyphs.Glyphs.init(gpa), .pictures = image.Store.init(gpa) };
    }

    const kept_fonts = 48 << 20;
    const kept_objects = 64 << 20;

    /// Before a draw: a long book must not hold every font it has shown, nor every object it has read. Fonts and
    /// colour spaces point into the document's objects, so they go whenever those do.
    pub fn trim(c: *Cache, doc: *pdf.Doc) void {
        c.pictures.trim();
        if (!doc.trim(kept_objects) and c.arena.queryCapacity() <= kept_fonts) return;
        c.spaces.clearRetainingCapacity();
        c.tones.clear();
        c.fonts.clearRetainingCapacity();
        c.glyphs.clear();
        _ = c.arena.reset(.free_all);
        bulk.giveBack();
    }

    pub fn deinit(c: *Cache) void {
        c.spaces.deinit(c.gpa);
        c.tones.deinit();
        c.fonts.deinit(c.gpa);
        c.glyphs.deinit();
        c.pictures.deinit();
        c.arena.deinit();
    }
};

const Ink = struct {
    space: *const Space = &Space.gray,
    rgb: [3]u8 = .{ 0, 0, 0 },
    /// What the colour came down to when it was set.
    ground: color.Kind = .gray,
    marks: bool = true,
    /// A pattern's dictionary or stream when the colour is a pattern.
    pattern: Obj = .null,
};

const GState = struct {
    ctm: Matrix,
    clip: cv.Clip,
    mask_mark: usize = 0,
    fill: Ink = .{},
    stroke: Ink = .{},
    fill_alpha: f64 = 1,
    stroke_alpha: f64 = 1,
    blend: cv.Blend = .normal,
    soft: ?*Soft = null,
    line: pathing.Stroke = .{},
    char_space: f64 = 0,
    word_space: f64 = 0,
    scale: f64 = 1,
    leading: f64 = 0,
    size: f64 = 0,
    rise: f64 = 0,
    mode: u8 = 0,
    font: ?*const fonts.Font = null,
};

/// A soft mask from the graphics state: a form whose brightness or opacity says how much of each later draw shows.
const Soft = struct {
    g: *const pdf.Stream,
    res: ?*const Dict,
    luminosity: bool,
    ctm: Matrix,
    backdrop: cv.Pixel = cv.rgb(0, 0, 0),
    transfer: ?*const func.Function = null,
    /// The mask once drawn, and what it is where its box ends.
    mask: ?cv.Mask = null,
    outside: u8 = 0,
    /// The mask joined with the clip it was last used through.
    joined: ?cv.Mask = null,
    joined_with: ?*const cv.Mask = null,
    joined_box: geom.IRect = .{ .x0 = 0, .y0 = 0, .x1 = 0, .y1 = 0 },
};

/// A group being drawn on its own before it goes onto what is under it as a whole.
const Layer = struct {
    surf: cv.Surface,
    under: *cv.Surface,

    fn fetch(ctx: *anyopaque, y: i32, x: i32, out: []cv.Pixel) void {
        const l: *const Layer = @ptrCast(@alignCast(ctx));
        @memcpy(out, l.surf.span(y, x, x + @as(i32, @intCast(out.len))));
    }
};

fn key(comptime s: []const u8) u32 {
    var k: u32 = 0;
    for (s, 0..) |c, i| k |= @as(u32, c) << @intCast(8 * i);
    return k;
}

fn keyOf(s: []const u8) u32 {
    if (s.len == 0 or s.len > 3) return 0xffff_ffff;
    var k: u32 = s[0];
    if (s.len > 1) k |= @as(u32, s[1]) << 8;
    if (s.len > 2) k |= @as(u32, s[2]) << 16;
    return k;
}

pub const Interp = struct {
    doc: *pdf.Doc,
    cache: *Cache,
    gpa: Allocator,
    /// Freed when the draw ends.
    a: Allocator,
    canvas: *cv.Canvas,
    gaps: *Gaps,
    gs: GState,
    stack: std.ArrayList(GState) = .empty,
    path: Path = .{},
    work: std.ArrayList(geom.Point) = .empty,
    pending_clip: ?raster.Rule = null,
    tm: Matrix = .identity,
    tlm: Matrix = .identity,
    depth: u32 = 0,
    /// How many saves belong to the content being run: it cannot undo more.
    floor: usize = 0,
    draw: bool = true,
    /// Glyph outlines in pixels, gathered for the clip a text object ends with.
    text_clip: Path = .{},
    clip_text: bool = false,
    glyph: Path = .{},
    /// Inside a glyph that takes the colour of the text: colour operators do nothing.
    uncoloured: bool = false,
    /// Drawing in a transparency group of four inks: see `press.zig`.
    press: bool = false,
    /// Pictures the store did not take, freed when the draw ends.
    owned: std.ArrayList(image.Tile) = .empty,
    softs: std.ArrayList(*Soft) = .empty,
    /// The matrix the content being run started with: patterns are placed against it.
    base: Matrix = .{},
    tiles: std.ArrayList(*shading.Tile) = .empty,
    capture: ?*Capture = null,

    pub fn init(doc: *pdf.Doc, cache: *Cache, gpa: Allocator, a: Allocator, canvas: *cv.Canvas, gaps: *Gaps, base: Matrix, clip: geom.IRect) Interp {
        return .{
            .doc = doc,
            .cache = cache,
            .gpa = gpa,
            .a = a,
            .canvas = canvas,
            .gaps = gaps,
            .gs = .{ .ctm = base, .clip = .{ .box = clip } },
            .base = base,
        };
    }

    pub fn deinit(it: *Interp) void {
        it.stack.deinit(it.gpa);
        it.path.deinit(it.gpa);
        it.work.deinit(it.gpa);
        it.text_clip.deinit(it.gpa);
        it.glyph.deinit(it.gpa);
        for (it.owned.items) |t| t.free(it.gpa);
        it.owned.deinit(it.gpa);
        for (it.tiles.items) |t| t.surf.deinit(it.gpa);
        it.tiles.deinit(it.gpa);
        for (it.softs.items) |k| {
            if (k.mask) |m| it.gpa.free(m.data);
            if (k.joined) |m| it.gpa.free(m.data);
        }
        it.softs.deinit(it.gpa);
    }

    fn save(it: *Interp) Allocator.Error!void {
        try it.stack.append(it.gpa, it.gs);
        it.gs.mask_mark = it.canvas.maskMark();
    }

    fn restore(it: *Interp) void {
        if (it.stack.items.len <= it.floor) return;
        it.canvas.dropMasks(it.gs.mask_mark);
        it.gs = it.stack.pop().?;
    }

    fn pressShade(it: *const Interp, shade: *shading.Shade, sp: *const Space) void {
        if (!it.press) return;
        const ground = sp.ground();
        for (&shade.table) |*px| {
            const c = press.of(ground, .{ @truncate(px.*), @truncate(px.* >> 8), @truncate(px.* >> 16) });
            px.* = cv.rgb(c[0], c[1], c[2]) | (px.* & 0xff00_0000);
        }
    }

    /// Whether a transparency group with this dictionary is drawn in four inks.
    fn fourInks(it: *Interp, res: ?*const Dict, group: ?*const Dict) Allocator.Error!bool {
        const g = group orelse return false;
        if (!it.doc.get(g, "S").isName("Transparency")) return false;
        const cs = it.doc.get(g, "CS");
        if (cs.isNull()) return false;
        const sp = (try it.space(res, cs)) orelse return false;
        return sp.kind == .cmyk;
    }

    fn paintOf(it: *const Interp, ink: *const Ink, alpha: f64) cv.Paint {
        const a: u32 = @intFromFloat(@as(f32, @floatCast(std.math.clamp(alpha, 0, 1))) * 255);
        const c = if (it.press) press.of(ink.ground, ink.rgb) else ink.rgb;
        return .{ .color = cv.rgb(c[0], c[1], c[2]), .alpha = cv.expand(a), .blend = it.gs.blend };
    }

    fn fillShape(it: *Interp, p: *const Path, m: Matrix, rule: raster.Rule, ink: *const Ink, alpha: f64) Allocator.Error!void {
        if (!ink.marks or p.isEmpty()) return;
        if (!ink.pattern.isNull()) return it.patterned(p, m, rule, ink, alpha, null);
        const clip = try it.clipNow();
        if (!try it.canvas.begin(clip, p.bounds(m))) return;
        pathing.fill(p, m, &it.canvas.ras);
        it.canvas.fill(clip, rule, it.paintOf(ink, alpha));
    }

    fn pen(it: *const Interp, m: Matrix) pathing.Stroke {
        var s = it.gs.line;
        const grow = @max(m.expansion(), 1e-9);
        // mupdf never draws a line thinner than a fifth of a pixel.
        if (s.width * grow < 0.2) s.width = 0.2 / grow;
        return s;
    }

    fn strokeBounds(p: *const Path, m: Matrix, s: pathing.Stroke) geom.Rect {
        const far = @max(std.math.hypot(m.a, m.b), std.math.hypot(m.c, m.d)) * 1.5;
        const reach = s.width * 0.5 * (if (s.join == .miter) @max(s.miter_limit, 1.5) else 1.5) * far + 1;
        return p.bounds(m).grow(reach);
    }

    fn strokeShape(it: *Interp, p: *const Path, m: Matrix, ink: *const Ink, alpha: f64) Allocator.Error!void {
        if (!ink.marks or p.isEmpty()) return;
        const s = it.pen(m);
        if (!ink.pattern.isNull()) return it.patterned(p, m, .nonzero, ink, alpha, s);
        const clip = try it.clipNow();
        if (!try it.canvas.begin(clip, strokeBounds(p, m, s))) return;
        try pathing.stroke(p, s, m, &it.canvas.ras, it.gpa, &it.work);
        it.canvas.fill(clip, .nonzero, it.paintOf(ink, alpha));
    }

    /// The clip a draw goes through: the clip of the state, thinned by its soft mask when there is one.
    fn clipNow(it: *Interp) Allocator.Error!cv.Clip {
        const soft = it.gs.soft orelse return it.gs.clip;
        const clip = it.gs.clip;
        const box = clip.box.meet(it.canvas.surf.box);
        if (box.isEmpty()) return cv.Canvas.nothing;
        if (soft.joined != null and soft.joined_with == clip.mask and soft.joined_box.eql(box)) return .{ .box = box, .mask = &soft.joined.? };
        if (soft.mask == null) try it.softMask(soft);
        const base = &soft.mask.?;
        const w = box.width();
        const data = try it.gpa.alloc(u8, w * box.height());
        if (soft.joined) |old| it.gpa.free(old.data);
        soft.joined = .{ .data = data, .box = box };
        soft.joined_with = clip.mask;
        soft.joined_box = box;
        var y = box.y0;
        while (y < box.y1) : (y += 1) {
            const row = data[@as(usize, @intCast(y - box.y0)) * w ..][0..w];
            @memset(row, soft.outside);
            if (y >= base.box.y0 and y < base.box.y1) {
                const x0 = @max(box.x0, base.box.x0);
                const x1 = @min(box.x1, base.box.x1);
                if (x0 < x1) @memcpy(row[@intCast(x0 - box.x0)..@intCast(x1 - box.x0)], base.span(y, x0, x1));
            }
            if (clip.mask) |m| {
                for (row, m.span(y, box.x0, box.x1)) |*o, k| o.* = @intCast((@as(u32, o.*) * cv.expand(k)) >> 8);
            }
        }
        return .{ .box = box, .mask = &soft.joined.? };
    }

    /// Draws the form of a soft mask and keeps how bright or how opaque each pixel came out.
    fn softMask(it: *Interp, soft: *Soft) Allocator.Error!void {
        const doc = it.doc;
        const pressed = it.press;
        it.press = false;
        defer it.press = pressed;
        const surf_box = it.canvas.surf.box;
        var m: [6]f64 = .{ 1, 0, 0, 1, 0, 0 };
        var ctm = soft.ctm;
        if (doc.nums(soft.g.dict.get("Matrix"), &m) == 6) ctm = Matrix.from(m).mul(ctm);
        var box = surf_box;
        if (doc.rect(soft.g.dict.get("BBox"))) |b| box = ctm.box(.{ .x0 = b[0], .y0 = b[1], .x1 = b[2], .y1 = b[3] }).cover().meet(surf_box);
        const lum = (((soft.backdrop & 255) * 77 + ((soft.backdrop >> 8) & 255) * 151 + ((soft.backdrop >> 16) & 255) * 28 + 128) >> 8);
        soft.outside = if (soft.luminosity) @intCast(lum) else 0;
        if (box.isEmpty() or it.depth >= 24) {
            soft.mask = .{ .data = &.{}, .box = .{ .x0 = surf_box.x0, .y0 = surf_box.y0, .x1 = surf_box.x0, .y1 = surf_box.y0 } };
            return;
        }
        var layer = Layer{ .surf = try cv.Surface.init(it.gpa, box, if (soft.luminosity) soft.backdrop else 0), .under = it.canvas.surf };
        defer layer.surf.deinit(it.gpa);
        const data = try it.gpa.alloc(u8, box.width() * box.height());
        soft.mask = .{ .data = data, .box = box };
        {
            try it.save();
            const saved_draw = it.draw;
            const saved_floor = it.floor;
            it.floor = it.stack.items.len;
            it.canvas.surf = &layer.surf;
            defer {
                while (it.stack.items.len > it.floor) it.restore();
                it.floor = saved_floor;
                it.canvas.surf = layer.under;
                it.draw = saved_draw;
                it.restore();
            }
            it.draw = true;
            it.gs.ctm = soft.ctm;
            it.gs.clip = .{ .box = box };
            it.gs.soft = null;
            it.gs.fill_alpha = 1;
            it.gs.stroke_alpha = 1;
            it.gs.blend = .normal;
            it.gs.fill = .{};
            it.gs.stroke = .{};
            try it.formBody(soft.res, soft.g);
        }
        if (soft.luminosity) {
            for (data, layer.surf.px) |*o, p| o.* = @intCast(((p & 255) * 77 + ((p >> 8) & 255) * 151 + ((p >> 16) & 255) * 28 + 128) >> 8);
        } else {
            for (data, layer.surf.px) |*o, p| o.* = @intCast(p >> 24);
        }
        if (soft.transfer) |f| {
            var table: [256]u8 = undefined;
            for (&table, 0..) |*t, i| {
                var out: [func.max_out]f64 = @splat(0);
                f.eval(&.{@as(f64, @floatFromInt(i)) / 255.0}, &out);
                t.* = @intFromFloat(std.math.clamp(out[0], 0, 1) * 255 + 0.5);
            }
            for (data) |*o| o.* = table[o.*];
            soft.outside = table[soft.outside];
        }
    }

    /// A fill or a stroke whose colour is a pattern.
    fn patterned(it: *Interp, p: *const Path, m: Matrix, rule: raster.Rule, ink: *const Ink, alpha: f64, s: ?pathing.Stroke) Allocator.Error!void {
        const doc = it.doc;
        const d = ink.pattern.asDict() orelse return;
        var pm: [6]f64 = .{ 1, 0, 0, 1, 0, 0 };
        _ = doc.nums(doc.get(d, "Matrix"), &pm);
        const to_px = Matrix.from(pm).mul(it.base);
        var paint_with = it.paintOf(ink, alpha);
        var shade: shading.Shade = undefined;
        if (doc.get(d, "PatternType").toInt() == 2) {
            const sd = doc.get(d, "Shading").asDict() orelse return it.gaps.note(.shading);
            const sp = (try it.space(null, doc.get(sd, "ColorSpace"))) orelse return it.gaps.note(.shading);
            shade = (try shading.Shade.load(doc, it.a, sd, sp)) orelse return it.gaps.note(.shading);
            it.pressShade(&shade, sp);
            shade.inv = to_px.invert() orelse return;
            paint_with.shader = shade.shader();
        } else {
            const tile = (try it.cellOf(ink, to_px)) orelse return it.gaps.note(.tiling);
            paint_with.shader = tile.shader();
        }
        const clip = try it.clipNow();
        if (s) |pen_now| {
            if (!try it.canvas.begin(clip, strokeBounds(p, m, pen_now))) return;
            try pathing.stroke(p, pen_now, m, &it.canvas.ras, it.gpa, &it.work);
            it.canvas.fill(clip, .nonzero, paint_with);
        } else {
            if (!try it.canvas.begin(clip, p.bounds(m))) return;
            pathing.fill(p, m, &it.canvas.ras);
            it.canvas.fill(clip, rule, paint_with);
        }
    }

    /// The cell of a tiling pattern drawn once, to be laid side by side.
    fn cellOf(it: *Interp, ink: *const Ink, to_px: Matrix) Allocator.Error!?*shading.Tile {
        const doc = it.doc;
        if (ink.pattern != .stream or it.depth >= 8) return null;
        const ps = ink.pattern.stream;
        const d = &ps.dict;
        const b = doc.rect(d.get("BBox")) orelse return null;
        var step_x = @abs(doc.get(d, "XStep").num());
        var step_y = @abs(doc.get(d, "YStep").num());
        const bw = b[2] - b[0];
        const bh = b[3] - b[1];
        if (step_x == 0) step_x = bw;
        if (step_y == 0) step_y = bh;
        if (!(bw > 0 and bh > 0 and step_x > 0 and step_y > 0)) return null;
        const sx = std.math.hypot(to_px.a, to_px.b);
        const sy = std.math.hypot(to_px.c, to_px.d);
        const w = @ceil(@min(bw, step_x) * sx);
        const h = @ceil(@min(bh, step_y) * sy);
        if (!(w >= 1 and h >= 1) or w * h > 1 << 24) return null;
        const inv = to_px.invert() orelse return null;
        const tile = try it.a.create(shading.Tile);
        const box = geom.IRect{ .x0 = 0, .y0 = 0, .x1 = @intFromFloat(w), .y1 = @intFromFloat(h) };
        tile.* = .{ .surf = try cv.Surface.init(it.gpa, box, 0), .inv = inv, .x0 = b[0], .y0 = b[1], .step_x = step_x, .step_y = step_y, .sx = sx, .sy = sy };
        try it.tiles.append(it.gpa, tile);

        const under = it.canvas.surf;
        const saved_base = it.base;
        const uncoloured = it.uncoloured;
        const saved_path = it.path;
        const tint = ink.rgb;
        const tint_ground = ink.ground;
        try it.save();
        const floor = it.floor;
        it.floor = it.stack.items.len;
        it.depth += 1;
        it.path = .{};
        it.canvas.surf = &tile.surf;
        defer {
            while (it.stack.items.len > it.floor) it.restore();
            it.floor = floor;
            it.depth -= 1;
            it.restore();
            it.canvas.surf = under;
            it.base = saved_base;
            it.uncoloured = uncoloured;
            it.path.deinit(it.gpa);
            it.path = saved_path;
        }
        it.gs.ctm = (Matrix{ .a = sx, .d = sy, .e = -b[0] * sx, .f = -b[1] * sy });
        it.base = it.gs.ctm;
        it.gs.clip = .{ .box = box };
        it.gs.soft = null;
        it.gs.fill_alpha = 1;
        it.gs.stroke_alpha = 1;
        it.gs.blend = .normal;
        it.gs.line = .{};
        if (doc.get(d, "PaintType").toInt() == 2) {
            // The cell has no colour of its own: it is drawn in the colour the pattern was set with.
            it.gs.fill = .{ .rgb = tint, .ground = tint_ground };
            it.gs.stroke = it.gs.fill;
            it.uncoloured = true;
        } else {
            it.gs.fill = .{};
            it.gs.stroke = .{};
            it.uncoloured = false;
        }
        const body = try doc.decode(it.a, ps);
        try it.run(doc.getDict(d, "Resources"), body);
        return tile;
    }

    /// What is pinned on the page: each annotation's appearance, fitted to its rectangle.
    fn annotations(it: *Interp, pg: pdf.Page) Allocator.Error!void {
        const doc = it.doc;
        const all = doc.get(pg.dict, "Annots");
        if (all != .array) return;
        for (all.array) |raw| {
            const d = doc.resolve(raw).asDict() orelse continue;
            const flags = doc.get(d, "F").toInt();
            if (flags & (1 | 2 | 32) != 0) continue;
            const kind = doc.get(d, "Subtype");
            if (kind.isName("Popup")) continue;
            if (kind.isName("Widget")) {
                // A field is shown only when it has a type and a name, its own or its parent's.
                var has_type = !doc.get(d, "FT").isNull();
                var has_name = !doc.get(d, "T").isNull();
                var up = doc.getDict(d, "Parent");
                var depth: u32 = 0;
                while (up != null and depth < 16) : (depth += 1) {
                    if (!doc.get(up.?, "FT").isNull()) has_type = true;
                    if (!doc.get(up.?, "T").isNull()) has_name = true;
                    up = doc.getDict(up.?, "Parent");
                }
                if (!has_type or !has_name) continue;
            }
            const ap = doc.getDict(d, "AP") orelse continue;
            var n = doc.get(ap, "N");
            if (n == .dict) {
                const state = doc.get(d, "AS");
                if (state != .name) continue;
                n = doc.get(n.dict, state.name);
            }
            if (n != .stream) continue;
            const r = doc.rect(doc.get(d, "Rect")) orelse continue;
            var bb = doc.rect(n.stream.dict.get("BBox")) orelse continue;
            var m: [6]f64 = .{ 1, 0, 0, 1, 0, 0 };
            _ = doc.nums(n.stream.dict.get("Matrix"), &m);
            const turned = Matrix.from(m).box(.{ .x0 = bb[0], .y0 = bb[1], .x1 = bb[2], .y1 = bb[3] });
            bb = .{ turned.x0, turned.y0, turned.x1, turned.y1 };
            const w = if (bb[2] == bb[0]) 0 else (r[2] - r[0]) / (bb[2] - bb[0]);
            const h = if (bb[3] == bb[1]) 0 else (r[3] - r[1]) / (bb[3] - bb[1]);
            const fit = Matrix{ .a = w, .d = h, .e = r[0] - bb[0] * w, .f = r[1] - bb[1] * h };
            try it.save();
            defer it.restore();
            it.gs.ctm = fit.mul(it.gs.ctm);
            try it.form(pg.resources, n.stream);
        }
    }

    /// The `sh` operator: a shading over all the clip lets through.
    fn shadeFill(it: *Interp, res: ?*const Dict, name: []const u8) Allocator.Error!void {
        const doc = it.doc;
        const all = (if (res) |r| doc.getDict(r, "Shading") else null) orelse return;
        const sd = doc.get(all, name).asDict() orelse return;
        const sp = (try it.space(res, doc.get(sd, "ColorSpace"))) orelse return it.gaps.note(.shading);
        var shade = (try shading.Shade.load(doc, it.a, sd, sp)) orelse return it.gaps.note(.shading);
        it.pressShade(&shade, sp);
        shade.inv = it.gs.ctm.invert() orelse return;
        const clip = try it.clipNow();
        var box = clip.box.meet(it.canvas.surf.box);
        if (doc.rect(doc.get(sd, "BBox"))) |b| box = box.meet(it.gs.ctm.box(.{ .x0 = b[0], .y0 = b[1], .x1 = b[2], .y1 = b[3] }).cover());
        if (box.isEmpty()) return;
        var paint_with = it.paintOf(&it.gs.fill, it.gs.fill_alpha);
        paint_with.shader = shade.shader();
        try it.canvas.fillBox(clip, box, paint_with);
    }

    /// Cuts the clip down to a path.
    fn clipPath(it: *Interp, p: *const Path, m: Matrix, rule: raster.Rule) Allocator.Error!void {
        if (p.asBox(m)) |b| {
            it.gs.clip.box = it.gs.clip.box.meet(b.round());
            if (it.gs.clip.box.isEmpty()) it.gs.clip = cv.Canvas.nothing;
            return;
        }
        if (p.isEmpty() or !try it.canvas.begin(it.gs.clip, p.bounds(m))) {
            it.gs.clip = cv.Canvas.nothing;
            return;
        }
        pathing.fill(p, m, &it.canvas.ras);
        it.gs.clip = try it.canvas.clipTo(it.gs.clip, rule);
    }

    fn paint(it: *Interp, do_fill: bool, do_stroke: bool, rule: raster.Rule) Allocator.Error!void {
        if (it.capture) |cap| {
            const c = it.gs.fill.rgb;
            const white = c[0] >= 250 and c[1] >= 250 and c[2] >= 250;
            if (do_stroke or (do_fill and !white)) try cap.mark(it.path.bounds(it.gs.ctm));
        }
        if (it.draw) {
            if (do_fill) try it.fillShape(&it.path, it.gs.ctm, rule, &it.gs.fill, it.gs.fill_alpha);
            if (do_stroke) try it.strokeShape(&it.path, it.gs.ctm, &it.gs.stroke, it.gs.stroke_alpha);
        }
        if (it.pending_clip) |r| {
            if (it.draw) try it.clipPath(&it.path, it.gs.ctm, r);
            it.pending_clip = null;
        }
        it.path.clear();
    }

    fn space(it: *Interp, res: ?*const Dict, o: Obj) Allocator.Error!?*const Space {
        var v = o;
        if (o == .name) {
            if (pdf.eq(o.name, "DeviceGray") or pdf.eq(o.name, "G")) return &Space.gray;
            if (pdf.eq(o.name, "DeviceRGB") or pdf.eq(o.name, "RGB")) return &Space.rgb;
            if (pdf.eq(o.name, "DeviceCMYK") or pdf.eq(o.name, "CMYK")) return &Space.cmyk;
            if (pdf.eq(o.name, "Pattern")) return &Space.pattern;
            const all = if (res) |r| it.doc.getDict(r, "ColorSpace") else null;
            v = if (all) |d| it.doc.get(d, o.name) else .null;
            if (v.isNull()) return null;
        } else v = it.doc.resolve(o);
        const id = v.id();
        if (id != 0) {
            if (it.cache.spaces.get(id)) |s| return s;
        }
        const s = try color.load(it.doc, it.cache.arena.allocator(), &it.cache.tones, v);
        if (id != 0) try it.cache.spaces.put(it.cache.gpa, id, s);
        return s;
    }

    fn setSpace(ink: *Ink, s: ?*const Space) void {
        const sp = s orelse &Space.gray;
        var c: [func.max_out]f64 = undefined;
        sp.initial(&c);
        ink.* = .{ .space = sp, .rgb = sp.toRgb(c[0..sp.n]), .ground = sp.ground(), .marks = sp.marks };
    }

    fn setColor(it: *Interp, res: ?*const Dict, ink: *Ink, args: []const Obj) void {
        var n = args.len;
        ink.pattern = .null;
        if (n > 0 and args[n - 1] == .name) {
            const all = if (res) |r| it.doc.getDict(r, "Pattern") else null;
            ink.pattern = if (all) |d| it.doc.get(d, args[n - 1].name) else .null;
            n -= 1;
            if (ink.pattern.isNull()) ink.marks = false;
        }
        const sp = if (ink.space.kind == .pattern) (ink.space.base orelse return) else ink.space;
        if (n == 0) return;
        var c: [func.max_out]f64 = @splat(0);
        for (0..@min(n, c.len)) |i| c[i] = args[i].num();
        ink.rgb = sp.toRgb(c[0..@min(n, c.len)]);
        ink.ground = sp.ground();
        if (ink.pattern.isNull()) ink.marks = sp.marks;
    }

    fn plain(ink: *Ink, sp: *const Space, args: []const Obj) void {
        var c: [4]f64 = @splat(0);
        for (0..@min(args.len, 4)) |i| c[i] = args[i].num();
        ink.* = .{ .space = sp, .rgb = sp.toRgb(c[0..sp.n]), .ground = sp.ground() };
    }

    fn extState(it: *Interp, res: ?*const Dict, name: []const u8) Allocator.Error!void {
        const all = (if (res) |r| it.doc.getDict(r, "ExtGState") else null) orelse return;
        const d = it.doc.getDict(all, name) orelse return;
        const doc = it.doc;
        for (d.keys, d.vals) |k, raw| {
            const v = doc.resolve(raw);
            if (pdf.eq(k, "LW")) {
                it.gs.line.width = v.num();
            } else if (pdf.eq(k, "LC")) {
                it.gs.line.cap = capOf(v.toInt());
            } else if (pdf.eq(k, "LJ")) {
                it.gs.line.join = joinOf(v.toInt());
            } else if (pdf.eq(k, "ML")) {
                it.gs.line.miter_limit = v.num();
            } else if (pdf.eq(k, "D")) {
                const parts = v.items();
                if (parts.len >= 2) try it.setDash(doc.item(parts, 0), doc.item(parts, 1).num());
            } else if (pdf.eq(k, "CA")) {
                it.gs.stroke_alpha = std.math.clamp(v.numOr(1), 0, 1);
            } else if (pdf.eq(k, "ca")) {
                it.gs.fill_alpha = std.math.clamp(v.numOr(1), 0, 1);
            } else if (pdf.eq(k, "BM")) {
                const nm = if (v == .array) doc.item(v.array, 0).text() else v.text();
                it.gs.blend = blendOf(nm);
            } else if (pdf.eq(k, "SMask")) {
                it.gs.soft = null;
                const sd = v.asDict() orelse continue;
                const g = doc.get(sd, "G");
                if (g != .stream or !it.draw) continue;
                const soft = try it.a.create(Soft);
                soft.* = .{ .g = g.stream, .res = res, .luminosity = doc.get(sd, "S").isName("Luminosity"), .ctm = it.gs.ctm };
                if (soft.luminosity) {
                    var parts: [func.max_out]f64 = undefined;
                    const n = doc.nums(doc.get(sd, "BC"), &parts);
                    if (n > 0) {
                        var cs: ?*const Space = null;
                        if (doc.getDict(&g.stream.dict, "Group")) |grp| cs = try it.space(doc.getDict(&g.stream.dict, "Resources") orelse res, doc.get(grp, "CS"));
                        const sp = cs orelse (if (n == 1) &Space.gray else if (n == 3) &Space.rgb else &Space.cmyk);
                        if (sp.n == n) {
                            const c = sp.toRgb(parts[0..n]);
                            soft.backdrop = cv.rgb(c[0], c[1], c[2]);
                        }
                    }
                }
                const tr = doc.get(sd, "TR");
                if (!tr.isNull() and !tr.isName("Identity")) soft.transfer = try func.load(doc, it.a, tr, 0);
                try it.softs.append(it.gpa, soft);
                it.gs.soft = soft;
            }
        }
    }

    fn setDash(it: *Interp, arr: Obj, phase: f64) Allocator.Error!void {
        const items = arr.items();
        const out = try it.a.alloc(f64, items.len);
        for (items, 0..) |v, i| out[i] = it.doc.resolve(v).num();
        it.gs.line.dashes = out;
        it.gs.line.phase = phase;
    }

    fn xobject(it: *Interp, res: ?*const Dict, name: []const u8) Allocator.Error!void {
        const all = (if (res) |r| it.doc.getDict(r, "XObject") else null) orelse return;
        const x = it.doc.get(all, name);
        if (x != .stream) return;
        const sub = it.doc.get(&x.stream.dict, "Subtype");
        if (sub.isName("Form")) return it.form(res, x.stream);
        if (!sub.isName("Image")) return;
        if (it.capture) |cap| try cap.mark(it.gs.ctm.box(.{ .x0 = 0, .y0 = 0, .x1 = 1, .y1 = 1 }));
        if (it.draw) try it.picture(res, x.stream, x.stream.num);
    }

    /// Runs a form: its matrix, its box as a clip, its own resources. A transparency group that is drawn thinned,
    /// blended or through a soft mask is drawn on its own first and laid down as one.
    pub fn form(it: *Interp, res: ?*const Dict, s: *const pdf.Stream) Allocator.Error!void {
        if (it.depth >= 24) return;
        const doc = it.doc;
        try it.save();
        const floor = it.floor;
        it.floor = it.stack.items.len;
        it.depth += 1;
        defer {
            while (it.stack.items.len > it.floor) it.restore();
            it.floor = floor;
            it.depth -= 1;
            it.restore();
        }
        var m: [6]f64 = .{ 1, 0, 0, 1, 0, 0 };
        if (doc.nums(s.dict.get("Matrix"), &m) == 6) it.gs.ctm = Matrix.from(m).mul(it.gs.ctm);
        const pressed = it.press;
        defer it.press = pressed;
        if (it.draw and try it.fourInks(doc.getDict(&s.dict, "Resources") orelse res, doc.getDict(&s.dict, "Group"))) it.press = true;
        const as_is = it.gs.fill_alpha >= 1 and it.gs.blend == .normal and it.gs.soft == null;
        const group = if (it.draw and !as_is) doc.getDict(&s.dict, "Group") else null;
        if (group == null or !doc.get(group.?, "S").isName("Transparency")) return it.formBody(res, s);

        var box = it.gs.clip.box.meet(it.canvas.surf.box);
        if (doc.rect(s.dict.get("BBox"))) |b| box = it.gs.ctm.box(.{ .x0 = b[0], .y0 = b[1], .x1 = b[2], .y1 = b[3] }).cover().meet(box);
        if (box.isEmpty()) return;
        const through = try it.clipNow();
        var layer = Layer{ .surf = try cv.Surface.init(it.gpa, box, 0), .under = it.canvas.surf };
        defer layer.surf.deinit(it.gpa);
        const a256 = cv.expand(@intFromFloat(@as(f32, @floatCast(std.math.clamp(it.gs.fill_alpha, 0, 1))) * 255));
        const mode = it.gs.blend;
        {
            it.canvas.surf = &layer.surf;
            defer it.canvas.surf = layer.under;
            try it.save();
            const outer_floor = it.floor;
            it.floor = it.stack.items.len;
            defer {
                while (it.stack.items.len > it.floor) it.restore();
                it.floor = outer_floor;
                it.restore();
            }
            it.gs.clip = .{ .box = box };
            it.gs.soft = null;
            it.gs.fill_alpha = 1;
            it.gs.stroke_alpha = 1;
            it.gs.blend = .normal;
            try it.formBody(res, s);
        }
        try it.canvas.fillBox(through, box, .{ .alpha = a256, .blend = mode, .shader = .{ .ctx = @ptrCast(&layer), .fetch = Layer.fetch } });
    }

    fn formBody(it: *Interp, res: ?*const Dict, s: *const pdf.Stream) Allocator.Error!void {
        const doc = it.doc;
        const outer_base = it.base;
        it.base = it.gs.ctm;
        defer it.base = outer_base;
        if (doc.rect(s.dict.get("BBox"))) |b| {
            var box = Path{};
            defer box.deinit(it.gpa);
            try box.rect(it.gpa, b[0], b[1], b[2] - b[0], b[3] - b[1]);
            if (it.draw) try it.clipPath(&box, it.gs.ctm, .nonzero);
        }
        const own = doc.getDict(&s.dict, "Resources") orelse res;
        const saved_path = it.path;
        it.path = .{};
        defer {
            it.path.deinit(it.gpa);
            it.path = saved_path;
        }
        const body = try doc.decode(it.a, s);
        try it.run(own, body);
    }

    pub fn run(it: *Interp, res: ?*const Dict, data: []const u8) Allocator.Error!void {
        var p = pdf.Parser.init(it.gpa, it.a, data, 0);
        defer p.deinit();
        var args: [40]Obj = undefined;
        var n: usize = 0;
        while (true) {
            const t = try p.lex.next(it.a);
            switch (t) {
                .eof => break,
                .keyword => |k| {
                    if (k.len == 4 and (pdf.eq(k, "true") or pdf.eq(k, "null"))) {
                        if (n < args.len) {
                            args[n] = if (k[0] == 't') .{ .boolean = true } else .null;
                            n += 1;
                        }
                        continue;
                    }
                    if (k.len == 5 and pdf.eq(k, "false")) {
                        if (n < args.len) {
                            args[n] = .{ .boolean = false };
                            n += 1;
                        }
                        continue;
                    }
                    try it.exec(res, k, args[0..n], &p);
                    n = 0;
                },
                .array_close, .dict_close => {},
                else => {
                    const v = try p.objectFrom(t, 0);
                    if (n == args.len) {
                        std.mem.copyForwards(Obj, args[0 .. n - 1], args[1..n]);
                        n -= 1;
                    }
                    args[n] = v;
                    n += 1;
                },
            }
        }
    }

    fn exec(it: *Interp, res: ?*const Dict, op: []const u8, args: []const Obj, p: *pdf.Parser) Allocator.Error!void {
        const A = struct {
            fn f(a: []const Obj, i: usize) f64 {
                return if (i < a.len) a[i].num() else 0;
            }
        }.f;
        const gpa = it.gpa;
        switch (keyOf(op)) {
            key("q") => if (it.stack.items.len < it.floor + 4096) try it.save(),
            key("Q") => it.restore(),
            key("cm") => it.gs.ctm = Matrix.from(.{ A(args, 0), A(args, 1), A(args, 2), A(args, 3), A(args, 4), A(args, 5) }).mul(it.gs.ctm),
            key("w") => it.gs.line.width = A(args, 0),
            key("J") => it.gs.line.cap = capOf(@intFromFloat(std.math.clamp(A(args, 0), 0, 9))),
            key("j") => it.gs.line.join = joinOf(@intFromFloat(std.math.clamp(A(args, 0), 0, 9))),
            key("M") => it.gs.line.miter_limit = A(args, 0),
            key("d") => if (args.len >= 2) try it.setDash(args[0], A(args, 1)),
            key("ri"), key("i") => {},
            key("gs") => if (args.len > 0) try it.extState(res, args[0].text()),
            key("m") => try it.path.moveTo(gpa, A(args, 0), A(args, 1)),
            key("l") => try it.path.lineTo(gpa, A(args, 0), A(args, 1)),
            key("c") => try it.path.curveTo(gpa, A(args, 0), A(args, 1), A(args, 2), A(args, 3), A(args, 4), A(args, 5)),
            key("v") => {
                const c = it.path.cur;
                try it.path.curveTo(gpa, c.x, c.y, A(args, 0), A(args, 1), A(args, 2), A(args, 3));
            },
            key("y") => try it.path.curveTo(gpa, A(args, 0), A(args, 1), A(args, 2), A(args, 3), A(args, 2), A(args, 3)),
            key("h") => try it.path.close(gpa),
            key("re") => try it.path.rect(gpa, A(args, 0), A(args, 1), A(args, 2), A(args, 3)),
            key("S") => try it.paint(false, true, .nonzero),
            key("s") => {
                try it.path.close(gpa);
                try it.paint(false, true, .nonzero);
            },
            key("f"), key("F") => try it.paint(true, false, .nonzero),
            key("f*") => try it.paint(true, false, .even_odd),
            key("B") => try it.paint(true, true, .nonzero),
            key("B*") => try it.paint(true, true, .even_odd),
            key("b") => {
                try it.path.close(gpa);
                try it.paint(true, true, .nonzero);
            },
            key("b*") => {
                try it.path.close(gpa);
                try it.paint(true, true, .even_odd);
            },
            key("n") => try it.paint(false, false, .nonzero),
            key("W") => it.pending_clip = .nonzero,
            key("W*") => it.pending_clip = .even_odd,
            key("g"), key("G"), key("rg"), key("RG"), key("k"), key("K"), key("cs"), key("CS"), key("sc"), key("scn"), key("SC"), key("SCN") => try it.colour(res, op, args),
            key("sh") => if (it.draw and args.len > 0 and args[0] == .name) try it.shadeFill(res, args[0].name),
            key("Do") => if (args.len > 0) try it.xobject(res, args[0].text()),
            key("BI") => try it.inlineImage(res, p),
            key("BT") => {
                it.tm = .identity;
                it.tlm = .identity;
            },
            key("ET") => try it.endText(),
            key("d0") => {},
            key("d1") => it.uncoloured = true,
            key("Tc") => it.gs.char_space = A(args, 0),
            key("Tw") => it.gs.word_space = A(args, 0),
            key("Tz") => it.gs.scale = A(args, 0) / 100,
            key("TL") => it.gs.leading = A(args, 0),
            key("Ts") => it.gs.rise = A(args, 0),
            key("Tr") => it.gs.mode = @intFromFloat(std.math.clamp(A(args, 0), 0, 7)),
            key("Tf") => {
                it.gs.size = A(args, 1);
                it.gs.font = if (args.len > 0) try it.fontNamed(res, args[0].text()) else null;
            },
            key("Td") => it.nextLine(A(args, 0), A(args, 1)),
            key("TD") => {
                it.gs.leading = -A(args, 1);
                it.nextLine(A(args, 0), A(args, 1));
            },
            key("Tm") => {
                it.tlm = Matrix.from(.{ A(args, 0), A(args, 1), A(args, 2), A(args, 3), A(args, 4), A(args, 5) });
                it.tm = it.tlm;
            },
            key("T*") => it.nextLine(0, -it.gs.leading),
            key("Tj") => if (args.len > 0 and args[0] == .string) try it.show(res, args[0].string),
            key("TJ") => if (args.len > 0) try it.showArray(res, args[0].items()),
            key("'") => {
                it.nextLine(0, -it.gs.leading);
                if (args.len > 0 and args[0] == .string) try it.show(res, args[0].string);
            },
            key("\"") => {
                it.gs.word_space = A(args, 0);
                it.gs.char_space = A(args, 1);
                it.nextLine(0, -it.gs.leading);
                if (args.len > 2 and args[2] == .string) try it.show(res, args[2].string);
            },
            else => {},
        }
    }

    fn colour(it: *Interp, res: ?*const Dict, op: []const u8, args: []const Obj) Allocator.Error!void {
        if (it.uncoloured) return;
        switch (keyOf(op)) {
            key("g") => plain(&it.gs.fill, &Space.gray, args),
            key("G") => plain(&it.gs.stroke, &Space.gray, args),
            key("rg") => plain(&it.gs.fill, &Space.rgb, args),
            key("RG") => plain(&it.gs.stroke, &Space.rgb, args),
            key("k") => plain(&it.gs.fill, &Space.cmyk, args),
            key("K") => plain(&it.gs.stroke, &Space.cmyk, args),
            key("cs") => if (args.len > 0) setSpace(&it.gs.fill, try it.space(res, args[0])),
            key("CS") => if (args.len > 0) setSpace(&it.gs.stroke, try it.space(res, args[0])),
            key("sc"), key("scn") => it.setColor(res, &it.gs.fill, args),
            else => it.setColor(res, &it.gs.stroke, args),
        }
    }

    fn nextLine(it: *Interp, tx: f64, ty: f64) void {
        it.tlm = Matrix.translate(tx, ty).mul(it.tlm);
        it.tm = it.tlm;
    }

    fn fontNamed(it: *Interp, res: ?*const Dict, name: []const u8) Allocator.Error!?*const fonts.Font {
        const all = (if (res) |r| it.doc.getDict(r, "Font") else null) orelse return null;
        const d = it.doc.getDict(all, name) orelse return null;
        const id = @intFromPtr(d);
        if (it.cache.fonts.get(id)) |f| return f;
        const f = try fonts.load(it.doc, it.cache.arena.allocator(), it.gpa, d, it.cache.fonts.count() + 1);
        try it.cache.fonts.put(it.cache.gpa, id, f);
        return f;
    }

    /// Ends a text object: text shown in a clipping mode cuts the clip down to its glyphs.
    fn endText(it: *Interp) Allocator.Error!void {
        if (!it.clip_text) return;
        it.clip_text = false;
        if (it.draw) try it.clipPath(&it.text_clip, .identity, .nonzero);
        it.text_clip.clear();
    }

    fn nudge(it: *Interp, amount: f64) void {
        const f = it.gs.font orelse return;
        if (f.vertical) {
            it.tm = Matrix.translate(0, amount).mul(it.tm);
        } else it.tm = Matrix.translate(amount * it.gs.scale, 0).mul(it.tm);
    }

    fn showArray(it: *Interp, res: ?*const Dict, items: []const Obj) Allocator.Error!void {
        for (items) |v| {
            if (v == .string) {
                try it.show(res, v.string);
            } else if (v.isNum()) it.nudge(-v.num() * it.gs.size * 0.001);
        }
    }

    fn show(it: *Interp, res: ?*const Dict, s: []const u8) Allocator.Error!void {
        const f = it.gs.font orelse {
            if (it.draw) it.gaps.note(.font);
            return;
        };
        if (f.gap and it.draw) it.gaps.note(.font);
        const gs = &it.gs;
        var at: usize = 0;
        while (at < s.len) {
            const g = f.next(s, at);
            at += g.bytes;
            var tsm = Matrix{ .a = gs.size * gs.scale, .d = gs.size, .f = gs.rise };
            if (f.vertical) tsm = Matrix.translate(-g.width * 0.5, -0.88).mul(tsm);
            const user = tsm.mul(it.tm);
            if (it.capture) |cap| try it.read(cap, f, g);
            if (it.draw) try it.showGlyph(res, f, g, user);
            const gap = if (g.space) gs.word_space else 0;
            if (f.vertical) {
                it.tm = Matrix.translate(0, -gs.size + gs.char_space + gap).mul(it.tm);
            } else it.tm = Matrix.translate((g.width * gs.size + gs.char_space + gap) * gs.scale, 0).mul(it.tm);
        }
    }

    /// Records what a glyph reads as and where: its own advance, as mupdf measures, so that character and word
    /// spacing show up as gaps.
    fn read(it: *Interp, cap: *Capture, f: *const fonts.Font, g: fonts.Glyph) Allocator.Error!void {
        const gs = &it.gs;
        const m = it.tm.mul(gs.ctm);
        const o = m.apply(0, gs.rise);
        const along = m.turn(g.width * gs.size * gs.scale, 0);
        const up = m.turn(0, gs.size);
        const size: f32 = @floatCast(@sqrt(up.x * up.x + up.y * up.y));
        var cps: [fonts.max_text]u32 = undefined;
        const n = f.textOf(g.code, &cps);
        const parts: f64 = @floatFromInt(n);
        for (cps[0..n], 0..) |u, k| {
            const t0 = @as(f64, @floatFromInt(k)) / parts;
            const t1 = @as(f64, @floatFromInt(k + 1)) / parts;
            try cap.chars.append(cap.a, .{
                .u = u,
                .x0 = @floatCast(o.x + along.x * t0),
                .y0 = @floatCast(o.y + along.y * t0),
                .x1 = @floatCast(o.x + along.x * t1),
                .y1 = @floatCast(o.y + along.y * t1),
                .size = size,
                .font = f.id,
            });
        }
    }

    /// Draws one glyph; `user` takes text units to the page's own space.
    fn showGlyph(it: *Interp, res: ?*const Dict, f: *const fonts.Font, g: fonts.Glyph, user: Matrix) Allocator.Error!void {
        const mode = it.gs.mode;
        if (f.kind == .type3) {
            if (mode == 3) return;
            return it.type3(res, f, g.code, user);
        }
        if (f.program == .none) return;
        const fills = mode == 0 or mode == 2 or mode == 4 or mode == 6;
        const strokes = mode == 1 or mode == 2 or mode == 5 or mode == 6;
        const clips = mode >= 4;
        var own = f.matrix;
        if (f.stretch and f.kind == .simple) {
            const k = f.stretches[g.code & 255];
            own.a *= k;
            own.b *= k;
        }
        const dev = user.mul(it.gs.ctm);
        const gm = own.mul(dev);
        if (fills and it.gs.fill.marks) {
            const size = dev.expansion();
            if (size <= 256 and it.gs.fill.pattern.isNull()) {
                // A slant in the font's own matrix is no turn of the text: mupdf judges the line by the text's matrix.
                var line = dev;
                line.e = gm.e;
                line.f = gm.f;
                const pl = glyphs.place(line, size);
                const cache = &it.cache.glyphs;
                const map = try cache.get(f, g.gid, gm, pl.qe, pl.qf);
                if (map.w != 0) {
                    try it.canvas.stamp(try it.clipNow(), pl.x + map.left, pl.y + map.top, map.w, map.h, cache.bytes(map), it.paintOf(&it.gs.fill, it.gs.fill_alpha));
                }
            } else {
                it.glyph.clear();
                if (try f.outline(it.gpa, g.gid, .identity, &it.glyph)) try it.fillShape(&it.glyph, gm, .nonzero, &it.gs.fill, it.gs.fill_alpha);
            }
        }
        if (strokes) {
            it.glyph.clear();
            if (try f.outline(it.gpa, g.gid, own.mul(user), &it.glyph)) try it.strokeShape(&it.glyph, it.gs.ctm, &it.gs.stroke, it.gs.stroke_alpha);
        }
        if (clips) {
            it.clip_text = true;
            _ = try f.outline(it.gpa, g.gid, gm, &it.text_clip);
        }
    }

    /// Runs the content that draws a glyph of a font made of content.
    fn type3(it: *Interp, res: ?*const Dict, f: *const fonts.Font, code: u32, user: Matrix) Allocator.Error!void {
        const proc = f.procs[code & 255] orelse return;
        if (it.depth >= 24) return;
        try it.save();
        const floor = it.floor;
        const tm = it.tm;
        const tlm = it.tlm;
        const uncoloured = it.uncoloured;
        const clip_text = it.clip_text;
        const saved_path = it.path;
        it.path = .{};
        it.floor = it.stack.items.len;
        it.depth += 1;
        it.clip_text = false;
        defer {
            while (it.stack.items.len > it.floor) it.restore();
            it.floor = floor;
            it.depth -= 1;
            it.restore();
            it.tm = tm;
            it.tlm = tlm;
            it.uncoloured = uncoloured;
            it.clip_text = clip_text;
            it.path.deinit(it.gpa);
            it.path = saved_path;
        }
        it.gs.ctm = f.matrix.mul(user).mul(it.gs.ctm);
        it.gs.mode = 0;
        it.gs.line = .{};
        it.gs.stroke = it.gs.fill;
        it.gs.stroke_alpha = it.gs.fill_alpha;
        const body = try it.doc.decode(it.a, proc);
        try it.run(f.resources orelse res, body);
    }

    /// An inline picture: its dictionary, then its data up to the EI that ends it.
    fn inlineImage(it: *Interp, res: ?*const Dict, p: *pdf.Parser) Allocator.Error!void {
        const d = p.lex.data;
        var keys: std.ArrayList([]const u8) = .empty;
        var vals: std.ArrayList(Obj) = .empty;
        while (true) {
            const t = try p.lex.next(it.a);
            if (t == .eof) return;
            if (t == .keyword and pdf.eq(t.keyword, "ID")) break;
            if (t != .name) continue;
            const vt = try p.lex.next(it.a);
            if (vt == .eof) return;
            if (vt == .keyword and pdf.eq(vt.keyword, "ID")) break;
            const v: Obj = if (vt == .keyword) (if (pdf.eq(vt.keyword, "true")) Obj{ .boolean = true } else if (pdf.eq(vt.keyword, "false")) Obj{ .boolean = false } else .null) else try p.objectFrom(vt, 0);
            try keys.append(it.a, t.name);
            try vals.append(it.a, v);
        }
        var s = pdf.Stream{ .dict = .{ .keys = keys.items, .vals = vals.items }, .raw = &.{}, .num = 0 };
        var at = @min(p.lex.pos + 1, d.len);
        const start = at;
        var end = d.len;
        const filter = if (s.dict.get("Filter").isNull()) s.dict.get("F") else s.dict.get("Filter");
        const info = image.Info.of(it.doc, &s.dict);
        var known = false;
        if (filter.isNull() and info != null) {
            // Plain samples have a length the dictionary gives; they may hold anything, an EI too.
            var n: usize = 1;
            if (!info.?.stencil) {
                var cs = s.dict.get("ColorSpace");
                if (cs.isNull()) cs = s.dict.get("CS");
                const sp = try it.space(res, cs);
                n = if (sp) |x| (if (x.kind == .indexed) 1 else x.n) else 1;
            }
            var bpc = s.dict.get("BitsPerComponent");
            if (bpc.isNull()) bpc = s.dict.get("BPC");
            const bits: usize = if (info.?.stencil) 1 else @intCast(std.math.clamp(bpc.intOr(8), 1, 16));
            const len = (@as(usize, info.?.w) * n * bits + 7) / 8 * info.?.h;
            if (start + len <= d.len) {
                end = start + len;
                at = end;
                known = true;
            }
        }
        while (at + 2 <= d.len) : (at += 1) {
            if (d[at] == 'E' and d[at + 1] == 'I' and (at == start or pdf.isSpace(d[at - 1]) or known) and (at + 2 == d.len or !pdf.isRegular(d[at + 2]))) break;
        }
        if (!known) end = if (at > start and at <= d.len and pdf.isSpace(d[at - 1])) at - 1 else @min(at, d.len);
        p.lex.pos = @min(at + 2, d.len);
        s.raw = d[start..@max(start, end)];
        if (it.draw) try it.picture(res, &s, 0);
    }

    /// A picture at the size a draw needs: where it lands and its pixels.
    const Piece = struct {
        box: geom.IRect,
        n: u8,
        data: []const u8,
        lut: ?[]const cv.Pixel = null,
        /// No pixel of it lets the backdrop through.
        solid: bool = false,

        fn of(box: geom.IRect, t: image.Tile) Piece {
            return .{ .box = box, .n = t.n, .data = t.data, .lut = t.lut, .solid = t.solid };
        }

        fn fetch(ctx: *anyopaque, y: i32, x: i32, out: []cv.Pixel) void {
            const p: *const Piece = @ptrCast(@alignCast(ctx));
            const base = @as(usize, @intCast(y - p.box.y0)) * p.box.width() + @as(usize, @intCast(x - p.box.x0));
            if (p.n == 4) {
                @memcpy(std.mem.sliceAsBytes(out), p.data[base * 4 ..][0 .. out.len * 4]);
            } else if (p.lut) |l| {
                for (out, p.data[base..][0..out.len]) |*o, v| o.* = l[v];
            } else {
                const grey = p.data[base..][0..out.len];
                var i: usize = 0;
                // Each level three times over and a full alpha: four pixels from four bytes.
                while (i + 4 <= grey.len) : (i += 4) {
                    const g: @Vector(4, u8) = grey[i..][0..4].*;
                    const spread: @Vector(16, u8) = @shuffle(u8, g, undefined, [16]i32{ 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3 });
                    const px: @Vector(4, u32) = @bitCast(spread);
                    out[i..][0..4].* = px | @as(@Vector(4, u32), @splat(std.mem.nativeToLittle(u32, 0xff00_0000)));
                }
                while (i < grey.len) : (i += 1) out[i] = cv.rgb(grey[i], grey[i], grey[i]);
            }
        }
    };

    fn tileOf(it: *Interp, s: *const pdf.Stream, id: usize, sp: ?*const Space, use: image.Use, halves: u5) Allocator.Error!?image.Tile {
        const store = &it.cache.pictures;
        const slot = image.Store.Key{ .id = id, .use = use, .shift = halves };
        if (id != 0) {
            if (store.get(slot)) |t| return t;
        }
        // What a picture needs on the way is let go with it, not kept to the end of the page.
        var scratch = std.heap.ArenaAllocator.init(it.gpa);
        defer scratch.deinit();
        const t = (try image.load(it.doc, it.gpa, scratch.allocator(), s, sp, use, halves)) orelse return null;
        if (!store.put(slot, t)) try it.owned.append(it.gpa, t);
        return t;
    }

    /// The pixels of a picture where the matrix `m` (the unit square with the first row on top, to pixels) puts it.
    fn sized(it: *Interp, s: *const pdf.Stream, id: usize, sp: ?*const Space, use: image.Use, info: image.Info, m: Matrix) Allocator.Error!?Piece {
        const halves = image.halvings(info.w, info.h, m);
        const tw = (info.w + (@as(u32, 1) << halves) - 1) >> halves;
        const th = (info.h + (@as(u32, 1) << halves) - 1) >> halves;
        const dx: u32 = @min(@as(u32, @intFromFloat(@min(@as(f32, @floatCast(std.math.hypot(m.a, m.b))), 1e9))), info.w);
        const dy: u32 = @min(@as(u32, @intFromFloat(@min(@as(f32, @floatCast(std.math.hypot(m.c, m.d))), 1e9))), info.h);
        const down = dx < tw and dy < th;
        const store = &it.cache.pictures;
        const upright = m.b == 0 and m.c == 0 and m.a != 0 and m.d != 0;
        const sideways = m.a == 0 and m.d == 0 and m.b != 0 and m.c != 0;
        if (down and (upright or sideways)) {
            // Made smaller to the very pixels it covers, then set down as it is.
            const fw: u32 = @intFromFloat(@max(@abs(if (upright) m.a else m.b), 1));
            const fh: u32 = @intFromFloat(@max(@abs(if (upright) m.d else m.c), 1));
            if (fw > 1 << 15 or fh > 1 << 15) return null;
            var turn: u8 = 0;
            if (upright) {
                if (m.a < 0) turn |= 1;
                if (m.d < 0) turn |= 2;
            } else {
                turn = 4;
                if (m.c < 0) turn |= 1;
                if (m.b < 0) turn |= 2;
            }
            const ow = if (upright) fw else fh;
            const oh = if (upright) fh else fw;
            const x0 = geom.toInt(if (upright) @min(m.e, m.e + m.a) else @min(m.e, m.e + m.c));
            const y0 = geom.toInt(if (upright) @min(m.f, m.f + m.d) else @min(m.f, m.f + m.b));
            const box = geom.IRect{ .x0 = x0, .y0 = y0, .x1 = x0 + @as(i32, @intCast(ow)), .y1 = y0 + @as(i32, @intCast(oh)) };
            const slot = image.Store.Key{ .id = id, .use = use, .w = fw, .h = fh, .turn = turn | 0x80 };
            if (id != 0) {
                if (store.get(slot)) |t| return Piece.of(box, t);
            }
            const tile = (try it.tileOf(s, id, sp, use, halves)) orelse return null;
            var fitted = image.Tile{ .w = fw, .h = fh, .n = tile.n, .solid = tile.solid };
            fitted.data = try scaling.fit(it.gpa, tile.data, tile.w, tile.h, tile.n, fw, fh);
            if (turn != 0) {
                const t2 = image.turned(it.gpa, fitted, turn) catch |e| {
                    it.gpa.free(fitted.data);
                    return e;
                };
                it.gpa.free(fitted.data);
                fitted.data = t2;
            }
            fitted.w = ow;
            fitted.h = oh;
            if (tile.lut) |l| fitted.lut = it.gpa.dupe(cv.Pixel, l) catch null;
            if (!store.put(slot, fitted)) try it.owned.append(it.gpa, fitted);
            return Piece.of(box, fitted);
        }
        const box = m.box(.{ .x0 = 0, .y0 = 0, .x1 = 1, .y1 = 1 }).cover().meet(it.gs.clip.box).meet(it.canvas.surf.box);
        if (box.isEmpty()) return .{ .box = box, .n = 1, .data = &.{} };
        // Drawn larger or turned, it is kept as it lands in this very place: a page drawn again sets it down again.
        const spot = image.Store.Key{
            .id = id,
            .use = use,
            .turn = image.Store.fitted | image.Store.placed,
            .box = .{ box.x0, box.y0, box.x1, box.y1 },
            .mat = .{ @bitCast(m.a), @bitCast(m.b), @bitCast(m.c), @bitCast(m.d), @bitCast(m.e), @bitCast(m.f) },
        };
        if (id != 0) {
            if (store.get(spot)) |t| return .{ .box = box, .n = t.n, .data = t.data };
        }
        var tile = (try it.tileOf(s, id, sp, use, halves)) orelse return null;
        if (down and dx > 0 and dy > 0) {
            const slot = image.Store.Key{ .id = id, .use = use, .w = dx, .h = dy, .turn = 0x80 };
            const kept = if (id != 0) store.get(slot) else null;
            if (kept) |t| {
                tile = t;
            } else {
                var fitted = image.Tile{ .w = dx, .h = dy, .n = tile.n, .solid = tile.solid };
                fitted.data = try scaling.fit(it.gpa, tile.data, tile.w, tile.h, tile.n, dx, dy);
                if (tile.lut) |l| fitted.lut = it.gpa.dupe(cv.Pixel, l) catch null;
                if (!store.put(slot, fitted)) try it.owned.append(it.gpa, fitted);
                tile = fitted;
            }
        }
        const piece = (try it.slanted(tile, use, info, m, box)) orelse return null;
        const kept = image.Tile{ .w = @intCast(box.width()), .h = @intCast(box.height()), .n = piece.n, .data = @constCast(piece.data), .solid = false };
        if (!store.put(spot, kept)) it.owned.append(it.gpa, kept) catch |e| {
            kept.free(it.gpa);
            return e;
        };
        return piece;
    }

    /// A tile being sampled at places 14 bits finer than its samples.
    const Sampled = struct {
        src: []const u8,
        sw: u32,
        sh: u32,
        lut: ?[]const cv.Pixel,

        const one: i64 = 1 << 14;
        const half: i64 = one >> 1;

        /// One row of `to` bytes a pixel from samples of `n` bytes, starting at (u, v) and stepping by (du, dv).
        fn row(t: *const Sampled, comptime n: usize, comptime to: usize, comptime smooth: bool, u_at: i64, v_at: i64, du: i64, dv: i64, dst: []u8) void {
            const stride = @as(usize, t.sw) * n;
            if (t.sw == 0 or t.sh == 0 or t.src.len < stride * t.sh) return @memset(dst, 0);
            const wide: u64 = @as(u64, t.sw) << 14;
            const tall: u64 = @as(u64, t.sh) << 14;
            const last_x: i64 = t.sw - 1;
            const last_y: i64 = t.sh - 1;
            const src = t.src;
            var u = u_at;
            var v = v_at;
            const lean: i64 = if (smooth) half else 0;
            for (0..dst.len / to) |col| {
                defer {
                    u += du;
                    v += dv;
                }
                const o = dst[col * to ..][0..to];
                // One unsigned comparison for each way: a place before the tile wraps to a huge number.
                if (@as(u64, @bitCast(u +% lean)) >= wide or @as(u64, @bitCast(v +% lean)) >= tall) {
                    o.* = @splat(0);
                    continue;
                }
                var px: [n]u8 = undefined;
                if (smooth) {
                    // Inside, the place is at least half a sample before the first one and less than half past the last.
                    const ui = u >> 14;
                    const vi = v >> 14;
                    const uf: i32 = @intCast(u & (one - 1));
                    const vf: i32 = @intCast(v & (one - 1));
                    const x0: usize = @intCast(@max(ui, 0));
                    const x1: usize = @intCast(@min(ui + 1, last_x));
                    const y0: usize = @intCast(@max(vi, 0));
                    const y1: usize = @intCast(@min(vi + 1, last_y));
                    const r0 = src[y0 * stride ..][0..stride];
                    const r1 = src[y1 * stride ..][0..stride];
                    if (n == 1) {
                        const a: i32 = r0[x0];
                        const b: i32 = r0[x1];
                        const c: i32 = r1[x0];
                        const d: i32 = r1[x1];
                        const top = a + (((b - a) * uf) >> 14);
                        const bottom = c + (((d - c) * uf) >> 14);
                        px[0] = @truncate(@as(u32, @bitCast(top + (((bottom - top) * vf) >> 14))));
                    } else {
                        const V = @Vector(n, i32);
                        const a: V = @as(@Vector(n, u8), r0[x0 * n ..][0..n].*);
                        const b: V = @as(@Vector(n, u8), r0[x1 * n ..][0..n].*);
                        const c: V = @as(@Vector(n, u8), r1[x0 * n ..][0..n].*);
                        const d: V = @as(@Vector(n, u8), r1[x1 * n ..][0..n].*);
                        const uv: V = @splat(uf);
                        const vv: V = @splat(vf);
                        const top = a + (((b - a) * uv) >> @splat(14));
                        const bottom = c + (((d - c) * uv) >> @splat(14));
                        const mixed: @Vector(n, u32) = @bitCast(top + (((bottom - top) * vv) >> @splat(14)));
                        px = @as(@Vector(n, u8), @truncate(mixed));
                    }
                } else {
                    const at = (@as(usize, @intCast(v >> 14)) * t.sw + @as(usize, @intCast(u >> 14))) * n;
                    px = src[at..][0..n].*;
                }
                if (to == n) {
                    o.* = px;
                } else if (to == 4) {
                    const word: cv.Pixel = if (t.lut) |l| l[px[0]] else cv.rgb(px[0], px[0], px[0]);
                    o.* = @bitCast(word);
                } else unreachable;
            }
        }
    };

    /// Samples a tile through a matrix into the pixels of `box`: between its samples when it is drawn larger, up to
    /// twice, or turned; the nearest sample otherwise.
    fn slanted(it: *Interp, tile: image.Tile, use: image.Use, info: image.Info, m: Matrix, box: geom.IRect) Allocator.Error!?Piece {
        const to_px = Matrix.scale(1.0 / @as(f64, @floatFromInt(tile.w)), 1.0 / @as(f64, @floatFromInt(tile.h))).mul(m);
        const inv = to_px.invert() orelse return null;
        const wide = std.math.hypot(m.a, m.b);
        const tall = std.math.hypot(m.c, m.d);
        const tw: f64 = @floatFromInt(tile.w);
        const th: f64 = @floatFromInt(tile.h);
        var smooth = !m.rectilinear() or wide > tw or tall > th;
        if (!info.interpolate and (wide > tw * 2 or tall > th * 2)) smooth = false;
        const one: i64 = 1 << 14;
        const half: i64 = one >> 1;
        const fa: i64 = @intFromFloat(std.math.clamp(inv.a * 16384.0, -1e15, 1e15));
        const fb: i64 = @intFromFloat(std.math.clamp(inv.b * 16384.0, -1e15, 1e15));
        const w = box.width();
        const h = box.height();
        const out_n: usize = if (use == .picture) 4 else 1;
        if (tile.n != 1 and tile.n != 4) return null;
        if (out_n == 1 and tile.n != 1) return null;
        const out = try bulk.alloc(it.gpa, u8, w * h * out_n);
        const from = Sampled{ .src = tile.data, .sw = tile.w, .sh = tile.h, .lut = tile.lut };
        for (0..h) |row| {
            const yy: f64 = @as(f64, @floatFromInt(box.y0)) + @as(f64, @floatFromInt(row)) + 0.5;
            const xx: f64 = @as(f64, @floatFromInt(box.x0)) + 0.5;
            var u: i64 = @intFromFloat(std.math.clamp((inv.a * xx + inv.c * yy + inv.e) * 16384.0, -1e15, 1e15));
            var v: i64 = @intFromFloat(std.math.clamp((inv.b * xx + inv.d * yy + inv.f) * 16384.0, -1e15, 1e15));
            if (smooth) {
                u -= half;
                v -= half;
            }
            const dst = out[row * w * out_n ..][0 .. w * out_n];
            switch (tile.n) {
                inline 1, 4 => |n| switch (out_n) {
                    inline 1, 4 => |to| if (smooth) from.row(n, to, true, u, v, fa, fb, dst) else from.row(n, to, false, u, v, fa, fb, dst),
                    else => unreachable,
                },
                else => unreachable,
            }
        }
        return .{ .box = box, .n = @intCast(out_n), .data = out };
    }

    /// Draws a picture into the unit square of the current matrix.
    /// A picture's colours as a group of four inks leaves them; the kept picture is not touched.
    fn pressPiece(it: *Interp, piece: *Piece, ground: color.Kind) Allocator.Error!void {
        if (piece.n == 1) {
            const lut = try it.a.alloc(cv.Pixel, 256);
            for (lut, 0..) |*px, level| {
                // Without a table of its own a picture of one byte is plain grey.
                const from: cv.Pixel = if (piece.lut) |l| l[level] else cv.rgb(@intCast(level), @intCast(level), @intCast(level));
                const c = press.of(if (piece.lut == null) .gray else ground, .{ @truncate(from), @truncate(from >> 8), @truncate(from >> 16) });
                px.* = cv.rgb(c[0], c[1], c[2]) | (from & 0xff00_0000);
            }
            piece.lut = lut;
            return;
        }
        if (piece.n != 4 or ground == .cmyk) return;
        const made = try it.a.alloc(u8, piece.data.len);
        press.pixels(ground, made, piece.data);
        piece.data = made;
    }

    fn picture(it: *Interp, res: ?*const Dict, s: *const pdf.Stream, id: usize) Allocator.Error!void {
        const doc = it.doc;
        const d = &s.dict;
        const info = image.Info.of(doc, d) orelse return;
        const m = image.gridfit((Matrix{ .a = 1, .d = -1, .f = 1 }).mul(it.gs.ctm));
        const seen = m.box(.{ .x0 = 0, .y0 = 0, .x1 = 1, .y1 = 1 }).cover().meet(it.gs.clip.box).meet(it.canvas.surf.box);
        if (seen.isEmpty()) return;
        var ink = it.paintOf(&it.gs.fill, it.gs.fill_alpha);
        if (info.stencil) {
            if (!it.gs.fill.marks) return;
            if (!it.gs.fill.pattern.isNull()) {
                const pd = it.gs.fill.pattern.asDict();
                it.gaps.note(if (pd != null and doc.get(pd.?, "PatternType").toInt() == 2) .shading else .tiling);
            }
            const piece = (try it.sized(s, id, null, .stencil, info, m)) orelse return it.gaps.note(.image);
            if (piece.data.len == 0) return;
            return it.canvas.stamp(try it.clipNow(), piece.box.x0, piece.box.y0, piece.box.width(), piece.box.height(), piece.data, ink);
        }
        var cs = doc.get(d, "ColorSpace");
        if (cs.isNull()) cs = doc.get(d, "CS");
        const sp = if (cs.isNull()) null else try it.space(res, cs);
        var piece = (try it.sized(s, id, sp, .picture, info, m)) orelse return it.gaps.note(.image);
        if (piece.data.len == 0) return;
        if (it.press) try it.pressPiece(&piece, if (sp) |x| x.ground() else .rgb);
        ink.shader = .{ .ctx = @ptrCast(&piece), .fetch = Piece.fetch, .solid = piece.solid };

        var mask: ?Piece = null;
        const soft = doc.get(d, "SMask");
        const hard = doc.get(d, "Mask");
        if (soft == .stream or hard == .stream) {
            const ms = if (soft == .stream) soft.stream else hard.stream;
            const use: image.Use = if (soft == .stream) .alpha else .stencil;
            if (image.Info.of(doc, &ms.dict)) |minfo| {
                mask = (try it.sized(ms, ms.num, null, use, minfo, m)) orelse {
                    it.gaps.note(.image);
                    return;
                };
            }
        }
        if (mask) |k| {
            const both = k.box.meet(piece.box);
            if (both.isEmpty() or k.data.len == 0) return;
            var map = k.data;
            if (!both.eql(k.box)) {
                const w = both.width();
                const cut = try it.a.alloc(u8, w * both.height());
                for (0..both.height()) |row| {
                    const from = (@as(usize, @intCast(both.y0 - k.box.y0)) + row) * k.box.width() + @as(usize, @intCast(both.x0 - k.box.x0));
                    @memcpy(cut[row * w ..][0..w], k.data[from..][0..w]);
                }
                map = cut;
            }
            return it.canvas.stamp(try it.clipNow(), both.x0, both.y0, both.width(), both.height(), map, ink);
        }
        try it.canvas.fillBox(try it.clipNow(), piece.box, ink);
    }
};

fn capOf(v: i64) pathing.Cap {
    return switch (v) {
        1 => .round,
        2 => .square,
        else => .butt,
    };
}

fn joinOf(v: i64) pathing.Join {
    return switch (v) {
        1 => .round,
        2 => .bevel,
        else => .miter,
    };
}

fn blendOf(name: []const u8) cv.Blend {
    const names = [_]struct { []const u8, cv.Blend }{
        .{ "Multiply", .multiply },     .{ "Screen", .screen },         .{ "Overlay", .overlay },
        .{ "Darken", .darken },         .{ "Lighten", .lighten },       .{ "ColorDodge", .color_dodge },
        .{ "ColorBurn", .color_burn },  .{ "HardLight", .hard_light },  .{ "SoftLight", .soft_light },
        .{ "Difference", .difference }, .{ "Exclusion", .exclusion },   .{ "Hue", .hue },
        .{ "Saturation", .saturation }, .{ "Color", .color },           .{ "Luminosity", .luminosity },
    };
    for (names) |n| {
        if (pdf.eq(name, n[0])) return n[1];
    }
    return .normal;
}

/// A page drawn: the pixels of the wanted window.
pub const Shot = struct {
    surf: cv.Surface,
    gaps: Gaps,
};

/// The matrix from a page's own space to pixels at `zoom`, with the page's top left at the origin.
pub fn pageMatrix(pg: pdf.Page, zoom: f64) Matrix {
    const z = zoom * pg.unit;
    const w0 = (pg.x1 - pg.x0) * z;
    const h0 = (pg.y1 - pg.y0) * z;
    const base = Matrix{ .a = z, .d = -z, .e = -pg.x0 * z, .f = pg.y1 * z };
    return switch (pg.rotate) {
        90 => base.mul(.{ .a = 0, .b = 1, .c = -1, .d = 0, .e = h0, .f = 0 }),
        180 => base.mul(.{ .a = -1, .b = 0, .c = 0, .d = -1, .e = w0, .f = h0 }),
        270 => base.mul(.{ .a = 0, .b = -1, .c = 1, .d = 0, .e = 0, .f = w0 }),
        else => base,
    };
}

/// The page's size in pixels at `zoom`, as mupdf rounds it.
pub fn pageSize(pg: pdf.Page, zoom: f64) [2]i32 {
    const s = pg.size();
    return .{ geom.toInt(@ceil(s[0] * zoom - 0.001)), geom.toInt(@ceil(s[1] * zoom - 0.001)) };
}

/// What a run gathers for the text of a page.
pub const Capture = struct {
    a: Allocator,
    chars: std.ArrayList(textm.Ch) = .empty,
    marks: std.ArrayList(textm.Mark) = .empty,

    fn mark(cap: *Capture, r: geom.Rect) Allocator.Error!void {
        if (!(r.x1 - r.x0 > 0) and !(r.y1 - r.y0 > 0)) return;
        try cap.marks.append(cap.a, .{ .at = cap.chars.items.len, .rect = .{ .x0 = @floatCast(r.x0), .y0 = @floatCast(r.y0), .x1 = @floatCast(r.x1), .y1 = @floatCast(r.y1) } });
    }
};

/// The text of page `n` in points from its top left, with everything from `a`.
pub fn pageText(doc: *pdf.Doc, cache: *Cache, gpa: Allocator, a: Allocator, n: usize) Allocator.Error!?textm.Page {
    cache.trim(doc);
    const pg = doc.page(n) orelse return null;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const nowhere = geom.IRect{ .x0 = 0, .y0 = 0, .x1 = 1, .y1 = 1 };
    var surf = try cv.Surface.init(gpa, nowhere, cv.rgb(255, 255, 255));
    defer surf.deinit(gpa);
    var canvas = cv.Canvas.init(gpa, &surf);
    defer canvas.deinit();
    var gaps = Gaps{};
    var cap = Capture{ .a = a };
    var it = Interp.init(doc, cache, gpa, arena.allocator(), &canvas, &gaps, pageMatrix(pg, 1), nowhere);
    defer it.deinit();
    it.draw = false;
    it.capture = &cap;
    const body = try doc.contents(arena.allocator(), pg);
    try it.run(pg.resources, body);
    var page = try textm.Page.build(a, cap.chars.items);
    page.marks = cap.marks.items;
    const size = pg.size();
    page.w = @floatCast(size[0]);
    page.h = @floatCast(size[1]);
    const styles = try a.alloc(textm.Style, cache.fonts.count() + 1);
    @memset(styles, .{});
    var each = cache.fonts.valueIterator();
    while (each.next()) |f| {
        if (f.*.id < styles.len) styles[f.*.id] = .{ .bold = f.*.bold, .italic = f.*.italic, .mono = f.*.mono };
    }
    page.styles = styles;
    return page;
}

/// Draws the part `want` of page `n` at `zoom`.
pub fn render(doc: *pdf.Doc, cache: *Cache, gpa: Allocator, n: usize, zoom: f64, want: geom.IRect) Allocator.Error!?Shot {
    cache.trim(doc);
    const pg = doc.page(n) orelse return null;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    var shot = Shot{ .surf = try cv.Surface.init(gpa, want, cv.rgb(255, 255, 255)), .gaps = .{} };
    errdefer shot.surf.deinit(gpa);
    var canvas = cv.Canvas.init(gpa, &shot.surf);
    defer canvas.deinit();
    const size = pageSize(pg, zoom);
    const whole = geom.IRect{ .x0 = 0, .y0 = 0, .x1 = size[0], .y1 = size[1] };
    var it = Interp.init(doc, cache, gpa, arena.allocator(), &canvas, &shot.gaps, pageMatrix(pg, zoom), whole.meet(want));
    defer it.deinit();
    if (pg.cropped) {
        var edge = Path{};
        defer edge.deinit(gpa);
        try edge.rect(gpa, pg.x0, pg.y0, pg.x1 - pg.x0, pg.y1 - pg.y0);
        try it.clipPath(&edge, it.gs.ctm, .nonzero);
    }
    const body = try doc.contents(arena.allocator(), pg);
    try it.save();
    it.floor = it.stack.items.len;
    it.press = try it.fourInks(pg.resources, doc.getDict(pg.dict, "Group"));
    try it.run(pg.resources, body);
    it.press = false;
    while (it.stack.items.len > it.floor) it.restore();
    it.floor = 0;
    it.restore();
    try it.annotations(pg);
    while (it.stack.items.len > 0) it.restore();
    return shot;
}

test "a page whose group is in four inks loses its plain colours, and a form of that kind on a plain page too" {
    const gpa = std.testing.allocator;
    const head = "%PDF-1.4\n" ++
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n" ++
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n";
    const rest = "4 0 obj\n<< /Length 0 >>\nstream\n" ++
        "1 0 0 rg 0 0 10 10 re f\n" ++
        "0 g 10 0 10 10 re f\n" ++
        "0 0 0 1 k 20 0 10 10 re f\n" ++
        "/F Do\n" ++
        "\nendstream\nendobj\n" ++
        "5 0 obj\n<< /Type /XObject /Subtype /Form /BBox [30 0 40 10] /Group << /S /Transparency /CS /DeviceCMYK >> /Length 0 >>\nstream\n" ++
        "0 0 1 rg 30 0 10 10 re f\n" ++
        "\nendstream\nendobj\n";
    const plain = head ++ "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 10] /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> >>\nendobj\n" ++ rest;
    const inked = head ++ "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 10] /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> " ++
        "/Group << /S /Transparency /CS /DeviceCMYK >> >>\nendobj\n" ++ rest;
    var black_ink: cv.Pixel = 0;
    for ([_][]const u8{ plain, inked }, 0..) |body, i| {
        const doc = try pdf.Doc.open(gpa, body);
        defer doc.close();
        var cache = Cache.init(gpa);
        defer cache.deinit();
        var shot = (try render(doc, &cache, gpa, 0, 1, .{ .x0 = 0, .y0 = 0, .x1 = 40, .y1 = 10 })).?;
        defer shot.surf.deinit(gpa);
        const px = shot.surf.px;
        try std.testing.expectEqual(if (i == 0) cv.rgb(255, 0, 0) else cv.rgb(237, 30, 36), px[5 * 40 + 5]);
        try std.testing.expectEqual(if (i == 0) cv.rgb(0, 0, 0) else cv.rgb(35, 31, 32), px[5 * 40 + 15]);
        // Four inks come out the same on both.
        if (i == 0) black_ink = px[5 * 40 + 25] else try std.testing.expectEqual(black_ink, px[5 * 40 + 25]);
        try std.testing.expectEqual(cv.rgb(59, 83, 164), px[5 * 40 + 35]);
    }
}

test "a page of boxes" {
    const gpa = std.testing.allocator;
    const body = "%PDF-1.4\n" ++
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n" ++
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n" ++
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 20] /Contents 4 0 R >>\nendobj\n" ++
        "4 0 obj\n<< /Length 0 >>\nstream\n" ++
        "1 0 0 rg 0 0 10 10 re f\n" ++
        "q 0 0 1 RG 4 w 20 0 m 20 20 l S Q\n" ++
        "q 30 10 10 10 re W n 0 g 0 0 40 20 re f Q\n" ++
        "0 1 0 rg 30 0 5 5 re f\n" ++
        "\nendstream\nendobj\n";
    const doc = try pdf.Doc.open(gpa, body);
    defer doc.close();
    var cache = Cache.init(gpa);
    defer cache.deinit();
    var shot = (try render(doc, &cache, gpa, 0, 1, .{ .x0 = 0, .y0 = 0, .x1 = 40, .y1 = 20 })).?;
    defer shot.surf.deinit(gpa);
    const px = shot.surf.px;
    try std.testing.expectEqual(@as(u32, 0), shot.gaps.bits());
    // The page's y runs up, the picture's down.
    try std.testing.expectEqual(cv.rgb(255, 0, 0), px[19 * 40 + 0]);
    try std.testing.expectEqual(cv.rgb(255, 0, 0), px[10 * 40 + 9]);
    try std.testing.expectEqual(cv.rgb(255, 255, 255), px[9 * 40 + 9]);
    try std.testing.expectEqual(cv.rgb(0, 0, 255), px[5 * 40 + 18]);
    try std.testing.expectEqual(cv.rgb(0, 0, 255), px[5 * 40 + 21]);
    try std.testing.expectEqual(cv.rgb(255, 255, 255), px[5 * 40 + 22]);
    try std.testing.expectEqual(cv.rgb(0, 0, 0), px[5 * 40 + 35]);
    try std.testing.expectEqual(cv.rgb(255, 255, 255), px[5 * 40 + 29]);
    try std.testing.expectEqual(cv.rgb(255, 255, 255), px[12 * 40 + 35]);
    try std.testing.expectEqual(cv.rgb(0, 255, 0), px[17 * 40 + 32]);

    // A window of the page at twice the size has the same picture.
    var part = (try render(doc, &cache, gpa, 0, 2, .{ .x0 = 30, .y0 = 4, .x1 = 50, .y1 = 14 })).?;
    defer part.surf.deinit(gpa);
    try std.testing.expectEqual(cv.rgb(0, 0, 255), part.surf.px[0 * 20 + 6]);
    try std.testing.expectEqual(cv.rgb(255, 255, 255), part.surf.px[0 * 20 + 5]);
    try std.testing.expectEqual(cv.rgb(255, 255, 255), part.surf.px[9 * 20 + 14]);
}

test "text in a font the file does not carry" {
    const gpa = std.testing.allocator;
    const body = "%PDF-1.4\n" ++
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n" ++
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n" ++
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R " ++
        "/Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>\nendobj\n" ++
        "4 0 obj\n<< /Length 0 >>\nstream\n" ++
        "BT /F1 40 Tf 10 30 Td (HI) Tj ET\n" ++
        "\nendstream\nendobj\n";
    const doc = try pdf.Doc.open(gpa, body);
    defer doc.close();
    var cache = Cache.init(gpa);
    defer cache.deinit();
    var shot = (try render(doc, &cache, gpa, 0, 1, .{ .x0 = 0, .y0 = 0, .x1 = 200, .y1 = 100 })).?;
    defer shot.surf.deinit(gpa);
    if (shot.gaps.bits() != 0) return error.SkipZigTest;
    // The stem of the H is black from the baseline to the top of the capitals, and nothing is drawn below.
    var dark: usize = 0;
    var below: usize = 0;
    for (0..100) |y| {
        for (0..200) |x| {
            if (shot.surf.px[y * 200 + x] & 0xff < 128) {
                dark += 1;
                if (y > 71) below += 1;
            }
        }
    }
    try std.testing.expect(dark > 300 and dark < 1500);
    try std.testing.expectEqual(@as(usize, 0), below);
    try std.testing.expectEqual(cv.rgb(0, 0, 0), shot.surf.px[55 * 200 + 15]);
}

test "the text of a page and what else was drawn" {
    const gpa = std.testing.allocator;
    const widths = comptime all: {
        var w: []const u8 = "";
        for (0..256) |_| w = w ++ "500 ";
        break :all w;
    };
    const body = "%PDF-1.4\n" ++
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n" ++
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n" ++
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n" ++
        "4 0 obj\n<< /Length 0 >>\nstream\n" ++
        "BT /F1 10 Tf 20 80 Td (Hi) Tj 13 0 Td (you\\002) Tj 0 -12 Td (two) Tj ET\n" ++
        "0 0 1 rg 20 20 50 30 re f\n" ++
        "1 g 0 0 5 5 re f\n" ++
        "\nendstream\nendobj\n" ++
        "5 0 obj\n<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << >> " ++
        "/Encoding << /Type /Encoding /Differences [2 /fi 72 /H 105 /i 111 /o 116 /t.alt /u 119 /w 121 /y] >> " ++
        "/FirstChar 0 /LastChar 255 /Widths [" ++ widths ++ "] >>\nendobj\n";
    const doc = try pdf.Doc.open(gpa, body);
    defer doc.close();
    var cache = Cache.init(gpa);
    defer cache.deinit();
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    const page = (try pageText(doc, &cache, gpa, arena.allocator(), 0)).?;
    try std.testing.expectEqual(@as(f32, 200), page.w);
    try std.testing.expectEqual(@as(usize, 2), page.lines.len);
    var line: std.ArrayList(u8) = .empty;
    defer line.deinit(gpa);
    for (page.lines[0].chars) |c| try textm.pushUtf8(&line, gpa, c.u);
    // A gap became a space, and the ligature came apart.
    try std.testing.expectEqualStrings("Hi youfi", line.items);
    const h = page.lines[0].chars[0];
    try std.testing.expectEqual(@as(f32, 20), h.x0);
    try std.testing.expectEqual(@as(f32, 20), h.y0);
    try std.testing.expectEqual(@as(f32, 25), h.x1);
    try std.testing.expectEqual(@as(f32, 10), h.size);
    try std.testing.expectEqual(@as(u32, 't'), page.lines[1].chars[0].u);
    // The blue box is a mark made after all eight characters; the white one is none.
    try std.testing.expectEqual(@as(usize, 1), page.marks.len);
    try std.testing.expectEqual(@as(usize, 10), page.marks[0].at);
    try std.testing.expectEqual(@as(f32, 50), page.marks[0].rect.y0);
    try std.testing.expectEqual(@as(f32, 80), page.marks[0].rect.y1);
}
