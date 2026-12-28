"""Mesures du prototype natif et de la version Tauri. Lancé par measure.sh (voir son en-tête).

Isolation : les deux applications tournent sur un projet de test temporaire, avec des dossiers
XDG de configuration, de cache et d'exécution temporaires et un bus D-Bus privé (sans quoi
l'instance unique de Tauri passerait la main à l'IDEuh de l'utilisateur). XDG_DATA_HOME n'est pas
surchargé : la version Tauri est construite avec un identifiant à part.

Chaque processus lancé porte une variable de marquage dans son environnement : c'est ce qui
définit « l'arbre » mesuré, processus détachés compris, et ce qui permet de vérifier qu'il ne
reste rien.
"""

import argparse
import ctypes as C
import json
import os
import pathlib
import platform
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import uuid

IDENTIFIER = "fr.jibaymcs.ideuh.mesure"
MARK = "IDEUH_MESURE"
BUS_MARK = "IDEUH_MESURE_BUS"
WIDTH, HEIGHT = 1280, 800


# --- X11 (ctypes) ----------------------------------------------------------------------------


class XWindowAttributes(C.Structure):
    _fields_ = [
        ("x", C.c_int), ("y", C.c_int), ("width", C.c_int), ("height", C.c_int),
        ("border_width", C.c_int), ("depth", C.c_int), ("visual", C.c_void_p),
        ("root", C.c_ulong), ("class", C.c_int), ("bit_gravity", C.c_int),
        ("win_gravity", C.c_int), ("backing_store", C.c_int), ("backing_planes", C.c_ulong),
        ("backing_pixel", C.c_ulong), ("save_under", C.c_int), ("colormap", C.c_ulong),
        ("map_installed", C.c_int), ("map_state", C.c_int), ("all_event_masks", C.c_long),
        ("your_event_mask", C.c_long), ("do_not_propagate_mask", C.c_long),
        ("override_redirect", C.c_int), ("screen", C.c_void_p),
    ]


class XImage(C.Structure):
    _fields_ = [
        ("width", C.c_int), ("height", C.c_int), ("xoffset", C.c_int), ("format", C.c_int),
        ("data", C.c_void_p), ("byte_order", C.c_int), ("bitmap_unit", C.c_int),
        ("bitmap_bit_order", C.c_int), ("bitmap_pad", C.c_int), ("depth", C.c_int),
        ("bytes_per_line", C.c_int), ("bits_per_pixel", C.c_int),
    ]


class XClientMessage(C.Structure):
    _fields_ = [
        ("type", C.c_int), ("serial", C.c_ulong), ("send_event", C.c_int),
        ("display", C.c_void_p), ("window", C.c_ulong), ("message_type", C.c_ulong),
        ("format", C.c_int), ("data", C.c_long * 5), ("pad", C.c_long * 14),
    ]


class X11:
    def __init__(self):
        x = self.x = C.CDLL("libX11.so.6")
        x.XOpenDisplay.restype = C.c_void_p
        x.XOpenDisplay.argtypes = [C.c_char_p]
        x.XDefaultRootWindow.restype = C.c_ulong
        x.XDefaultRootWindow.argtypes = [C.c_void_p]
        x.XInternAtom.restype = C.c_ulong
        x.XInternAtom.argtypes = [C.c_void_p, C.c_char_p, C.c_int]
        x.XQueryTree.argtypes = [C.c_void_p, C.c_ulong] + [C.c_void_p] * 4
        x.XGetWindowProperty.argtypes = [
            C.c_void_p, C.c_ulong, C.c_ulong, C.c_long, C.c_long, C.c_int, C.c_ulong,
        ] + [C.c_void_p] * 5
        x.XGetWindowAttributes.argtypes = [C.c_void_p, C.c_ulong, C.c_void_p]
        x.XGetImage.restype = C.POINTER(XImage)
        x.XGetImage.argtypes = [
            C.c_void_p, C.c_ulong, C.c_int, C.c_int, C.c_uint, C.c_uint, C.c_ulong, C.c_int,
        ]
        x.XDestroyImage.argtypes = [C.c_void_p]
        x.XFree.argtypes = [C.c_void_p]
        x.XSendEvent.argtypes = [C.c_void_p, C.c_ulong, C.c_int, C.c_long, C.c_void_p]
        x.XResizeWindow.argtypes = [C.c_void_p, C.c_ulong, C.c_uint, C.c_uint]
        x.XSync.argtypes = [C.c_void_p, C.c_int]
        # Une fenêtre peut disparaître entre deux requêtes : l'erreur ne doit pas tuer le script.
        handler_type = C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p)
        self.handler = handler_type(lambda *_: 0)
        x.XSetErrorHandler.argtypes = [handler_type]
        x.XSetErrorHandler(self.handler)
        self.display = x.XOpenDisplay(None)
        if not self.display:
            sys.exit("aucun serveur X : cette mesure demande une session X11")
        self.root = x.XDefaultRootWindow(self.display)

    def atom(self, name):
        return self.x.XInternAtom(self.display, name.encode(), 0)

    def children(self, window):
        root, parent = C.c_ulong(), C.c_ulong()
        array, count = C.POINTER(C.c_ulong)(), C.c_uint()
        if not self.x.XQueryTree(self.display, window, C.byref(root), C.byref(parent),
                                 C.byref(array), C.byref(count)):
            return []
        result = [array[i] for i in range(count.value)]
        if array:
            self.x.XFree(array)
        return result

    def pid_of(self, window):
        kind, fmt = C.c_ulong(), C.c_int()
        items, left, data = C.c_ulong(), C.c_ulong(), C.POINTER(C.c_ulong)()
        status = self.x.XGetWindowProperty(
            self.display, window, self.atom("_NET_WM_PID"), 0, 1, 0, 0, C.byref(kind),
            C.byref(fmt), C.byref(items), C.byref(left), C.byref(data))
        if status != 0 or not data:
            return None
        pid = data[0] if items.value else None
        self.x.XFree(data)
        return pid

    def attributes(self, window):
        attributes = XWindowAttributes()
        if not self.x.XGetWindowAttributes(self.display, window, C.byref(attributes)):
            return None
        return attributes

    def window_of(self, pids):
        """Plus grande fenêtre affichée appartenant à l'un des processus."""
        best, area = None, 100 * 100
        stack = [self.root]
        while stack:
            window = stack.pop()
            stack.extend(self.children(window))
            if self.pid_of(window) in pids:
                a = self.attributes(window)
                if a and a.map_state == 2 and a.width * a.height > area:
                    best, area = window, a.width * a.height
        return best

    def colors(self, window):
        """Nombre de couleurs distinctes sur 40 lignes de la fenêtre (1 ou 2 : encore vide)."""
        a = self.attributes(window)
        if not a or a.map_state != 2:
            return 0
        seen = set()
        for i in range(40):
            y = int((i + 0.5) * a.height / 40)
            image = self.x.XGetImage(self.display, window, 0, y, a.width, 1, 0xFFFFFFFF, 2)
            if not image:
                continue
            row = C.string_at(image.contents.data, image.contents.bytes_per_line)
            seen.update(row[j:j + 3] for j in range(0, len(row), 4))
            self.x.XDestroyImage(image)
        return len(seen)

    def message(self, window, name, data, direct=False):
        event = XClientMessage(type=33, window=window, message_type=self.atom(name), format=32)
        for i, value in enumerate(data):
            event.data[i] = value
        target, mask = (window, 0) if direct else (self.root, (1 << 19) | (1 << 20))
        self.x.XSendEvent(self.display, target, 0, mask, C.byref(event))
        self.x.XSync(self.display, 0)

    def resize(self, window, width, height):
        """Retire la maximisation puis redimensionne."""
        self.message(window, "_NET_WM_STATE", [
            0, self.atom("_NET_WM_STATE_MAXIMIZED_VERT"),
            self.atom("_NET_WM_STATE_MAXIMIZED_HORZ"), 2])
        time.sleep(0.5)
        self.x.XResizeWindow(self.display, window, width, height)
        self.x.XSync(self.display, 0)

    def close(self, window):
        """Demande la fermeture, comme le bouton de la barre de titre."""
        self.message(window, "WM_PROTOCOLS", [self.atom("WM_DELETE_WINDOW"), 0], direct=True)


# --- Processus et mémoire --------------------------------------------------------------------


def read(path):
    try:
        with open(path, "rb") as file:
            return file.read()
    except OSError:
        return b""


def stat_of(pid):
    """(état, parent) d'un processus, ou None."""
    text = read(f"/proc/{pid}/stat")
    if not text:
        return None
    fields = text.rsplit(b")", 1)[1].split()
    return fields[0].decode(), int(fields[1])


def tree(mark, root=None):
    """Processus marqués, plus les descendants de `root` (au cas où l'un effacerait son
    environnement). Les zombies sont exclus."""
    needle = mark.encode() + b"\0"
    parents, found = {}, set()
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        status = stat_of(name)
        if not status or status[0] == "Z":
            continue
        parents[int(name)] = status[1]
        if needle in read(f"/proc/{name}/environ"):
            found.add(int(name))
    if root in parents:
        found.add(root)
    grown = True
    while grown:
        more = {pid for pid, parent in parents.items() if parent in found} - found
        grown = bool(more)
        found |= more
    return found


def memory(pids):
    """Mémoire en Mio de chaque processus, hors `claude` (PROTO.md)."""
    processes = []
    for pid in sorted(pids):
        rollup = read(f"/proc/{pid}/smaps_rollup").decode(errors="replace")
        values = {k: int(v) for k, v in re.findall(r"^(\w+):\s+(\d+) kB", rollup, re.M)}
        name = read(f"/proc/{pid}/comm").decode(errors="replace").strip()
        if not values or name == "claude":
            continue
        processes.append({
            "pid": pid,
            "nom": name,
            "pss_mio": round(values.get("Pss", 0) / 1024, 1),
            "rss_mio": round(values.get("Rss", 0) / 1024, 1),
        })
    return {
        "pss_mio": round(sum(p["pss_mio"] for p in processes), 1),
        "rss_mio": round(sum(p["rss_mio"] for p in processes), 1),
        "processus": processes,
    }


def category(path, executable):
    """Famille d'une zone mémoire d'après son chemin dans /proc/<pid>/smaps."""
    if path == "[heap]" or not path or path.startswith("[anon"):
        return "tas_et_anonyme"
    if path.startswith("[stack"):
        return "piles"
    if path.startswith(("/dev/nvidia", "/dev/dri")):
        return "peripherique_gpu"
    if path.startswith(("/dev/shm", "/memfd:")):
        return "memoire_partagee"
    if re.search(r"\.(ttf|otf|ttc)$|/fonts/|fontconfig", path, re.I):
        return "polices"
    if re.search(r"nvidia|libGL|libEGL|vulkan|libLLVM|mesa|gallium", path, re.I):
        return "bibliotheques_gpu"
    if ".so" in path:
        return "autres_bibliotheques"
    if path == executable:
        return "binaire"
    return "autres_fichiers"


def breakdown(pids):
    """PSS de l'arbre par famille de zones mémoire, en Mio."""
    totals = {}
    for pid in pids:
        try:
            executable = os.readlink(f"/proc/{pid}/exe")
        except OSError:
            continue
        kind = None
        for line in read(f"/proc/{pid}/smaps").decode(errors="replace").splitlines():
            if re.match(r"^[0-9a-f]+-[0-9a-f]+ ", line):
                fields = line.split(None, 5)
                kind = category(fields[5] if len(fields) > 5 else "", executable)
            elif line.startswith("Pss:"):
                totals[kind] = totals.get(kind, 0) + int(line.split()[1])
    return {name: round(kib / 1024, 1) for name, kib in sorted(totals.items())}


class Peak(threading.Thread):
    """Relève le PSS de l'arbre environ toutes les 30 ms et garde le plus haut."""

    def __init__(self, mark, root):
        super().__init__(daemon=True)
        self.mark, self.root, self.peak = mark, root, 0.0
        self.done = threading.Event()

    def run(self):
        pids, scanned = set(), 0.0
        while not self.done.is_set():
            if time.monotonic() - scanned > 0.25:
                pids, scanned = tree(self.mark, self.root), time.monotonic()
            total = 0
            for pid in pids:
                found = re.search(rb"^Pss:\s+(\d+)", read(f"/proc/{pid}/smaps_rollup"), re.M)
                if found:
                    total += int(found.group(1))
            self.peak = max(self.peak, round(total / 1024, 1))
            self.done.wait(0.03)

    def stop(self):
        self.done.set()
        self.join()
        return self.peak


def gpu_processes(pids):
    """Processus de l'arbre vus par le pilote NVIDIA, avec leur mémoire graphique."""
    if not shutil.which("nvidia-smi"):
        return None
    text = subprocess.run(["nvidia-smi", "-q", "-d", "PIDS"], capture_output=True, text=True).stdout
    found = []
    for block in re.split(r"Process ID\s*:\s*", text)[1:]:
        pid = int(block.split()[0])
        if pid in pids:
            used = re.search(r"Used GPU Memory\s*:\s*(\d+)", block)
            found.append({"pid": pid, "memoire_gpu_mio": int(used.group(1)) if used else None})
    return found


def stop(mark, timeout=10.0):
    """Attend la fin des processus marqués, puis insiste. Renvoie ceux qu'il a fallu tuer."""
    killed = []
    for sig in (None, signal.SIGTERM, signal.SIGKILL):
        if sig is not None:
            for pid in tree(mark):
                name = read(f"/proc/{pid}/comm").decode(errors="replace").strip()
                killed.append(f"{name} ({signal.Signals(sig).name})")
                try:
                    os.kill(pid, sig)
                except ProcessLookupError:
                    pass
        deadline = time.monotonic() + (timeout if sig is None else 3)
        while time.monotonic() < deadline:
            if not tree(mark):
                return killed
            time.sleep(0.1)
    sys.exit(f"des processus marqués {mark} restent : {tree(mark)}")


# --- Banc ------------------------------------------------------------------------------------


class Bench:
    def __init__(self, x11):
        self.x11 = x11
        self.tmp = pathlib.Path(tempfile.mkdtemp(prefix="ideuh-mesure-"))
        self.token = uuid.uuid4().hex
        self.mark = f"{MARK}={self.token}"
        self.bus_mark = f"{BUS_MARK}={self.token}"
        for name in ("config/ideuh", "cache", "bin", "projet/src"):
            (self.tmp / name).mkdir(parents=True)
        (self.tmp / "run").mkdir(mode=0o700)
        self.project = self.tmp / "projet"
        self.create_project()
        # Pas de Claude Code ni d'écriture dans sa configuration, pas de badge qui change.
        (self.tmp / "config/ideuh/settings.toml").write_text(
            '[appearance]\nshow_system = false\n\n'
            '[claude]\nbinary = "/bin/false"\ntrust_projects = false\n')
        keep = ("HOME", "USER", "LANG", "DISPLAY", "XAUTHORITY", "XDG_SESSION_TYPE",
                "XDG_CURRENT_DESKTOP")
        self.env = {k: os.environ[k] for k in keep if os.environ.get(k)}
        self.env.update({
            "PATH": "/usr/local/bin:/usr/bin:/bin",
            "SHELL": "/bin/bash",
            "XDG_CONFIG_HOME": str(self.tmp / "config"),
            "XDG_CACHE_HOME": str(self.tmp / "cache"),
            "XDG_RUNTIME_DIR": str(self.tmp / "run"),
            "DISABLE_AUTOUPDATER": "1",
            "NO_AT_BRIDGE": "1",
        })
        address = f"unix:path={self.tmp}/run/bus"
        self.bus = subprocess.Popen(
            ["dbus-daemon", "--session", "--nofork", f"--address={address}", "--print-address=1"],
            env={**self.env, BUS_MARK: self.token}, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL)
        if not self.bus.stdout.readline():
            sys.exit("le bus D-Bus privé n'a pas démarré")
        self.env["DBUS_SESSION_BUS_ADDRESS"] = address
        self.env[MARK] = self.token

    def create_project(self):
        lines = [f"fn ligne_{i}() -> usize {{ {i} }} // générée" for i in range(10_000)]
        (self.project / "grand.rs").write_text("\n".join(lines) + "\n")
        (self.project / "README.md").write_text("# Projet de mesure\n")
        for i in range(8):
            (self.project / f"src/module_{i}.rs").write_text(f"pub fn f{i}() {{}}\n")
        git = ["git", "-C", str(self.project), "-c", "user.name=mesure",
               "-c", "user.email=mesure@localhost", "-c", "commit.gpgsign=false"]
        for command in (["init", "-q"], ["add", "."], ["commit", "-qm", "init"]):
            subprocess.run(git + command, check=True)

    def copy(self, binary):
        target = self.tmp / "bin" / pathlib.Path(binary).name
        shutil.copy2(binary, target)
        return str(target)

    def spawn(self, command, extra_env=None):
        log = open(self.tmp / "app.log", "ab")
        return subprocess.Popen(command, cwd=self.project, env={**self.env, **(extra_env or {})},
                                stdout=log, stderr=log, start_new_session=True)

    def first_frame(self, binary):
        """De la création du processus à la réception de la ligne `first_frame_ms=`."""
        started = time.monotonic()
        process = subprocess.Popen(
            [binary, "--exit-after-first-frame"], cwd=self.project, env=self.env,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        guard = threading.Timer(30, process.kill)
        guard.start()
        result = None
        for line in process.stdout:
            if line.startswith("first_frame_ms="):
                result = {
                    "processus_a_ligne_ms": round((time.monotonic() - started) * 1000, 1),
                    "depuis_main_ms": float(line.split("=")[1]),
                }
                break
        process.wait()
        guard.cancel()
        stop(self.mark)
        if not result:
            sys.exit("first_frame_ms absent : la fenêtre ne s'est pas ouverte")
        return result

    def window_run(self, command, samples, resize, shot=None, extra_env=None, peak=False,
                   actions=()):
        """Lance, chronomètre l'affichage, relève la mémoire aux instants voulus, ferme.

        Avec `peak`, le pic de PSS est aussi relevé en continu (les temps d'affichage en sont
        alors perturbés) et la mémoire finale est ventilée par famille de zones. `actions` est une
        suite de (instant en secondes, fonction de la fenêtre), jouées dans l'ordre."""
        started = time.monotonic()
        process = self.spawn(command, extra_env)
        sampler = Peak(self.mark, process.pid) if peak else None
        if sampler:
            sampler.start()
        window, pids, seen, scanned = None, set(), [], 0.0
        # Suivi de l'affichage pendant 4 s.
        while time.monotonic() - started < 4:
            now = time.monotonic()
            if window is None:
                if now - scanned > 0.02:
                    pids, scanned = tree(self.mark, process.pid), now
                window = self.x11.window_of(pids)
            else:
                count = self.x11.colors(window)
                seen.append((round((time.monotonic() - started) * 1000, 1), count))
            time.sleep(0.005)
        if window is None:
            stop(self.mark)
            log = (self.tmp / "app.log").read_text(errors="replace")[-2000:]
            sys.exit(f"aucune fenêtre pour {command[0]}\n{log}")
        a = self.x11.attributes(window)
        result = {"fenetre_au_demarrage": [a.width, a.height]}
        final = seen[-1][1] if seen else 0
        result["premier_contenu_ms"] = next((t for t, n in seen if n >= 8), None)
        result["contenu_complet_ms"] = next((t for t, n in seen if n >= max(8, 0.95 * final)), None)
        if resize:
            self.x11.resize(window, WIDTH, HEIGHT)
        for instant, action in actions:
            time.sleep(max(0, started + instant - time.monotonic()))
            action(window)
        for instant in samples:
            time.sleep(max(0, started + instant - time.monotonic()))
            if process.poll() is not None:
                sys.exit(f"{command[0]} s'est arrêté pendant la mesure")
            result[f"memoire_{instant}s"] = memory(tree(self.mark, process.pid))
        if sampler:
            result["pic_pss_mio"] = sampler.stop()
            result["repartition"] = breakdown(tree(self.mark, process.pid))
        a = self.x11.attributes(window)
        result["fenetre"] = [a.width, a.height]
        result["gpu"] = gpu_processes(tree(self.mark, process.pid))
        if shot and shutil.which("import"):
            # Capture de la seule fenêtre de test, pour contrôler ce qui a été mesuré.
            subprocess.run(["import", "-window", str(window), str(shot)], timeout=15)
        self.x11.close(window)
        result["tues_a_la_fermeture"] = stop(self.mark)
        process.wait()
        return result

    def bench(self, binary, option):
        process = subprocess.run(
            [binary, option], cwd=self.project, env=self.env, capture_output=True, text=True,
            timeout=300)
        stop(self.mark)
        if process.returncode != 0:
            sys.exit(f"{option} a échoué : {process.stderr[-2000:]}")
        return process.stdout

    def cleanup(self):
        stop(self.mark, timeout=2)
        stop(self.bus_mark, timeout=0)
        self.bus.wait()
        shutil.rmtree(self.tmp, ignore_errors=True)


# --- Lecture des bancs -----------------------------------------------------------------------


def parse_editor(text):
    result = {}
    for name, median, p95, high in re.findall(
            r"^(\w+_ms) median=([\d.]+) p95=([\d.]+) max=([\d.]+)", text, re.M):
        result[name] = {"mediane": float(median), "p95": float(p95), "max": float(high)}
    if opening := re.search(r"open_latency_ms=([\d.]+)", text):
        result["ouverture_ms"] = float(opening.group(1))
    return result


def parse_graph(text):
    result = {}
    triple = r"([\d.]+)/([\d.]+)/([\d.]+)"
    for name, *values in re.findall(
            rf"^bench_graph : (.+?) : images=\d+ intervalle={triple} peinture={triple}", text, re.M):
        v = [float(x) for x in values]
        result[name] = {
            "intervalle_ms": dict(zip(("mediane", "p95", "max"), v[:3])),
            "peinture_ms": dict(zip(("mediane", "p95", "max"), v[3:])),
        }
    if first := re.search(r"peinture_premiere_image=([\d.]+)", text):
        result["peinture_premiere_image_ms"] = float(first.group(1))
    return result


def parse_terminal(text):
    result = {}
    for line in re.findall(r"^phase=.*$", text, re.M):
        fields = dict(part.split("=", 1) for part in line.split())
        name = fields.pop("phase")
        result[name] = {k: float(v) for k, v in fields.items()}
    return result


def aggregate(runs):
    """Fond des passes de même forme : médiane pour les valeurs, pire cas pour p95 et max."""
    if isinstance(runs[0], dict):
        return {
            key: aggregate([r[key] for r in runs if key in r])
            if not (key == "max" or key.endswith(("p95", "_max")))
            else max(r[key] for r in runs if key in r)
            for key in runs[0]
        }
    return round(statistics.median(runs), 2)


def median(runs, *path):
    values = []
    for run in runs:
        for key in path:
            run = run[key]
        if run is not None:
            values.append(run)
    if not values:
        return None
    return {"mediane": round(statistics.median(values), 1), "min": min(values), "max": max(values)}


def machine():
    def output(*command):
        try:
            return subprocess.run(command, capture_output=True, text=True).stdout.strip()
        except OSError:
            return ""

    cpu = re.search(r"model name\s*:\s*(.+)", read("/proc/cpuinfo").decode())
    screen = re.search(r"^\s+(\d+x\d+)\s.*?([\d.]+)\*", output("xrandr"), re.M)
    return {
        "systeme": platform.freedesktop_os_release().get("PRETTY_NAME"),
        "noyau": platform.release(),
        "processeur": cpu.group(1) if cpu else platform.processor(),
        "coeurs_logiques": os.cpu_count(),
        "gpu": output("nvidia-smi", "--query-gpu=name,driver_version", "--format=csv,noheader"),
        "session": os.environ.get("XDG_SESSION_TYPE"),
        "ecran": f"{screen.group(1)} à {screen.group(2)} Hz" if screen else None,
        "webkitgtk": output("dpkg-query", "-W", "-f=${Version}", "libwebkit2gtk-4.1-0"),
    }


def show(report):
    def line(label, value, unit):
        if value:
            print(f"  {label:<52} {value['mediane']:>9} {unit}  "
                  f"(de {value['min']} à {value['max']})")

    print("\nMachine :", json.dumps(report["machine"], ensure_ascii=False))
    for app, data in (("Natif (gpui)", report["natif"]), ("Tauri", report.get("tauri"))):
        if not data:
            continue
        print(f"\n{app}")
        summary = data["resume"]
        line("processus -> ligne first_frame_ms", summary.get("premiere_image_ms"), "ms")
        line("first_frame_ms (depuis main)", summary.get("premiere_image_depuis_main_ms"), "ms")
        line("processus -> premier contenu à l'écran", summary["premier_contenu_ms"], "ms")
        line("processus -> contenu complet à l'écran", summary["contenu_complet_ms"], "ms")
        for key, value in summary.items():
            if key.startswith("memoire"):
                line(key, value, "Mio")
    for name, value in report["natif"]["bancs"].items():
        print(f"\nBanc {name} (médiane des passes, pire p95 et max)")
        print(json.dumps(value["agrege"], ensure_ascii=False, indent=2))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", required=True)
    parser.add_argument("--tauri", required=True)
    parser.add_argument("--skip-tauri", action="store_true")
    parser.add_argument("--runs", type=int, default=5, help="passes comptées (au moins 5)")
    parser.add_argument("--out", default=str(
        pathlib.Path(__file__).resolve().parent.parent / "results/measures.json"))
    parser.add_argument("--shots", help="dossier où capturer les fenêtres de la dernière passe")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs doit valoir au moins 1")

    use_tauri = not args.skip_tauri
    if use_tauri and IDENTIFIER.encode() not in read(args.tauri):
        sys.exit(f"{args.tauri} : binaire absent ou construit sans l'identifiant {IDENTIFIER}")
    data_dir = pathlib.Path.home() / ".local/share" / IDENTIFIER
    data_dir_existed = data_dir.exists()
    claude_link = pathlib.Path.home() / ".local/bin/claude"
    claude_before = os.path.realpath(claude_link)

    bench = Bench(X11())
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("interrompu"))
    report = {
        "date": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "passes": args.runs,
        "machine": machine(),
        "charge_au_debut": os.getloadavg(),
    }
    try:
        native = bench.copy(args.native)
        shot = (lambda name: pathlib.Path(args.shots).resolve() / f"{name}.png") \
            if args.shots else (lambda _: None)

        print("démarrage natif...", flush=True)
        bench.first_frame(native)  # premier lancement non compté
        frames = [bench.first_frame(native) for _ in range(args.runs)]

        scenarios = [
            ("natif_repos", [native], False),
            # Contenu le plus proche de la version Tauri, qui ouvre un terminal d'office.
            ("natif_terminal", [native, "--term-cmd", "exec bash"], False),
            ("natif_trois_volets",
             [native, "--load-all-panes", "--open", str(bench.project / "grand.rs")], False),
        ]
        if use_tauri:
            tauri = bench.copy(args.tauri)
            scenarios.append(("tauri_repos", [tauri, str(bench.project)], True))
        windows = {}
        for name, command, resize in scenarios:
            print(f"mémoire et affichage : {name}...", flush=True)
            bench.window_run(command, [5], resize)  # premier lancement non compté
            windows[name] = [
                bench.window_run(command, [5, 60], resize,
                                 shot(name) if i == args.runs - 1 else None)
                for i in range(args.runs)
            ]

        benches = {}
        for name, option, parse in (("editeur", "--bench-editor", parse_editor),
                                    ("graphe", "--bench-graph", parse_graph),
                                    ("terminal", "--bench-terminal", parse_terminal)):
            runs = []
            for i in range(args.runs):
                print(f"banc {name} {i + 1}/{args.runs}...", flush=True)
                runs.append(parse(bench.bench(native, option)))
                if not runs[-1]:
                    sys.exit(f"{option} : sortie illisible")
            benches[name] = {"agrege": aggregate(runs), "passes": runs}

        def summarize(runs, prefix=""):
            return {
                f"{prefix}memoire_{s}s_{kind}": median(runs, f"memoire_{s}s", f"{kind}_mio")
                for s in (5, 60) for kind in ("pss", "rss")
            }

        report["natif"] = {
            "resume": {
                "premiere_image_ms": median(frames, "processus_a_ligne_ms"),
                "premiere_image_depuis_main_ms": median(frames, "depuis_main_ms"),
                "premier_contenu_ms": median(windows["natif_repos"], "premier_contenu_ms"),
                "contenu_complet_ms": median(windows["natif_repos"], "contenu_complet_ms"),
                **summarize(windows["natif_repos"]),
                **summarize(windows["natif_terminal"], "terminal_"),
                **summarize(windows["natif_trois_volets"], "trois_volets_"),
            },
            "demarrages": frames,
            "repos": windows["natif_repos"],
            "terminal": windows["natif_terminal"],
            "trois_volets": windows["natif_trois_volets"],
            "bancs": benches,
        }
        if use_tauri:
            report["tauri"] = {
                "resume": {
                    "premier_contenu_ms": median(windows["tauri_repos"], "premier_contenu_ms"),
                    "contenu_complet_ms": median(windows["tauri_repos"], "contenu_complet_ms"),
                    **summarize(windows["tauri_repos"]),
                },
                "repos": windows["tauri_repos"],
            }
        report["charge_a_la_fin"] = os.getloadavg()
    finally:
        bench.cleanup()
        if not data_dir_existed:
            shutil.rmtree(data_dir, ignore_errors=True)

    report["verifications"] = {
        "processus_restants": sorted(tree(bench.mark) | tree(bench.bus_mark)),
        "lien_claude_inchange": os.path.realpath(claude_link) == claude_before,
    }
    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, ensure_ascii=False, indent=1) + "\n")
    show(report)
    print("\nVérifications :", report["verifications"])
    print("JSON :", out)


if __name__ == "__main__":
    main()
