"""Linux regressions. Run python3 tests/gui.py after cargo build --workspace.

Requires Xvfb, xauth, xwininfo, xclip, libXtst and a monospace font.
Pass paths to the client and agent to test release or musl builds.
"""
import ctypes as c
from http.server import BaseHTTPRequestHandler, HTTPServer
import os
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess as sp
import sys
import tempfile
import threading
import time
import unittest


def wait_for(predicate, seconds=8):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for {predicate}")


def windows():
    data = sp.check_output(["xwininfo", "-root", "-tree"], text=True)
    return {int(w, 16): title for w, title in re.findall(r'(0x[\da-f]+) "([^"]*zemterm[^"]*)":', data)}


def press(window, *keys):
    display = c.c_void_p(x11.XOpenDisplay(None))
    assert display.value
    x11.XSetInputFocus(display, c.c_ulong(window), 2, 0)
    codes = [x11.XKeysymToKeycode(display, x11.XStringToKeysym(key.encode())) for key in keys]
    for code in codes:
        assert code
        xtest.XTestFakeKeyEvent(display, code, True, 15)
    for code in reversed(codes):
        xtest.XTestFakeKeyEvent(display, code, False, 15)
    x11.XSync(display, False)
    x11.XCloseDisplay(display)


def double_click(window, x, y):
    display = c.c_void_p(x11.XOpenDisplay(None))
    assert display.value
    x11.XWarpPointer(display, 0, c.c_ulong(window), 0, 0, 0, 0, x, y)
    for click in range(2):
        xtest.XTestFakeButtonEvent(display, 1, True, 25)
        if click == 1:
            # A tiny movement before release should not truncate the selection.
            xtest.XTestFakeRelativeMotionEvent(display, 1, 0, 10)
        xtest.XTestFakeButtonEvent(display, 1, False, 25)
    x11.XSync(display, False)
    x11.XCloseDisplay(display)


def shortcut(window, key):
    press(window, "Control_L", "Shift_L", key)


def stop(process):
    if process.poll() is None:
        process.kill()
    process.wait(timeout=5)


class TerminalTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.config = self.home / "config/zemterm/zemterm.toml"
        (self.config.parent / "hosts").mkdir(parents=True)
        self.config.write_text('shell = "/bin/sh"\n')
        self.env = dict(
            HOME=str(self.home), XDG_CONFIG_HOME=str(self.home / "config"),
            XDG_RUNTIME_DIR=str(self.home), SHELL="/bin/sh", LANG="C.UTF-8",
            PATH=f"{self.home}:/usr/bin:/bin", ZEMTERM_AGENT=str(agent),
            DISPLAY=os.environ["DISPLAY"], XAUTHORITY=os.environ["XAUTHORITY"],
        )
        self.script("ssh", '''#!/bin/sh
if [ "$1" = "-T" ]; then exec "$ZEMTERM_AGENT"; fi
printf '%s\\n' "$@" > "$HOME/args"
exec /bin/sh -i
''')
        self.server = self.launch(agent, "--server")
        wait_for(lambda: list((self.home / ".local/zemterm").glob("*.sock")))

    def script(self, name, text):
        path = self.home / name
        path.write_text(text)
        path.chmod(0o700)
        return path

    def launch(self, *args):
        process = sp.Popen(args, cwd=self.home, env=self.env, stdin=sp.DEVNULL)
        self.addCleanup(stop, process)
        return process

    def shells(self):
        ids = set()
        for path in Path(f"/proc/{self.server.pid}/task").glob("*/children"):
            try:
                ids.update(path.read_text().split())
            except FileNotFoundError:
                pass
        return ids

    def connect(self, *args):
        proc = self.launch(client, "--connect=demo", *args)
        win = wait_for(lambda: next(iter(windows()), None))
        wait_for(lambda: "demo" in windows().get(win, ""))
        wait_for(self.shells)
        return proc, win

    def close(self, proc, win):
        shortcut(win, "q")
        self.assertEqual(proc.wait(timeout=5), 0)
        wait_for(lambda: not windows())

    def test_double_click_copies_entire_url(self):
        self.config.write_text('columns=80\nlines=20\ntab_bar="never"\nshow_scrollbar=false\n')
        url = "https://www.zemware.se"
        self.launch(client, "-e", "/bin/sh", "-c", rf"printf '{url}\n\033]30;links-ready\007'; exec sleep 30")
        win = wait_for(lambda: next((w for w, title in windows().items() if "links-ready" in title), None))
        info = sp.check_output(["xwininfo", "-id", str(win)], text=True)
        width = int(re.search(r"Width: (\d+)", info)[1])
        cell = (width - 6) // 80  # Three pixels of padding on each side.

        for col in (url.index("zemware") + 1, 2):
            double_click(win, 3 + col * cell + cell // 2, 8)
            shortcut(win, "c")
            for name in ("primary", "clipboard"):
                text = sp.check_output(["xclip", "-o", "-selection", name], text=True, timeout=3)
                self.assertEqual(text, url, (col, name))

    def test_detach_then_new_tab(self):
        _, first = self.connect()
        shortcut(first, "n")
        second = wait_for(lambda: next(iter(windows().keys() - {first}), None))
        wait_for(lambda: len(self.shells()) == 2)
        original = self.shells()
        shortcut(second, "q")
        wait_for(lambda: second not in windows())
        shortcut(first, "t")
        wait_for(lambda: len(self.shells()) == 3)
        self.assertTrue(original.issubset(self.shells()))

    def agent_connection(self):
        # Exercise the protocol directly, including messages the UI no longer sends.
        sock, peer = socket.socketpair()
        self.addCleanup(sock.close)
        sock.settimeout(5)
        with peer:
            proc = sp.Popen([agent], env=self.env, cwd=self.home, stdin=peer, stdout=peer)
        self.addCleanup(stop, proc)
        stream = sock.makefile("rb")
        self.addCleanup(stream.close)
        self.assertTrue(stream.readline().startswith(b"ZEMTERM-AGENT "))

        def send(body):
            sock.sendall(struct.pack("<I", len(body)) + body)

        def receive(tag):
            while True:
                length, = struct.unpack("<I", stream.read(4))
                body = stream.read(length)
                if body[0] == tag:
                    return body[1:]

        return send, receive

    def test_agent_ignores_close_after_detach(self):
        send, receive = self.agent_connection()
        # Open ID 42 using the v4 wire format. Hello requests the window list
        # only after the server has processed Detach and Close in that order.
        send(struct.pack("<BI4HBII", 1, 42, 80, 24, 8, 16, 1, 0, 0))
        _, pid = struct.unpack_from("<Ii", receive(2))
        send(struct.pack("<BI", 10, 42))
        send(struct.pack("<BI", 11, 0))  # Layout with no windows here
        send(struct.pack("<BI", 5, 42))
        send(struct.pack("<BII", 8, 0, 0))
        count, owner = struct.unpack_from("<IB", receive(9))
        self.assertEqual((count, owner), (1, 2))  # One detached window
        self.assertIn(str(pid), self.shells())

    def test_encoding_survives_server_restart(self):
        self.config.write_text('encoding="ISO-8859-1"\nshell="/bin/sh"\n')
        proc, win = self.connect()
        folder = self.home / ".local/zemterm"
        layout = wait_for(lambda: next(folder.glob("*.layout"), None))
        tab = next(line for line in layout.read_text().splitlines() if line.startswith("tab\t"))
        terminal = int(tab.split("\t")[1])
        self.close(proc, win)
        stop(self.server)
        sock = next(folder.glob("*.sock"))
        sock.unlink()
        self.server = self.launch(agent, "--server")
        wait_for(sock.exists)
        send, receive = self.agent_connection()
        # Attach with a new UTF-8 default. The stored per-tab encoding should win.
        send(struct.pack("<BI4HBI", 9, terminal, 80, 24, 8, 16, 1, 0))
        opened = receive(2)
        self.assertEqual(opened[12:], b"ISO-8859-1")

    def test_slow_ssh_probe_does_not_block_first_tab(self):
        self.script("ssh", """#!/bin/sh
if [ "$1" = "-G" ]; then
    # The leader must start while the configuration lookup is pending.
    while [ ! -e "$HOME/started" ]; do sleep 0.03; done
    touch "$HOME/responsive"
    echo 'addkeystoagent no'
    exit
fi
echo "$1" >> "$HOME/started"
""")
        self.config.write_text(
            'shell="/bin/sh"\n[[group]]\nname="SSH"\n'
            '[[group.tab]]\ncommand="ssh one"\n[[group.tab]]\ncommand="ssh two"\n'
        )
        self.launch(client, "--group=SSH")
        wait_for(lambda: (self.home / "responsive").exists())
        started = self.home / "started"
        wait_for(lambda: len(started.read_text().splitlines()) == 2)
        self.assertEqual(started.read_text().splitlines(), ["one", "two"])

    def test_connect_group_only_opens_requested_window(self):
        profile = self.config.parent / "hosts/demo.toml"
        profile.write_text(
            '[[group]]\nname="Standard"\n[[group.tab]]\nname="LogTab"\ncommand="echo yes > ran"\n'
            '[[group.tab]]\nname="Second"\n[[group.tab]]\n[[group.tab]]\n'
        )
        proc, win = self.connect()
        for count in (2, 3):
            shortcut(win, "n")
            wait_for(lambda: len(windows()) == count and len(self.shells()) == count)
        original = self.shells()
        for other in windows().keys() - {win}:
            shortcut(other, "q")
            wait_for(lambda: other not in windows())
        self.close(proc, win)
        _, group = self.connect("--group", "Standard")
        wait_for(lambda: (self.home / "ran").exists())
        self.assertEqual(len(windows()), 1)
        self.assertIn("LogTab", windows()[group])
        self.assertEqual(len(self.shells()), 7)
        self.assertTrue(original.issubset(self.shells()))

        # A plain connection can still restore all three detached windows.
        self.launch(client, "--connect=demo")
        wait_for(lambda: len(windows()) == 4)
        self.assertTrue(original.issubset(self.shells()))

    def test_connect_group_resumes_detached_tabs_once(self):
        profile = self.config.parent / "hosts/demo.toml"
        profile.write_text(
            '[[group]]\nname="Standard"\n[[group.tab]]\nname="First"\ncommand="echo start >> runs"\n'
            '[[group.tab]]\nname="Second"\n[[group.tab]]\n[[group.tab]]\n'
        )
        proc, win = self.connect("--group=Standard")
        runs = self.home / "runs"
        wait_for(lambda: runs.exists() and len(self.shells()) == 4)
        original = self.shells()
        press(win, "Alt_L", "2")
        wait_for(lambda: "Second" in windows()[win])
        self.close(proc, win)

        # A previous client did not keep terminal IDs. The two saved tab
        # names and their order identify this group without the local cache.
        self.env["XDG_CACHE_HOME"] = str(self.home / "empty-cache")
        _, win = self.connect("--group=Standard")
        wait_for(lambda: "Second" in windows().get(win, "") or len(self.shells()) > 4)
        self.assertEqual(self.shells(), original)
        self.assertIn("Second", windows()[win])
        self.assertEqual(runs.read_text(), "start\n")
        self.assertEqual(len(windows()), 1)

    def test_connect_group_does_not_take_active_window(self):
        profile = self.config.parent / "hosts/demo.toml"
        profile.write_text('[[group]]\nname="Logs"\n[[group.tab]]\nname="LogTab"\ncommand="echo start >> runs"\n')
        runs = self.home / "runs"
        proc, first = self.connect("--group=Logs")
        wait_for(runs.exists)
        original = self.shells()
        self.launch(client, "--connect=demo", "--group=Logs")
        wait_for(lambda: len(runs.read_text().splitlines()) == 2)
        self.assertIsNone(proc.poll())
        self.assertIn(first, windows())
        self.assertEqual(len(windows()), 2)
        self.assertEqual(len(self.shells()), 2)
        self.assertTrue(original.issubset(self.shells()))

    def test_connect_group_respects_edited_commands(self):
        profile = self.config.parent / "hosts/demo.toml"
        profile.write_text('[[group]]\nname="Logs"\n[[group.tab]]\nname="LogTab"\ncommand="echo old > ran"\n')
        proc, win = self.connect("--group=Logs")
        ran = self.home / "ran"
        wait_for(ran.exists)
        self.close(proc, win)
        profile.write_text(profile.read_text().replace("old", "new"))
        self.connect("--group=Logs")
        wait_for(lambda: ran.read_text().strip() == "new")
        self.assertEqual(len(windows()), 1)
        self.assertEqual(len(self.shells()), 2)

    def test_connect_group_distinguishes_unnamed_tabs_from_other_shells(self):
        profile = self.config.parent / "hosts/demo.toml"
        profile.write_text('[[group]]\nname="Test"\n[[group.tab]]\ncommand="echo started >> runs; sleep 60"\n')
        proc, win = self.connect()
        self.close(proc, win)
        proc, win = self.connect("--group=Test")
        wait_for(lambda: "sleep" in windows()[win])
        original = self.shells()
        self.assertEqual(len(original), 2)
        self.close(proc, win)

        _, win = self.connect("--group=Test")
        wait_for(lambda: "sleep" in windows()[win])
        self.assertEqual(self.shells(), original)
        self.assertEqual((self.home / "runs").read_text(), "started\n")
        self.assertEqual(len(windows()), 1)

    def test_start_profile_round_trip(self):
        self.script("ssh", """#!/bin/sh
if [ "$1" = "-G" ]; then echo 'addkeystoagent no'; exit; fi
echo "$1" >> "$HOME/started"
""")
        self.config.write_text(
            'shell="/bin/sh"\n[[keybindings]]\nkeys="F8"\naction="save_start_profile"\n'
            '[[group]]\nname="Servers"\n' +
            ''.join(f'[[group.tab]]\nname="Server{i}"\ncommand="ssh test{i}"\n' for i in range(4))
        )
        proc = self.launch(client, "--group=Servers")
        first = wait_for(lambda: next(iter(windows()), None))
        started = self.home / "started"
        wait_for(lambda: started.exists() and len(started.read_text().splitlines()) == 4)
        grid = [(0, 0), (600, 0), (0, 450), (600, 450)]
        ids = [first]
        for _ in range(3):
            shortcut(first, "n")
            win = wait_for(lambda: next(iter(windows().keys() - set(ids)), None))
            ids.append(win)
            for _ in range(3):
                shortcut(win, "t")
        display = c.c_void_p(x11.XOpenDisplay(None))
        for win, (x, y) in zip(ids, grid):
            x11.XMoveResizeWindow(display, c.c_ulong(win), x, y, 600, 450)
        x11.XSync(display, False)
        x11.XCloseDisplay(display)
        press(first, "F8")
        press(first, "Return")
        profile = self.config.parent / "start-profiles/standard.toml"
        wait_for(profile.exists)
        saved = profile.read_text()
        self.assertIn("Servers", saved)
        self.assertNotIn("ssh", saved)
        self.assertEqual(saved.count("tabs = [4]"), 3)
        stop(proc)
        wait_for(lambda: not windows())

        # A profile follows changes to the group, without copying shell commands.
        self.config.write_text(self.config.read_text().replace("test0", "changed"))
        started.unlink()
        self.launch(client, "--start-profile", "standard")
        wait_for(lambda: len(windows()) == 4)
        wait_for(lambda: started.exists() and len(started.read_text().splitlines()) == 4)
        self.assertCountEqual(started.read_text().splitlines(), ["changed", "test1", "test2", "test3"])
        rectangles = {}
        for win, title in windows().items():
            info = sp.check_output(["xwininfo", "-id", hex(win)], text=True)
            x, y, w, h = (int(re.search(key + r":\s+(\d+)", info)[1])
                          for key in ["Absolute upper-left X", "Absolute upper-left Y", "Width", "Height"])
            self.assertEqual((w, h), (600, 450))
            rectangles[x, y] = title
        self.assertCountEqual(rectangles, grid)
        self.assertIn("Server0", rectangles[0, 0])

    def test_invalid_start_profile(self):
        directory = self.config.parent / "start-profiles"
        directory.mkdir()
        (directory / "broken.toml").write_text('[[window]]\nrect=[0,0,1,1]\ntabs=[1,"Missing"]\n')
        for args in [("--start-profile",), ("--start-profile=../bad",), ("--start-profile=missing",),
                     ("--start-profile=broken",), ("--start-profile", "broken", "--group", "Servers")]:
            result = sp.run([client, *args], env=self.env, capture_output=True, timeout=3)
            self.assertEqual(result.returncode, 2, args)
            self.assertIn(b"--start-profile", result.stderr)
        self.assertFalse(windows())

    def test_ssh_fallback_keeps_arguments(self):
        self.env["ZEMTERM_AGENT"] = str(self.home / "missing")
        self.launch(client, "--connect=demo", "-e", "printf", "a b")
        args = self.home / "args"
        wait_for(lambda: args.exists() and args.stat().st_size)
        self.assertEqual(args.read_text().splitlines(), ["-t", "demo", "'printf' 'a b'"])

    def test_stale_settings(self):
        self.config.write_text('shell="/bin/sh"\n[[keybindings]]\nkeys="F8"\naction="save_font_default"\n')
        _, win = self.connect()
        self.config.write_text('language="sv"\n' + self.config.read_text() + '[[remote]]\nhost="extra.host"\n')
        press(win, "Control_L", "equal")
        press(win, "F8")
        profile = self.config.parent / "hosts/demo.toml"
        wait_for(lambda: profile.exists() and "font_size" in profile.read_text())
        self.assertIn('language="sv"', self.config.read_text())
        self.assertIn("extra.host", self.config.read_text())

    def test_latin1_scrollback_survives_restore(self):
        self.config.write_text('encoding="ISO-8859-1"\nshell="/bin/sh"\n')
        proc, win = self.connect("-e", "/bin/sh", "-c", r"printf 'Svenska: \345\344\366\n'; exec /bin/sh -i")
        for attempt in range(2):
            if attempt:
                self.close(proc, win)
                proc, win = self.connect()
            wait_for(lambda: " : sh" in windows().get(win, ""))
            shortcut(win, "a")
            shortcut(win, "c")
            text = sp.check_output(["xclip", "-o", "-selection", "clipboard"], text=True, timeout=3)
            self.assertIn("Svenska: åäö", text)

    def test_delayed_dictation_stays_in_original_tab(self):
        # Use artificial samples, a loopback response and PTYs which only log input.
        self.script("arecord", """#!/usr/bin/python3
import time, sys
sys.stdout.buffer.write(bytes([0, 32, 0, 224]) * 240 * 22 + bytes(960 * 40))
sys.stdout.buffer.flush()
time.sleep(20)
""")
        receiver = self.script("receiver", '''#!/bin/sh
echo "$1" >> "$HOME/start"
while read -r line; do echo "$1 $line" >> "$HOME/result"; done
''')
        received = threading.Event()
        respond = threading.Event()

        class Whisper(BaseHTTPRequestHandler):
            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                received.set()
                respond.wait(10)
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'{"text":"test-text"}')

        http = HTTPServer(("127.0.0.1", 0), Whisper)
        self.addCleanup(http.server_close)
        self.addCleanup(respond.set)
        threading.Thread(target=http.handle_request, daemon=True).start()
        self.config.write_text(
            f'shell="{receiver} B"\n[voice]\nwhisper_url="http://127.0.0.1:{http.server_port}/"\nauto_enter=true\n'
        )
        proc = self.launch(client, "-e", receiver, "A")
        win = wait_for(lambda: next(iter(windows()), None))
        wait_for(lambda: (self.home / "start").exists())
        shortcut(win, "m")
        self.assertTrue(received.wait(6))
        shortcut(win, "t")
        wait_for(lambda: "B" in (self.home / "start").read_text())
        respond.set()
        result = self.home / "result"
        wait_for(lambda: result.exists() and result.stat().st_size)
        self.assertEqual(result.read_text().strip(), "A test-text")
        shortcut(win, "m")
        self.close(proc, win)


if __name__ == "__main__":
    if "--isolated" not in sys.argv:
        # Never synthesize keystrokes on the user's display.
        args = ["xvfb-run", "-a", sys.executable, __file__, "--isolated", *sys.argv[1:]]
        sys.exit(sp.call(args))
    if not shutil.which("xclip"):
        sys.exit("Install xclip to run the clipboard test")
    paths = sys.argv[2:] or ["target/debug/zemterm", "target/debug/zemterm-agent"]
    client, agent = (Path(p).resolve(strict=True) for p in paths)
    x11 = c.CDLL("libX11.so.6")
    x11.XOpenDisplay.restype = c.c_void_p
    xtest = c.CDLL("libXtst.so.6")
    unittest.main(argv=[sys.argv[0]], verbosity=2)
