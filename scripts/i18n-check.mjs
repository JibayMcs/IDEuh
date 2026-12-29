// Vérifie les traductions : mêmes clés en français et en anglais, et toute clé utilisée
// dans le code (`t("domaine.cle")`, TypeScript et version native) présente.
// Usage : npm run i18n:check
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const LANGS = ["fr", "en"];
const flatten = (dict, prefix, out) => {
  for (const [k, v] of Object.entries(dict)) {
    if (typeof v === "string") out.set(`${prefix}.${k}`, v);
    else flatten(v, `${prefix}.${k}`, out);
  }
  return out;
};

const keys = {};
for (const lang of LANGS) {
  keys[lang] = new Map();
  for (const file of readdirSync(`locales/${lang}`).filter((f) => f.endsWith(".json"))) {
    flatten(JSON.parse(readFileSync(`locales/${lang}/${file}`, "utf8")), file.replace(/\.json$/, ""), keys[lang]);
  }
}

let errors = 0;
const fail = (msg) => {
  errors++;
  console.error(msg);
};

for (const [a, b] of [
  ["fr", "en"],
  ["en", "fr"],
]) {
  for (const k of keys[a].keys()) if (!keys[b].has(k)) fail(`${k} : présente en ${a}, absente en ${b}`);
}
for (const lang of LANGS) {
  for (const [k, v] of keys[lang]) {
    const other = keys[lang === "fr" ? "en" : "fr"].get(k);
    if (other === undefined) continue;
    const params = (s) =>
      [...s.matchAll(/\{(\w+)\}/g)]
        .map((m) => m[1])
        .sort()
        .join(",");
    if (lang === "fr" && params(v) !== params(other))
      fail(`${k} : paramètres différents ({${params(v)}} / {${params(other)}})`);
  }
}

const walk = (dir, keep) =>
  readdirSync(dir).flatMap((f) => {
    const p = join(dir, f);
    return statSync(p).isDirectory() ? walk(p, keep) : keep(f) ? [p] : [];
  });
// Sources des deux interfaces, sans leurs tests. En Rust : `t`, `t_with` et `t_count`, sur la
// partie qui précède le module de tests.
const sources = [
  ...walk("src", (f) => /\.tsx?$/.test(f) && !/\.test\.ts$/.test(f)).map((file) => [file, readFileSync(file, "utf8")]),
  ...walk("native/src", (f) => f.endsWith(".rs") && f !== "tests.rs").map((file) => [
    file,
    readFileSync(file, "utf8").split("#[cfg(test)]\nmod tests {")[0],
  ]),
];
const used = new Set();
for (const [file, text] of sources) {
  for (const m of text.matchAll(/\bt(?:_with|_count)?\(\s*["'`]([\w.-]+)["'`]/g)) {
    used.add(m[1]);
    const k = m[1];
    if (!keys.fr.has(k) && !keys.fr.has(`${k}_one`) && !keys.fr.has(`${k}_other`))
      fail(`${file} : clé inconnue « ${k} »`);
  }
}
const unused = [...keys.fr.keys()].filter((k) => !used.has(k) && !used.has(k.replace(/_(one|other)$/, "")));
console.log(
  `${keys.fr.size} clés, ${used.size} utilisées littéralement, ${unused.length} construites dynamiquement ou inutilisées.`,
);
if (errors) {
  console.error(`${errors} erreur(s).`);
  process.exit(1);
}
console.log("Traductions cohérentes.");
