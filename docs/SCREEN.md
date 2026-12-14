# Screen control

Hadal can read and drive an X11 desktop when the screen tools are explicitly
enabled. This is the "bot screen" primitive: capture, OCR, click, type and press
keys. It works against a real desktop (`DISPLAY=:0`) or a headless virtual
display such as Xvfb.

## Enable

```toml
[tools]
screen_enabled = true
screen_geometry = "1440x900"   # must match the display
```

```bash
export DISPLAY=:0
```

Requirements: `ffmpeg` (x11grab), `tesseract` (OCR, `eng` data), and the X11
client libraries (`libX11`, `libXtst`). The XTest helper is installed to
`<home>/runtime/xtest_helper.py` with mode `0700`.

## Tools

| Tool | Effect |
|---|---|
| `screen_capture` | capture the display to `workspace/screens/*.png`, return the relative path and OCR text |
| `screen_click` | move the pointer and click `{x, y, button?}` |
| `screen_type` | type text through XTest |
| `screen_key` | press one keysym: `Return`, `Tab`, `Escape`, `Left`, `F5`, … |

`screen_click`, `screen_type` and `screen_key` are marked mutating, so the normal
approval policy applies. `screen_capture` is read-only.

## Headless example

```bash
Xvfb :101 -screen 0 800x600x24 &
DISPLAY=:101 xmessage -geometry 600x200 'HADAL SCREEN TEST' &
export DISPLAY=:101
# config: screen_enabled = true, screen_geometry = "800x600"
```

A turn asking for a screen capture returns:

```
screenshot: screens/screen-20261108-101710-891.png
OCR:
HADAL SCREEN TEST
```

Verified live on the reference host: ffmpeg capture, Tesseract OCR, and an XTest
click that dismissed the xmessage window.

## Security

These tools control whatever is on the display, not just Hadal. Only enable them
when the gateway user owns a dedicated desktop or virtual display. Do not enable
them on an operator's interactive desktop without approval policy and a clear
scope.

## Limits

- X11 only; no Wayland or macOS/Windows capture in this implementation.
- Coordinates are absolute; there is no element tree or window manager query.
- Typing handles ASCII letters, digits and common keysyms; complex IME input is
  not covered.
- OCR is Tesseract output, not a visual understanding model. A vision provider is
  still required to interpret arbitrary screenshots semantically.
- No video stream or remote-desktop session; each capture is one frame.
