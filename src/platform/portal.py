"""One portal session, no persistent restore token, one outstanding RGB request."""
import sys, struct, secrets
import gi
gi.require_version("Gst", "1.0")
gi.require_version("GstApp", "1.0")
from gi.repository import Gio, GLib, Gst, GstApp
V = GLib.Variant
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
service = "org.freedesktop.portal.Desktop"
path = "/org/freedesktop/portal/desktop"
iface = "org.freedesktop.portal.ScreenCast"
flags = Gio.DBusCallFlags.NONE

def token():
    return "pt" + secrets.token_hex(12)

def request(name, signature, args, options):
    result = []
    loop = GLib.MainLoop()
    handle = token()
    who = bus.get_unique_name()[1:].replace(".", "_")
    expected = path + "/request/" + who + "/" + handle
    def done(_bus, _sender, _path, _iface, _name, value):
        result.append(value.unpack())
        loop.quit()
    sub = bus.signal_subscribe(service, "org.freedesktop.portal.Request", "Response",
                               expected, None, Gio.DBusSignalFlags.NONE, done)
    try:
        options["handle_token"] = V("s", handle)
        params = V(signature, (*args, options))
        reply = bus.call_sync(service, path, iface, name, params, None, flags, 15000, None)
        if reply.unpack()[0] != expected:
            raise RuntimeError("Unsupported portal")
        loop.run()
    finally:
        bus.signal_unsubscribe(sub)
    if not result or result[0][0]:
        sys.exit(1)
    return result[0][1]

session = request("CreateSession", "(a{sv})", (), {"session_handle_token": V("s", token())})["session_handle"]
request("SelectSources", "(oa{sv})", (session,), {"types": V("u", 3), "multiple": V("b", False)})
node, props = request("Start", "(osa{sv})", (session, ""), {})["streams"][0]
reply, fds = bus.call_with_unix_fd_list_sync(service, path, iface, "OpenPipeWireRemote",
    V("(oa{sv})", (session, {})), None, flags, 15000, None, None)
fd = fds.get(reply.unpack()[0])
Gst.init(None)
small = sys.stdin.buffer.read(1)
width, height = (768,432) if small == b"\x01" else (1280,720)
pipe = Gst.parse_launch(f"pipewiresrc fd={fd} path={int(node)} ! queue leaky=downstream max-size-buffers=1 ! "
    "videorate drop-only=true ! videoscale add-borders=true ! videoconvert ! "
    f"video/x-raw,format=RGB,width={width},height={height},pixel-aspect-ratio=1/1,framerate=15/1 ! "
    "appsink name=out sync=false max-buffers=1 drop=true")
sink = pipe.get_by_name("out")
pipe.set_state(Gst.State.PLAYING)
try:
    while small:
        frame = sink.emit("try-pull-sample", 250000000)
        if frame:
            buf = frame.get_buffer()
            raw = buf.extract_dup(0, buf.get_size())
            if len(raw) != width*height*3:
                break
            sys.stdout.buffer.write(struct.pack("<HH",width,height) + raw)
        elif sink.is_eos():
            break
        else:
            sys.stdout.buffer.write(bytes(4))
        sys.stdout.buffer.flush()
        small = sys.stdin.buffer.read(1)
finally:
    pipe.set_state(Gst.State.NULL)
    bus.call_sync(service, session, "org.freedesktop.portal.Session", "Close", None, None, flags, 2000, None)
