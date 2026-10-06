import type { NodeKind } from "../../lib/api";

export const KIND_ICON: Record<NodeKind, string> = {
  agent: "✳",
  shell: "›_",
  human: "⚑",
  approval: "☑",
  check: "✔",
  review: "◉",
  explore: "⌕",
  notify: "♪",
};
