#!/usr/bin/env python3
"""WaltzGPS performance benchmarks.

Runs WaltzGPS (built with `--features bench`) on a private headless weston,
replays a scenario from bench/scenarios/, samples /proc for CPU and memory, and
combines that with the rendering statistics the app reports on stdout.

    bench/run.py warm [SCENARIO...]        fill the persistent tile cache
    bench/run.py run  [SCENARIO...]        measured runs (network disabled)
    bench/run.py show [RESULTS]            table of earlier results
    bench/run.py diff A [B]                compare two results (or git revisions)
    bench/run.py list                      list scenarios

See bench/README.md.
"""

import argparse
import hashlib
import json
import os
import platform
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from pathlib import Path

BENCH = Path(__file__).resolve().parent
REPO = BENCH.parent
SCENARIOS = BENCH / "scenarios"
CONFIG_TEMPLATE = BENCH / "config.toml"
CURL_SHIM_DIR = BENCH / "bin"
DEFAULT_CACHE = BENCH / "tile-cache"
DEFAULT_BINARY = REPO / "target" / "release" / "waltzgps"
DEFAULT_RESULTS = BENCH / "results"
# Output size for scenarios that run as a floating window (`window = [W, H]`).
DEFAULT_WINDOWED_OUTPUT = (1920, 1200)
CLK_TCK = os.sysconf("SC_CLK_TCK")


# --- /proc sampling ---------------------------------------------------------

def proc_cpu_s(pid):
    """utime + stime of `pid`, in seconds (None once it has gone)."""
    try:
        with open(f"/proc/{pid}/stat") as f:
            # Field 2 (comm) may contain spaces; split after its closing paren.
            fields = f.read().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / CLK_TCK
    except (OSError, IndexError, ValueError):
        return None


def proc_status(pid):
    """VmRSS / VmHWM (kB) and thread count of `pid`."""
    out = {}
    try:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                key, _, val = line.partition(":")
                if key in ("VmRSS", "VmHWM", "Threads"):
                    out[key] = int(val.split()[0])
    except OSError:
        pass
    return out


def proc_rchar(pid):
    try:
        with open(f"/proc/{pid}/io") as f:
            for line in f:
                if line.startswith("rchar:"):
                    return int(line.split()[1])
    except OSError:
        pass
    return None


class Sampler(threading.Thread):
    """Samples the app and the compositor every `interval` seconds."""

    def __init__(self, app_pid, weston_pid, interval):
        super().__init__(daemon=True)
        self.app_pid, self.weston_pid, self.interval = app_pid, weston_pid, interval
        self.samples = []
        self.stop = threading.Event()

    def run(self):
        while not self.stop.is_set():
            cpu = proc_cpu_s(self.app_pid)
            if cpu is None:
                break
            st = proc_status(self.app_pid)
            self.samples.append({
                "t": time.monotonic(),
                "cpu": cpu,
                "rss_kb": st.get("VmRSS"),
                "hwm_kb": st.get("VmHWM"),
                "threads": st.get("Threads"),
                "rchar": proc_rchar(self.app_pid),
                "weston_cpu": proc_cpu_s(self.weston_pid),
            })
            self.stop.wait(self.interval)


# --- Compositor -------------------------------------------------------------

class Weston:
    """A private headless weston. With the kiosk shell the window fills the
    output; the desktop shell lets it float (needed to resize it)."""

    def __init__(self, workdir, size, scale, renderer, shell="kiosk"):
        self.runtime = workdir / "runtime"
        self.runtime.mkdir(mode=0o700)
        self.socket = f"waltzgps-bench-{os.getpid()}"
        self.log = workdir / "weston.log"
        w, h = size
        self.cmd = [
            "weston", "--backend=headless", f"--renderer={renderer}",
            f"--shell={shell}", "--no-config", "--idle-time=0",
            f"--socket={self.socket}", f"--width={w}", f"--height={h}",
            f"--scale={scale}",
        ]

    def __enter__(self):
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime))
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("DISPLAY", None)
        self.proc = subprocess.Popen(self.cmd, env=env, stdout=open(self.log, "w"),
                                     stderr=subprocess.STDOUT)
        sock = self.runtime / self.socket
        deadline = time.monotonic() + 10
        while not sock.exists():
            if self.proc.poll() is not None or time.monotonic() > deadline:
                self.__exit__()
                sys.exit(f"weston failed to start; see log:\n{self.log.read_text()}")
            time.sleep(0.02)
        return self

    def __exit__(self, *exc):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()


# --- One run ----------------------------------------------------------------

def run_once(args, scenario, *, warmup=False, network=False):
    """Run `scenario` once; return a result dict (see `analyse`)."""
    with tempfile.TemporaryDirectory(prefix="waltzgps-bench-") as tmp:
        tmp = Path(tmp)
        config = tmp / "config.toml"
        config.write_text(CONFIG_TEMPLATE.read_text().replace("@CACHE_DIR@", str(args.cache)))
        (tmp / "state").mkdir()
        curl_log = tmp / "curl.log"
        curl_log.touch()

        setup = scenario_setup(args, scenario)
        with Weston(tmp, setup["output"], args.scale, args.weston_renderer, setup["shell"]) as weston:
            env = dict(os.environ)
            env.pop("DISPLAY", None)
            env.update({
                "WAYLAND_DISPLAY": weston.socket,
                "XDG_RUNTIME_DIR": str(weston.runtime),
                "XDG_STATE_HOME": str(tmp / "state"),
                "GDK_BACKEND": "wayland",
                "GTK_A11Y": "none",
                "NO_AT_BRIDGE": "1",
                "PATH": f"{CURL_SHIM_DIR}{os.pathsep}{env.get('PATH', '')}",
                "WALTZGPS_BENCH_CURL_LOG": str(curl_log),
                "WALTZGPS_BENCH_NET": "1" if network else "0",
                "WALTZGPS_REAL_CURL": args.real_curl or "",
            })
            if args.gsk_renderer:
                env["GSK_RENDERER"] = args.gsk_renderer
            cmd = [str(args.binary), "--config", str(config), "--bench-script", str(scenario)]
            if warmup:
                cmd.append("--bench-warmup")

            t_spawn = time.monotonic()
            proc = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE,
                                    stderr=open(tmp / "app.log", "w"), text=True)
            sampler = Sampler(proc.pid, weston.proc.pid, args.interval)
            sampler.start()

            events = []
            reader = threading.Thread(
                target=lambda: events.extend(parse_events(proc.stdout)), daemon=True)
            reader.start()

            timeout = args.timeout * (10 if warmup else 1)
            timed_out = False
            deadline = time.monotonic() + timeout
            # os.wait4 gives the exact total CPU and peak RSS of the process.
            while True:
                pid, status, rusage = os.wait4(proc.pid, os.WNOHANG)
                if pid:
                    break
                if time.monotonic() > deadline:
                    timed_out = True
                    proc.send_signal(signal.SIGKILL)
                    _, status, rusage = os.wait4(proc.pid, 0)
                    break
                time.sleep(0.02)
            proc.returncode = os.waitstatus_to_exitcode(status)
            t_exit = time.monotonic()
            sampler.stop.set()
            sampler.join()
            reader.join(2)
            weston_cpu_end = proc_cpu_s(weston.proc.pid)

        app_log = (tmp / "app.log").read_text()
        misses = [l for l in curl_log.read_text().splitlines() if l.strip()]

    return analyse(events, sampler.samples, t_spawn, t_exit, rusage, weston_cpu_end,
                   returncode=proc.returncode, timed_out=timed_out, misses=misses,
                   app_log=app_log)


def parse_events(stream):
    for line in stream:
        line = line.strip()
        if line.startswith("{"):
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                pass


def analyse(events, samples, t_spawn, t_exit, rusage, weston_cpu_end, *,
            returncode, timed_out, misses, app_log):
    """Combine app events and /proc samples into per-phase metrics."""
    problems = []
    if timed_out:
        problems.append("timed out")
    elif returncode != 0:
        problems.append(f"exit code {returncode}")
    if not any(e["ev"] == "done" for e in events):
        problems.append("no 'done' event")
    if misses:
        problems.append(f"{len(misses)} tile(s) not in cache")
    timeouts = [e for e in events if e["ev"] == "settle_timeout"]
    if timeouts:
        problems.append(f"{len(timeouts)} settle timeout(s)")

    # Linear interpolation of a cumulative counter at time t.
    def at(key, t):
        pts = [(s["t"], s[key]) for s in samples if s.get(key) is not None]
        if not pts:
            return None
        if t <= pts[0][0]:
            return pts[0][1]
        for (t0, v0), (t1, v1) in zip(pts, pts[1:]):
            if t0 <= t <= t1:
                return v0 + (v1 - v0) * (t - t0) / max(1e-9, t1 - t0)
        return pts[-1][1]

    phases = {}
    for e in events:
        if e["ev"] != "phase":
            continue
        t0 = t_spawn if e["name"] == "startup" else e["t0"] / 1e6
        t1 = e["t1"] / 1e6
        wall = max(1e-9, t1 - t0)
        cpu0 = 0.0 if e["name"] == "startup" else at("cpu", t0)
        cpu1 = at("cpu", t1)
        within = [s for s in samples if t0 <= s["t"] <= t1]
        peak_pct = 0.0
        for a, b in zip(within, within[1:]):
            peak_pct = max(peak_pct, 100 * (b["cpu"] - a["cpu"]) / max(1e-9, b["t"] - a["t"]))
        w0, w1 = at("weston_cpu", t0), at("weston_cpu", t1)
        r0, r1 = at("rchar", t0), at("rchar", t1)
        p = {
            "wall_s": wall,
            "cpu_s": None if cpu0 is None or cpu1 is None else cpu1 - cpu0,
            "cpu_peak_pct": peak_pct,
            "rss_peak_mb": max((s["rss_kb"] or 0 for s in within), default=0) / 1024,
            "threads_max": max((s["threads"] or 0 for s in within), default=0),
            "read_mb": None if r0 is None or r1 is None else (r1 - r0) / 2**20,
            "weston_cpu_s": None if w0 is None or w1 is None else w1 - w0,
        }
        p["cpu_pct"] = None if p["cpu_s"] is None else 100 * p["cpu_s"] / wall
        p.update({k: v for k, v in e.items() if k not in ("ev", "name", "t0", "t1")})
        phases[e["name"]] = p

    ready = next((e for e in events if e["ev"] == "ready"), None)
    total_cpu = rusage.ru_utime + rusage.ru_stime
    return {
        "valid": not problems,
        "problems": problems,
        "time_to_ready_ms": None if ready is None else (ready["t"] / 1e6 - t_spawn) * 1000,
        "total": {
            "wall_s": t_exit - t_spawn,
            "cpu_s": total_cpu,
            "user_s": rusage.ru_utime,
            "sys_s": rusage.ru_stime,
            "cpu_pct": 100 * total_cpu / max(1e-9, t_exit - t_spawn),
            "max_rss_mb": rusage.ru_maxrss / 1024,
            "weston_cpu_s": None if weston_cpu_end is None or not samples or samples[0]["weston_cpu"] is None
            else weston_cpu_end - samples[0]["weston_cpu"],
        },
        "phases": phases,
        "cache_miss_count": len(misses),
        "cache_misses": misses[:20],
        "app_log_tail": app_log.splitlines()[-20:] if problems else [],
    }


# --- Commands ---------------------------------------------------------------

def scenario_paths(names):
    if not names:
        return sorted(SCENARIOS.glob("*.toml"))
    out = []
    for n in names:
        p = Path(n)
        if not p.suffix:
            p = SCENARIOS / f"{n}.toml"
        if not p.exists():
            sys.exit(f"no such scenario: {n}")
        out.append(p.resolve())
    return out


def scenario_setup(args, scenario):
    """Compositor setup for a scenario: kiosk fullscreen at --size, or a
    floating window on a larger output when the scenario sets `window`."""
    with open(scenario, "rb") as f:
        data = tomllib.load(f)
    if "window" in data:
        return {"shell": "desktop", "window": list(data["window"]),
                "output": tuple(data.get("output", DEFAULT_WINDOWED_OUTPUT))}
    return {"shell": "kiosk", "output": args.size}


def scenario_sha(scenario):
    """Identifies what a scenario measures: its script and the app config."""
    h = hashlib.sha256()
    for f in (scenario, CONFIG_TEMPLATE):
        h.update(f.read_bytes())
    return h.hexdigest()


def stamp_path(args, scenario):
    return args.cache / ".stamps" / f"{scenario.stem}@{args.size[0]}x{args.size[1]}x{args.scale}"


def stamp_key(args, scenario):
    return hashlib.sha256(f"{scenario_sha(scenario)} {args.size} {args.scale}".encode()).hexdigest()


def cmd_warm(args):
    if not args.real_curl:
        sys.exit("warming needs curl on PATH")
    for sc in scenario_paths(args.scenarios):
        stamp, key = stamp_path(args, sc), stamp_key(args, sc)
        if not args.force and stamp.exists() and stamp.read_text() == key:
            print(f"{sc.stem}: cache already warm")
            continue
        print(f"{sc.stem}: warming (slow run, downloads allowed)...", flush=True)
        r = run_once(args, sc, warmup=True, network=True)
        print(f"  downloaded {r['cache_miss_count']} tiles")
        # A full-speed pass can request views the slow pass never showed
        # (e.g. intermediate zoom levels). Repeat until it misses nothing.
        for attempt in range(3):
            r = run_once(args, sc, network=True)
            n = r["cache_miss_count"]
            print(f"  verify pass {attempt + 1}: {n} cache miss(es)")
            if n == 0:
                break
        if r["cache_miss_count"]:
            print(f"  WARNING: {sc.stem} still misses tiles; measured runs may be flagged invalid")
            continue
        stamp.parent.mkdir(parents=True, exist_ok=True)
        stamp.write_text(key)


AGG_KEYS = ["wall_s", "cpu_s", "cpu_pct", "cpu_peak_pct", "rss_peak_mb", "weston_cpu_s", "frames"]
DIST_KEYS = ["frame_work_us", "frame_interval_us", "snapshot_us", "decode_us"]


def aggregate(runs):
    """Median and stdev over the valid runs of every numeric metric."""
    valid = [r for r in runs if r["valid"]] or runs

    def agg(values):
        values = [v for v in values if v is not None]
        if not values:
            return None
        return {"median": statistics.median(values),
                "stdev": statistics.stdev(values) if len(values) > 1 else 0.0}

    out = {"time_to_ready_ms": agg([r["time_to_ready_ms"] for r in valid]),
           "total": {k: agg([r["total"][k] for r in valid]) for k in valid[0]["total"]},
           "phases": {}}
    for name in valid[0]["phases"]:
        ph = [r["phases"].get(name, {}) for r in valid]
        d = {k: agg([p.get(k) for p in ph]) for k in AGG_KEYS + ["tiles_ok", "textures", "read_mb"]}
        for k in DIST_KEYS:
            d[k] = {s: agg([p.get(k, {}).get(s) for p in ph]) for s in ("mean", "p50", "p95", "max")}
        out["phases"][name] = d
    return out


def stat(d, *path):
    """The {"median", "stdev"} entry at `path` in an aggregate, or None."""
    for p in path:
        if not isinstance(d, dict):
            return None
        d = d.get(p)
    return d if isinstance(d, dict) and "median" in d else None


def med(d, *path):
    s = stat(d, *path)
    return None if s is None else s["median"]


def fmt(v, spec):
    return "-" if v is None else format(v, spec)


TABLE = [
    # header, width, getter, format
    ("scenario", 16, None, None),
    ("ready ms", 8, lambda a: med(a, "time_to_ready_ms"), ".0f"),
    ("start cpu", 9, lambda a: med(a, "phases", "startup", "cpu_s"), ".3f"),
    ("run cpu s", 9, lambda a: med(a, "phases", "run", "cpu_s"), ".3f"),
    ("cpu %", 6, lambda a: med(a, "phases", "run", "cpu_pct"), ".1f"),
    ("peak %", 6, lambda a: med(a, "phases", "run", "cpu_peak_pct"), ".0f"),
    ("weston s", 8, lambda a: med(a, "phases", "run", "weston_cpu_s"), ".3f"),
    ("frames", 6, lambda a: med(a, "phases", "run", "frames"), ".0f"),
    ("frame p50", 9, lambda a: med(a, "phases", "run", "frame_work_us", "p50"), ".0f"),
    ("frame p95", 9, lambda a: med(a, "phases", "run", "frame_work_us", "p95"), ".0f"),
    ("snap p95", 8, lambda a: med(a, "phases", "run", "snapshot_us", "p95"), ".0f"),
    ("rss MB", 6, lambda a: med(a, "total", "max_rss_mb"), ".1f"),
]


def print_table(results):
    print("  ".join(h.rjust(w) if g else h.ljust(w) for h, w, g, _ in TABLE))
    for name, res in results.items():
        a = res["aggregate"]
        cells = [name.ljust(TABLE[0][1])]
        for h, w, g, f in TABLE[1:]:
            cells.append(fmt(g(a), f).rjust(w))
        flag = "" if all(r["valid"] for r in res["runs"]) else "  INVALID"
        print("  ".join(cells) + flag)
    print("\nTimes in µs unless noted. frame = before-paint→after-paint work; "
          "snap = MapArea::snapshot; cpu = app utime+stime during the 'run' phase.")


def git(*cmd):
    try:
        p = subprocess.run(["git", *cmd], capture_output=True, text=True, cwd=REPO)
    except OSError:
        return None
    return p.stdout.strip() if p.returncode == 0 else None


def environment(args):
    cpu = None
    try:
        cpu = next(l.split(":", 1)[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name"))
    except (OSError, StopIteration):
        pass
    try:
        weston = subprocess.run(["weston", "--version"], capture_output=True, text=True).stdout.strip()
    except OSError:
        weston = None
    status = git("status", "--porcelain")
    return {
        "date": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "commit": git("rev-parse", "HEAD"),
        "describe": git("describe", "--always", "--dirty"),
        # Ignored files (results, tile cache, target/) don't count.
        "dirty": status is None or status != "",
        "host": platform.node(), "kernel": platform.release(), "cpu": cpu,
        "ncpu": os.cpu_count(), "weston": weston,
        "size": list(args.size), "scale": args.scale, "repeat": args.repeat,
        "gsk_renderer": args.gsk_renderer or "(auto)", "weston_renderer": args.weston_renderer,
    }


def cmd_run(args):
    scenarios = scenario_paths(args.scenarios)
    for sc in scenarios:
        stamp = stamp_path(args, sc)
        if not stamp.exists() or stamp.read_text() != stamp_key(args, sc):
            print(f"note: {sc.stem} has not been warmed for this setup "
                  f"(run `bench/run.py warm {sc.stem}`); misses will invalidate it")

    outdir = args.out / time.strftime("%Y%m%d-%H%M%S")
    outdir.mkdir(parents=True)
    env = environment(args)
    if env["dirty"]:
        print("note: the working tree is dirty; these results can't be found by git revision later")
    results = {}
    for sc in scenarios:
        runs = []
        for i in range(args.warmup_runs + args.repeat):
            discard = i < args.warmup_runs
            print(f"{sc.stem}: {'discarded run' if discard else f'run {i - args.warmup_runs + 1}/{args.repeat}'}...",
                  end=" ", flush=True)
            r = run_once(args, sc)
            print(f"cpu {fmt(r['phases'].get('run', {}).get('cpu_s'), '.3f')} s"
                  + ("" if r["valid"] else f"  INVALID: {', '.join(r['problems'])}"))
            if not discard:
                runs.append(r)
        res = {"scenario": sc.stem, "scenario_sha": scenario_sha(sc), "setup": scenario_setup(args, sc),
               "environment": env, "runs": runs, "aggregate": aggregate(runs)}
        (outdir / f"{sc.stem}.json").write_text(json.dumps(res, indent=2))
        results[sc.stem] = res

    (outdir / "summary.json").write_text(json.dumps(
        {"environment": env, "scenarios": {k: v["aggregate"] for k, v in results.items()},
         "valid": {k: all(r["valid"] for r in v["runs"]) for k, v in results.items()}}, indent=2))

    print()
    print_table(results)
    print(f"\nResults: {outdir}")
    if args.compare:
        print()
        diff(args, args.compare, str(outdir), args.out)
    if not all(r["valid"] for v in results.values() for r in v["runs"]):
        sys.exit(1)


# --- Earlier results: show / diff -------------------------------------------

# Environment fields that must agree for two results to be comparable. The
# host name is deliberately absent: the same machine can report different
# names (containers, sandboxes).
MATCH_KEYS = ["cpu", "ncpu", "kernel", "weston", "size", "scale",
              "gsk_renderer", "weston_renderer"]


class ResolveError(Exception):
    pass


def load_results(d):
    """A results directory as {"dir", "environment", "scenarios": {name: json}}."""
    d = Path(d)
    scenarios = {}
    for f in sorted(d.glob("*.json")):
        if f.name != "summary.json":
            scenarios[f.stem] = json.loads(f.read_text())
    env = {}
    if (d / "summary.json").exists():
        env = json.loads((d / "summary.json").read_text()).get("environment", {})
    elif scenarios:
        env = next(iter(scenarios.values())).get("environment", {})
    return {"dir": d, "environment": env, "scenarios": scenarios}


def result_dirs(results_dir):
    """All results directories, newest first."""
    if not results_dir.is_dir():
        return []
    dirs = [d for d in results_dir.iterdir() if d.is_dir() and any(d.glob("*.json"))]
    return sorted(dirs, key=lambda d: d.name, reverse=True)


def env_mismatch(a, b):
    """[(key, value in a, value in b)] for comparison-relevant differences."""
    return [(k, a.get(k), b.get(k)) for k in MATCH_KEYS if a.get(k) != b.get(k)]


def describe(env):
    if env.get("describe"):
        return env["describe"]
    return env.get("git") or "?"


def resolve(spec, results_dir):
    """Candidate results for `spec`, newest first, plus whether `spec` was a
    git revision. A directory path or name, or `latest`, gives exactly one
    candidate. A git revision gives every clean run of that commit."""
    p = Path(spec)
    for cand in (p, results_dir / spec):
        if cand.is_dir() and any(cand.glob("*.json")):
            return [load_results(cand)], False
    if spec == "latest":
        dirs = result_dirs(results_dir)
        if not dirs:
            raise ResolveError(f"no results in {results_dir}")
        return [load_results(dirs[0])], False

    sha = git("rev-parse", "--verify", "--quiet", f"{spec}^{{commit}}")
    if not sha:
        raise ResolveError(f"{spec!r} is neither a results directory nor a git revision")
    on_commit = [r for r in map(load_results, result_dirs(results_dir))
                 if r["environment"].get("commit") == sha]
    clean = [r for r in on_commit if not r["environment"].get("dirty", True)]
    if not clean:
        msg = f"no clean results for {spec} ({sha[:12]}) in {results_dir}"
        for r in on_commit:
            msg += f"\n  {r['dir'].name}: working tree was dirty"
        msg += f"\nTo create them: git switch --detach {spec} && bench/run.py run"
        raise ResolveError(msg)
    return clean, True


def pick_pair(spec_a, spec_b, results_dir, ignore_env):
    """Choose the results to compare. Revisions only match runs whose machine
    setup equals the other side's; explicit directories are taken as given."""
    cands_a, rev_a = resolve(spec_a, results_dir)
    cands_b, rev_b = resolve(spec_b, results_dir)
    if ignore_env or not (rev_a or rev_b):
        return cands_a[0], cands_b[0]
    rejected = []
    for b in cands_b:
        for a in cands_a:
            mismatch = env_mismatch(a["environment"], b["environment"])
            if not mismatch:
                return a, b
            rejected.append((a, b, mismatch))
    msg = f"no results for {spec_a} and {spec_b} were made on the same setup:"
    for a, b, mismatch in rejected:
        diffs = ", ".join(f"{k}: {va!r} vs {vb!r}" for k, va, vb in mismatch)
        msg += f"\n  {a['dir'].name} vs {b['dir'].name}: {diffs}"
    msg += "\n(--ignore-env compares them anyway)"
    raise ResolveError(msg)


def print_header(label, res):
    env = res["environment"]
    dirty = " (dirty)" if env.get("dirty") else ""
    print(f"{label}{res['dir']}")
    print(f"    {env.get('date', '?')}  {describe(env)}{dirty}  {env.get('cpu', '?')}  "
          f"kernel {env.get('kernel', '?')}  scale {env.get('scale', '?')}  "
          f"gsk {env.get('gsk_renderer', '?')}")


def select(scenarios, names):
    if not names:
        return scenarios
    missing = [n for n in names if n not in scenarios]
    if missing:
        raise ResolveError(f"not in these results: {', '.join(missing)}")
    return {n: scenarios[n] for n in names}


def cmd_show(args):
    try:
        res = resolve(args.spec, args.results_dir)[0][0]
        scenarios = select(res["scenarios"], args.scenario)
    except ResolveError as e:
        sys.exit(str(e))
    print_header("", res)
    print()
    print_table(scenarios)
    if args.runs:
        print("\nrun-phase CPU seconds of each run:")
        for name, sc in scenarios.items():
            cells = []
            for r in sc["runs"]:
                c = fmt(r["phases"].get("run", {}).get("cpu_s"), ".3f")
                cells.append(c if r["valid"] else f"{c}(invalid: {', '.join(r['problems'])})")
            print(f"  {name:16} {'  '.join(cells)}")


DIFF_METRICS = [
    ("ready ms", ("time_to_ready_ms",)),
    ("startup cpu s", ("phases", "startup", "cpu_s")),
    ("run cpu s", ("phases", "run", "cpu_s")),
    ("run cpu %", ("phases", "run", "cpu_pct")),
    ("run peak cpu %", ("phases", "run", "cpu_peak_pct")),
    ("weston cpu s", ("phases", "run", "weston_cpu_s")),
    ("frames", ("phases", "run", "frames")),
    ("frame work p50 µs", ("phases", "run", "frame_work_us", "p50")),
    ("frame work p95 µs", ("phases", "run", "frame_work_us", "p95")),
    ("snapshot p95 µs", ("phases", "run", "snapshot_us", "p95")),
    ("decode p50 µs", ("phases", "run", "decode_us", "p50")),
    ("max rss MB", ("total", "max_rss_mb")),
]
# Metrics where neither direction is better: they follow from the script.
NEUTRAL = {"frames", "wall_s", "tiles_ok", "textures", "frame_interval_us"}


def all_metrics(agg, prefix=()):
    for k, v in agg.items():
        if isinstance(v, dict) and "median" in v:
            yield ".".join(prefix + (k,)), prefix + (k,)
        elif isinstance(v, dict):
            yield from all_metrics(v, prefix + (k,))


def num(x):
    """Compact number: no exponents, about three significant digits."""
    return f"{x:.0f}" if abs(x) >= 100 else f"{x:.3g}"


def verdict(path, a, b):
    """Change from a to b: better / worse / changed, or ~ when within noise
    (2 combined stdevs, or under 2%)."""
    delta = b["median"] - a["median"]
    noise = 2 * (a["stdev"] ** 2 + b["stdev"] ** 2) ** 0.5
    if abs(delta) <= noise or abs(delta) <= 0.02 * abs(a["median"]):
        return "~"
    if NEUTRAL & set(path):
        return "changed"
    return "worse" if delta > 0 else "better"


def diff(args, spec_a, spec_b, results_dir):
    try:
        a, b = pick_pair(spec_a, spec_b, results_dir, args.ignore_env)
        names = args.scenario if args.scenario else [n for n in a["scenarios"] if n in b["scenarios"]]
        select(a["scenarios"], names), select(b["scenarios"], names)
    except ResolveError as e:
        sys.exit(str(e))

    print_header(f"A ({spec_a}): ", a)
    print_header(f"B ({spec_b}): ", b)
    mismatch = env_mismatch(a["environment"], b["environment"])
    if mismatch:
        print("WARNING: different setups, numbers may not be comparable: "
              + ", ".join(f"{k}: {va!r} vs {vb!r}" for k, va, vb in mismatch))

    for name in names:
        sa, sb = a["scenarios"][name], b["scenarios"][name]
        print(f"\n{name}")
        if sa.get("scenario_sha") and sb.get("scenario_sha") and sa["scenario_sha"] != sb["scenario_sha"]:
            print("  WARNING: the scenario or config changed between A and B")
        for side, sc in (("A", sa), ("B", sb)):
            if not all(r["valid"] for r in sc["runs"]):
                print(f"  WARNING: {side} has invalid runs")
        aa, ab = sa["aggregate"], sb["aggregate"]
        metrics = list(all_metrics(aa)) if args.all_metrics else DIFF_METRICS
        width = max(len(label) for label, _ in metrics)
        print(f"  {'metric'.ljust(width)}  {'A':>17}  {'B':>17}  {'Δ':>7}")
        for label, path in metrics:
            ma, mb = stat(aa, *path), stat(ab, *path)
            if ma is None and mb is None:
                continue

            def cell(m):
                return "-" if m is None else f"{num(m['median'])} ±{num(m['stdev'])}"
            if ma is None or mb is None:
                change, v = "", ""
            else:
                change = "-" if not ma["median"] else f"{100 * (mb['median'] - ma['median']) / ma['median']:+.1f}%"
                v = verdict(path, ma, mb)
            print(f"  {label.ljust(width)}  {cell(ma):>17}  {cell(mb):>17}  {change:>7}  {v}")

    only_a = sorted(set(a["scenarios"]) - set(b["scenarios"]))
    only_b = sorted(set(b["scenarios"]) - set(a["scenarios"]))
    if not args.scenario and (only_a or only_b):
        print()
        if only_a:
            print(f"only in A: {', '.join(only_a)}")
        if only_b:
            print(f"only in B: {', '.join(only_b)}")
    print("\n~ = within noise (2 combined stdevs, or under 2%); lower is better except 'changed'.")


def cmd_diff(args):
    diff(args, args.a, args.b, args.results_dir)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)

    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("scenarios", nargs="*", help="scenario names or paths (default: all)")
    common.add_argument("--binary", type=Path, default=DEFAULT_BINARY,
                        help="waltzgps built with --features bench")
    common.add_argument("--build", action="store_true",
                        help="cargo build --release --features bench first")
    common.add_argument("--cache", type=Path, default=DEFAULT_CACHE, help="persistent tile cache")
    common.add_argument("--size", default="1024x768", help="output size WxH")
    common.add_argument("--scale", type=int, default=1, help="output scale (2 = HiDPI)")
    common.add_argument("--gsk-renderer", help="GSK_RENDERER for the app (cairo, gl, ngl, vulkan)")
    common.add_argument("--weston-renderer", default="pixman", help="weston renderer (pixman, gl)")
    common.add_argument("--interval", type=float, default=0.05, help="/proc sampling interval, s")
    common.add_argument("--timeout", type=float, default=120, help="per-run timeout, s")

    stored = argparse.ArgumentParser(add_help=False)
    stored.add_argument("--results-dir", type=Path, default=DEFAULT_RESULTS,
                        help="where results are stored (default: bench/results)")
    stored.add_argument("-s", "--scenario", action="append",
                        help="only this scenario (repeatable)")

    w = sub.add_parser("warm", parents=[common], help="fill the tile cache for scenarios")
    w.add_argument("--force", action="store_true", help="warm even if already stamped")
    r = sub.add_parser("run", parents=[common], help="measured runs")
    r.add_argument("--repeat", type=int, default=5)
    r.add_argument("--warmup-runs", type=int, default=1,
                   help="discarded runs per scenario first (page cache, shader caches)")
    r.add_argument("--out", type=Path, default=DEFAULT_RESULTS)
    r.add_argument("--compare", metavar="SPEC", help="afterwards, diff against these results or git revision")
    r.add_argument("--ignore-env", action="store_true", help="with --compare: see `diff --ignore-env`")
    r.add_argument("--all-metrics", action="store_true", help="with --compare: see `diff --all-metrics`")
    sh = sub.add_parser("show", parents=[stored], help="show earlier results")
    sh.add_argument("spec", nargs="?", default="latest",
                    help="results directory (path or name), `latest`, or a git revision")
    sh.add_argument("--runs", action="store_true", help="also list every run")
    d = sub.add_parser("diff", parents=[stored], help="compare two results",
                       description="Compare results A (baseline) with B. Each is a results directory "
                                   "(path or name), `latest`, or a git revision: the newest clean run "
                                   "of that commit made on the same setup as the other side.")
    d.add_argument("a")
    d.add_argument("b", nargs="?", default="latest")
    d.add_argument("--ignore-env", action="store_true",
                   help="compare even if CPU, kernel, renderer… differ")
    d.add_argument("--all-metrics", action="store_true", help="every aggregated metric")
    sub.add_parser("list", help="list scenarios")

    args = ap.parse_args()
    if args.cmd == "list":
        for sc in scenario_paths([]):
            first = sc.read_text().splitlines()[0].lstrip("# ")
            print(f"{sc.stem:18} {first}")
        return
    if args.cmd in ("show", "diff"):
        args.results_dir = args.results_dir.resolve()
        {"show": cmd_show, "diff": cmd_diff}[args.cmd](args)
        return

    args.size = tuple(int(v) for v in args.size.lower().split("x"))
    args.cache = args.cache.resolve()
    args.real_curl = shutil.which("curl", path=os.pathsep.join(
        p for p in os.environ.get("PATH", "").split(os.pathsep)
        if Path(p).resolve() != CURL_SHIM_DIR))
    if not shutil.which("weston"):
        sys.exit("weston not found")
    if args.build:
        subprocess.run(["cargo", "build", "--release", "--features", "bench"], cwd=REPO, check=True)
    if not args.binary.exists():
        sys.exit(f"{args.binary} not found; build with `cargo build --release --features bench`")
    args.binary = args.binary.resolve()
    if "--bench-script" not in subprocess.run([args.binary, "--help"], capture_output=True, text=True).stdout:
        sys.exit(f"{args.binary} was built without the bench feature; "
                 "use --build or `cargo build --release --features bench`")
    if args.cmd == "run":
        args.out = args.out.resolve()
        args.scenario = None

    {"warm": cmd_warm, "run": cmd_run}[args.cmd](args)


if __name__ == "__main__":
    main()
