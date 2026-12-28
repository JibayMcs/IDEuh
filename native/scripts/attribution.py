"""Attribution de la mémoire du prototype : un volet chargé à la fois (voir PROTO.md).

    python3 -B native/scripts/attribution.py --native <binaire> [--out fichier.json]

Même isolation et même relevé (PSS de l'arbre) que `measure.py`, avec en plus le pic relevé en
continu et la ventilation de la mémoire stable par famille de zones. Médiane de 5 passes après une
passe non comptée. Ouvre des fenêtres sur le vrai écran.
"""

import argparse
import json
import pathlib
import signal
import statistics
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import measure  # noqa: E402

# Remplit l'historique du terminal (10 000 lignes) puis rend la main à un shell.
FILL = "seq 1 20000; exec bash"


def scenarios(native, project):
    opened = ["--open", str(project / "grand.rs")]
    return {
        "repos": ([native], {}),
        "editeur": ([native, *opened], {}),
        "terminal_vide": ([native, "--term-cmd", "exec bash"], {}),
        "terminal_rempli": ([native, "--term-cmd", FILL], {}),
        "graphe": ([native, "--pane=graphe"], {}),
        "trois_volets": ([native, "--load-all-panes", "--term-cmd", FILL, "--pane=terminal",
                          *opened], {}),
    }


def middle(values):
    return round(statistics.median(values), 1)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", required=True)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--stable", type=int, default=20, help="instant du relevé stable (s)")
    parser.add_argument("--only", help="noms de scénarios séparés par des virgules")
    parser.add_argument("--variant", action="append", default=[], metavar="NOM:SCENARIO:K=V,...",
                        help="scénario rejoué avec des variables d'environnement")
    parser.add_argument("--out")
    args = parser.parse_args()

    bench = measure.Bench(measure.X11())
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("interrompu"))
    report = {"date": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "passes": args.runs,
              "instant_stable_s": args.stable, "scenarios": {}}
    try:
        all_scenarios = scenarios(bench.copy(args.native), bench.project)
        selected = dict(all_scenarios)
        if args.only is not None:
            selected = {name: all_scenarios[name] for name in args.only.split(",") if name}
        for variant in args.variant:
            name, base, pairs = variant.split(":", 2)
            env = dict(pair.split("=", 1) for pair in pairs.split(",") if pair)
            selected[name] = (all_scenarios[base][0], env)
        for name, (command, env) in selected.items():
            print(f"{name}...", flush=True)
            bench.window_run(command, [5], False, extra_env=env)  # non comptée
            runs = [bench.window_run(command, [args.stable], False, extra_env=env, peak=True)
                    for _ in range(args.runs)]
            key = f"memoire_{args.stable}s"
            summary = {
                "pic_pss_mio": middle([r["pic_pss_mio"] for r in runs]),
                "stable_pss_mio": middle([r[key]["pss_mio"] for r in runs]),
                "stable_min_max": [min(r[key]["pss_mio"] for r in runs),
                                   max(r[key]["pss_mio"] for r in runs)],
                "repartition": {
                    zone: middle([r["repartition"].get(zone, 0) for r in runs])
                    for zone in sorted({z for r in runs for z in r["repartition"]})
                },
                "gpu_mio": [p["memoire_gpu_mio"] for p in (runs[-1]["gpu"] or [])],
                "processus": [p["nom"] for p in runs[-1][key]["processus"]],
            }
            report["scenarios"][name] = summary
            print(f"  {json.dumps(summary, ensure_ascii=False)}", flush=True)
    finally:
        bench.cleanup()
    report["processus_restants"] = sorted(measure.tree(bench.mark) | measure.tree(bench.bus_mark))
    if args.out:
        out = pathlib.Path(args.out)
        out.write_text(json.dumps(report, ensure_ascii=False, indent=1) + "\n")
        print("JSON :", out)


if __name__ == "__main__":
    main()
