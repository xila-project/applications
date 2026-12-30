//! A window with a button that counts its clicks.
const std = @import("std");
/// `xila/graphics.h`, converted by `zig translate-c`.
const xila = @import("xila");

/// `translate-c` drops the import module of the header, so this file names it.
const host = struct {
    extern "xila_v1" fn graphics_call(u32, usize, usize, usize, usize, usize, usize, usize, u32, ?*anyopaque) i32;
};

export fn xila_graphics_import(function: u32, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, count: u32, result: ?*anyopaque) i32 {
    return host.graphics_call(function, a, b, c, d, e, f, g, count, result);
}

fn check(status: i32) !void {
    if (status != 0) return error.GraphicsCallFailed;
}

fn show(label: xila.XilaGraphicsObjectHandle, number: u32) !void {
    var text: [11]u8 = undefined;
    try check(xila.xila_graphics_label_set_text(label, try std.fmt.bufPrintSentinel(&text, "{d}", .{number}, 0)));
}

fn run() !void {
    var window: xila.XilaGraphicsObjectHandle = 0;
    var button: xila.XilaGraphicsObjectHandle = 0;
    var caption: xila.XilaGraphicsObjectHandle = 0;
    var count: xila.XilaGraphicsObjectHandle = 0;
    try check(xila.xila_graphics_window_create(&window));
    try check(xila.xila_graphics_window_set_caption(window, "Counter", 0));
    try check(xila.xila_graphics_object_set_flex_flow(window, xila.XILA_GRAPHICS_FLEX_FLOW_COLUMN));
    try check(xila.xila_graphics_button_create(window, &button));
    try check(xila.xila_graphics_label_create(button, &caption));
    try check(xila.xila_graphics_label_set_text(caption, "Count"));
    try check(xila.xila_graphics_label_create(window, &count));
    try show(count, 0);

    var clicks: u32 = 0;
    while (true) {
        var event: xila.XilaGraphicsEventRecord = undefined;
        var size: u32 = 0;
        try check(xila.xila_graphics_window_wait_event(window, std.math.maxInt(u32)));
        try check(xila.xila_graphics_window_pop_event(window, xila.XILA_GRAPHICS_EVENT_RECORD_VERSION, @ptrCast(&event), @sizeOf(@TypeOf(event)), &size));
        if (event.kind == xila.XILA_GRAPHICS_EVENT_CLOSE_REQUESTED) return;
        if (event.kind == xila.XILA_GRAPHICS_EVENT_CODE_CLICKED and event.target == button) {
            clicks += 1;
            try show(count, clicks);
        }
    }
}

/// The WASI C library calls the C `main` by this name. `pub fn main() u8` also works, but its
/// startup code reads the arguments: it adds 1.4 KB and needs `--max-memory=262144`.
export fn __main_void() c_int {
    run() catch return 1;
    return 0;
}
