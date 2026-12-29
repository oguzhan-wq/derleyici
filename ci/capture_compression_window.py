"""Capture only the installed Tezgah window in the hosted runner."""
import ctypes as c
from ctypes import wintypes as w
import os, subprocess, sys, tempfile, time
from pathlib import Path
from check_gui_windows import u, after, find_window, get_item, visible, enabled, text, send, post

def screenshot():
    import struct
    g=c.WinDLL("gdi32",use_last_error=True)
    def typed(module,name,rest,*args):
        f=getattr(module,name)
        f.restype=rest
        f.argtypes=args
        return f
    dc=w.HDC
    new=typed(g,"CreateCompatibleDC",dc,dc)
    dib=typed(g,"CreateDIBSection",w.HANDLE,dc,c.c_void_p,w.UINT,c.POINTER(c.c_void_p),w.HANDLE,w.DWORD)
    sel=typed(g,"SelectObject",w.HANDLE,dc,w.HANDLE)
    bit=typed(u,"PrintWindow",w.BOOL,w.HWND,dc,w.UINT)
    rect=typed(u,"GetWindowRect",w.BOOL,w.HWND,c.POINTER(w.RECT))
    u.SetProcessDPIAware()
    fixture = tempfile.TemporaryDirectory(prefix="Tezgah Python Ornek ")
    project = Path(fixture.name)
    (project / "main.py").write_text("print('Tezgah ornegi')\n", encoding="utf-8")
    app=subprocess.Popen([str(Path(sys.argv[1]).resolve(strict=True))])
    hwnd=None
    try:
        hwnd=after(lambda:None,lambda:find_window(app.pid),15)
        assert get_item(hwnd,105)
        profile, mode, paths, fast, plan, log = [get_item(hwnd,i) for i in (104,119,101,125,105,108)]
        assert all((profile,mode,paths,fast,plan,log))
        send(profile,0x014E,2)
        send(hwnd,0x0111,(1<<16)|104,profile)
        send(mode,0x014E,0)
        send(hwnd,0x0111,(1<<16)|119,mode)
        q=c.create_unicode_buffer(str(project))
        send(paths,0x000C,0,c.addressof(q))
        assert visible(fast)
        send(fast,0x00F1,1)
        send(hwnd,0x0111,125,fast)
        after(lambda:send(hwnd,0x0111,105,plan),
              lambda:"hızlı sıkıştırma (dosya büyüyebilir)" in text(log) and "Plan hazır" in text(log) and enabled(plan))
        time.sleep(.6)
        box=w.RECT()
        assert rect(hwnd,c.byref(box))
        x,y=box.right-box.left,box.bottom-box.top
        assert 500<=x<=2000 and 350<=y<=1500
        head=struct.pack("<IiiHHIIiiII",40,x,y,1,32,0,x*y*4,0,0,0,0)
        canvas=new(None)
        ptr=c.c_void_p()
        bitmap=dib(canvas,c.create_string_buffer(head),0,c.byref(ptr),None,0)
        assert bitmap and ptr.value
        sel(canvas,bitmap)
        assert bit(hwnd,canvas,2) or bit(hwnd,canvas,0)
        pixels=c.string_at(ptr,x*y*4)
        assert len(set(pixels[::4]))>12
        Path(sys.argv[2]).write_bytes(struct.pack("<2sIHHI",b"BM",len(pixels)+54,0,0,54)+head+pixels)
    finally:
        if hwnd: post(hwnd,0x10,0,0)
        try: app.wait(4)
        except subprocess.TimeoutExpired: app.terminate()
        fixture.cleanup()

screenshot()
