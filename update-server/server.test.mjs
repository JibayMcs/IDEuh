import assert from "node:assert/strict";
import http from "node:http";
import { test } from "node:test";
import { compareVersions, config, createGitHub, createHandler } from "./server.mjs";

const release = (tag, assets, extra = {}) => ({
  tag_name: tag,
  draft: false,
  prerelease: false,
  body: `Notes ${tag}`,
  published_at: "2026-10-14T10:00:00Z",
  assets: assets.map((name, i) => ({ id: Number(tag.replace(/\D/g, "")) * 10 + i, name, size: 1 })),
  ...extra,
});

/** Faux GitHub : liste des releases, liens temporaires, contenu des signatures. */
function fakeFetch(releases) {
  return async (url, init = {}) => {
    if (url.endsWith("/releases?per_page=30")) {
      assert.equal(init.headers.Authorization, "Bearer secret");
      return new Response(JSON.stringify(releases));
    }
    const m = url.match(/\/releases\/assets\/(\d+)$/);
    if (m) return new Response(null, { status: 302, headers: { location: `https://objects.example/${m[1]}?sig=tmp` } });
    if (url.startsWith("https://objects.example/")) return new Response("SIGNATURE-CONTENT\n");
    return new Response("?", { status: 404 });
  };
}

async function serve(env, releases) {
  const cfg = config({ GITHUB_REPO: "JibayMcs/IDEuh", GITHUB_TOKEN: "secret", PUBLIC_URL: "https://u.test", ...env });
  const server = http.createServer(createHandler(cfg, createGitHub(cfg, fakeFetch(releases))));
  await new Promise((r) => server.listen(0, r));
  const base = `http://127.0.0.1:${server.address().port}`;
  return {
    get: (path, headers = {}) => fetch(base + path, { headers, redirect: "manual" }),
    close: () => server.close(),
  };
}

const RELEASES = [
  release("v0.4.23", ["IDEuh-0.4.23-x86_64.AppImage", "IDEuh-0.4.23-x86_64.AppImage.sig", "SHA256SUMS"]),
  release("v0.5.0", ["IDEuh-0.5.0-x86_64.AppImage", "IDEuh-0.5.0-x86_64.AppImage.sig"]),
  release("v0.6.0", ["IDEuh-0.6.0-x86_64.AppImage"], { draft: true }),
];

test("compare les versions", () => {
  assert.equal(compareVersions("v0.4.10", "0.4.9"), 1);
  assert.equal(compareVersions("0.4.23", "0.4.23"), 0);
  assert.equal(compareVersions("1.0.0-beta", "1.0.0"), -1);
});

test("mise à jour au format Tauri, ou 204 si à jour", async () => {
  const s = await serve({}, RELEASES);
  try {
    const up = await s.get("/update/linux/x86_64/0.4.23");
    assert.equal(up.status, 200);
    assert.deepEqual(await up.json(), {
      version: "0.5.0",
      notes: "Notes v0.5.0",
      pub_date: "2026-10-14T10:00:00Z",
      url: "https://u.test/download/v0.5.0/IDEuh-0.5.0-x86_64.AppImage",
      signature: "SIGNATURE-CONTENT",
    });
    assert.equal((await s.get("/update/linux/x86_64/0.5.0")).status, 204);
    // Plateforme sans fichier : rien à proposer.
    assert.equal((await s.get("/update/windows/x86_64/0.4.0")).status, 204);
    const manifest = await (await s.get("/latest.json")).json();
    assert.deepEqual(Object.keys(manifest.platforms), ["linux-x86_64"]);
  } finally {
    s.close();
  }
});

test("téléchargement redirigé sans exposer le jeton", async () => {
  const s = await serve({}, RELEASES);
  try {
    const r = await s.get("/download/v0.5.0/IDEuh-0.5.0-x86_64.AppImage");
    assert.equal(r.status, 302);
    assert.match(r.headers.get("location"), /^https:\/\/objects\.example\/500\?sig=tmp$/);
    assert.equal((await s.get("/download/v0.5.0/autre")).status, 404);
  } finally {
    s.close();
  }
});

test("release sans signature : pas proposée tant que la signature est exigée", async () => {
  const unsigned = [release("v0.7.0", ["IDEuh-0.7.0-x86_64.AppImage"])];
  const s = await serve({}, unsigned);
  const t = await serve({ REQUIRE_SIGNATURE: "false" }, unsigned);
  try {
    assert.equal((await s.get("/update/linux/x86_64/0.4.0")).status, 204);
    assert.equal((await (await t.get("/update/linux/x86_64/0.4.0")).json()).version, "0.7.0");
  } finally {
    s.close();
    t.close();
  }
});

test("clé d'accès exigée si configurée", async () => {
  const s = await serve({ ACCESS_KEY: "k" }, RELEASES);
  try {
    assert.equal((await s.get("/health")).status, 200);
    assert.equal((await s.get("/releases")).status, 401);
    assert.equal((await s.get("/releases", { Authorization: "Bearer k" })).status, 200);
    assert.equal((await s.get("/releases?key=k")).status, 200);
  } finally {
    s.close();
  }
});
