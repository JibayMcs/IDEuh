"""Scénario « contenu équivalent » du budget mémoire J2, indicatif (voir PROTO.md, « Budget mémoire J2 »).

    python3 -B native/scripts/budget.py --native <binaire> --tauri <binaire> \\
        --db <projet>/.ideuh/ideuh.db --out native/results/budget-j2.json

Des deux côtés : même projet temporaire, fichier de 10 000 lignes ouvert, terminal dont
l'historique est rempli, graphe affiché puis retour au fichier. La version Tauri affiche les
graphes réels de `--db` (lus en lecture seule), fusionnés en un seul. Elle doit être construite
avec l'identifiant de mesure, comme pour `measure.sh`. Linux sous X11, avec `xdotool` : des
fenêtres s'ouvrent et le pointeur est déplacé, ne pas utiliser la machine. La session doit rester
déverrouillée (compter 20 minutes) : une fenêtre qui n'affiche rien arrête la mesure.
"""

import argparse
import json
import pathlib
import shutil
import signal
import sqlite3
import statistics
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import measure  # noqa: E402

# Instant du clic sur l'onglet du fichier (Tauri), et instant du relevé stable.
CLICK_AT, STABLE = 8, 60
# Onglet du fichier `grand.rs` dans une fenêtre Tauri de 1280x800 (vérifiable avec --shots).
FILE_TAB = (339, 54)
FILL = "#!/bin/bash\nseq 1 20000\nexec bash\n"


def merge_graphs(source, project):
    """Copie dans le projet de test les graphes réels, réunis en un seul graphe terminé.

    Seuls les graphes, leurs nœuds et leurs médias sont gardés : aucune tâche, aucun chemin de
    worktree ni processus du projet d'origine."""
    target = project / ".ideuh"
    target.mkdir()
    origin = sqlite3.connect(f"file:{source}?mode=ro", uri=True)
    db = sqlite3.connect(target / "ideuh.db")
    origin.backup(db)
    origin.close()
    tables = [name for name, in db.execute(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")]
    for table in tables:
        if table not in ("graphs", "graph_nodes", "graph_media"):
            db.execute(f"DELETE FROM {table}")

    nodes = db.execute("SELECT rowid, graph_id, node_id, spec, state FROM graph_nodes "
                       "ORDER BY graph_id, position").fetchall()
    merged = 1_000_000  # identifiant libre pendant la fusion
    for position, (rowid, graph, node, spec, state) in enumerate(nodes):
        spec = json.loads(spec)
        spec["id"] = f"g{graph}_{node}"
        spec["depends"] = [f"g{graph}_{d}" for d in spec.get("depends", [])]
        db.execute(
            "UPDATE graph_nodes SET graph_id = ?, node_id = ?, position = ?, spec = ?, state = ?, "
            "task_id = NULL, pid = NULL, x = NULL, y = NULL WHERE rowid = ?",
            (merged, spec["id"], position, json.dumps(spec, ensure_ascii=False),
             "merged" if state == "running" else state, rowid))
    media = db.execute("SELECT id, graph_id, node_id, file FROM graph_media").fetchall()
    root = pathlib.Path(source).resolve().parent.parent
    images = 0
    for ident, graph, node, file in media:
        if (root / file).is_file():
            (project / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(root / file, project / file)
            images += 1
        db.execute("UPDATE graph_media SET graph_id = ?, node_id = ? WHERE id = ?",
                   (merged, f"g{graph}_{node}", ident))
    db.execute("DELETE FROM graphs WHERE id <> (SELECT max(id) FROM graphs)")
    db.execute("UPDATE graphs SET id = 1, title = 'Graphes réels réunis', status = 'done', "
               "message = NULL, dismissed = '[]'")
    for table in ("graph_nodes", "graph_media"):
        db.execute(f"UPDATE {table} SET graph_id = 1")
    db.commit()
    db.execute("VACUUM")
    db.close()
    return {"noeuds": len(nodes), "medias": len(media), "fichiers_de_medias": images}


def seed_session(data_dir, project):
    """Session de la version Tauri : le fichier et le graphe en onglets, le graphe affiché."""
    root = str(project.resolve())
    file = f"{root}/grand.rs"
    session = {
        "tabs": [{"id": f"file:{file}", "kind": "file", "path": file},
                 {"id": "graph:1", "kind": "graph", "path": "graph:1"}],
        "activeTab": "graph:1", "claudeTabs": [], "activeClaude": None, "terminals": 1,
        "expanded": [root],
    }
    shutil.rmtree(data_dir, ignore_errors=True)
    (data_dir / "localstorage").mkdir(parents=True)
    db = sqlite3.connect(data_dir / "localstorage/tauri_localhost_0.localstorage")
    db.execute("CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, "
               "value BLOB NOT NULL ON CONFLICT FAIL)")
    db.execute("INSERT INTO ItemTable VALUES (?, ?)",
               (f"ideuh.session:{root}", json.dumps(session).encode("utf-16-le")))
    db.commit()
    db.close()


def click_file_tab(window):
    """Clic réel (XTest) : GTK ignore les événements de pointeur synthétiques."""
    subprocess.run(["xdotool", "windowactivate", "--sync", str(window)], check=True, timeout=10)
    subprocess.run(["xdotool", "mousemove", "--window", str(window), *map(str, FILE_TAB),
                    "click", "1"], check=True, timeout=10)


def check_visible(bench):
    """Écran verrouillé ou éteint : la fenêtre n'est plus dessinée et le relevé ne vaut rien."""
    def check(window):
        if bench.x11.colors(window) < 8:
            sys.exit("la fenêtre n'affiche rien (écran verrouillé ?) : mesure abandonnée")
    return check


def middle(values):
    return round(statistics.median(values), 1)


def summarize(runs):
    key = f"memoire_{STABLE}s"
    stable = [r[key]["pss_mio"] for r in runs]
    processes = {}
    for name in sorted({p["nom"] for r in runs for p in r[key]["processus"]}):
        processes[name] = middle([sum(p["pss_mio"] for p in r[key]["processus"] if p["nom"] == name)
                                  for r in runs])
    return {
        "pic_pss_mio": middle([r["pic_pss_mio"] for r in runs]),
        "stable_pss_mio": middle(stable),
        "stable_min_max": [min(stable), max(stable)],
        "rss_mio": middle([r[key]["rss_mio"] for r in runs]),
        "par_processus_mio": processes,
        "repartition": {zone: middle([r["repartition"].get(zone, 0) for r in runs])
                        for zone in sorted({z for r in runs for z in r["repartition"]})},
        "gpu_mio": [p["memoire_gpu_mio"] for p in (runs[-1]["gpu"] or [])],
        "passes_pss_mio": stable,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", required=True)
    parser.add_argument("--tauri", required=True)
    parser.add_argument("--db", required=True, help="base d'un projet réel, lue en lecture seule")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--shots", help="dossier où capturer les fenêtres de la dernière passe")
    parser.add_argument("--out")
    args = parser.parse_args()

    if measure.IDENTIFIER.encode() not in measure.read(args.tauri):
        sys.exit(f"{args.tauri} : binaire absent ou construit sans {measure.IDENTIFIER}")
    data_dir = pathlib.Path.home() / ".local/share" / measure.IDENTIFIER
    if data_dir.exists():
        sys.exit(f"{data_dir} existe déjà : une autre mesure tourne, ou à supprimer")

    bench = measure.Bench(measure.X11())
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("interrompu"))
    report = {"date": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "passes": args.runs,
              "instant_stable_s": STABLE, "machine": measure.machine(),
              "charge_au_debut": measure.os.getloadavg(), "scenarios": {}}
    try:
        report["graphe_tauri"] = merge_graphs(args.db, bench.project)
        script = bench.tmp / "bin/terminal-rempli"
        script.write_text(FILL)
        script.chmod(0o755)
        with open(bench.tmp / "config/ideuh/settings.toml", "a") as settings:
            settings.write(f'\n[terminal]\nshell = "{script}"\n')
        native = bench.copy(args.native)
        tauri = bench.copy(args.tauri)
        opened = ["--open", str(bench.project / "grand.rs")]
        scenarios = [
            ("natif_repos", [native], False, ()),
            ("natif_equivalent",
             [native, "--load-all-panes", "--term-cmd", f"exec {script}", *opened], False, ()),
            ("tauri_equivalent", [tauri, str(bench.project)], True,
             [(CLICK_AT, click_file_tab)]),
        ]
        for name, command, is_tauri, actions in scenarios:
            print(f"{name}...", flush=True)
            runs = []
            # La première passe n'est pas comptée.
            for i in range(args.runs + 1):
                if is_tauri:
                    seed_session(data_dir, bench.project)
                shot = None
                if args.shots and i == args.runs:
                    shot = pathlib.Path(args.shots).resolve() / f"{name}.png"
                run = bench.window_run(command, [STABLE] if i else [CLICK_AT + 4], is_tauri,
                                       shot, peak=bool(i),
                                       actions=[*actions, (STABLE - 1, check_visible(bench))]
                                       if i else actions)
                if i:
                    runs.append(run)
            report["scenarios"][name] = summarize(runs)
            print(f"  {json.dumps(report['scenarios'][name], ensure_ascii=False)}", flush=True)
        report["charge_a_la_fin"] = measure.os.getloadavg()
    finally:
        bench.cleanup()
        shutil.rmtree(data_dir, ignore_errors=True)
    report["processus_restants"] = sorted(measure.tree(bench.mark) | measure.tree(bench.bus_mark))
    if args.out:
        out = pathlib.Path(args.out)
        out.write_text(json.dumps(report, ensure_ascii=False, indent=1) + "\n")
        print("JSON :", out)


if __name__ == "__main__":
    main()
