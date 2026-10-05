import { createEffect, createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js";
import { createStore } from "solid-js/store";
import { DEFAULT_BYPASS_ARGS, DEFAULT_COMMIT_PROMPT, saveSettings, type Settings, settings, settingsPath } from "../lib/settings";
import { openFile, reportError, state } from "../lib/store";
import LanguagesSection from "./LanguagesSection";

const [open, setOpen] = createSignal(false);
const [initialSection, setInitialSection] = createSignal("appearance");
export const openPreferences = (section = "appearance") => {
  setInitialSection(section);
  setOpen(true);
};
export const preferencesOpen = open;

function Row(props: { label: string; hint?: string; children: JSX.Element }) {
  return (
    <label class="pref-row">
      <span class="pref-label">
        {props.label}
        <Show when={props.hint}>
          <span class="pref-hint">{props.hint}</span>
        </Show>
      </span>
      {props.children}
    </label>
  );
}

/** Une valeur par ligne, lignes vides ignorées. */
const toLines = (v: string) =>
  v
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/**
 * Liste éditée une entrée par ligne. La valeur n'est réécrite dans le champ que si elle
 * diffère vraiment de ce qui est tapé : sinon la ligne vide qu'on vient d'ouvrir disparaîtrait.
 */
function LinesField(props: { rows: number; placeholder?: string; value: string[]; onChange: (v: string[]) => void }) {
  let el!: HTMLTextAreaElement;
  createEffect(() => {
    const v = props.value;
    if (JSON.stringify(toLines(el.value)) !== JSON.stringify(v)) el.value = v.join("\n");
  });
  return <textarea ref={el} rows={props.rows} placeholder={props.placeholder} onInput={(e) => props.onChange(toLines(e.currentTarget.value))} />;
}

function PreferencesDialog() {
  // Brouillon : rien n'est appliqué avant « Enregistrer ».
  const [draft, setDraft] = createStore<Settings>(JSON.parse(JSON.stringify(settings)));
  const [section, setSection] = createSignal(initialSection());

  const commandPreview = (bypass: boolean) =>
    ["claude", "--session-id <id>", ...draft.claude.args, ...(bypass ? draft.claude.bypassArgs : [])].join(" ");

  const num = (v: string, fallback: number) => {
    const n = parseInt(v, 10);
    return Number.isFinite(n) && n > 0 ? n : fallback;
  };

  async function save() {
    try {
      await saveSettings(JSON.parse(JSON.stringify(draft)));
      setOpen(false);
    } catch (e) {
      reportError(e);
    }
  }

  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") setOpen(false);
  };
  onMount(() => window.addEventListener("keydown", onKey));
  onCleanup(() => window.removeEventListener("keydown", onKey));

  const sections = [
    ["appearance", "Apparence"],
    ["editor", "Éditeur"],
    ["terminal", "Terminal"],
    ["claude", "Claude"],
    ["security", "Sécurité"],
    ["git", "Git"],
    ["files", "Fichiers"],
    ["languages", "Langages"],
  ] as const;

  return (
    <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && setOpen(false)}>
      <div class="modal prefs">
        <header class="modal-header">
          <span>Préférences</span>
          <button class="icon-btn" onClick={() => setOpen(false)} title="Fermer (Échap)">
            ×
          </button>
        </header>
        <div class="prefs-body">
          <nav class="prefs-nav">
            <For each={sections}>
              {([id, label]) => (
                <div class="prefs-nav-item" classList={{ active: section() === id }} onClick={() => setSection(id)}>
                  {label}
                </div>
              )}
            </For>
          </nav>
          <div class="prefs-content">
            <Show when={section() === "appearance"}>
              <Row label="Thème">
                <select value={draft.appearance.theme} onChange={(e) => setDraft("appearance", "theme", e.currentTarget.value as Settings["appearance"]["theme"])}>
                  <option value="dark">Sombre</option>
                  <option value="light">Clair</option>
                  <option value="system">Système</option>
                </select>
              </Row>
              <Row label="Taille du texte de l'interface">
                <input type="number" min="10" max="20" value={draft.appearance.uiFontSize} onInput={(e) => setDraft("appearance", "uiFontSize", num(e.currentTarget.value, 13))} />
              </Row>
            </Show>

            <Show when={section() === "editor"}>
              <Row label="Police">
                <input type="text" value={draft.editor.fontFamily} onInput={(e) => setDraft("editor", "fontFamily", e.currentTarget.value)} />
              </Row>
              <Row label="Taille de police">
                <input type="number" min="8" max="32" value={draft.editor.fontSize} onInput={(e) => setDraft("editor", "fontSize", num(e.currentTarget.value, 13))} />
              </Row>
              <Row label="Hauteur de ligne" hint="en pixels">
                <input type="number" min="10" max="48" value={draft.editor.lineHeight} onInput={(e) => setDraft("editor", "lineHeight", num(e.currentTarget.value, 20))} />
              </Row>
              <Row label="Taille des tabulations" hint="par défaut, si le fichier ne l'impose pas">
                <input type="number" min="1" max="8" value={draft.editor.tabSize} onInput={(e) => setDraft("editor", "tabSize", num(e.currentTarget.value, 4))} />
              </Row>
              <Row label="Retour à la ligne automatique">
                <input type="checkbox" checked={draft.editor.wordWrap} onChange={(e) => setDraft("editor", "wordWrap", e.currentTarget.checked)} />
              </Row>
              <Row label="Minimap">
                <input type="checkbox" checked={draft.editor.minimap} onChange={(e) => setDraft("editor", "minimap", e.currentTarget.checked)} />
              </Row>
            </Show>

            <Show when={section() === "terminal"}>
              <Row label="Taille de police">
                <input type="number" min="8" max="32" value={draft.terminal.fontSize} onInput={(e) => setDraft("terminal", "fontSize", num(e.currentTarget.value, 13))} />
              </Row>
              <Row label="Shell" hint="vide = $SHELL ; s'applique aux nouveaux terminaux">
                <input type="text" placeholder="/bin/zsh" value={draft.terminal.shell} onInput={(e) => setDraft("terminal", "shell", e.currentTarget.value)} />
              </Row>
              <Row label="Historique" hint="lignes conservées">
                <input type="number" min="1000" step="1000" value={draft.terminal.scrollback} onInput={(e) => setDraft("terminal", "scrollback", num(e.currentTarget.value, 10000))} />
              </Row>
              <Row label="Rendu WebGL" hint="à désactiver si l'affichage est cassé">
                <input type="checkbox" checked={draft.terminal.webgl} onChange={(e) => setDraft("terminal", "webgl", e.currentTarget.checked)} />
              </Row>
            </Show>

            <Show when={section() === "claude"}>
              <Row label="Binaire claude" hint="vide = détection automatique">
                <input type="text" placeholder="~/.local/bin/claude" value={draft.claude.binary} onInput={(e) => setDraft("claude", "binary", e.currentTarget.value)} />
              </Row>
              <Row label="Options de lancement" hint="ajoutées à chaque session ; une option (et sa valeur) par ligne, ex. --model sonnet">
                <LinesField
                  rows={4}
                  placeholder={"--model sonnet\n--effort high"}
                  value={draft.claude.args}
                  onChange={(v) => setDraft("claude", "args", v)}
                />
              </Row>
              <Row label="Options du mode Bypass" hint="ajoutées en plus quand le switch Bypass de la barre de titre est actif">
                <LinesField rows={3} value={draft.claude.bypassArgs} onChange={(v) => setDraft("claude", "bypassArgs", v)} />
              </Row>
              <div class="pref-note">
                <code>{commandPreview(false)}</code>
                <code class="bypass">{commandPreview(true)}</code>
                <span>
                  IDEuh gère lui-même --session-id, --resume et --settings (suivi de l'état des sessions). Les sessions ouvertes
                  proposent d'être relancées après un changement.{" "}
                  <button
                    class="link-btn"
                    disabled={JSON.stringify(draft.claude.bypassArgs) === JSON.stringify(DEFAULT_BYPASS_ARGS)}
                    onClick={() => setDraft("claude", "bypassArgs", [...DEFAULT_BYPASS_ARGS])}
                  >
                    Options Bypass par défaut
                  </button>
                </span>
              </div>
            </Show>

            <Show when={section() === "security"}>
              <Row
                label="Bypass des permissions"
                hint="Accès aux fichiers hors du projet, et Claude lancé avec les options du mode Bypass (section Claude). Aussi accessible depuis la barre de titre."
              >
                <input type="checkbox" checked={draft.security.bypassPermissions} onChange={(e) => setDraft("security", "bypassPermissions", e.currentTarget.checked)} />
              </Row>
            </Show>

            <Show when={section() === "git"}>
              <Row label="Modèle pour les messages de commit" hint="alias (haiku, sonnet, opus) ou identifiant complet ; haiku est le plus rapide">
                <input
                  type="text"
                  list="ideuh-models"
                  value={draft.git.commitModel}
                  onInput={(e) => setDraft("git", "commitModel", e.currentTarget.value)}
                />
                <datalist id="ideuh-models">
                  <option value="haiku" />
                  <option value="sonnet" />
                  <option value="opus" />
                  <option value="fable" />
                </datalist>
              </Row>
              <div class="pref-block">
                <div class="pref-label">
                  Consignes données à Claude
                  <span class="pref-hint">
                    IDEuh ajoute les derniers commits du dépôt (pour le style) et le diff des fichiers cochés. Génération par
                    claude -p, sans outils ni MCP, sans conversation enregistrée.
                  </span>
                </div>
                <textarea
                  class="pref-prompt"
                  rows="8"
                  value={draft.git.commitPrompt}
                  onInput={(e) => setDraft("git", "commitPrompt", e.currentTarget.value)}
                />
                <button
                  class="link-btn"
                  disabled={draft.git.commitPrompt === DEFAULT_COMMIT_PROMPT}
                  onClick={() => setDraft("git", "commitPrompt", DEFAULT_COMMIT_PROMPT)}
                >
                  Consignes par défaut
                </button>
              </div>
            </Show>

            <Show when={section() === "languages"}>
              <Row label="Analyse du code" hint="Quand les serveurs de langage (diagnostics, complétion, indexation) tournent">
                <select
                  value={draft.analysis.mode}
                  onChange={(e) => setDraft("analysis", "mode", e.currentTarget.value as Settings["analysis"]["mode"])}
                >
                  <option value="on-demand">À la demande (au premier clic dans un fichier)</option>
                  <option value="auto">Automatique (dès l'ouverture)</option>
                  <option value="off">Désactivée</option>
                </select>
              </Row>
              <Row label="Mise en veille" hint="Arrêt d'un serveur sans interaction depuis ce délai, en minutes (0 = jamais)">
                <input
                  type="number"
                  min="0"
                  value={draft.analysis.idleStopMinutes}
                  onInput={(e) => setDraft("analysis", "idleStopMinutes", Math.max(0, parseInt(e.currentTarget.value, 10) || 0))}
                />
              </Row>
              <LanguagesSection
                useSystem={(id) => !!draft.lsp?.[id]?.useSystem}
                systemPath={(id) => draft.lsp?.[id]?.systemPath ?? ""}
                setLsp={(id, v) => setDraft("lsp", id, Object.assign({ useSystem: false, systemPath: "" }, draft.lsp?.[id], v))}
              />
            </Show>

            <Show when={section() === "files"}>
              <Row label="Exclusions du watcher" hint="hors dépôt Git, un dossier par ligne (dans un dépôt, le .gitignore fait foi)">
                <LinesField rows={6} value={draft.files.watchExclude} onChange={(v) => setDraft("files", "watchExclude", v)} />
              </Row>
            </Show>
          </div>
        </div>
        <footer class="modal-footer">
          <Show when={state.project}>
            <button
              class="link-btn"
              title={settingsPath()}
              onClick={() => {
                setOpen(false);
                openFile(settingsPath());
              }}
            >
              Ouvrir settings.toml
            </button>
          </Show>
          <span class="spacer" />
          <button onClick={() => setOpen(false)}>Annuler</button>
          <button class="primary" onClick={() => void save()}>
            Enregistrer
          </button>
        </footer>
      </div>
    </div>
  );
}

export default function Preferences() {
  return (
    <Show when={open()}>
      <PreferencesDialog />
    </Show>
  );
}
