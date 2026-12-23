"""指定した PID の窓を PNG に保存する（ほかの窓は写さない）。

使い方: python scripts/capture.py <PID> <出力.png> [窓の題名の一部]
"""

import ctypes
import sys
from ctypes import wintypes

from PIL import Image

user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
for function in (user32.GetWindowDC, gdi32.CreateCompatibleDC, gdi32.CreateCompatibleBitmap):
    function.restype = ctypes.c_void_p
gdi32.CreateCompatibleDC.argtypes = [ctypes.c_void_p]
gdi32.CreateCompatibleBitmap.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int]
gdi32.SelectObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
gdi32.DeleteObject.argtypes = [ctypes.c_void_p]
gdi32.DeleteDC.argtypes = [ctypes.c_void_p]
gdi32.GetDIBits.argtypes = [ctypes.c_void_p, ctypes.c_void_p, wintypes.UINT, wintypes.UINT,
                            ctypes.c_void_p, ctypes.c_void_p, wintypes.UINT]
user32.PrintWindow.argtypes = [wintypes.HWND, ctypes.c_void_p, wintypes.UINT]
user32.ReleaseDC.argtypes = [wintypes.HWND, ctypes.c_void_p]
RENDER_FULL_CONTENT = 2  # DirectComposition の描画も写す


def windows(pid: int, title: str) -> list[int]:
    found: list[int] = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        text = ctypes.create_unicode_buffer(256)
        user32.GetWindowTextW(hwnd, text, 256)
        if owner.value == pid and user32.IsWindowVisible(hwnd) and title in text.value:
            found.append(hwnd)
        return True

    user32.EnumWindows(visit, 0)
    return found


def capture(hwnd: int) -> Image.Image:
    rect = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    width, height = rect.right - rect.left, rect.bottom - rect.top
    screen = user32.GetWindowDC(hwnd)
    memory = gdi32.CreateCompatibleDC(screen)
    bitmap = gdi32.CreateCompatibleBitmap(screen, width, height)
    gdi32.SelectObject(memory, bitmap)
    user32.PrintWindow(hwnd, memory, RENDER_FULL_CONTENT)
    header = (ctypes.c_uint32 * 10)(40, width, (-height) & 0xFFFFFFFF, 1 | 32 << 16)
    data = ctypes.create_string_buffer(width * height * 4)
    gdi32.GetDIBits(memory, bitmap, 0, height, data, header, 0)
    gdi32.DeleteDC(memory)
    gdi32.DeleteObject(bitmap)
    user32.ReleaseDC(hwnd, screen)
    return Image.frombuffer("RGB", (width, height), data.raw, "raw", "BGRX", 0, 1)


if __name__ == "__main__":
    targets = windows(int(sys.argv[1]), sys.argv[3] if len(sys.argv) > 3 else "")
    if not targets:
        sys.exit("対象の窓がありません")
    image = max((capture(hwnd) for hwnd in targets), key=lambda i: i.width * i.height)
    image.save(sys.argv[2])
    print(image.size)
