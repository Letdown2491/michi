#!/usr/bin/env -S python3 -I
"""Measures what Michi costs to run, the same way every time, against Zen.

Each browser runs inside cage, a headless Wayland compositor in a podman
container, so nothing appears on the desktop. Development builds of Michi run
inside that container; the installed Michi and Zen Flatpaks run on the host and
draw into the same compositor. Every run gets a throwaway profile, copied from
one that a warm-up run made, so first-start work (Michi compiling its ad
blocking lists, Zen setting up its profile) isn't measured. No run touches a
real profile: the script checks where each browser opened its profile and
stops if it isn't the throwaway one.

    dev/bench/bench.py                         Michi (target/dist/michi) against Zen
    dev/bench/bench.py --apps michi,michi-s=target/size/dist/michi
    dev/bench/bench.py --apps michi-flatpak,zen
    dev/bench/bench.py --quick                 one run per case, 40 s each
    dev/bench/bench.py --apps michi --check    fail if Michi goes over budgets.json

An app is `zen`, `michi-flatpak` (the installed Flatpak), or a name for a build
of Michi with its binary's path in the repo after `=`. A name alone means
target/dist/michi, made by `dev/michi-dev cargo build --profile dist`.

The browser's processes are sampled every 250 ms from the host. Memory is PSS
summed over all of them, so shared pages count once; it leaves out GPU memory.
CPU and disk counters of processes that end are kept.

| Measure | What it is |
|---|---|
| Window | launch to the first frame that isn't blank |
| Ready | launch to the start of the first 2 s after the window with the browser under 10% of a core |
| CPU until ready | CPU time used up to Ready |
| Peak memory | the largest PSS total seen |
| Memory at end | PSS at the end of the run |
| Idle CPU | share of one core over the run's last 30 s |
| Disk written | bytes written to disk during the run |
| Processes | the most alive at once |
| Quit | SIGTERM to the main process until every process is gone |

budgets.json holds the most each measure may reach for builds of Michi, with
room for the noise between runs. Ready has no budget: Michi doesn't settle under
10% of a core on these pages yet, as each keeps animating something.

Development builds start through `podman exec`, which adds about a tenth of a
second to Window that a Flatpak doesn't have, and run on Debian's WebKit rather
than the Flatpak's. Michi blocks ads out of the box and Zen doesn't: each is
measured as it ships. Pages change from day to day, so compare runs made
together, not with old reports.

Results go to target/bench/<time>.md and .json. It needs only Python's
standard library, podman and the drive image from dev/drive.
"""

import argparse
import json
import os
import shutil
import signal
import statistics
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
OUT = REPO / "target" / "bench"
IMAGE = "localhost/michi-drive:latest"
CONTAINER = f"michi-bench-{os.getpid()}"
RUNTIME = OUT / "rt"
HOME = Path.home()
TICK = 0.25
MEMORY_EVERY = 1.0
SETTLE_CPU = 10.0
SETTLE_S = 2.0
IDLE_S = 30.0
PAGE_SIZE = os.sysconf("SC_PAGE_SIZE")
CLOCK_TICKS = os.sysconf("SC_CLK_TCK")

SITES = {
    "one": ["https://en.wikipedia.org/wiki/Web_browser"],
    "five": [
        "https://en.wikipedia.org/wiki/Web_browser",
        "https://www.youtube.com/",
        "https://github.com/rust-lang/rust",
        "https://www.reddit.com/r/linux/",
        "https://news.ycombinator.com/",
    ],
}
SITES["ten"] = SITES["five"] + [
    "https://www.bbc.com/news",
    "https://stackoverflow.com/questions",
    "https://developer.mozilla.org/en-US/",
    "https://www.theguardian.com/international",
    "https://archlinux.org/",
]

ZEN_ID = "app.zen_browser.zen"
MICHI_ID = "io.github.Letdown2491.michi"
# Zen's first start asks nothing and opens the start pages as ordinary tabs.
# Pages given on the command line would open in its small Little Zen window.
ZEN_PREFS = {
    "zen.welcome-screen.seen": True,
    "browser.shell.checkDefaultBrowser": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "datareporting.policy.dataSubmissionEnabled": False,
    "toolkit.telemetry.reportingpolicy.firstRun": False,
    "app.update.auto": False,
}


class Stop(Exception):
    """Something that ends the benchmark, with a message for the developer."""


def log(message):
    print(message, file=sys.stderr, flush=True)


def run(args, *, check=True, timeout=60):
    result = subprocess.run(args, capture_output=True, timeout=timeout)
    if check and result.returncode != 0:
        raise Stop(f"{' '.join(map(str, args))} failed:\n{result.stderr.decode(errors='replace')[-2000:]}")
    return result


# The compositor


def start_container():
    if run(["podman", "image", "exists", IMAGE], check=False).returncode != 0:
        raise Stop("The drive image is missing: start the michi MCP server once, or build dev/drive/Containerfile.")
    shutil.rmtree(RUNTIME, ignore_errors=True)
    RUNTIME.mkdir(parents=True)
    RUNTIME.chmod(0o700)
    run([
        "podman", "run", "--detach", "--rm", "--init", "--name", CONTAINER,
        "--security-opt", "label=disable", "--device", "/dev/dri", "--shm-size", "1g",
        "--volume", f"{REPO}:/src", "--volume", f"{RUNTIME}:/tmp/rt",
        # WebKit's sandbox uses bubblewrap, which can't nest in a rootless
        # container. Development only, as in dev/michi-dev.
        "--env", "WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1",
        IMAGE, "sleep", "infinity",
    ])
    # cage keeps running while its own client, a sleep, does; each browser
    # then connects as another client and cage shows its window.
    run([
        "podman", "exec", "--detach", "--env", "XDG_RUNTIME_DIR=/tmp/rt", "--env", "WLR_RENDERER=gles2",
        "--env", "WLR_BACKENDS=headless", "--env", "WLR_LIBINPUT_NO_DEVICES=1", CONTAINER,
        "sh", "-c", 'cage -- sh -c \'echo "$WAYLAND_DISPLAY" > /tmp/rt/display; exec sleep infinity\' > /tmp/rt/cage.log 2>&1',
    ])
    deadline = time.time() + 20
    while time.time() < deadline:
        display = RUNTIME / "display"
        if display.exists() and display.read_text().strip():
            return display.read_text().strip()
        time.sleep(0.2)
    raise Stop("cage didn't start: see target/bench/rt/cage.log")


def stop_container():
    run(["podman", "rm", "--force", "--time", "2", CONTAINER], check=False)


# A watcher inside the container takes screenshots until one isn't blank and
# writes the time it saw it, on the same clock as the host's.
WATCHER = r"""
import subprocess, sys, time
deadline = time.time() + float(sys.argv[1])
while time.time() < deadline:
    shot = subprocess.run(["grim", "-t", "ppm", "-"], capture_output=True).stdout
    # The header is "P6\n<width> <height>\n255\n".
    pixels = shot.split(b"\n", 3)[-1]
    if pixels and pixels != pixels[:3] * (len(pixels) // 3):
        open("/tmp/rt/window", "w").write(repr(time.time()))
        break
    time.sleep(0.05)
"""


def watch_window(display, limit_s):
    (RUNTIME / "window").unlink(missing_ok=True)
    run(["podman", "exec", "--detach", "--env", "XDG_RUNTIME_DIR=/tmp/rt", "--env", f"WAYLAND_DISPLAY={display}",
         CONTAINER, "python3", "-I", "-c", WATCHER, str(limit_s)])


def window_seen():
    try:
        return float((RUNTIME / "window").read_text())
    except (OSError, ValueError):
        return None


# Processes, from /proc on the host


def read(path):
    try:
        return Path(path).read_text()
    except OSError:
        return None


def all_pids():
    return [int(name) for name in os.listdir("/proc") if name.isdigit()]


def parent_of(pid):
    stat = read(f"/proc/{pid}/stat")
    return int(stat.rsplit(")", 1)[1].split()[1]) if stat else None


def cpu_seconds(pid):
    stat = read(f"/proc/{pid}/stat")
    if not stat:
        return None
    fields = stat.rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / CLOCK_TICKS


def written_bytes(pid):
    io = read(f"/proc/{pid}/io")
    if not io:
        return None
    for line in io.splitlines():
        if line.startswith("write_bytes:"):
            return int(line.split()[1])
    return None


def pss_bytes(pid):
    rollup = read(f"/proc/{pid}/smaps_rollup")
    if not rollup:
        return 0
    for line in rollup.splitlines():
        if line.startswith("Pss:"):
            return int(line.split()[1]) * 1024
    return 0


def descendants(root):
    children = {}
    for pid in all_pids():
        parent = parent_of(pid)
        if parent is not None:
            children.setdefault(parent, []).append(pid)
    found, todo = [], [root]
    while todo:
        pid = todo.pop()
        found.append(pid)
        todo.extend(children.get(pid, []))
    return found


def flatpak_scopes(app_id):
    """Each process's cgroup, for those in one of the app's Flatpak scopes."""
    scopes = {}
    marker = f"app-flatpak-{app_id}-"
    for pid in all_pids():
        cgroup = read(f"/proc/{pid}/cgroup") or ""
        if marker in cgroup:
            scopes[pid] = cgroup.strip()
    return scopes


# The browsers


class App:
    """One browser to measure. Subclasses say how to start it and which
    processes are its own."""

    def __init__(self, name):
        self.name = name
        self.root = None

    def template(self):
        return OUT / "profiles" / self.name / "template"

    def run_profile(self):
        return OUT / "profiles" / self.name / "run"

    def processes(self):
        raise NotImplementedError

    def launch(self, display, profile, sites):
        raise NotImplementedError

    def check_profile(self, profile):
        """Stops the benchmark unless the browser opened `profile`."""

    def binary_mb(self):
        return None


class DevMichi(App):
    def __init__(self, name, binary):
        super().__init__(name)
        self.binary = binary
        if not (REPO / binary).exists():
            raise Stop(f"{binary} doesn't exist: build it with dev/michi-dev cargo build --profile dist")
        self.log = OUT / f"{name}.log"

    def binary_mb(self):
        return (REPO / self.binary).stat().st_size / 2**20

    def in_container(self, path):
        return "/src/" + str(path.relative_to(REPO))

    def launch(self, display, profile, sites):
        self.log.unlink(missing_ok=True)
        run([
            "podman", "exec", "--detach", "--env", "XDG_RUNTIME_DIR=/tmp/rt", "--env", f"WAYLAND_DISPLAY={display}",
            "--env", f"XDG_DATA_HOME={self.in_container(profile / 'data')}",
            "--env", f"XDG_CACHE_HOME={self.in_container(profile / 'cache')}",
            "--env", "RUST_LOG=info", CONTAINER,
            "sh", "-c", f'exec /src/{self.binary} "$@" > {self.in_container(self.log)} 2>&1', "sh", *sites,
        ])
        # Processes podman exec starts aren't children of the container's
        # first process, but they share its cgroup.
        container_pid = int(run(["podman", "inspect", "-f", "{{.State.Pid}}", CONTAINER]).stdout)
        cgroup = read(f"/proc/{container_pid}/cgroup")
        self.root = wait_for(lambda: next(
            (pid for pid in all_pids() if comm(pid) == "michi" and read(f"/proc/{pid}/cgroup") == cgroup),
            None), "Michi's process")

    def processes(self):
        return descendants(self.root) if self.root else []

    def check_profile(self, profile):
        check_michi_log(self.log, self.in_container(profile / "data" / "michi" / "default"), self)


class FlatpakMichi(App):
    def __init__(self, name):
        super().__init__(name)
        self.base = HOME / ".var" / "app" / MICHI_ID / "bench"
        self.log = OUT / f"{name}.log"
        self.before = {}

    def template(self):
        return self.base / "template"

    def run_profile(self):
        return self.base / "run"

    def launch(self, display, profile, sites):
        if any(comm(pid) == "michi" for pid in flatpak_scopes(MICHI_ID)):
            raise Stop("The installed Michi is running. Quit it first: the benchmark can't tell its processes apart.")
        self.before = flatpak_scopes(MICHI_ID)
        # Flatpak sets XDG_DATA_HOME itself after --env, so it's set inside.
        script = f'XDG_DATA_HOME="{profile}/data" XDG_CACHE_HOME="{profile}/cache" exec michi "$@"'
        with open(self.log, "wb") as out:
            subprocess.Popen(
                ["flatpak", "run", "--command=sh", MICHI_ID, "-c", script, "sh", *sites],
                env=os.environ | {"WAYLAND_DISPLAY": str(RUNTIME / display)},
                stdout=out, stderr=out, start_new_session=True,
            )
        self.root = wait_for(lambda: next((pid for pid in self.processes() if comm(pid) == "michi"), None), "Michi's process")

    def processes(self):
        # WebKit's web processes run in sandboxes of their own, each in a
        # new scope: every Michi scope that wasn't there before is this run's.
        return [pid for pid in flatpak_scopes(MICHI_ID) if pid not in self.before]

    def check_profile(self, profile):
        check_michi_log(self.log, str(profile / "data" / "michi" / "default"), self)


class Zen(App):
    def __init__(self, name):
        super().__init__(name)
        self.base = HOME / ".var" / "app" / ZEN_ID / "bench"
        self.log = OUT / f"{name}.log"
        self.scope = None

    def template(self):
        return self.base / "template"

    def run_profile(self):
        return self.base / "run"

    def launch(self, display, profile, sites):
        prefs = ZEN_PREFS | ({"browser.startup.page": 1, "browser.startup.homepage": "|".join(sites)} if sites else {})
        (profile / "user.js").write_text("".join(f"user_pref({json.dumps(k)}, {json.dumps(v)});\n" for k, v in prefs.items()))
        with open(self.log, "wb") as out:
            subprocess.Popen(
                ["flatpak", "run", ZEN_ID, "--no-remote", "--profile", str(profile)],
                env=os.environ | {"WAYLAND_DISPLAY": str(RUNTIME / display)},
                stdout=out, stderr=out, start_new_session=True,
            )
        marker = f"--profile\0{profile}\0"
        self.root = wait_for(lambda: next(
            (pid for pid in flatpak_scopes(ZEN_ID) if comm(pid) == "zen" and marker in (read(f"/proc/{pid}/cmdline") or "")),
            None), "Zen's process")
        self.scope = read(f"/proc/{self.root}/cgroup").strip()

    def processes(self):
        # Every Zen process is in the scope its main process is in; the
        # developer's own Zen has a scope of its own.
        return [pid for pid, scope in flatpak_scopes(ZEN_ID).items() if scope == self.scope]

    def check_profile(self, profile):
        # Zen was given --profile, and launch found it on that command line.
        pass


def alive(pid):
    """True for a running process. One that has ended but not been reaped,
    such as the outer sandbox process `flatpak run` leaves, doesn't count."""
    stat = read(f"/proc/{pid}/stat")
    return bool(stat) and stat.rsplit(")", 1)[1].split()[0] != "Z"


def comm(pid):
    return (read(f"/proc/{pid}/comm") or "").strip()


def wait_for(find, what, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        found = find()
        if found:
            return found
        time.sleep(0.05)
    raise Stop(f"{what} didn't appear within {timeout} s")


def check_michi_log(path, expected, app):
    deadline = time.time() + 30
    while time.time() < deadline:
        for line in (read(path) or "").splitlines():
            if "profile at " in line:
                opened = line.split("profile at ", 1)[1].split(",", 1)[0]
                if opened != expected:
                    quit_app(app)
                    raise Stop(f"Michi opened {opened}, not the throwaway profile {expected}. Stopped it.")
                return
        time.sleep(0.1)
    quit_app(app)
    raise Stop(f"Michi never said which profile it opened: see {path}")


def quit_app(app):
    """Sends SIGTERM to the main process and returns the seconds until every
    process is gone, or None if some were still there after 15 s."""
    if not app.root:
        return None
    pids = set(app.processes())
    start = time.time()
    try:
        os.kill(app.root, signal.SIGTERM)
    except ProcessLookupError:
        pass
    while time.time() - start < 15:
        if not any(alive(pid) for pid in pids):
            app.root = None
            return time.time() - start
        time.sleep(0.02)
    for pid in pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    app.root = None
    return None


# Runs


def fresh_profile(app):
    target = app.run_profile()
    shutil.rmtree(target, ignore_errors=True)
    shutil.copytree(app.template(), target, symlinks=True)
    return target


def warm_up(app, display):
    """Starts the browser once on an empty profile with no pages and keeps the
    profile it leaves as the template for every measured run."""
    template = app.template()
    shutil.rmtree(template, ignore_errors=True)
    template.mkdir(parents=True)
    log(f"{app.name}: warming up a profile")
    app.launch(display, template, [])
    app.check_profile(template)
    # Michi downloads and compiles its blocking lists on its first start.
    deadline = time.time() + 120
    while time.time() < deadline and isinstance(app, (DevMichi, FlatpakMichi)):
        if "blocking ads with" in (read(app.log) or ""):
            break
        time.sleep(0.5)
    time.sleep(5)
    quit_app(app)
    # Session files would reopen the warm-up's tabs.
    for leftover in ["data/michi/default/session.json", "sessionstore.jsonlz4", "sessionstore-backups"]:
        path = template / leftover
        if path.is_dir():
            shutil.rmtree(path)
        else:
            path.unlink(missing_ok=True)


def measure(app, display, sites, length_s):
    profile = fresh_profile(app)
    watch_window(display, length_s)
    start = time.time()
    app.launch(display, profile, sites)
    app.check_profile(profile)

    cpu, written = {}, {}
    samples, peak_pss, pss, peak_procs = [], 0, 0, 0
    next_memory = 0.0
    while time.time() - start < length_s:
        now = time.time() - start
        pids = [pid for pid in app.processes() if alive(pid)]
        peak_procs = max(peak_procs, len(pids))
        for pid in pids:
            used = cpu_seconds(pid)
            if used is not None:
                cpu[pid] = used
            wrote = written_bytes(pid)
            if wrote is not None:
                written[pid] = wrote
        if now >= next_memory:
            pss = sum(pss_bytes(pid) for pid in pids)
            peak_pss = max(peak_pss, pss)
            next_memory = now + MEMORY_EVERY
        samples.append((now, sum(cpu.values())))
        time.sleep(max(0.0, TICK - (time.time() - start - now)))

    shown = window_seen()
    window_s = shown - start if shown else None
    ready_s = cpu_ready = None
    if window_s is not None:
        # The first stretch of SETTLE_S after the window in which every
        # half second used less than SETTLE_CPU percent of a core.
        for i, (t, used) in enumerate(samples):
            if t < window_s:
                continue
            window = [s for s in samples[i:] if s[0] <= t + SETTLE_S]
            if window[-1][0] < t + SETTLE_S - TICK:
                break
            slices = [(b[1] - a[1]) / (b[0] - a[0]) * 100 for a, b in zip(window[::2], window[2::2])]
            if slices and max(slices) < SETTLE_CPU:
                ready_s, cpu_ready = t, used
                break
    idle = [s for s in samples if s[0] >= length_s - IDLE_S]
    idle_cpu = (idle[-1][1] - idle[0][1]) / (idle[-1][0] - idle[0][0]) * 100 if len(idle) > 1 else None
    quit_s = quit_app(app)
    return {
        "window_s": window_s,
        "ready_s": ready_s,
        "cpu_ready_s": cpu_ready,
        "peak_mb": peak_pss / 2**20,
        "end_mb": pss / 2**20,
        "idle_cpu_pct": idle_cpu,
        "written_mb": sum(written.values()) / 2**20,
        "processes": peak_procs,
        "quit_s": quit_s,
    }


MEASURES = [
    ("window_s", "Window", "{:.2f} s"),
    ("ready_s", "Ready", "{:.2f} s"),
    ("cpu_ready_s", "CPU until ready", "{:.2f} s"),
    ("peak_mb", "Peak memory", "{:.0f} MB"),
    ("end_mb", "Memory at end", "{:.0f} MB"),
    ("idle_cpu_pct", "Idle CPU", "{:.1f}%"),
    ("written_mb", "Disk written", "{:.1f} MB"),
    ("processes", "Processes", "{:.0f}"),
    ("quit_s", "Quit", "{:.2f} s"),
]


def median(values):
    values = [v for v in values if v is not None]
    return statistics.median(values) if values else None


def report(apps, results, args, started):
    lines = [
        f"# Michi benchmark, {time.strftime('%Y-%m-%d %H:%M', time.localtime(started))}",
        "",
        f"Median of {args.runs} run{'s' if args.runs != 1 else ''} of {args.length:.0f} s each, made with dev/bench/bench.py at {git_head()}. "
        f"Load average at the start: {os.getloadavg()[0]:.2f}. "
        "Ready is blank when the browser never settled under 10% of a core.",
    ]
    for scenario in args.scenarios:
        lines += ["", f"## {scenario.capitalize()}: {len(SITES[scenario])} site{'s' if len(SITES[scenario]) != 1 else ''}", ""]
        lines.append("| | " + " | ".join(app.name for app in apps) + " |")
        lines.append("|---|" + "---|" * len(apps))
        for key, label, form in MEASURES:
            cells = []
            for app in apps:
                value = median([run[key] for run in results[app.name][scenario]])
                cells.append(form.format(value) if value is not None else "")
            lines.append(f"| {label} | " + " | ".join(cells) + " |")
    sizes = [(app.name, app.binary_mb()) for app in apps if app.binary_mb()]
    if sizes:
        lines += ["", "Binary size: " + ", ".join(f"{name} {mb:.1f} MB" for name, mb in sizes) + "."]
    return "\n".join(lines) + "\n"


def git_head():
    result = run(["git", "-C", str(REPO), "rev-parse", "--short", "HEAD"], check=False)
    dirty = run(["git", "-C", str(REPO), "status", "--porcelain", "--untracked-files=no"], check=False).stdout.strip()
    return result.stdout.decode().strip() + ("+changes" if dirty else "")


def check_budgets(apps, results, scenarios):
    budgets = json.loads((HERE / "budgets.json").read_text())
    over = []
    for app in apps:
        if not isinstance(app, (DevMichi, FlatpakMichi)):
            continue
        for scenario in scenarios:
            for key, limit in budgets.get(scenario, {}).items():
                if key == "binary_mb":
                    value = app.binary_mb()
                else:
                    runs = [run.get(key) for run in results[app.name][scenario]]
                    value = None if None in runs else median(runs)
                # A measure that couldn't be taken, such as a hang on quit
                # or a window that never came, fails its budget.
                if value is None:
                    over.append(f"{app.name}, {scenario}: {key} couldn't be measured")
                elif value > limit:
                    over.append(f"{app.name}, {scenario}: {key} {value:.2f} is over {limit}")
    return over


def parse_apps(text):
    apps = []
    for item in text.split(","):
        name, _, path = item.strip().partition("=")
        if name == "zen":
            apps.append(Zen(name))
        elif name == "michi-flatpak":
            apps.append(FlatpakMichi(name))
        elif name:
            apps.append(DevMichi(name, path or "target/dist/michi"))
    return apps


def main():
    parser = argparse.ArgumentParser(description="Measure Michi against Zen.", formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--apps", default="michi,zen", help="comma-separated: zen, michi-flatpak, or name[=binary] (default michi,zen)")
    parser.add_argument("--scenarios", default="one,five,ten", help="comma-separated: one, five, ten")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--length", type=float, default=90.0, help="seconds per run (default 90)")
    parser.add_argument("--quick", action="store_true", help="one run of 40 s per case")
    parser.add_argument("--check", action="store_true", help="exit 1 if a Michi build goes over dev/bench/budgets.json")
    args = parser.parse_args()
    if args.quick:
        args.runs, args.length = 1, 40.0
    args.scenarios = [s.strip() for s in args.scenarios.split(",") if s.strip()]
    for scenario in args.scenarios:
        if scenario not in SITES:
            parser.error(f"no scenario called {scenario}")
    if args.length < IDLE_S + 5:
        parser.error(f"runs must last at least {IDLE_S + 5:.0f} s")

    started = time.time()
    OUT.mkdir(parents=True, exist_ok=True)
    apps = []
    try:
        apps = parse_apps(args.apps)
        display = start_container()
        results = {app.name: {s: [] for s in args.scenarios} for app in apps}
        for app in apps:
            warm_up(app, display)
        # Apps take turns, so a slow minute on the machine doesn't land on one.
        for scenario in args.scenarios:
            for number in range(args.runs):
                for app in apps:
                    log(f"{app.name}: {scenario}, run {number + 1} of {args.runs}")
                    results[app.name][scenario].append(measure(app, display, SITES[scenario], args.length))
                    time.sleep(2)
    except Stop as stop:
        log(f"Stopped: {stop}")
        return 2
    except KeyboardInterrupt:
        log("Interrupted.")
        return 130
    finally:
        for app in apps:
            quit_app(app)
        stop_container()
        # Throwaway profiles in a Flatpak's own folder don't outlive the run.
        for app in apps:
            if not isinstance(app, DevMichi):
                shutil.rmtree(app.base, ignore_errors=True)

    text = report(apps, results, args, started)
    stamp = time.strftime("%Y-%m-%d-%H%M", time.localtime(started))
    (OUT / f"{stamp}.md").write_text(text)
    (OUT / f"{stamp}.json").write_text(json.dumps({"head": git_head(), "args": vars(args), "results": results}, indent=1))
    print(text)
    log(f"Saved to target/bench/{stamp}.md and .json")
    if args.check:
        over = check_budgets(apps, results, args.scenarios)
        if over:
            log("Over budget:\n" + "\n".join(f"- {line}" for line in over))
            return 1
        log("Within budget.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
