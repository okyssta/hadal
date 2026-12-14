#!/usr/bin/env python3
"""Minimal XTest driver for the Hadal screen tools.

Commands are passed as JSON on stdin:
  {"cmd":"click","x":100,"y":200,"button":1}
  {"cmd":"type","text":"hello"}
  {"cmd":"key","name":"Return"}
"""
import ctypes
import json
import sys
import time

X11 = ctypes.CDLL("libX11.so.6")
XTST = ctypes.CDLL("libXtst.so.6")

X11.XOpenDisplay.restype = ctypes.c_void_p
X11.XOpenDisplay.argtypes = [ctypes.c_char_p]
X11.XFlush.argtypes = [ctypes.c_void_p]
X11.XStringToKeysym.restype = ctypes.c_ulong
X11.XStringToKeysym.argtypes = [ctypes.c_char_p]
X11.XKeysymToKeycode.restype = ctypes.c_ubyte
X11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
XTST.XTestFakeMotionEvent.argtypes = [
    ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong
]
XTST.XTestFakeButtonEvent.argtypes = [
    ctypes.c_void_p, ctypes.c_uint, ctypes.c_bool, ctypes.c_ulong
]
XTST.XTestFakeKeyEvent.argtypes = [
    ctypes.c_void_p, ctypes.c_uint, ctypes.c_bool, ctypes.c_ulong
]


def main():
    req = json.load(sys.stdin)
    display = X11.XOpenDisplay(None)
    if not display:
        print("cannot open X display", file=sys.stderr)
        return 2

    def flush():
        X11.XFlush(display)
        time.sleep(0.04)

    def keycode(name):
        sym = X11.XStringToKeysym(name.encode())
        if not sym:
            raise RuntimeError(f"unknown keysym: {name}")
        return X11.XKeysymToKeycode(display, sym)

    cmd = req.get("cmd")
    if cmd == "click":
        x, y = int(req.get("x", 0)), int(req.get("y", 0))
        button = int(req.get("button", 1))
        XTST.XTestFakeMotionEvent(display, -1, x, y, 0)
        XTST.XTestFakeButtonEvent(display, button, True, 0)
        XTST.XTestFakeButtonEvent(display, button, False, 0)
        flush()
    elif cmd == "type":
        text = str(req.get("text", ""))
        shift = keycode("Shift_L")
        for ch in text:
            if ch == "\n":
                code = keycode("Return")
                XTST.XTestFakeKeyEvent(display, code, True, 0)
                XTST.XTestFakeKeyEvent(display, code, False, 0)
                continue
            if ch == " ":
                name = "space"
            elif ch in "\t":
                name = "Tab"
            elif ch.isalpha() or ch.isdigit():
                name = ch.lower() if ch.isalpha() else ch
            else:
                # punctuation: XStringToKeysym accepts the literal character
                name = ch
            code = keycode(name)
            shifted = ch.isupper() or ch in '~!@#$%^&*()_+{}|:"<>?'
            if shifted:
                XTST.XTestFakeKeyEvent(display, shift, True, 0)
            XTST.XTestFakeKeyEvent(display, code, True, 0)
            XTST.XTestFakeKeyEvent(display, code, False, 0)
            if shifted:
                XTST.XTestFakeKeyEvent(display, shift, False, 0)
            flush()
    elif cmd == "key":
        code = keycode(str(req.get("name", "")))
        XTST.XTestFakeKeyEvent(display, code, True, 0)
        XTST.XTestFakeKeyEvent(display, code, False, 0)
        flush()
    elif cmd == "move":
        XTST.XTestFakeMotionEvent(
            display, -1, int(req.get("x", 0)), int(req.get("y", 0)), 0
        )
        flush()
    else:
        print(f"unknown command: {cmd}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
