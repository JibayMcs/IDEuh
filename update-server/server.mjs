// Serveur de mises à jour d'IDEuh (ideuh.jibaymcs.fr) : le dépôt GitHub est privé, ce serveur
// lit ses releases avec un jeton et les sert au plugin de mise à jour de Tauri, sans jamais
// exposer le jeton (les téléchargements sont redirigés vers les liens temporaires de GitHub).
//
//   GET /health                                   état du serveur
//   GET /update/:target/:arch/:current            format « serveur dynamique » de Tauri :
//                                                 204 si à jour, sinon version, notes, url, signature
//   GET /latest.json                              format « fichier statique » de Tauri (plateformes)
//   GET /releases                                 versions publiées (journal des changements)
//   GET /download/:tag/:asset                     302 vers le fichier de la release
//
// Sans dépendance : Node 22 (fetch, node:http).
import http from "node:http";

export function config(env = process.env) {
  const repo = env.GITHUB_REPO ?? "";
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) throw new Error("GITHUB_REPO attendu sous la forme propriétaire/dépôt");
  if (!env.GITHUB_TOKEN) throw new Error("GITHUB_TOKEN manquant");
  return {
    repo,
    token: env.GITHUB_TOKEN,
    port: Number(env.PORT ?? 3000),
    publicUrl: (env.PUBLIC_URL ?? "https://ideuh.jibaymcs.fr").replace(/\/+$/, ""),
    accessKey: env.ACCESS_KEY ?? "",
    cacheMs: Number(env.CACHE_SECONDS ?? 120) * 1000,
    prereleases: env.INCLUDE_PRERELEASES === "true",
    requireSignature: env.REQUIRE_SIGNATURE !== "false",
  };
}

/** Fichier de chaque plateforme Tauri (`<target>-<arch>`) dans une release. */
export const PLATFORMS = {
  "linux-x86_64": /^IDEuh[-_].*x86_64\.AppImage$/i,
};

/** Compare deux versions « 1.2.3 » (un « v » initial et un suffixe -beta sont tolérés). */
export function compareVersions(a, b) {
  const parse = (v) => {
    const [core, pre = ""] = String(v).replace(/^v/, "").split("-", 2);
    return { nums: core.split(".").map((n) => Number.parseInt(n, 10) || 0), pre };
  };
  const [x, y] = [parse(a), parse(b)];
  for (let i = 0; i < Math.max(x.nums.length, y.nums.length); i++) {
    const d = (x.nums[i] ?? 0) - (y.nums[i] ?? 0);
    if (d) return Math.sign(d);
  }
  // Une préversion passe avant la version finale.
  if (x.pre === y.pre) return 0;
  if (!x.pre) return 1;
  if (!y.pre) return -1;
  return x.pre < y.pre ? -1 : 1;
}

export function createGitHub(cfg, fetchImpl = fetch) {
  const api = (path, init = {}) =>
    fetchImpl(`https://api.github.com/repos/${cfg.repo}${path}`, {
      ...init,
      headers: {
        Authorization: `Bearer ${cfg.token}`,
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "ideuh-update-server",
        Accept: "application/vnd.github+json",
        ...init.headers,
      },
    });
  let cache = { at: 0, releases: null };
  const signatures = new Map();
  return {
    /** Releases publiées, de la plus récente à la plus ancienne (cache de quelques minutes). */
    async releases() {
      if (cache.releases && Date.now() - cache.at < cfg.cacheMs) return cache.releases;
      const res = await api("/releases?per_page=30");
      if (!res.ok) throw new Error(`GitHub : ${res.status} ${await res.text()}`);
      const list = (await res.json())
        .filter((r) => !r.draft && (cfg.prereleases || !r.prerelease))
        .sort((a, b) => compareVersions(b.tag_name, a.tag_name));
      cache = { at: Date.now(), releases: list };
      return list;
    },
    /** Lien temporaire de téléchargement d'un fichier (sans le jeton). */
    async assetUrl(asset) {
      const res = await api(`/releases/assets/${asset.id}`, {
        headers: { Accept: "application/octet-stream" },
        redirect: "manual",
      });
      const location = res.headers.get("location");
      if (!location) throw new Error(`GitHub : pas de lien pour ${asset.name} (${res.status})`);
      return location;
    },
    /** Contenu d'un fichier de signature `.sig` (gardé : il ne change pas). */
    async text(asset) {
      if (signatures.has(asset.id)) return signatures.get(asset.id);
      const res = await fetchImpl(await this.assetUrl(asset));
      if (!res.ok) throw new Error(`téléchargement de ${asset.name} : ${res.status}`);
      const text = (await res.text()).trim();
      signatures.set(asset.id, text);
      return text;
    },
  };
}

/** Fichier d'une plateforme dans une release, et sa signature. */
function platformAsset(release, platform) {
  const pattern = PLATFORMS[platform];
  if (!pattern) return null;
  const file = release.assets.find((a) => pattern.test(a.name));
  if (!file) return null;
  return { file, sig: release.assets.find((a) => a.name === `${file.name}.sig`) ?? null };
}

const version = (release) => release.tag_name.replace(/^v/, "");

export function createHandler(cfg, github) {
  const downloadUrl = (release, asset) =>
    `${cfg.publicUrl}/download/${encodeURIComponent(release.tag_name)}/${encodeURIComponent(asset.name)}`;

  /** Entrée Tauri pour une plateforme ; null si absente ou sans signature exigée. */
  async function entry(release, platform) {
    const found = platformAsset(release, platform);
    if (!found) return null;
    if (!found.sig && cfg.requireSignature) return null;
    return { url: downloadUrl(release, found.file), signature: found.sig ? await github.text(found.sig) : "" };
  }

  const send = (res, status, body, headers = {}) => {
    const json = body !== undefined && typeof body !== "string";
    res.writeHead(status, {
      "Content-Type": json ? "application/json; charset=utf-8" : "text/plain; charset=utf-8",
      "Cache-Control": "no-store",
      ...headers,
    });
    res.end(json ? JSON.stringify(body) : body);
  };

  const authorized = (req, url) => {
    if (!cfg.accessKey) return true;
    const header = req.headers.authorization?.replace(/^Bearer\s+/i, "") ?? req.headers["x-ideuh-key"];
    return header === cfg.accessKey || url.searchParams.get("key") === cfg.accessKey;
  };

  return async function handle(req, res) {
    const url = new URL(req.url, "http://localhost");
    const parts = url.pathname.split("/").filter(Boolean).map(decodeURIComponent);
    try {
      if (req.method !== "GET" && req.method !== "HEAD") return send(res, 405, "méthode non permise");
      if (parts[0] === "health") return send(res, 200, { ok: true, repo: cfg.repo });
      if (!authorized(req, url)) return send(res, 401, "clé d'accès manquante ou invalide");

      if (parts[0] === "update" && parts.length === 4) {
        const [, target, arch, current] = parts;
        const latest = (await github.releases())[0];
        if (!latest || compareVersions(latest.tag_name, current) <= 0) return send(res, 204, "");
        const e = await entry(latest, `${target}-${arch}`);
        if (!e) return send(res, 204, "");
        return send(res, 200, {
          version: version(latest),
          notes: latest.body ?? "",
          pub_date: latest.published_at,
          ...e,
        });
      }

      if (parts[0] === "latest.json" && parts.length === 1) {
        const latest = (await github.releases())[0];
        if (!latest) return send(res, 404, "aucune release");
        const platforms = {};
        for (const p of Object.keys(PLATFORMS)) {
          const e = await entry(latest, p);
          if (e) platforms[p] = e;
        }
        return send(res, 200, {
          version: version(latest),
          notes: latest.body ?? "",
          pub_date: latest.published_at,
          platforms,
        });
      }

      if (parts[0] === "releases" && parts.length === 1) {
        const list = await github.releases();
        return send(
          res,
          200,
          list.map((r) => ({
            version: version(r),
            date: r.published_at,
            notes: r.body ?? "",
            assets: r.assets.map((a) => ({ name: a.name, size: a.size, url: downloadUrl(r, a) })),
          })),
        );
      }

      if (parts[0] === "download" && parts.length === 3) {
        const [, tag, name] = parts;
        const release = (await github.releases()).find((r) => r.tag_name === tag);
        const asset = release?.assets.find((a) => a.name === name);
        if (!asset) return send(res, 404, "fichier introuvable");
        return send(res, 302, "", { Location: await github.assetUrl(asset) });
      }

      return send(res, 404, "introuvable");
    } catch (e) {
      console.error(`[ideuh-update] ${req.method} ${url.pathname} :`, e);
      return send(res, 502, "GitHub injoignable ou réponse inattendue");
    }
  };
}

// Lancement direct (pas en test).
if (import.meta.url === `file://${process.argv[1]}`) {
  const cfg = config();
  http.createServer(createHandler(cfg, createGitHub(cfg))).listen(cfg.port, () => {
    console.log(`[ideuh-update] ${cfg.repo} sur le port ${cfg.port} (${cfg.publicUrl})`);
  });
}
