#!/usr/bin/env -S python3 -I
"""An MCP server that lets an agent drive Michi while developing it.

Michi runs in a podman container, inside cage, a headless Wayland compositor,
on a throwaway profile under target/drive/. Keys go in with wtype, the mouse
through a virtual pointer this server holds on cage's socket, and screenshots
come out of grim, so nothing touches the desktop's own session, its clipboard
or the real profile.

With visible set, cage runs as a window on the desktop instead, so the
developer can watch. Input still goes into cage's own seat, never to the
desktop's other windows. On niri the window floats at 1280x720 and focus goes
back to where it was.

It runs the release binary that michi_build makes with
`dev/michi-dev cargo build --release --features michi/control`. The control
feature gives Michi a socket that michi_page, michi_tabs, michi_go and
michi_eval ask about the page in plain text, so most checks need no
screenshot. The container image comes from dev/drive/Containerfile and is
built the first time it's needed.

The repo's .mcp.json registers it for Claude Code. In a harness that takes
only a command, give this file's absolute path: it runs itself.

Screenshots are saved under target/drive/shots. Set MICHI_DRIVE_TEXT_ONLY=1
for a model that can't read images, or start it as dev/drive/server-text-only.py:
replies then name the saved file instead of carrying the image.

It speaks MCP over stdio and needs only Python's standard library.
"""

import base64
import itertools
import json
import os
import shutil
import signal
import socket
import struct
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
IMAGE = "localhost/michi-drive:latest"
DEV_IMAGE = "localhost/michi-dev:latest"
CONTAINER = f"michi-drive-{os.getpid()}"
DRIVE = REPO / "target" / "drive"
SHOTS = DRIVE / "shots"
# For models that can't read images: screenshots are saved and named, never sent.
# Started as server-text-only.py, a link to this file, it is text only too:
# for harnesses that take a command but no environment.
TEXT_ONLY = os.environ.get("MICHI_DRIVE_TEXT_ONLY", "") not in ("", "0") or "text-only" in Path(sys.argv[0]).name
_shot_number = itertools.count(1)
# The compositor's runtime directory, shared with the host so this server can
# reach the Wayland socket itself.
RUNTIME = DRIVE / "rt"
BINARY = "/src/target/release/michi"
LOG = "/src/target/drive/michi.log"
# Every command in the container sees the compositor through these.
SESSION = {"XDG_RUNTIME_DIR": "/tmp/rt"}

KEY_NAMES = {
    "enter": "Return", "return": "Return", "tab": "Tab", "esc": "Escape", "escape": "Escape",
    "backspace": "BackSpace", "delete": "Delete", "del": "Delete", "insert": "Insert",
    "space": "space", "up": "Up", "down": "Down", "left": "Left", "right": "Right",
    "home": "Home", "end": "End", "pageup": "Page_Up", "pagedown": "Page_Down",
    "plus": "plus", "minus": "minus", "equal": "equal", "comma": "comma", "period": "period",
}
MODIFIERS = {"ctrl": "ctrl", "control": "ctrl", "shift": "shift", "alt": "alt", "super": "logo", "logo": "logo"}


class Failure(Exception):
    """A tool call that couldn't be done; its message goes back to the agent."""


def log(message):
    print(f"michi-drive: {message}", file=sys.stderr, flush=True)


def run(args, *, input=None, timeout=60, check=True):
    """Runs a host command. stdin is never inherited: it carries MCP messages."""
    result = subprocess.run(
        args,
        input=input,
        stdin=None if input is not None else subprocess.DEVNULL,
        capture_output=True,
        timeout=timeout,
    )
    if check and result.returncode != 0:
        detail = (result.stderr or result.stdout).decode(errors="replace").strip()
        raise Failure(f"{' '.join(args[:3])}... failed: {detail[-2000:]}")
    return result


def inside(command, *, input=None, timeout=30, check=True, env=None):
    """Runs a command in the container, in the compositor's session."""
    args = ["podman", "exec"] + (["--interactive"] if input is not None else [])
    session = dict(SESSION)
    display = wayland_display()
    if display:
        session["WAYLAND_DISPLAY"] = display
    session.update(env or {})
    for key, value in session.items():
        args += ["--env", f"{key}={value}"]
    return run(args + [CONTAINER] + command, input=input, timeout=timeout, check=check)


# Whether the running container can reach the desktop's Wayland socket.
_container_visible = False
HOST_SOCKET = "/tmp/host/wayland-host"


def host_wayland_socket():
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    display = os.environ.get("WAYLAND_DISPLAY", "wayland-0")
    path = Path(display) if display.startswith("/") else Path(runtime or "") / display
    if not runtime and not display.startswith("/") or not path.exists():
        raise Failure("There's no Wayland session to show Michi in.")
    return path


def container_running():
    result = run(["podman", "container", "inspect", "-f", "{{.State.Running}}", CONTAINER], check=False)
    return result.returncode == 0 and result.stdout.strip() == b"true"


def remove_orphans():
    """Removes containers left by servers that ended without cleaning up."""
    listed = run(["podman", "ps", "--all", "--format", "{{.Names}}", "--filter", "name=^michi-drive-"], check=False)
    for name in listed.stdout.decode().split():
        pid = name.rsplit("-", 1)[-1]
        if not pid.isdigit() or name == CONTAINER:
            continue
        try:
            os.kill(int(pid), 0)
        except ProcessLookupError:
            log(f"removing {name}, left by a server that has ended")
            run(["podman", "rm", "--force", "--time", "2", name], check=False)
        except PermissionError:
            pass


def ensure_container(visible=False):
    global _container_visible
    if container_running():
        # The desktop's socket is only mounted when it's needed.
        if visible == _container_visible:
            return
        stop_michi()
        run(["podman", "rm", "--force", "--time", "2", CONTAINER], check=False)
    remove_orphans()
    RUNTIME.mkdir(parents=True, exist_ok=True)
    RUNTIME.chmod(0o700)
    if run(["podman", "image", "exists", DEV_IMAGE], check=False).returncode != 0:
        log("building the development image")
        run([str(REPO / "dev" / "michi-dev"), "build"], timeout=3600)
    if run(["podman", "image", "exists", IMAGE], check=False).returncode != 0:
        log("building the drive image")
        run(["podman", "build", "-t", IMAGE, "-f", str(REPO / "dev/drive/Containerfile"), str(REPO / "dev/drive")], timeout=3600)
    mounts = ["--volume", f"{host_wayland_socket()}:{HOST_SOCKET}"] if visible else []
    run([
        "podman", "run", "--detach", "--rm", "--init", "--name", CONTAINER, *mounts,
        "--security-opt", "label=disable", "--device", "/dev/dri", "--shm-size", "1g",
        "--volume", f"{REPO}:/src",
        "--volume", f"{RUNTIME}:/tmp/rt",
        # WebKit's sandbox uses bubblewrap, which can't nest in a rootless
        # container. Development only, as in dev/michi-dev.
        "--env", "WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1",
        "--env", "RUST_LOG=info",
        IMAGE, "sleep", "infinity",
    ])
    _container_visible = visible


_display = None


def wayland_display():
    return _display


def michi_running():
    if not container_running():
        return False
    return inside(["pgrep", "-f", f"^{BINARY}"], check=False).returncode == 0


def stop_michi():
    global _display, _pointer
    if _pointer:
        _pointer.close()
        _pointer = None
    if container_running():
        inside(["pkill", "-f", f"^{BINARY}"], check=False)
        time.sleep(1)
        inside(["pkill", "cage"], check=False)
    _display = None


def settle(arguments):
    wait = arguments.get("wait_ms", 300)
    time.sleep(max(0, min(int(wait), 30000)) / 1000)


def need_michi():
    if not michi_running():
        raise Failure("Michi isn't running: call michi_start first.")


def screenshot_content():
    """A screenshot, saved under target/drive/shots, and the image itself
    unless the server is text only."""
    shot = inside(["grim", "-"], timeout=30).stdout
    SHOTS.mkdir(parents=True, exist_ok=True)
    path = SHOTS / f"{time.strftime('%H%M%S')}-{next(_shot_number):03}.png"
    path.write_bytes(shot)
    content = [{"type": "text", "text": f"Screenshot saved at {path}."}]
    if not TEXT_ONLY:
        content.append({"type": "image", "data": base64.b64encode(shot).decode(), "mimeType": "image/png"})
    return content


def finish(arguments, text):
    """The text, and a screenshot when the call asked for one."""
    content = [{"type": "text", "text": text}]
    if arguments.get("screenshot"):
        content += screenshot_content()
    return content


class Pointer:
    """A virtual pointer (wlr-virtual-pointer-unstable-v1) on cage's socket.

    One pointer for the whole session: a pointer that comes and goes with each
    command, as wlrctl's does, takes the seat's pointer away with it, and the
    app loses its pointer before the click arrives. The protocol is small
    enough to speak directly.
    """

    BUTTONS = {"left": 0x110, "right": 0x111, "middle": 0x112}

    def __init__(self, path, width, height):
        self.width, self.height = width, height
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(str(path))
        self.next_id = 2  # 1 is wl_display.
        registry = self.new_id()
        self.send(1, 1, struct.pack("<I", registry))  # wl_display.get_registry
        globals_ = {}
        for obj, opcode, body in self.roundtrip():
            if obj == registry and opcode == 0:  # wl_registry.global
                name = struct.unpack_from("<I", body)[0]
                interface, rest = self.read_string(body[4:])
                globals_[interface] = (name, struct.unpack_from("<I", rest)[0])
        if "zwlr_virtual_pointer_manager_v1" not in globals_:
            raise Failure("The compositor has no virtual pointer.")
        name, version = globals_["zwlr_virtual_pointer_manager_v1"]
        manager = self.new_id()
        interface = b"zwlr_virtual_pointer_manager_v1"
        self.send(registry, 0, struct.pack("<I", name) + self.string(interface) + struct.pack("<II", min(version, 2), manager))
        self.pointer = self.new_id()
        # create_virtual_pointer(seat: null, id): the compositor's own seat.
        self.send(manager, 0, struct.pack("<II", 0, self.pointer))
        list(self.roundtrip())

    def new_id(self):
        self.next_id += 1
        return self.next_id - 1

    @staticmethod
    def string(data):
        data += b"\0"
        return struct.pack("<I", len(data)) + data + b"\0" * (-len(data) % 4)

    @staticmethod
    def read_string(body):
        length = struct.unpack_from("<I", body)[0]
        text = body[4:4 + length - 1].decode()
        return text, body[4 + length + (-length % 4):]

    def send(self, obj, opcode, body=b""):
        self.sock.sendall(struct.pack("<II", obj, ((8 + len(body)) << 16) | opcode) + body)

    def events(self):
        """Reads what the compositor has sent so far."""
        data = b""
        self.sock.setblocking(False)
        try:
            while True:
                chunk = self.sock.recv(65536)
                if not chunk:
                    break
                data += chunk
        except BlockingIOError:
            pass
        finally:
            self.sock.setblocking(True)
        return data

    def roundtrip(self):
        """Every event up to the answer to a wl_display.sync."""
        callback = self.new_id()
        self.send(1, 0, struct.pack("<I", callback))
        buffer, done = b"", False
        self.sock.settimeout(5)
        try:
            while not done:
                chunk = self.sock.recv(65536)
                if not chunk:
                    raise Failure("The compositor closed the connection.")
                buffer += chunk
                while len(buffer) >= 8:
                    obj, word = struct.unpack_from("<II", buffer)
                    size = word >> 16
                    if len(buffer) < size:
                        break
                    body, buffer = buffer[8:size], buffer[size:]
                    if obj == 1 and word & 0xFFFF == 0:  # wl_display.error
                        _, code = struct.unpack_from("<II", body)
                        message, _ = self.read_string(body[8:])
                        raise Failure(f"Wayland error {code}: {message}")
                    if obj == callback:
                        done = True
                    yield obj, word & 0xFFFF, body
        finally:
            self.sock.settimeout(None)

    @staticmethod
    def now():
        return int(time.monotonic() * 1000) & 0xFFFFFFFF

    def frame(self):
        self.send(self.pointer, 4)
        self.events()

    def move(self, x, y):
        # motion_absolute(time, x, y, x_extent, y_extent)
        self.send(self.pointer, 1, struct.pack("<IIIII", self.now(), x, y, self.width, self.height))
        self.frame()

    def button(self, button, pressed):
        self.send(self.pointer, 2, struct.pack("<III", self.now(), self.BUTTONS[button], 1 if pressed else 0))
        self.frame()

    def scroll(self, dy, dx):
        # axis_source(wheel), then axis_discrete(time, axis, value, notches)
        # per axis: a mouse wheel, as apps expect, rather than a touchpad.
        self.send(self.pointer, 5, struct.pack("<I", 0))
        now = self.now()
        for axis, value in ((0, dy), (1, dx)):
            if value:
                self.send(self.pointer, 7, struct.pack("<IIii", now, axis, int(value * 15 * 256), value))
        self.frame()

    def close(self):
        try:
            self.send(self.pointer, 8)  # destroy
            self.sock.close()
        except OSError:
            pass


_pointer = None


def pointer():
    """The session's pointer, made the first time it's needed."""
    global _pointer
    if _pointer is None:
        _pointer = Pointer(RUNTIME / wayland_display(), *output_size())
    elif _container_visible:
        # A window on the desktop can be resized under us.
        _pointer.width, _pointer.height = output_size()
    return _pointer


def output_size():
    shot = inside(["grim", "-"], timeout=30).stdout
    return struct.unpack(">II", shot[16:24])  # The PNG's IHDR.


def niri_windows():
    if not shutil.which("niri"):
        return None
    result = run(["niri", "msg", "--json", "windows"], check=False)
    if result.returncode != 0:
        return None
    try:
        return json.loads(result.stdout)
    except json.JSONDecodeError:
        return None


def place_window(before, focused):
    """On niri: floats cage's new window at 1280x720 and gives focus back."""
    deadline = time.time() + 10
    while time.time() < deadline:
        windows = niri_windows() or []
        new = [w for w in windows if w.get("app_id") == "wlroots" and w["id"] not in before]
        if new:
            id_ = str(new[0]["id"])
            run(["niri", "msg", "action", "move-window-to-floating", "--id", id_], check=False)
            run(["niri", "msg", "action", "set-window-width", "--id", id_, "1280"], check=False)
            run(["niri", "msg", "action", "set-window-height", "--id", id_, "720"], check=False)
            if focused is not None:
                run(["niri", "msg", "action", "focus-window", "--id", str(focused)], check=False)
            return
        time.sleep(0.3)


# Tools.

def tool_build(arguments):
    result = run([str(REPO / "dev" / "michi-dev"), "cargo", "build", "--release", "--locked", "--features", "michi/control"], timeout=3600, check=False)
    output = (result.stdout + result.stderr).decode(errors="replace").strip().splitlines()
    tail = "\n".join(output[-40:])
    if result.returncode != 0:
        raise Failure(f"The build failed:\n{tail}")
    return [{"type": "text", "text": f"Built target/release/michi.\n{tail}".strip()}]


def tool_start(arguments):
    global _display
    if not (REPO / "target" / "release" / "michi").exists():
        raise Failure("There's no target/release/michi yet: call michi_build first.")
    visible = bool(arguments.get("visible"))
    ensure_container(visible)
    stop_michi()
    data, cache = DRIVE / "data", DRIVE / "cache"
    if not arguments.get("keep_profile"):
        shutil.rmtree(data, ignore_errors=True)
        # The compiled ad blocking lists stay: compiling them takes seconds.
        shutil.rmtree(cache / "michi" / "default", ignore_errors=True)
    DRIVE.mkdir(parents=True, exist_ok=True)
    (DRIVE / "michi.log").unlink(missing_ok=True)
    inside(["sh", "-c", "rm -rf /tmp/rt/* /tmp/rt/.[!.]*"], check=False)
    urls = [u for u in arguments.get("urls", []) if isinstance(u, str)]
    launch = (
        'cage -- sh -c \'echo "$WAYLAND_DISPLAY" > /tmp/rt/display; exec "$0" "$@"\' '
        + BINARY + ' "$@" > ' + LOG + " 2>&1"
    )
    if visible:
        backend = ["--env", "WLR_BACKENDS=wayland", "--env", f"WAYLAND_DISPLAY={HOST_SOCKET}"]
        windows = niri_windows()
        before = {w["id"] for w in windows or []}
        focused = next((w["id"] for w in windows or [] if w.get("is_focused")), None)
    else:
        backend = ["--env", "WLR_BACKENDS=headless", "--env", "WLR_LIBINPUT_NO_DEVICES=1"]
    run(
        ["podman", "exec", "--detach",
         "--env", "XDG_RUNTIME_DIR=/tmp/rt",
         "--env", "XDG_DATA_HOME=/src/target/drive/data",
         "--env", "XDG_CACHE_HOME=/src/target/drive/cache",
         "--env", "WLR_RENDERER=gles2", *backend,
         "--env", "MICHI_CONTROL=/tmp/rt/control",
         CONTAINER, "sh", "-c", launch, "sh"] + urls
    )
    if visible and windows is not None:
        place_window(before, focused)
    deadline = time.time() + 30
    while time.time() < deadline:
        found = inside(["cat", "/tmp/rt/display"], check=False)
        if found.returncode == 0 and found.stdout.strip():
            _display = found.stdout.decode().strip()
            break
        time.sleep(0.5)
    else:
        raise Failure(f"The compositor didn't start. Log:\n{read_log(30)}")
    # Michi is up once it has opened its profile; give the first page a moment.
    while time.time() < deadline:
        if "profile at" in read_log(200):
            break
        if not michi_running():
            raise Failure(f"Michi exited. Log:\n{read_log(40)}")
        time.sleep(0.5)
    time.sleep(float(arguments.get("settle_s", 3)))
    width, height = output_size()
    where = "in a window on the desktop" if visible else "headless"
    return finish(arguments, f"Michi is running {where}, at {width}x{height}.")


def tool_stop(arguments):
    stop_michi()
    return [{"type": "text", "text": "Michi has stopped."}]


def tool_screenshot(arguments):
    need_michi()
    return screenshot_content()


def key_args(combo):
    parts = [p for p in combo.replace(" ", "").split("+") if p]
    if not parts:
        raise Failure(f"No key in {combo!r}.")
    *mods, key = parts
    args = []
    for mod in mods:
        name = MODIFIERS.get(mod.lower())
        if not name:
            raise Failure(f"Unknown modifier {mod!r}: use ctrl, shift, alt or super.")
        args += ["-M", name]
    lowered = key.lower()
    if lowered in KEY_NAMES:
        key = KEY_NAMES[lowered]
    elif len(lowered) > 1 and lowered[0] == "f" and lowered[1:].isdigit():
        key = "F" + lowered[1:]
    elif len(key) == 1:
        key = key.lower() if mods else key
    args += ["-k", key]
    for mod in reversed(mods):
        args += ["-m", MODIFIERS[mod.lower()]]
    return args


def tool_key(arguments):
    need_michi()
    keys = arguments.get("keys")
    combos = [keys] if isinstance(keys, str) else list(keys or [])
    if not combos:
        raise Failure("Give keys, such as \"ctrl+l\" or [\"tab\", \"tab\"].")
    for combo in combos:
        inside(["wtype"] + key_args(combo))
        time.sleep(0.1)
    settle(arguments)
    return finish(arguments, f"Pressed {', '.join(combos)}.")


def tool_type(arguments):
    need_michi()
    text = arguments.get("text", "")
    if not text:
        raise Failure("Give the text to type.")
    inside(["wtype", text], timeout=120)
    settle(arguments)
    return finish(arguments, f"Typed {len(text)} characters.")


def tool_click(arguments):
    need_michi()
    x, y = int(arguments["x"]), int(arguments["y"])
    button = arguments.get("button", "left")
    if button not in ("left", "right", "middle"):
        raise Failure("button is left, right or middle.")
    mouse = pointer()
    mouse.move(x, y)
    time.sleep(0.05)
    for _ in range(2 if arguments.get("double") else 1):
        mouse.button(button, True)
        time.sleep(0.03)
        mouse.button(button, False)
        time.sleep(0.06)
    settle(arguments)
    return finish(arguments, f"Clicked {button} at {x},{y}.")


def tool_scroll(arguments):
    need_michi()
    mouse = pointer()
    x, y = arguments.get("x"), arguments.get("y")
    if x is not None and y is not None:
        mouse.move(int(x), int(y))
        time.sleep(0.05)
    mouse.scroll(int(arguments.get("dy", 0)), int(arguments.get("dx", 0)))
    settle(arguments)
    return finish(arguments, "Scrolled.")


def tool_clipboard_set(arguments):
    need_michi()
    text = arguments.get("text", "")
    command = ["wl-copy"]
    if arguments.get("mime"):
        command += ["--type", arguments["mime"]]
    inside(command, input=text.encode())
    return [{"type": "text", "text": "The compositor's clipboard holds the text, as if another app had copied it."}]


def tool_clipboard_get(arguments):
    need_michi()
    result = inside(["wl-paste", "--no-newline"], check=False)
    if result.returncode != 0:
        return [{"type": "text", "text": "The clipboard is empty."}]
    return [{"type": "text", "text": result.stdout.decode(errors="replace")}]


def ask(request, timeout=35):
    """Sends one request to Michi's control socket and gives the answer. The
    socket exists only in builds with the control feature, as michi_build
    makes them."""
    need_michi()
    path = RUNTIME / "control"
    if not path.exists():
        raise Failure("Michi has no control socket: rebuild with michi_build, then michi_start.")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(timeout)
        conn.connect(str(path))
        conn.sendall(request.replace("\n", " ").encode() + b"\n")
        chunks = []
        while True:
            chunk = conn.recv(65536)
            if not chunk:
                break
            chunks.append(chunk)
    return b"".join(chunks).decode(errors="replace").rstrip("\n")


def tool_page(arguments):
    return [{"type": "text", "text": ask("page")}]


def tool_tabs(arguments):
    return [{"type": "text", "text": ask("tabs")}]


def tool_eval(arguments):
    return [{"type": "text", "text": ask("eval " + arguments.get("script", ""))}]


def tool_go(arguments):
    answer = ask("go " + arguments.get("url", ""))
    if answer != "ok":
        return [{"type": "text", "text": answer}]
    # Waits for the page to load, then gives its state.
    deadline = time.time() + float(arguments.get("wait_s", 20))
    time.sleep(1)
    page = ask("page")
    while "state: loading" in page and time.time() < deadline:
        time.sleep(0.5)
        page = ask("page")
    return [{"type": "text", "text": page}]


def read_log(lines, grep=None):
    path = DRIVE / "michi.log"
    if not path.exists():
        return ""
    text = path.read_text(errors="replace").splitlines()
    if grep:
        text = [line for line in text if grep.lower() in line.lower()]
    return "\n".join(text[-lines:])


def tool_log(arguments):
    lines = max(1, min(int(arguments.get("lines", 60)), 1000))
    return [{"type": "text", "text": read_log(lines, arguments.get("grep")) or "The log is empty."}]


AFTER = {
    "wait_ms": {"type": "integer", "description": "How long to wait afterwards, in milliseconds (default 300)."},
    "screenshot": {"type": "boolean", "description": "Also take a screenshot after the wait. Leave it off unless you need to see the result."},
}

TOOLS = {
    "michi_build": (tool_build, "Builds target/release/michi in the development container. Run it after changing the code; it can take a few minutes.", {}),
    "michi_start": (tool_start, "Starts Michi, or restarts it, in a headless compositor on a throwaway profile, and returns a screenshot. The window is 1280x720, and screenshot pixels are the coordinates michi_click takes.", {
        "urls": {"type": "array", "items": {"type": "string"}, "description": "Pages to open, such as file:///src/target/drive/test.html (the repo is at /src)."},
        "keep_profile": {"type": "boolean", "description": "Keep the profile from the last run: tabs, History, settings."},
        "visible": {"type": "boolean", "description": "Show Michi in a window on the developer's desktop, so they can watch. Input still goes only to Michi."},
        "settle_s": {"type": "number", "description": "Seconds to wait after starting (default 3)."},
        "screenshot": {"type": "boolean", "description": "Return a screenshot of the window once it's up."},
    }),
    "michi_stop": (tool_stop, "Quits Michi.", {}),
    "michi_screenshot": (tool_screenshot, "Takes a screenshot of the whole window and saves it under target/drive/shots. Only call it when you need to see the window.", {}),
    "michi_key": (tool_key, "Presses keys, one after another: \"tab\", \"ctrl+l\", \"ctrl+shift+t\", \"enter\", \"f5\".", {
        "keys": {"description": "One key or a list of keys.", "anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]},
    } | AFTER),
    "michi_type": (tool_type, "Types text, as a keyboard would.", {"text": {"type": "string"}} | AFTER),
    "michi_click": (tool_click, "Moves the mouse to a point in the window, in screenshot pixels, and clicks.", {
        "x": {"type": "integer"}, "y": {"type": "integer"},
        "button": {"type": "string", "enum": ["left", "right", "middle"]},
        "double": {"type": "boolean", "description": "Double-click."},
    } | AFTER),
    "michi_scroll": (tool_scroll, "Scrolls the mouse wheel, in notches, optionally over a point first. Positive dy scrolls down.", {
        "dy": {"type": "integer"}, "dx": {"type": "integer"}, "x": {"type": "integer"}, "y": {"type": "integer"},
    } | AFTER),
    "michi_clipboard_set": (tool_clipboard_set, "Puts text on the clipboard as another app would, to test pasting into Michi.", {
        "text": {"type": "string"},
        "mime": {"type": "string", "description": "Offer only this type, such as text/plain. By default wl-copy offers the usual text types."},
    }),
    "michi_clipboard_get": (tool_clipboard_get, "Reads the clipboard, to test copying out of Michi.", {}),
    "michi_page": (tool_page, "Says what's on the current tab as text: address, title, whether it has loaded, how many requests the ad blocker stopped, and what went wrong on the page (script errors, files that didn't load, rejected promises, console.error).", {}),
    "michi_tabs": (tool_tabs, "Lists the tabs, one per line: * marks the current one, then its id, address and title.", {}),
    "michi_go": (tool_go, "Loads an address in the current tab, waits for it to load, and gives the same answer as michi_page.", {
        "url": {"type": "string"},
        "wait_s": {"type": "number", "description": "How long to wait for the page to load, in seconds (default 20)."},
    }),
    "michi_eval": (tool_eval, "Runs JavaScript in the current page, as the page's own scripts run, and gives the result as JSON. A script that returns a promise is not awaited.", {
        "script": {"type": "string"},
    }),
    "michi_log": (tool_log, "Reads the end of Michi's log.", {
        "lines": {"type": "integer", "description": "How many lines (default 60)."},
        "grep": {"type": "string", "description": "Only lines containing this, ignoring case."},
    }),
}

REQUIRED = {"michi_go": ["url"], "michi_eval": ["script"], "michi_type": ["text"], "michi_click": ["x", "y"], "michi_key": ["keys"], "michi_clipboard_set": ["text"]}


def tool_list():
    tools = []
    for name, (_, description, properties) in TOOLS.items():
        schema = {"type": "object", "properties": properties}
        if name in REQUIRED:
            schema["required"] = REQUIRED[name]
        tools.append({"name": name, "description": description, "inputSchema": schema})
    return tools


def handle(message):
    method = message.get("method")
    params = message.get("params") or {}
    if method == "initialize":
        return {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "michi-drive", "version": "0.1.0"},
            "instructions": "Drives a development build of Michi in a headless compositor. Start with michi_build if the code changed, then michi_start.",
        }
    if method == "ping":
        return {}
    if method == "tools/list":
        return {"tools": tool_list()}
    if method == "tools/call":
        name = params.get("name")
        if name not in TOOLS:
            raise LookupError(f"Unknown tool {name}")
        try:
            content = TOOLS[name][0](params.get("arguments") or {})
            return {"content": content}
        except Failure as failure:
            return {"content": [{"type": "text", "text": str(failure)}], "isError": True}
        except subprocess.TimeoutExpired as timeout:
            return {"content": [{"type": "text", "text": f"Timed out: {timeout}"}], "isError": True}
    raise LookupError(f"Unknown method {method}")


def shut_down(signum, _frame):
    """A harness may end the server with a signal rather than closing its
    input: the container goes with it either way."""
    run(["podman", "rm", "--force", "--time", "2", CONTAINER], check=False)
    sys.exit(128 + signum)


def main():
    for signum in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(signum, shut_down)
    try:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                continue
            if "id" not in message:
                continue  # A notification.
            reply = {"jsonrpc": "2.0", "id": message["id"]}
            try:
                reply["result"] = handle(message)
            except LookupError as error:
                reply["error"] = {"code": -32601, "message": str(error)}
            except Exception as error:  # Keep serving after a bug in a tool.
                log(f"error: {error!r}")
                reply["error"] = {"code": -32603, "message": str(error)}
            sys.stdout.write(json.dumps(reply) + "\n")
            sys.stdout.flush()
    finally:
        run(["podman", "rm", "--force", "--time", "2", CONTAINER], check=False)


if __name__ == "__main__":
    main()
