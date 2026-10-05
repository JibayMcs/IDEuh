import { createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { api, basename } from "../lib/api";
import { openProject, pickProject, state, togglePanel } from "../lib/store";

function ProjectMenu(props: { onClose: () => void }) {
  const [recents] = createResource(api.recentProjects);
  let el!: HTMLDivElement;
  const onDoc = (e: MouseEvent) => !el.contains(e.target as Node) && props.onClose();
  onMount(() => setTimeout(() => document.addEventListener("mousedown", onDoc)));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));

  return (
    <div class="menu" ref={el}>
      <div
        class="menu-item"
        onClick={() => {
          props.onClose();
          void pickProject();
        }}
      >
        Ouvrir un dossier… <kbd>Ctrl+O</kbd>
      </div>
      <Show when={recents()?.filter((p) => p !== state.project?.root).length}>
        <div class="menu-sep" />
        <div class="menu-label">Récents</div>
        <For each={recents()?.filter((p) => p !== state.project?.root)}>
          {(p) => (
            <div
              class="menu-item"
              title={p}
              onClick={() => {
                props.onClose();
                void openProject(p);
              }}
            >
              <span>{basename(p)}</span>
              <span class="tree-dim">{p}</span>
            </div>
          )}
        </For>
      </Show>
    </div>
  );
}

export default function TopBar() {
  const [menu, setMenu] = createSignal(false);
  return (
    <header class="topbar">
      <div class="topbar-left">
        <button class="project-btn" onClick={() => setMenu(!menu())} title={state.project?.root}>
          <span class="project-badge">{state.project?.name.slice(0, 2).toUpperCase()}</span>
          {state.project?.name}
          <span class="caret">▾</span>
        </button>
        <Show when={menu()}>
          <ProjectMenu onClose={() => setMenu(false)} />
        </Show>
        <Show when={state.git.branch}>
          <span class="branch" title="Branche courante">
            ⎇ {state.git.branch}
          </span>
        </Show>
      </div>
      <div class="topbar-right">
        <button
          class="toggle"
          classList={{ on: state.layout.showLeft }}
          onClick={() => togglePanel("showLeft")}
          title="Explorateur (Alt+1)"
        >
          ◧
        </button>
        <button
          class="toggle"
          classList={{ on: state.layout.showBottom }}
          onClick={() => togglePanel("showBottom")}
          title="Terminal (Alt+3)"
        >
          ⬓
        </button>
        <button
          class="toggle"
          classList={{ on: state.layout.showRight }}
          onClick={() => togglePanel("showRight")}
          title="Claude (Alt+2)"
        >
          ◨
        </button>
      </div>
    </header>
  );
}
