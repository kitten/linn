"""Check the extracted CLI in private Windows console buffers with and without VT."""
import ctypes
import msvcrt
import os
import subprocess
import sys

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.CreateConsoleScreenBuffer.restype = ctypes.c_void_p
PROCESSED_WRAP = 0x01 | 0x02
VT = 0x04


def check(success):
    if not success:
        raise ctypes.WinError(ctypes.get_last_error())


def probe(exe, store, mode, diagnostic):
    # GENERIC_READ | GENERIC_WRITE, shared read/write, CONSOLE_TEXTMODE_BUFFER.
    raw = kernel.CreateConsoleScreenBuffer(0xC0000000, 3, None, 1, None)
    check(raw != ctypes.c_void_p(-1).value)
    fd = msvcrt.open_osfhandle(raw, os.O_WRONLY | os.O_BINARY)
    with os.fdopen(fd, "wb", buffering=0) as console:
        handle = ctypes.c_void_p(raw)
        check(kernel.SetConsoleMode(handle, mode))
        check(kernel.SetConsoleScreenBufferSize(handle, (200 << 16) | 250))
        option = "--unknown-option" if diagnostic else "--help"
        result = subprocess.run(
            [exe, "--store", store, option], stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE if diagnostic else console,
            stderr=console if diagnostic else subprocess.PIPE, timeout=15)
        if result.returncode != (2 if diagnostic else 0):
            raise ValueError(f"unexpected status for {option}: {result.returncode}")
        count = ctypes.c_ulong()
        text = ctypes.create_unicode_buffer(20000)
        attrs = (ctypes.c_ushort * len(text))()
        check(kernel.ReadConsoleOutputCharacterW(handle, text, len(text), 0, ctypes.byref(count)))
        check(kernel.ReadConsoleOutputAttribute(handle, attrs, len(attrs), 0, ctypes.byref(count)))
        actual = ctypes.c_ulong()
        check(kernel.GetConsoleMode(handle, ctypes.byref(actual)))
        if actual.value != mode:
            raise ValueError("CLI changed the caller's console mode")
        if "Usage" not in text.value or any(s in text.value for s in ("\x1b", "←[", "[0m")):
            raise ValueError(f"missing usage or literal formatting in {option} at mode {mode}")
        if (len(set(attrs)) > 1) != bool(mode & VT):
            raise ValueError(f"unexpected console styling in {option} at mode {mode}")


if __name__ == "__main__":
    kernel.FreeConsole()
    check(kernel.AllocConsole())
    for name in ("NO_COLOR", "CI", "CLICOLOR", "COLOR", "FORCE_COLOR", "CLICOLOR_FORCE"):
        os.environ.pop(name, None)
    os.environ["TERM"] = "xterm-256color"
    for mode in (PROCESSED_WRAP, PROCESSED_WRAP | VT):
        for diagnostic in (False, True):
            probe(sys.argv[1], sys.argv[2], mode, diagnostic)
    print("Windows console help and diagnostics passed in both plain and VT modes")
