"""One-shot KWin script with a private D-Bus reply to this process."""
import json
import os
import sys
import tempfile
import time

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
kwin = bus.get_name_owner("org.kde.KWin")
loop = GLib.MainLoop()


class Reply(dbus.service.Object):
    result = None

    @dbus.service.method("org.zemterm.Layout", in_signature="s", out_signature="", sender_keyword="sender")
    def done(self, message, sender=None):
        if sender == kwin:
            self.result = str(message)
            loop.quit()


def call(path, interface, method, signature="", *args):
    return bus.call_blocking(kwin, path, "org.kde.kwin." + interface, method, signature, args, timeout=3)


reply = Reply(bus, "/layout")
request = json.loads(sys.stdin.readline())
request["address"] = bus.get_unique_name()
script = sys.stdin.read()
# A newly created window may still be waiting for its first frame, or for
# the compositor to acknowledge a size change. Retry for up to three seconds.
deadline = time.monotonic() + 3
while time.monotonic() < deadline:
    with tempfile.NamedTemporaryFile(mode="w", suffix=".js", dir=os.environ["XDG_RUNTIME_DIR"]) as f:
        f.write("const request = " + json.dumps(request) + ";\n" + script)
        f.flush()
        key = os.path.basename(f.name)
        number = call("/Scripting", "Scripting", "loadScript", "ss", f.name, key)
        if number < 0:
            sys.exit("zemterm: KWin could not load layout script")
        try:
            reply.result = None
            call("/Scripting/Script" + str(number), "Script", "run")
            if reply.result is None:
                timer = GLib.timeout_add(2000, loop.quit)
                loop.run()
                if reply.result is None:
                    sys.exit("zemterm: no reply from KWin")
                GLib.source_remove(timer)
        finally:
            call("/Scripting", "Scripting", "unloadScript", "s", key)
    if reply.result != "null":
        print(reply.result)
        break
    time.sleep(0.08)
else:
    sys.exit("zemterm: KWin did not finish arranging the windows")
