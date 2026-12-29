//! PDF functions: sampled, exponential, stitching and PostScript calculator.
const std = @import("std");
const pdf = @import("pdf.zig");
const Allocator = std.mem.Allocator;
const Obj = pdf.Obj;

pub const max_in = 8;
pub const max_out = 32;

const Op = enum(u8) {
    push,
    jump_if_false,
    jump,
    abs,
    add,
    atan,
    ceiling,
    cos,
    cvi,
    cvr,
    div,
    exp,
    floor,
    idiv,
    ln,
    log,
    mod,
    mul,
    neg,
    round,
    sin,
    sqrt,
    sub,
    truncate,
    @"and",
    bitshift,
    eq,
    false,
    ge,
    gt,
    le,
    lt,
    ne,
    not,
    @"or",
    true,
    xor,
    copy,
    dup,
    exch,
    index,
    pop,
    roll,
};

const Step = struct { op: Op, v: f64 = 0 };

pub const Function = struct {
    m: usize,
    n: usize,
    domain: [max_in][2]f64 = @splat(.{ 0, 1 }),
    range: [max_out][2]f64 = @splat(.{ 0, 1 }),
    has_range: bool = false,
    kind: union(enum) {
        sampled: struct { size: [max_in]u32, bps: u32, encode: [max_in][2]f64, decode: [max_out][2]f64, data: []const u8 },
        power: struct { c0: [max_out]f64, c1: [max_out]f64, e: f64 },
        stitch: struct { parts: []const *const Function, bounds: []const f64, encode: []const [2]f64 },
        calc: []const Step,
        /// Several functions of the same input, each giving one output.
        each: []const *const Function,
    },

    fn sample(f: *const Function, at: usize, k: usize) f64 {
        const s = f.kind.sampled;
        const bit = (at * f.n + k) * s.bps;
        const byte = bit / 8;
        if (byte >= s.data.len) return 0;
        switch (s.bps) {
            8 => return @as(f64, @floatFromInt(s.data[byte])) / 255.0,
            16 => {
                if (byte + 1 >= s.data.len) return 0;
                return @as(f64, @floatFromInt(@as(u32, s.data[byte]) << 8 | s.data[byte + 1])) / 65535.0;
            },
            32 => {
                if (byte + 3 >= s.data.len) return 0;
                const v = @as(u32, s.data[byte]) << 24 | @as(u32, s.data[byte + 1]) << 16 | @as(u32, s.data[byte + 2]) << 8 | s.data[byte + 3];
                return @as(f64, @floatFromInt(v)) / 4294967295.0;
            },
            else => {
                var v: u32 = 0;
                for (0..s.bps) |i| {
                    const b = bit + i;
                    if (b / 8 >= s.data.len) return 0;
                    v = v << 1 | ((s.data[b / 8] >> @intCast(7 - b % 8)) & 1);
                }
                return @as(f64, @floatFromInt(v)) / @as(f64, @floatFromInt((@as(u64, 1) << @intCast(s.bps)) - 1));
            },
        }
    }

    pub fn eval(f: *const Function, in: []const f64, out: []f64) void {
        var x: [max_in]f64 = @splat(0);
        for (0..f.m) |i| {
            const v = if (i < in.len) in[i] else 0;
            x[i] = std.math.clamp(if (v == v) v else 0, f.domain[i][0], f.domain[i][1]);
        }
        const n = @min(f.n, out.len);
        switch (f.kind) {
            .sampled => |s| {
                var lo: [max_in]usize = undefined;
                var frac: [max_in]f64 = undefined;
                for (0..f.m) |i| {
                    const d = f.domain[i];
                    const top: f64 = @floatFromInt(s.size[i] - 1);
                    var e = if (d[1] > d[0]) s.encode[i][0] + (x[i] - d[0]) * (s.encode[i][1] - s.encode[i][0]) / (d[1] - d[0]) else s.encode[i][0];
                    e = std.math.clamp(e, 0, top);
                    const fl = @floor(e);
                    lo[i] = @intFromFloat(fl);
                    frac[i] = e - fl;
                    if (lo[i] + 1 >= s.size[i]) {
                        lo[i] = s.size[i] - 1;
                        frac[i] = 0;
                    }
                }
                for (0..n) |k| {
                    var acc: f64 = 0;
                    for (0..@as(usize, 1) << @intCast(f.m)) |corner| {
                        var weight: f64 = 1;
                        var at: usize = 0;
                        var stride: usize = 1;
                        for (0..f.m) |i| {
                            const up = (corner >> @intCast(i)) & 1;
                            weight *= if (up == 1) frac[i] else 1 - frac[i];
                            at += (lo[i] + up) * stride;
                            stride *= s.size[i];
                        }
                        if (weight != 0) acc += weight * f.sample(at, k);
                    }
                    out[k] = s.decode[k][0] + acc * (s.decode[k][1] - s.decode[k][0]);
                }
            },
            .power => |p| {
                const t = if (p.e == 1) x[0] else std.math.pow(f64, @max(x[0], 0), p.e);
                for (0..n) |k| out[k] = p.c0[k] + t * (p.c1[k] - p.c0[k]);
            },
            .stitch => |s| {
                const parts = s.parts.len;
                var i: usize = 0;
                while (i < s.bounds.len and i + 1 < parts and x[0] >= s.bounds[i]) i += 1;
                const lo_b = if (i == 0) f.domain[0][0] else s.bounds[i - 1];
                const hi_b = if (i < s.bounds.len) s.bounds[i] else f.domain[0][1];
                const en = s.encode[i];
                const t = if (hi_b > lo_b) en[0] + (x[0] - lo_b) * (en[1] - en[0]) / (hi_b - lo_b) else en[0];
                s.parts[i].eval(&.{t}, out);
            },
            .calc => |steps| run(steps, x[0..f.m], out[0..n]),
            .each => |fs| {
                for (0..n) |k| {
                    var one: [1]f64 = .{0};
                    if (k < fs.len) fs[k].eval(in, &one);
                    out[k] = one[0];
                }
                return;
            },
        }
        if (f.has_range) {
            for (0..n) |k| out[k] = std.math.clamp(out[k], f.range[k][0], f.range[k][1]);
        }
    }
};

fn run(steps: []const Step, in: []const f64, out: []f64) void {
    var st: [100]f64 = undefined;
    var sp: usize = 0;
    for (in) |v| {
        st[sp] = v;
        sp += 1;
    }
    var pc: usize = 0;
    var budget: usize = 100000;
    while (pc < steps.len and budget > 0) : (budget -= 1) {
        const s = steps[pc];
        pc += 1;
        switch (s.op) {
            .push => {
                if (sp < st.len) {
                    st[sp] = s.v;
                    sp += 1;
                }
            },
            .jump => pc = @intFromFloat(s.v),
            .jump_if_false => {
                if (sp == 0) break;
                sp -= 1;
                if (st[sp] == 0) pc = @intFromFloat(s.v);
            },
            .true => {
                if (sp < st.len) {
                    st[sp] = 1;
                    sp += 1;
                }
            },
            .false => {
                if (sp < st.len) {
                    st[sp] = 0;
                    sp += 1;
                }
            },
            .abs, .ceiling, .cos, .cvi, .cvr, .exp, .floor, .ln, .log, .neg, .round, .sin, .sqrt, .truncate, .not => {
                if (sp < 1) break;
                const a = st[sp - 1];
                st[sp - 1] = switch (s.op) {
                    .abs => @abs(a),
                    .ceiling => @ceil(a),
                    .cos => @cos(a * std.math.pi / 180.0),
                    .cvi, .truncate => @trunc(a),
                    .cvr => a,
                    .exp => a,
                    .floor => @floor(a),
                    .ln => if (a > 0) @log(a) else 0,
                    .log => if (a > 0) @log10(a) else 0,
                    .neg => -a,
                    .round => @floor(a + 0.5),
                    .sin => @sin(a * std.math.pi / 180.0),
                    .sqrt => if (a > 0) @sqrt(a) else 0,
                    .not => if (a == 0) 1 else if (a == 1) 0 else @floatFromInt(~@as(i32, @intFromFloat(std.math.clamp(a, -2e9, 2e9)))),
                    else => unreachable,
                };
                if (s.op == .exp) {
                    // `exp` takes two: base and exponent.
                    if (sp < 2) break;
                    st[sp - 2] = std.math.pow(f64, st[sp - 2], a);
                    sp -= 1;
                }
            },
            .add, .atan, .div, .idiv, .mod, .mul, .sub, .@"and", .bitshift, .eq, .ge, .gt, .le, .lt, .ne, .@"or", .xor => {
                if (sp < 2) break;
                const b = st[sp - 1];
                const a = st[sp - 2];
                sp -= 1;
                const ai: i32 = @intFromFloat(std.math.clamp(if (a == a) a else 0, -2e9, 2e9));
                const bi: i32 = @intFromFloat(std.math.clamp(if (b == b) b else 0, -2e9, 2e9));
                st[sp - 1] = switch (s.op) {
                    .add => a + b,
                    .sub => a - b,
                    .mul => a * b,
                    .div => if (b != 0) a / b else 0,
                    .idiv => if (bi != 0) @floatFromInt(@divTrunc(ai, bi)) else 0,
                    .mod => if (bi != 0) @floatFromInt(@rem(ai, bi)) else 0,
                    .atan => blk: {
                        var d = std.math.atan2(a, b) * 180.0 / std.math.pi;
                        if (d < 0) d += 360;
                        break :blk d;
                    },
                    .@"and" => @floatFromInt(ai & bi),
                    .@"or" => @floatFromInt(ai | bi),
                    .xor => @floatFromInt(ai ^ bi),
                    .bitshift => @floatFromInt(if (bi >= 0) ai << @intCast(@min(bi, 31)) else ai >> @intCast(@min(-bi, 31))),
                    .eq => @floatFromInt(@intFromBool(a == b)),
                    .ne => @floatFromInt(@intFromBool(a != b)),
                    .ge => @floatFromInt(@intFromBool(a >= b)),
                    .gt => @floatFromInt(@intFromBool(a > b)),
                    .le => @floatFromInt(@intFromBool(a <= b)),
                    .lt => @floatFromInt(@intFromBool(a < b)),
                    else => unreachable,
                };
            },
            .dup => {
                if (sp < 1 or sp >= st.len) break;
                st[sp] = st[sp - 1];
                sp += 1;
            },
            .pop => {
                if (sp < 1) break;
                sp -= 1;
            },
            .exch => {
                if (sp < 2) break;
                std.mem.swap(f64, &st[sp - 1], &st[sp - 2]);
            },
            .copy => {
                if (sp < 1) break;
                sp -= 1;
                const k = st[sp];
                if (!(k >= 0) or k > @as(f64, @floatFromInt(sp))) break;
                const c: usize = @intFromFloat(k);
                if (sp + c > st.len) break;
                for (0..c) |i| st[sp + i] = st[sp - c + i];
                sp += c;
            },
            .index => {
                if (sp < 1) break;
                const k = st[sp - 1];
                if (!(k >= 0) or k + 1 >= @as(f64, @floatFromInt(sp))) break;
                st[sp - 1] = st[sp - 2 - @as(usize, @intFromFloat(k))];
            },
            .roll => {
                if (sp < 2) break;
                const j = st[sp - 1];
                const cnt = st[sp - 2];
                sp -= 2;
                if (!(cnt >= 1) or cnt > @as(f64, @floatFromInt(sp)) or j != j) continue;
                const c: usize = @intFromFloat(cnt);
                const by: usize = @intCast(@mod(@as(i64, @intFromFloat(std.math.clamp(j, -1e9, 1e9))), @as(i64, @intCast(c))));
                std.mem.rotate(f64, st[sp - c .. sp], c - by);
            },
        }
    }
    for (out, 0..) |*o, k| {
        const from = sp -| out.len;
        o.* = if (from + k < sp) st[from + k] else 0;
    }
}

fn compile(a: Allocator, src: []const u8) Allocator.Error![]const Step {
    var steps: std.ArrayList(Step) = .empty;
    var opens: std.ArrayList(usize) = .empty;
    defer opens.deinit(a);
    // For each open brace: where its block began; for a closed block: where it began and ended.
    var blocks: std.ArrayList([2]usize) = .empty;
    defer blocks.deinit(a);
    var lex = pdf.Lexer{ .data = src };
    while (true) {
        const t = try lex.next(a);
        switch (t) {
            .eof => break,
            .int => |v| try steps.append(a, .{ .op = .push, .v = @floatFromInt(v) }),
            .real => |v| try steps.append(a, .{ .op = .push, .v = v }),
            .keyword => |k| {
                if (pdf.eq(k, "{")) {
                    // A jump whose target is filled in once the block's use is known.
                    try steps.append(a, .{ .op = .jump, .v = 0 });
                    try opens.append(a, steps.items.len);
                } else if (pdf.eq(k, "}")) {
                    const begin = opens.pop() orelse continue;
                    if (opens.items.len == 0 and blocks.items.len == 0 and begin == 1) {
                        // The outermost braces: the body runs straight through.
                        steps.items[0] = .{ .op = .jump, .v = 1 };
                        continue;
                    }
                    try blocks.append(a, .{ begin, steps.items.len });
                } else if (pdf.eq(k, "if")) {
                    const b = blocks.pop() orelse continue;
                    steps.items[b[0] - 1] = .{ .op = .jump_if_false, .v = @floatFromInt(b[1]) };
                } else if (pdf.eq(k, "ifelse")) {
                    const no = blocks.pop() orelse continue;
                    const yes = blocks.pop() orelse continue;
                    steps.items[yes[0] - 1] = .{ .op = .jump_if_false, .v = @floatFromInt(no[0]) };
                    steps.items[no[0] - 1] = .{ .op = .jump, .v = @floatFromInt(no[1]) };
                } else {
                    const op = std.meta.stringToEnum(Op, k) orelse continue;
                    if (@intFromEnum(op) > @intFromEnum(Op.jump)) try steps.append(a, .{ .op = op });
                }
            },
            else => {},
        }
    }
    return steps.items;
}

fn pairs(doc: *pdf.Doc, o: Obj, out: [][2]f64) usize {
    const arr = doc.resolve(o).items();
    const n = @min(arr.len / 2, out.len);
    for (0..n) |i| out[i] = .{ doc.item(arr, i * 2).num(), doc.item(arr, i * 2 + 1).num() };
    return n;
}

/// Reads a function, or an array of one-output functions; memory from `a`.
pub fn load(doc: *pdf.Doc, a: Allocator, obj: Obj, depth: u32) Allocator.Error!?*const Function {
    if (depth > 8) return null;
    const o = doc.resolve(obj);
    const f = try a.create(Function);
    if (o == .array) {
        const parts = try a.alloc(*const Function, o.array.len);
        var m: usize = 1;
        for (o.array, 0..) |p, i| {
            parts[i] = (try load(doc, a, p, depth + 1)) orelse return null;
            m = parts[i].m;
        }
        if (parts.len == 0 or parts.len > max_out) return null;
        f.* = .{ .m = m, .n = parts.len, .kind = .{ .each = parts } };
        f.domain = parts[0].domain;
        return f;
    }
    const d = o.asDict() orelse return null;
    f.* = .{ .m = 1, .n = 1, .kind = .{ .calc = &.{} } };
    f.m = pairs(doc, d.get("Domain"), &f.domain);
    if (f.m == 0) return null;
    const rn = pairs(doc, d.get("Range"), &f.range);
    f.has_range = rn > 0;
    f.n = rn;
    switch (doc.get(d, "FunctionType").toInt()) {
        0 => {
            if (o != .stream or rn == 0) return null;
            var size: [max_in]u32 = @splat(1);
            const sz = doc.get(d, "Size").items();
            if (sz.len < f.m) return null;
            var total: usize = 1;
            for (0..f.m) |i| {
                size[i] = @intCast(std.math.clamp(doc.item(sz, i).toInt(), 1, 1 << 16));
                total *|= size[i];
            }
            if (total > 1 << 24) return null;
            var encode: [max_in][2]f64 = undefined;
            for (0..f.m) |i| encode[i] = .{ 0, @floatFromInt(size[i] - 1) };
            _ = pairs(doc, d.get("Encode"), &encode);
            var decode = f.range;
            _ = pairs(doc, d.get("Decode"), &decode);
            const bps: u32 = @intCast(std.math.clamp(doc.get(d, "BitsPerSample").toInt(), 1, 32));
            f.kind = .{ .sampled = .{ .size = size, .bps = bps, .encode = encode, .decode = decode, .data = try doc.decode(a, o.stream) } };
        },
        2 => {
            var c0: [max_out]f64 = @splat(0);
            var c1: [max_out]f64 = @splat(1);
            const n0 = doc.nums(d.get("C0"), &c0);
            const n1 = doc.nums(d.get("C1"), &c1);
            if (rn == 0) f.n = @max(@max(n0, n1), 1);
            f.kind = .{ .power = .{ .c0 = c0, .c1 = c1, .e = doc.get(d, "N").numOr(1) } };
        },
        3 => {
            const fs = doc.get(d, "Functions").items();
            if (fs.len == 0) return null;
            const parts = try a.alloc(*const Function, fs.len);
            for (fs, 0..) |p, i| parts[i] = (try load(doc, a, p, depth + 1)) orelse return null;
            const bounds = try a.alloc(f64, fs.len - 1);
            @memset(bounds, 0);
            _ = doc.nums(d.get("Bounds"), bounds);
            const encode = try a.alloc([2]f64, fs.len);
            @memset(encode, .{ 0, 1 });
            _ = pairs(doc, d.get("Encode"), encode);
            if (rn == 0) f.n = parts[0].n;
            f.kind = .{ .stitch = .{ .parts = parts, .bounds = bounds, .encode = encode } };
        },
        4 => {
            if (o != .stream or rn == 0) return null;
            f.kind = .{ .calc = try compile(a, try doc.decode(a, o.stream)) };
        },
        else => return null,
    }
    if (f.n == 0 or f.n > max_out) return null;
    return f;
}

fn calc(src: []const u8, in: []const f64, out: []f64) !void {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const steps = try compile(arena.allocator(), src);
    run(steps, in, out);
}

test "calculator" {
    var out: [3]f64 = undefined;
    try calc("{ 1 exch sub dup 0.5 mul exch }", &.{0.25}, out[0..2]);
    try std.testing.expectEqual([2]f64{ 0.375, 0.75 }, out[0..2].*);
    try calc("{ dup 0.5 gt { pop 1 } { 2 mul } ifelse }", &.{0.75}, out[0..1]);
    try std.testing.expectEqual(@as(f64, 1), out[0]);
    try calc("{ dup 0.5 gt { pop 1 } { 2 mul } ifelse }", &.{0.2}, out[0..1]);
    try std.testing.expectEqual(@as(f64, 0.4), out[0]);
    try calc("{ 1 2 3 3 1 roll }", &.{}, out[0..3]);
    try std.testing.expectEqual([3]f64{ 3, 1, 2 }, out);
    try calc("{ dup 0 lt { neg } if 1 index pop }", &.{ 7, -3 }, out[0..2]);
    try std.testing.expectEqual([2]f64{ 7, 3 }, out[0..2].*);
    try calc("{ 2 copy add 3 1 roll pop pop 0 0 }", &.{ 4, 5 }, out[0..3]);
    try std.testing.expectEqual([3]f64{ 9, 0, 0 }, out);
}

test "exponential, stitching and sampled" {
    const p = Function{ .m = 1, .n = 2, .kind = .{ .power = .{ .c0 = @splat(0), .c1 = [_]f64{ 1, 0.5 } ++ @as([max_out - 2]f64, @splat(1)), .e = 2 } } };
    var out: [2]f64 = undefined;
    p.eval(&.{0.5}, &out);
    try std.testing.expectEqual([2]f64{ 0.25, 0.125 }, out);
    const lin = Function{ .m = 1, .n = 2, .kind = .{ .power = .{ .c0 = @splat(0), .c1 = @splat(1), .e = 1 } } };
    const st = Function{ .m = 1, .n = 2, .kind = .{ .stitch = .{ .parts = &.{ &lin, &p }, .bounds = &.{0.5}, .encode = &.{ .{ 0, 1 }, .{ 1, 0 } } } } };
    st.eval(&.{0.25}, &out);
    try std.testing.expectEqual([2]f64{ 0.5, 0.5 }, out);
    st.eval(&.{0.75}, &out);
    try std.testing.expectEqual([2]f64{ 0.25, 0.125 }, out);
    var sm = Function{ .m = 1, .n = 1, .kind = .{ .sampled = .{ .size = @splat(3), .bps = 8, .encode = @splat(.{ 0, 2 }), .decode = @splat(.{ 0, 1 }), .data = &.{ 0, 255, 51 } } } };
    sm.eval(&.{0.25}, out[0..1]);
    try std.testing.expectApproxEqAbs(@as(f64, 0.5), out[0], 1e-9);
    sm.eval(&.{0.75}, out[0..1]);
    try std.testing.expectApproxEqAbs(@as(f64, 0.6), out[0], 1e-9);
    sm.eval(&.{5}, out[0..1]);
    try std.testing.expectApproxEqAbs(@as(f64, 0.2), out[0], 1e-9);
}
