// Prépare une release : met la version à jour partout, commite et pose le tag vX.Y.Z.
// Usage : npm run release 0.2.0   puis   git push --follow-tags   (la CI publie l'AppImage).
import { execSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

const version = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
  console.error("Usage : npm run release <version>   (ex. 0.2.0)");
  process.exit(1);
}
const run = (cmd) => execSync(cmd, { stdio: "inherit" });
if (execSync("git status --porcelain").toString().trim()) {
  console.error("Des modifications ne sont pas commitées : committer ou mettre de côté avant la release.");
  process.exit(1);
}

const json = (path, edit) => {
  const data = JSON.parse(readFileSync(path, "utf8"));
  edit(data);
  writeFileSync(path, JSON.stringify(data, null, 2) + "\n");
};
json("package.json", (d) => (d.version = version));
json("src-tauri/tauri.conf.json", (d) => (d.version = version));
const cargo = readFileSync("src-tauri/Cargo.toml", "utf8");
writeFileSync("src-tauri/Cargo.toml", cargo.replace(/^version = "[^"]+"/m, `version = "${version}"`));
// Met à jour Cargo.lock et package-lock.json avec la nouvelle version.
run("cargo update --manifest-path src-tauri/Cargo.toml --package ideuh --offline --quiet");
run("npm install --package-lock-only --ignore-scripts --silent");

run("git add package.json package-lock.json src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock");
run(`git commit -q -m "Version ${version}"`);
run(`git tag -a v${version} -m "IDEuh ${version}"`);
console.log(`\nVersion ${version} prête. Publier : git push --follow-tags`);
